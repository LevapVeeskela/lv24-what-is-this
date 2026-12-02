//! GitHub Releases API lookup and the capped HTTP transport.
//!
//! Only the release listing is authenticated: the token is attached only to a
//! request whose origin equals the configured API base, and never to asset
//! downloads (a `github.com` download URL would otherwise receive it after a
//! redirect). Plain HTTP is accepted for loopback hosts only, so tests can
//! point the updater at `wiremock` without weakening production transport.

use std::time::Duration;

use futures_util::StreamExt as _;
use serde::Deserialize;

use crate::error::{Result, UpdateError};

/// Default GitHub REST API root.
pub const DEFAULT_API_BASE: &str = "https://api.github.com";
/// Maximum release-list body accepted.
pub const MAX_RELEASE_LIST_BYTES: u64 = 8 << 20;
/// Maximum artifact download accepted.
pub const MAX_DOWNLOAD_BYTES: u64 = 256 << 20;
/// Default HTTP request timeout.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);

/// One GitHub release, reduced to the fields the updater trusts itself to use.
#[derive(Debug, Clone, Deserialize)]
pub struct GitHubRelease {
    /// Tag name (`v0.2.0`).
    #[serde(default)]
    pub tag_name: String,
    /// Draft releases are never offered.
    #[serde(default)]
    pub draft: bool,
    /// Prerelease flag; selects between `stable` and `beta`.
    #[serde(default)]
    pub prerelease: bool,
    /// Publication timestamp, informational only.
    #[serde(default)]
    pub published_at: Option<String>,
    /// Release assets.
    #[serde(default)]
    pub assets: Vec<GitHubAsset>,
}

impl GitHubRelease {
    /// Asset by exact name.
    pub fn asset(&self, name: &str) -> Option<&GitHubAsset> {
        self.assets.iter().find(|asset| asset.name == name)
    }
}

/// One GitHub release asset.
#[derive(Debug, Clone, Deserialize)]
pub struct GitHubAsset {
    /// File name.
    pub name: String,
    /// Download URL (must be HTTPS; loopback HTTP is allowed for tests).
    pub browser_download_url: String,
    /// Published size, informational only.
    #[serde(default)]
    pub size: u64,
}

/// Capped HTTP client used for every updater request.
#[derive(Debug, Clone)]
pub struct Http {
    client: reqwest::Client,
}

impl Http {
    /// Build the production client.
    pub fn new() -> Result<Self> {
        Self::with_timeout(DEFAULT_TIMEOUT)
    }

    /// Build a client with an explicit request timeout.
    pub fn with_timeout(timeout: Duration) -> Result<Self> {
        let client = reqwest::Client::builder()
            .timeout(timeout)
            .redirect(reqwest::redirect::Policy::custom(|attempt| {
                if attempt.previous().len() >= 10 {
                    return attempt.stop();
                }
                match validate_url(attempt.url().as_str()) {
                    Ok(()) => attempt.follow(),
                    Err(_) => attempt.stop(),
                }
            }))
            .build()
            .map_err(|err| UpdateError::Network(format!("cannot build HTTP client: {err}")))?;
        Ok(Self { client })
    }

    /// GET a capped body without credentials.
    ///
    /// Every release asset (manifest, signature, archive) goes through this
    /// path: the body bytes are unauthenticated input even when they are later
    /// checked against the signed manifest.
    pub async fn get_public(&self, url: &str, cap: u64) -> Result<Vec<u8>> {
        self.get(url, cap, None).await
    }

    /// GET a capped body authenticated with the API token.
    ///
    /// Only API requests may carry the token, and only when they target the
    /// configured API origin (spec §12: the token is never sent to asset
    /// downloads). A mismatched origin is a configuration error, not a warning.
    /// A cross-host redirect cannot forward the token: `reqwest` strips
    /// sensitive headers when the host changes (covered by a test).
    pub async fn get_api(
        &self,
        api_base: &str,
        url: &str,
        cap: u64,
        token: Option<&str>,
    ) -> Result<Vec<u8>> {
        if !same_origin(api_base, url) {
            return Err(UpdateError::Config(format!(
                "refusing to send the API token to non-API host {url:?}"
            )));
        }
        self.get(url, cap, token).await
    }

    async fn get(&self, url: &str, cap: u64, token: Option<&str>) -> Result<Vec<u8>> {
        validate_url(url)?;
        let mut request = self
            .client
            .get(url)
            .header(reqwest::header::USER_AGENT, user_agent())
            .header(reqwest::header::ACCEPT, "application/vnd.github+json");
        if let Some(token) = token.filter(|token| !token.trim().is_empty()) {
            request = request.bearer_auth(token.trim());
        }
        let response = request
            .send()
            .await
            .map_err(|err| UpdateError::Network(format!("GET {url}: {err}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(UpdateError::Http {
                status: status.as_u16(),
                url: url.to_string(),
            });
        }
        if let Some(length) = response.content_length()
            && length > cap
        {
            return Err(UpdateError::TooLarge {
                url: url.to_string(),
                limit: cap,
            });
        }
        read_capped(response, url, cap).await
    }

    /// GET a JSON body from the API origin.
    pub async fn get_json<T: serde::de::DeserializeOwned>(
        &self,
        api_base: &str,
        url: &str,
        cap: u64,
        token: Option<&str>,
    ) -> Result<T> {
        let bytes = self.get_api(api_base, url, cap, token).await?;
        serde_json::from_slice(&bytes).map_err(UpdateError::Json)
    }

    /// Download a body to `dest`, enforcing the artifact cap.
    pub async fn download_to(&self, url: &str, cap: u64, dest: &std::path::Path) -> Result<u64> {
        validate_url(url)?;
        // Asset downloads are never authenticated: the token must not leak to
        // the storage host (spec §12).
        let response = self
            .client
            .get(url)
            .header(reqwest::header::USER_AGENT, user_agent())
            .send()
            .await
            .map_err(|err| UpdateError::Network(format!("GET {url}: {err}")))?;
        let status = response.status();
        if !status.is_success() {
            return Err(UpdateError::Http {
                status: status.as_u16(),
                url: url.to_string(),
            });
        }
        if let Some(length) = response.content_length()
            && length > cap
        {
            return Err(UpdateError::TooLarge {
                url: url.to_string(),
                limit: cap,
            });
        }

        let mut file = tokio::fs::File::create(dest).await?;
        let mut stream = response.bytes_stream();
        let mut written = 0u64;
        while let Some(chunk) = stream.next().await {
            let chunk = chunk.map_err(|err| UpdateError::Network(format!("GET {url}: {err}")))?;
            written = written.saturating_add(chunk.len() as u64);
            if written > cap {
                drop(file);
                let _ = tokio::fs::remove_file(dest).await;
                return Err(UpdateError::TooLarge {
                    url: url.to_string(),
                    limit: cap,
                });
            }
            tokio::io::AsyncWriteExt::write_all(&mut file, &chunk).await?;
        }
        tokio::io::AsyncWriteExt::flush(&mut file).await?;
        Ok(written)
    }
}

/// Release listing client for one repository.
#[derive(Debug, Clone)]
pub struct ReleaseSource {
    /// Repository (`owner/name`).
    pub repo: String,
    /// API root, no trailing slash.
    pub api_base: String,
}

impl ReleaseSource {
    /// Validate and normalise a repository and API root.
    pub fn new(repo: &str, api_base: &str) -> Result<Self> {
        let repo = repo.trim().to_string();
        if repo.is_empty() || repo.matches('/').count() != 1 {
            return Err(UpdateError::Config(format!(
                "release repository must be `owner/name`, got {repo:?}"
            )));
        }
        let api_base = api_base.trim().trim_end_matches('/').to_string();
        if api_base.is_empty() {
            return Err(UpdateError::Config("API base URL is empty".to_string()));
        }
        validate_url(&api_base)?;
        Ok(Self { repo, api_base })
    }

    /// List releases (newest first as GitHub returns them).
    pub async fn list_releases(
        &self,
        http: &Http,
        token: Option<&str>,
    ) -> Result<Vec<GitHubRelease>> {
        let url = format!("{}/repos/{}/releases?per_page=30", self.api_base, self.repo);
        http.get_json(&self.api_base, &url, MAX_RELEASE_LIST_BYTES, token)
            .await
    }
}

/// True when both URLs share scheme, host and port.
fn same_origin(left: &str, right: &str) -> bool {
    match (url::Url::parse(left), url::Url::parse(right)) {
        (Ok(left), Ok(right)) => left.origin() == right.origin(),
        _ => false,
    }
}

/// Reject non-HTTPS URLs; allow plain HTTP only for loopback hosts.
pub fn validate_url(value: &str) -> Result<()> {
    let url = url::Url::parse(value)
        .map_err(|err| UpdateError::Config(format!("invalid URL {value:?}: {err}")))?;
    if is_secure_url(&url) {
        return Ok(());
    }
    match url.scheme() {
        "http" => Err(UpdateError::InsecureUrl(value.to_string())),
        other => Err(UpdateError::Config(format!(
            "unsupported URL scheme {other:?} in {value:?}"
        ))),
    }
}

/// HTTPS, or plain HTTP to a loopback host (tests and local mirrors).
///
/// This is the single transport rule shared by [`validate_url`] and the
/// manifest contract, so a published manifest can never describe an asset the
/// updater refuses to download.
pub fn is_secure_url(url: &url::Url) -> bool {
    match url.scheme() {
        "https" => true,
        "http" => is_loopback(url),
        _ => false,
    }
}

/// True for `localhost`, `127.0.0.0/8` and `::1`.
pub fn is_loopback(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(domain)) => domain.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        None => false,
    }
}

fn user_agent() -> String {
    format!("what-is-this-updater/{}", env!("CARGO_PKG_VERSION"))
}

async fn read_capped(response: reqwest::Response, url: &str, cap: u64) -> Result<Vec<u8>> {
    let mut body = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        let chunk = chunk.map_err(|err| UpdateError::Network(format!("GET {url}: {err}")))?;
        if body.len() as u64 + chunk.len() as u64 > cap {
            return Err(UpdateError::TooLarge {
                url: url.to_string(),
                limit: cap,
            });
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn https_urls_are_required_except_loopback() {
        assert!(validate_url("https://github.com/x/y.zip").is_ok());
        assert!(validate_url("http://127.0.0.1:9/x").is_ok());
        assert!(validate_url("http://localhost:8080/x").is_ok());
        assert!(validate_url("http://[::1]:8080/x").is_ok());
        assert!(matches!(
            validate_url("http://example.com/x"),
            Err(UpdateError::InsecureUrl(_))
        ));
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("not a url").is_err());
    }

    #[test]
    fn repository_must_be_owner_name() {
        assert!(ReleaseSource::new("LevapVeeskela/lv24-what-is-this", DEFAULT_API_BASE).is_ok());
        assert!(ReleaseSource::new("nope", DEFAULT_API_BASE).is_err());
        assert!(ReleaseSource::new("a/b/c", DEFAULT_API_BASE).is_err());
        assert!(ReleaseSource::new("a/b", "http://example.com").is_err());
    }

    #[tokio::test]
    async fn release_listing_parses_and_finds_assets() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/repos/owner/repo/releases"))
            .respond_with(ResponseTemplate::new(200).set_body_string(
                r#"[{"tag_name":"v0.2.0","prerelease":false,"draft":false,
                     "assets":[{"name":"release.json","browser_download_url":"https://example.test/release.json"}]}]"#,
            ))
            .mount(&server)
            .await;

        let source = ReleaseSource::new("owner/repo", &server.uri()).unwrap();
        let releases = source
            .list_releases(&Http::new().unwrap(), None)
            .await
            .unwrap();
        assert_eq!(releases.len(), 1);
        assert_eq!(releases[0].tag_name, "v0.2.0");
        assert!(releases[0].asset("release.json").is_some());
        assert!(releases[0].asset("missing").is_none());
    }

    #[tokio::test]
    async fn oversized_bodies_are_rejected() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/big"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(vec![b'x'; 2048]))
            .mount(&server)
            .await;
        let err = Http::new()
            .unwrap()
            .get_public(&format!("{}/big", server.uri()), 1024)
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::TooLarge { .. }), "{err}");
    }

    #[tokio::test]
    async fn non_success_status_is_reported() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(path("/missing"))
            .respond_with(ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let err = Http::new()
            .unwrap()
            .get_public(&format!("{}/missing", server.uri()), 1024)
            .await
            .unwrap_err();
        assert!(
            matches!(err, UpdateError::Http { status: 404, .. }),
            "{err}"
        );
    }

    #[tokio::test]
    async fn the_api_token_never_leaves_the_api_origin() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let api = MockServer::start().await;
        let asset_host = MockServer::start().await;
        Mock::given(path("/asset"))
            .respond_with(ResponseTemplate::new(200))
            .mount(&asset_host)
            .await;

        let http = Http::new().unwrap();
        let err = http
            .get_api(
                &api.uri(),
                &format!("{}/asset", asset_host.uri()),
                1024,
                Some("ghp_secret"),
            )
            .await
            .unwrap_err();
        assert!(matches!(err, UpdateError::Config(_)), "{err}");
        assert!(
            asset_host
                .received_requests()
                .await
                .unwrap_or_default()
                .is_empty(),
            "the token-bearing request must not reach the asset host"
        );
        let err = http
            .get_api(
                &api.uri(),
                &format!("{}/repos/owner/repo/releases", api.uri()),
                1024,
                Some("ghp_secret"),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(err, UpdateError::Http { status: 404, .. }),
            "the same-origin API request passes the origin check: {err}"
        );
    }

    #[test]
    fn same_origin_compares_scheme_host_and_port() {
        assert!(same_origin(
            "https://api.github.com",
            "https://api.github.com/x"
        ));
        assert!(!same_origin(
            "https://api.github.com",
            "https://github.com/x"
        ));
        assert!(!same_origin("http://127.0.0.1:1", "http://127.0.0.1:2"));
    }

    #[tokio::test]
    async fn a_cross_host_redirect_does_not_forward_the_api_token() {
        use wiremock::matchers::path;
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let api = MockServer::start().await;
        let elsewhere = MockServer::start().await;
        Mock::given(path("/moved"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/landed", elsewhere.uri())),
            )
            .mount(&api)
            .await;
        Mock::given(path("/landed"))
            .respond_with(ResponseTemplate::new(200).set_body_bytes(b"ok".to_vec()))
            .mount(&elsewhere)
            .await;

        let body = Http::new()
            .unwrap()
            .get_api(
                &api.uri(),
                &format!("{}/moved", api.uri()),
                1024,
                Some("ghp_secret"),
            )
            .await
            .unwrap();
        assert_eq!(body, b"ok");
        assert!(
            api.received_requests()
                .await
                .unwrap()
                .first()
                .and_then(|request| request.headers.get("authorization"))
                .is_some(),
            "the API request itself is authenticated"
        );
        let requests = elsewhere.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(
            requests[0].headers.get("authorization").is_none(),
            "reqwest must strip the token on a cross-host redirect"
        );
    }
}
