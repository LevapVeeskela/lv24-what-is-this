//! Strict bounded Bearer challenge parsing and staged OAuth discovery.
use crate::mcp_oauth_discovery::{
    approved_destination, fetch_optional_metadata, oidc_metadata_url, resource_metadata_url,
};
use crate::mcp_oauth_metadata::{
    AuthorizationMetadata, authorization_metadata, resource_issuers, server_metadata_url,
};
use crate::{Result, WitError};
use reqwest::header::{HeaderMap, WWW_AUTHENTICATE};
use std::collections::BTreeMap;
use url::{Origin, Url};

fn invalid() -> WitError {
    WitError::Provider("invalid or unsupported OAuth discovery challenge".into())
}

#[derive(Clone, PartialEq, Eq)]
pub struct BearerChallenge {
    pub resource_metadata: Option<Url>,
    pub scopes: Vec<String>,
}

fn token(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}
fn ws(b: u8) -> bool {
    matches!(b, b' ' | b'\t')
}
fn skip(b: &[u8], i: &mut usize) {
    while b.get(*i).is_some_and(|v| ws(*v)) {
        *i += 1;
    }
}
fn word<'a>(b: &'a [u8], i: &mut usize) -> Result<&'a str> {
    let start = *i;
    while b.get(*i).is_some_and(|v| token(*v)) {
        *i += 1;
    }
    if start == *i {
        return Err(invalid());
    }
    std::str::from_utf8(&b[start..*i]).map_err(|_| invalid())
}
fn value(b: &[u8], i: &mut usize) -> Result<String> {
    if b.get(*i) != Some(&b'"') {
        return Ok(word(b, i)?.to_owned());
    }
    *i += 1;
    let mut out = String::new();
    loop {
        match b.get(*i).copied().ok_or_else(invalid)? {
            b'"' => {
                *i += 1;
                return Ok(out);
            }
            b'\\' => {
                *i += 1;
                let v = b.get(*i).copied().ok_or_else(invalid)?;
                if !(0x20..=0x7e).contains(&v) {
                    return Err(invalid());
                }
                out.push(char::from(v));
            }
            v if (0x20..=0x7e).contains(&v) => out.push(char::from(v)),
            _ => return Err(invalid()),
        }
        *i += 1;
    }
}
/// Supports a single Bearer challenge per field. Mixed challenges in the same
/// field and multiple Bearer challenges are deliberately rejected, not guessed.
pub fn bearer_challenge(headers: &HeaderMap) -> Result<Option<BearerChallenge>> {
    let mut result = None;
    let mut total = 0usize;
    for header in headers.get_all(WWW_AUTHENTICATE) {
        let b = header.as_bytes();
        total = total.checked_add(b.len()).ok_or_else(invalid)?;
        if total > 8192 || !b.is_ascii() {
            return Err(invalid());
        }
        let mut i = 0;
        skip(b, &mut i);
        let scheme = word(b, &mut i)?;
        if !scheme.eq_ignore_ascii_case("Bearer") {
            // Do not silently overlook a combined Bearer challenge.
            if b[i..].contains(&b',') {
                return Err(invalid());
            }
            continue;
        }
        if result.is_some() {
            return Err(invalid());
        }
        if i < b.len() && !ws(b[i]) {
            return Err(invalid());
        }
        skip(b, &mut i);
        let mut params = BTreeMap::new();
        while i < b.len() {
            let key = word(b, &mut i)?.to_ascii_lowercase();
            skip(b, &mut i);
            if b.get(i) != Some(&b'=') {
                return Err(invalid());
            }
            i += 1;
            skip(b, &mut i);
            let val = value(b, &mut i)?;
            if params.len() >= 32 || params.insert(key, val).is_some() {
                return Err(invalid());
            }
            skip(b, &mut i);
            if i == b.len() {
                break;
            }
            if b[i] != b',' {
                return Err(invalid());
            }
            i += 1;
            skip(b, &mut i);
            if i == b.len() {
                return Err(invalid());
            }
        }
        let resource_metadata = params
            .get("resource_metadata")
            .map(|s| {
                let u = Url::parse(s).map_err(|_| invalid())?;
                approved_destination(&u, &[u.origin()])?;
                Ok::<Url, WitError>(u)
            })
            .transpose()?;
        let scopes = params
            .get("scope")
            .map(|s| s.split(' ').map(str::to_owned).collect::<Vec<_>>())
            .unwrap_or_default();
        if scopes.len() > 32
            || scopes.iter().any(|s| {
                s.is_empty()
                    || s.len() > 128
                    || !s.bytes().all(|v| matches!(v,0x21|0x23..=0x5b|0x5d..=0x7e))
            })
        {
            return Err(invalid());
        }
        result = Some(BearerChallenge {
            resource_metadata,
            scopes,
        });
    }
    Ok(result)
}

/// Only user-approved origins may be contacted. Returned issuers are
/// candidates, not permission to connect to them.
pub async fn discover_resource(
    resource: &Url,
    challenge: Option<&BearerChallenge>,
    origins: &[Origin],
) -> Result<Vec<String>> {
    approved_destination(resource, origins)?;
    let explicit = challenge.and_then(|c| c.resource_metadata.as_ref());
    let derived = resource_metadata_url(resource)?;
    let first = explicit.unwrap_or(&derived);
    let body = match fetch_optional_metadata(first, origins).await? {
        Some(body) => body,
        None if explicit.is_none() && resource.path() != "/" => {
            let mut root = resource.clone();
            root.set_path("/");
            let u = resource_metadata_url(&root)?;
            fetch_optional_metadata(&u, origins)
                .await?
                .ok_or_else(invalid)?
        }
        None => return Err(invalid()),
    };
    resource_issuers(&body, resource.as_str())
}

/// Caller explicitly selects an issuer from the resource discovery result.
/// Fall back only on a missing metadata document, never on invalid metadata.
pub async fn discover_authorization_server(
    issuer_identifier: &str,
    candidates: &[String],
    origins: &[Origin],
) -> Result<AuthorizationMetadata> {
    if !candidates.iter().any(|s| s == issuer_identifier) {
        return Err(invalid());
    }
    let issuer = crate::mcp_oauth_metadata::issuer_url(issuer_identifier)?;
    approved_destination(&issuer, origins)?;
    let first = server_metadata_url(issuer_identifier)?;
    let body = match fetch_optional_metadata(&first, origins).await? {
        Some(body) => body,
        None => {
            let oidc = oidc_metadata_url(&issuer)?;
            fetch_optional_metadata(&oidc, origins)
                .await?
                .ok_or_else(invalid)?
        }
    };
    authorization_metadata(&body, issuer_identifier)
}

/// Explicit credential-free protocol probe. It never calls a tool or
/// opens a browser. If a public legacy endpoint creates a session, close it
/// best-effort without completing initialization.
pub async fn probe_challenge(
    resource: &Url,
    origins: &[Origin],
    protocol: crate::mcp_host::HttpProtocol,
) -> Result<Option<BearerChallenge>> {
    let client = crate::mcp_oauth_discovery::pinned_client(resource, origins).await?;
    probe_with_client(&client, resource, protocol).await
}

async fn probe_with_client(
    client: &reqwest::Client,
    resource: &Url,
    protocol: crate::mcp_host::HttpProtocol,
) -> Result<Option<BearerChallenge>> {
    use serde_json::json;
    let modern = protocol == crate::mcp_host::HttpProtocol::Stateless2026;
    let mut request = client.post(resource.clone()).header(
        reqwest::header::ACCEPT,
        "application/json, text/event-stream",
    );
    let body = if modern {
        request = request
            .header("Mcp-Method", "server/discover")
            .header("MCP-Protocol-Version", "2026-07-28");
        json!({"jsonrpc":"2.0","id":1,"method":"server/discover","params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28","io.modelcontextprotocol/clientInfo":{"name":"what-is-this","version":crate::VERSION},"io.modelcontextprotocol/clientCapabilities":{}}}})
    } else {
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"what-is-this","version":crate::VERSION}}})
    };
    let response = request.json(&body).send().await.map_err(|_| invalid())?;
    if matches!(response.status().as_u16(), 401 | 403) {
        return bearer_challenge(response.headers());
    }
    if response.status().is_success() {
        let session = response
            .headers()
            .get("Mcp-Session-Id")
            .filter(|v| {
                !v.as_bytes().is_empty()
                    && v.as_bytes().len() <= 256
                    && v.as_bytes().iter().all(|b| (0x21..=0x7e).contains(b))
            })
            .cloned();
        drop(response);
        if !modern && let Some(mut session) = session {
            session.set_sensitive(true);
            let _ = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                client
                    .delete(resource.clone())
                    .header("Mcp-Session-Id", session)
                    .send(),
            )
            .await;
        }
        return Ok(None);
    }
    if response.status() == reqwest::StatusCode::METHOD_NOT_ALLOWED {
        return Ok(None);
    }
    Err(invalid())
}

/// Explicit, non-secret OAuth settings in the trusted user MCP registry.
/// Persist only after the user approves the exact resource and issuer origins.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OAuthSettings {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
    pub client_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_metadata: Option<String>,
    pub scopes: Vec<String>,
}

impl OAuthSettings {
    pub fn from_metadata(
        metadata: &AuthorizationMetadata,
        client_id: String,
        scopes: Vec<String>,
    ) -> Self {
        Self {
            issuer: metadata.issuer_identifier.clone(),
            authorization_endpoint: metadata.authorization_endpoint.as_str().to_owned(),
            token_endpoint: metadata.token_endpoint.as_str().to_owned(),
            client_id,
            resource_metadata: None,
            scopes,
        }
    }

    pub(crate) fn validated(
        &self,
        id: &str,
        resource: &Url,
    ) -> Result<(
        crate::mcp_oauth_tokens::TokenBinding,
        Vec<Origin>,
        AuthorizationMetadata,
    )> {
        let issuer = crate::mcp_oauth_metadata::issuer_url(&self.issuer)?;
        let authorization_endpoint =
            Url::parse(&self.authorization_endpoint).map_err(|_| invalid())?;
        let token_endpoint = Url::parse(&self.token_endpoint).map_err(|_| invalid())?;
        if authorization_endpoint.as_str() != self.authorization_endpoint
            || token_endpoint.as_str() != self.token_endpoint
        {
            return Err(invalid());
        }
        let origins = vec![resource.origin(), issuer.origin()];
        if let Some(raw) = &self.resource_metadata {
            let url = Url::parse(raw).map_err(|_| invalid())?;
            if url.as_str() != raw {
                return Err(invalid());
            }
            approved_destination(&url, &[url.origin()])?;
        }
        approved_destination(
            &authorization_endpoint,
            std::slice::from_ref(&issuer.origin()),
        )?;
        let binding = crate::mcp_oauth_tokens::TokenBinding::new(
            id,
            &self.issuer,
            resource,
            &self.client_id,
            &token_endpoint,
            &self.scopes,
        )?;
        Ok((
            binding,
            origins,
            AuthorizationMetadata {
                issuer_identifier: self.issuer.clone(),
                issuer,
                authorization_endpoint,
                token_endpoint,
            },
        ))
    }
}

/// Snapshot-bound pending login. No browser is opened by core; the trusted
/// application may launch only the URL returned by this object.
pub struct PendingLogin {
    id: String,
    expected: crate::mcp_host::Server,
    binding: crate::mcp_oauth_tokens::TokenBinding,
    origins: Vec<Origin>,
    callback: crate::mcp_oauth_loopback::LoopbackCallback,
    flow: crate::mcp_oauth::PendingAuthorization,
    url: Url,
}
impl PendingLogin {
    pub fn url(&self) -> &Url {
        &self.url
    }
    /// Re-read the trusted registry both before token exchange and before
    /// persistence. The application must serialize configuration mutations
    /// against completion and reject a changed generation (including ABA).
    pub async fn finish(
        self,
        manager: &crate::mcp_oauth_tokens::TokenManager,
        current: impl Fn() -> Result<crate::mcp_host::Registry>,
    ) -> Result<()> {
        let check = || {
            let registry = current()?;
            registry.validate()?;
            if registry.enabled(&self.id)? != &self.expected {
                return Err(invalid());
            }
            Ok(())
        };
        check()?;
        let grant = self.callback.receive(self.flow).await?;
        manager
            .authorize_checked(&self.binding, grant, &self.origins, check)
            .await
    }
}

/// Explicit user action: verify fresh metadata matches the configured issuer
/// and endpoints; reserve a loopback callback port and a single-use PKCE flow.
pub async fn prepare_login(
    registry: &crate::mcp_host::Registry,
    id: &str,
    metadata: &AuthorizationMetadata,
) -> Result<PendingLogin> {
    registry.validate()?;
    let expected = registry.enabled(id)?.clone();
    let cfg = expected.http.as_ref().ok_or_else(invalid)?;
    let resource = cfg.endpoint()?;
    let settings = cfg.oauth.as_ref().ok_or_else(invalid)?;
    let (binding, origins, verified) = settings.validated(id, &resource)?;
    if verified.issuer_identifier != metadata.issuer_identifier
        || verified.issuer != metadata.issuer
        || verified.authorization_endpoint != metadata.authorization_endpoint
        || verified.token_endpoint != metadata.token_endpoint
    {
        return Err(invalid());
    }
    let callback = crate::mcp_oauth_loopback::LoopbackCallback::bind().await?;
    let mut flow = crate::mcp_oauth::PendingAuthorization::with_issuer_identifier(
        &verified.issuer_identifier,
        resource,
        callback.redirect().clone(),
    )?;
    let url = crate::mcp_oauth_authorization::authorization_url(
        &verified,
        &mut flow,
        id,
        &settings.client_id,
        &settings.scopes,
    )?;
    Ok(PendingLogin {
        id: id.to_owned(),
        expected,
        binding,
        origins,
        callback,
        flow,
        url,
    })
}

/// Revalidate the stored metadata selection before each explicit browser login.
pub async fn rediscover_configured(
    registry: &crate::mcp_host::Registry,
    id: &str,
) -> Result<AuthorizationMetadata> {
    registry.validate()?;
    let cfg = registry.enabled(id)?.http.as_ref().ok_or_else(invalid)?;
    let resource = cfg.endpoint()?;
    let settings = cfg.oauth.as_ref().ok_or_else(invalid)?;
    let (_, mut origins, expected) = settings.validated(id, &resource)?;
    let challenge = probe_challenge(&resource, &[resource.origin()], cfg.protocol).await?;
    if let Some(u) = challenge
        .as_ref()
        .and_then(|c| c.resource_metadata.as_ref())
        && u.origin() != resource.origin()
        && settings.resource_metadata.as_deref() != Some(u.as_str())
    {
        return Err(invalid());
    }
    if let Some(raw) = &settings.resource_metadata {
        let u = Url::parse(raw).map_err(|_| invalid())?;
        origins.push(u.origin());
    }
    // If a newly returned URL is absent, a saved exact metadata URL can
    // still be used; never fetch an unapproved cross-origin redirect.
    let hint = challenge.or_else(|| {
        settings
            .resource_metadata
            .as_ref()
            .and_then(|raw| Url::parse(raw).ok())
            .map(|u| BearerChallenge {
                resource_metadata: Some(u),
                scopes: vec![],
            })
    });
    let candidates = discover_resource(&resource, hint.as_ref(), &origins).await?;
    let metadata =
        discover_authorization_server(&expected.issuer_identifier, &candidates, &origins).await?;
    if metadata.authorization_endpoint != expected.authorization_endpoint
        || metadata.token_endpoint != expected.token_endpoint
    {
        return Err(invalid());
    }
    // Validate public DNS before external browser launch. The external
    // browser itself owns its DNS resolution and redirect handling.
    crate::mcp_oauth_discovery::pinned_client(&metadata.authorization_endpoint, &origins).await?;
    Ok(metadata)
}

pub async fn status(
    registry: &crate::mcp_host::Registry,
    id: &str,
    manager: &crate::mcp_oauth_tokens::TokenManager,
) -> Result<bool> {
    registry.validate()?;
    let cfg = registry
        .servers
        .get(id)
        .and_then(|s| s.http.as_ref())
        .ok_or_else(invalid)?;
    let resource = cfg.endpoint()?;
    let (binding, _, _) = cfg
        .oauth
        .as_ref()
        .ok_or_else(invalid)?
        .validated(id, &resource)?;
    manager.has_usable_or_refreshable_token(&binding).await
}

pub async fn logout(
    registry: &crate::mcp_host::Registry,
    id: &str,
    manager: &crate::mcp_oauth_tokens::TokenManager,
) -> Result<()> {
    registry.validate()?;
    let cfg = registry
        .servers
        .get(id)
        .and_then(|s| s.http.as_ref())
        .ok_or_else(invalid)?;
    let resource = cfg.endpoint()?;
    let (binding, _, _) = cfg
        .oauth
        .as_ref()
        .ok_or_else(invalid)?
        .validated(id, &resource)?;
    manager.logout(&binding).await
}

/// Non-secret preview for a trusted UI. A new metadata origin is returned
/// without fetching it until the exact URL is explicitly approved.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveryPreview {
    pub metadata_url: Option<String>,
    pub needs_approval: bool,
    pub issuers: Vec<String>,
    pub scopes: Vec<String>,
}

pub async fn discovery_preview(
    registry: &crate::mcp_host::Registry,
    id: &str,
    approved_metadata_url: Option<&str>,
) -> Result<DiscoveryPreview> {
    registry.validate()?;
    let cfg = registry.enabled(id)?.http.as_ref().ok_or_else(invalid)?;
    if cfg.bearer_env.is_some() {
        return Err(invalid());
    }
    let resource = cfg.endpoint()?;
    let mut origins = vec![resource.origin()];
    let challenge = probe_challenge(&resource, &origins, cfg.protocol).await?;
    let metadata_url = challenge
        .as_ref()
        .and_then(|c| c.resource_metadata.as_ref())
        .map(|u| u.as_str().to_owned());
    let scopes = challenge
        .as_ref()
        .map(|c| c.scopes.clone())
        .unwrap_or_default();
    if let Some(url) = challenge
        .as_ref()
        .and_then(|c| c.resource_metadata.as_ref())
        && url.origin() != resource.origin()
    {
        if approved_metadata_url != Some(url.as_str()) {
            return Ok(DiscoveryPreview {
                metadata_url,
                needs_approval: true,
                issuers: vec![],
                scopes,
            });
        }

        origins.push(url.origin());
    }
    let issuers = discover_resource(&resource, challenge.as_ref(), &origins).await?;
    Ok(DiscoveryPreview {
        metadata_url,
        needs_approval: false,
        issuers,
        scopes,
    })
}

/// Called only after explicit issuer/client/scope selection. Re-fetch the
/// resource metadata so a stale preview cannot approve a different issuer.
pub async fn discover_settings(
    registry: &crate::mcp_host::Registry,
    id: &str,
    approved_metadata_url: Option<&str>,
    issuer: &str,
    client_id: String,
    scopes: Vec<String>,
) -> Result<OAuthSettings> {
    let preview = discovery_preview(registry, id, approved_metadata_url).await?;
    if preview.needs_approval || !preview.issuers.iter().any(|u| u == issuer) {
        return Err(invalid());
    }
    let resource = registry
        .enabled(id)?
        .http
        .as_ref()
        .ok_or_else(invalid)?
        .endpoint()?;
    let selected = Url::parse(issuer).map_err(|_| invalid())?;
    let candidates = preview.issuers;
    let metadata =
        discover_authorization_server(issuer, &candidates, &[resource.origin(), selected.origin()])
            .await?;
    let mut settings = OAuthSettings::from_metadata(&metadata, client_id, scopes);
    settings.resource_metadata = preview.metadata_url;
    settings.validated(id, &resource)?;
    Ok(settings)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn headers(s: &str) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(WWW_AUTHENTICATE, s.parse().unwrap());
        h
    }
    #[test]
    fn parses_quoted_bearer_metadata_and_scope() {
        let c=bearer_challenge(&headers(r#"bEaReR realm="a,b", resource_metadata="https://mcp.example/meta", scope="read write""#)).unwrap().unwrap();
        assert_eq!(
            c.resource_metadata.unwrap().as_str(),
            "https://mcp.example/meta"
        );
        assert_eq!(c.scopes, ["read", "write"]);
        assert!(bearer_challenge(&headers("Bearer")).unwrap().is_some());
        assert!(
            bearer_challenge(&headers(r#"Basic realm="x""#))
                .unwrap()
                .is_none()
        );
    }
    #[test]
    fn rejects_ambiguity_and_unsafe_discovery() {
        for s in [
            r#"Bearer scope="read", SCOPE="write""#,
            r#"Bearer realm="x", Basic realm="y""#,
            r#"Bearer resource_metadata="http://mcp.example/meta""#,
            r#"Bearer resource_metadata="https://127.0.0.1/meta""#,
            r#"Bearer scope="read  write""#,
            "Bearer scope=read,",
            "Bearer realm=\"unterminated",
        ] {
            assert!(bearer_challenge(&headers(s)).is_err());
        }
        let mut h = headers("Bearer");
        h.append(WWW_AUTHENTICATE, "Bearer".parse().unwrap());
        assert!(bearer_challenge(&h).is_err());
    }
    #[tokio::test]
    async fn unapproved_origins_fail_before_dns() {
        let u = Url::parse("https://mcp.example/mcp").unwrap();
        assert!(discover_resource(&u, None, &[]).await.is_err());
        let c = BearerChallenge {
            resource_metadata: Some(Url::parse("https://other.example/meta").unwrap()),
            scopes: vec![],
        };
        assert!(
            discover_resource(&u, Some(&c), &[u.origin()])
                .await
                .is_err()
        );
        assert!(
            discover_authorization_server(u.as_str(), &[], &[u.origin()])
                .await
                .is_err()
        );
    }
    fn configured() -> (crate::mcp_host::Registry, AuthorizationMetadata) {
        let meta = AuthorizationMetadata {
            issuer_identifier: "https://auth.example/".into(),
            issuer: Url::parse("https://auth.example/").unwrap(),
            authorization_endpoint: Url::parse("https://auth.example/authorize").unwrap(),
            token_endpoint: Url::parse("https://auth.example/token").unwrap(),
        };
        let settings = OAuthSettings::from_metadata(&meta, "client".into(), vec!["read".into()]);
        let registry=crate::mcp_host::Registry::parse(&serde_json::to_vec(&serde_json::json!({"version":1,"servers":{"remote":{"enabled":true,"http":{"url":"https://mcp.example/mcp","oauth":settings}}}})).unwrap()).unwrap();
        (registry, meta)
    }
    #[tokio::test]
    async fn configured_transport_fails_closed_without_credentials() {
        let (r, _) = configured();
        assert!(
            crate::mcp_host::list_tools(&r, "remote")
                .await
                .unwrap_err()
                .to_string()
                .contains("authentication context")
        );
        let manager = crate::mcp_oauth_tokens::TokenManager::new(std::sync::Arc::new(
            crate::MemoryStore::default(),
        ));
        assert!(
            crate::mcp_host::list_tools_with_oauth(&r, "remote", Some(&manager))
                .await
                .unwrap_err()
                .to_string()
                .contains("authorization required")
        );
        assert!(!status(&r, "remote", &manager).await.unwrap());
        let mut changed = r.clone();
        changed
            .servers
            .get_mut("remote")
            .unwrap()
            .http
            .as_mut()
            .unwrap()
            .bearer_env = Some("TOKEN".into());
        assert!(changed.validate().is_err());
    }
    #[tokio::test]
    async fn pending_login_rejects_stale_configuration() {
        let (r, meta) = configured();
        let pending = prepare_login(&r, "remote", &meta).await.unwrap();
        assert_eq!(pending.url().host_str(), Some("auth.example"));
        let mut changed = r.clone();
        changed.servers.get_mut("remote").unwrap().enabled = false;
        let manager = crate::mcp_oauth_tokens::TokenManager::new(std::sync::Arc::new(
            crate::MemoryStore::default(),
        ));
        assert!(
            pending
                .finish(&manager, || Ok(changed.clone()))
                .await
                .is_err()
        );
        let mut other = meta;
        other.token_endpoint = Url::parse("https://auth.example/other").unwrap();
        assert!(prepare_login(&r, "remote", &other).await.is_err());
    }
    #[tokio::test]
    async fn protocol_probe_reads_401_without_token_or_tool_execution() {
        use wiremock::{
            Mock, MockServer, ResponseTemplate,
            matchers::{body_partial_json, header, method, path},
        };
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(body_partial_json(
                serde_json::json!({"method":"initialize"}),
            ))
            .respond_with(ResponseTemplate::new(401).insert_header(
                "WWW-Authenticate",
                r#"Bearer resource_metadata="https://mcp.example/metadata", scope="read""#,
            ))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/mcp"))
            .and(header("Mcp-Method", "server/discover"))
            .and(body_partial_json(
                serde_json::json!({"method":"server/discover"}),
            ))
            .respond_with(ResponseTemplate::new(401).insert_header("WWW-Authenticate", "Bearer"))
            .expect(1)
            .mount(&server)
            .await;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let endpoint = Url::parse(&format!("{}/mcp", server.uri())).unwrap();
        let c = probe_with_client(&client, &endpoint, crate::mcp_host::HttpProtocol::Legacy)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(c.scopes, ["read"]);
        assert!(
            probe_with_client(
                &client,
                &endpoint,
                crate::mcp_host::HttpProtocol::Stateless2026
            )
            .await
            .unwrap()
            .is_some()
        );
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests
                .iter()
                .all(|r| !r.headers.contains_key("authorization"))
        );
    }
    #[tokio::test]
    async fn exact_issuer_without_trailing_slash_survives_flow() {
        let (mut r, mut meta) = configured();
        meta.issuer_identifier = "https://auth.example".into();
        r.servers
            .get_mut("remote")
            .unwrap()
            .http
            .as_mut()
            .unwrap()
            .oauth
            .as_mut()
            .unwrap()
            .issuer = meta.issuer_identifier.clone();
        let login = prepare_login(&r, "remote", &meta).await.unwrap();
        let state = login.flow.state().to_owned();
        let q = format!("state={state}&iss=https%3A%2F%2Fauth.example&code=fake");
        let grant = crate::mcp_oauth_authorization::consume_callback(login.flow, &q).unwrap();
        assert_eq!(grant.issuer_identifier, "https://auth.example");
        let mut wrong = meta;
        wrong.issuer_identifier.push('/');
        assert!(prepare_login(&r, "remote", &wrong).await.is_err());
    }
}
