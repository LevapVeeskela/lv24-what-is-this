//! Bound OAuth token exchange and persistence. No automatic tool retries.
use crate::mcp_oauth_authorization::AuthorizationGrant;
use crate::mcp_oauth_discovery::{bounded_body, pinned_client};
use crate::{Result, SecretStore, SecretString, WitError};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::{Origin, Url};

fn invalid() -> WitError {
    WitError::Provider("OAuth token exchange or storage validation failed".into())
}

const MAX_RECORD: usize = 16 * 1024;
const MAX_TTL: u64 = 31_536_000;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TokenBinding {
    server: String,
    issuer: String,
    resource: String,
    client: String,
    token_endpoint: String,
    scopes: Vec<String>,
}

impl TokenBinding {
    pub fn new(
        server: &str,
        issuer_identifier: &str,
        resource: &Url,
        client: &str,
        token_endpoint: &Url,
        scopes: &[String],
    ) -> Result<Self> {
        let issuer = crate::mcp_oauth_metadata::issuer_url(issuer_identifier)?;
        if !crate::mcp_host::valid_id(server)
            || client.is_empty()
            || client.len() > 1024
            || client.chars().any(char::is_control)
            || !valid_scopes(scopes)
            || token_endpoint.origin() != issuer.origin()
        {
            return Err(invalid());
        }
        for u in [&issuer, resource, token_endpoint] {
            crate::mcp_oauth_discovery::approved_destination(u, &[u.origin()])?;
        }
        Ok(Self {
            server: server.into(),
            issuer: issuer_identifier.into(),
            resource: resource.as_str().into(),
            client: client.into(),
            token_endpoint: token_endpoint.as_str().into(),
            scopes: scopes.to_vec(),
        })
    }
    fn approve(&self, origins: &[Origin]) -> Result<()> {
        let issuer = Url::parse(&self.issuer).map_err(|_| invalid())?;
        let resource = Url::parse(&self.resource).map_err(|_| invalid())?;
        let token_endpoint = Url::parse(&self.token_endpoint).map_err(|_| invalid())?;
        let checked = Self::new(
            &self.server,
            &self.issuer,
            &resource,
            &self.client,
            &token_endpoint,
            &self.scopes,
        )?;
        if &checked != self {
            return Err(invalid());
        }
        for url in [&issuer, &resource, &token_endpoint] {
            crate::mcp_oauth_discovery::approved_destination(url, origins)?;
        }
        Ok(())
    }

    fn account(&self) -> Result<String> {
        let bytes = serde_json::to_vec(self).map_err(|_| invalid())?;
        Ok(format!(
            "mcp-oauth-v1:{}",
            hex::encode(Sha256::digest(bytes))
        ))
    }
}

// Private serialization shape: never derive Debug, never expose as a DTO.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredToken {
    version: u8,
    binding: TokenBinding,
    access_token: String,
    refresh_token: Option<String>,
    issued_at: u64,
    expires_at: u64,
    scopes: Vec<String>,
}

struct OAuthToken(StoredToken);

impl std::fmt::Debug for OAuthToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("OAuthToken(***)")
    }
}

fn bearer(s: &str) -> bool {
    let prefix = s.trim_end_matches('=');
    !prefix.is_empty()
        && s.len() <= 8192
        && prefix
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~+/".contains(&b))
}
fn refresh_value(s: &str) -> bool {
    !s.is_empty() && s.len() <= 8192 && s.bytes().all(|b| (0x21..=0x7e).contains(&b))
}
fn valid_scopes(scopes: &[String]) -> bool {
    scopes.len() <= 32
        && scopes.iter().all(|s| {
            !s.is_empty()
                && s.len() <= 128
                && s.bytes().all(|b| matches!(b,0x21|0x23..=0x5b|0x5d..=0x7e))
        })
}
fn now() -> Result<u64> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|_| invalid())
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    token_type: String,
    expires_in: u64,
    refresh_token: Option<String>,
    scope: Option<String>,
}

fn parse_token(
    body: &[u8],
    binding: &TokenBinding,
    allowed_scopes: &[String],
    previous_refresh: Option<&str>,
    issued_at: u64,
) -> Result<OAuthToken> {
    if body.len() > MAX_RECORD || !valid_scopes(allowed_scopes) {
        return Err(invalid());
    }
    let response: TokenResponse = serde_json::from_slice(body).map_err(|_| invalid())?;
    if !response.token_type.eq_ignore_ascii_case("bearer")
        || !(1..=MAX_TTL).contains(&response.expires_in)
    {
        return Err(invalid());
    }
    let scopes = match response.scope {
        Some(s) => s.split(' ').map(str::to_owned).collect(),
        None => allowed_scopes.to_vec(),
    };
    if !valid_scopes(&scopes) || scopes.iter().any(|s| !allowed_scopes.contains(s)) {
        return Err(invalid());
    }
    let value = StoredToken {
        version: 1,
        binding: binding.clone(),
        access_token: response.access_token,
        refresh_token: response
            .refresh_token
            .or_else(|| previous_refresh.map(str::to_owned)),
        issued_at,
        expires_at: issued_at
            .checked_add(response.expires_in)
            .ok_or_else(invalid)?,
        scopes,
    };
    validate_record(&value, binding)?;
    Ok(OAuthToken(value))
}
fn validate_record(record: &StoredToken, binding: &TokenBinding) -> Result<()> {
    if record.version != 1
        || &record.binding != binding
        || !bearer(&record.access_token)
        || record
            .refresh_token
            .as_deref()
            .is_some_and(|s| !refresh_value(s))
        || !valid_scopes(&record.scopes)
        || record.scopes.iter().any(|s| !binding.scopes.contains(s))
        || !record
            .expires_at
            .checked_sub(record.issued_at)
            .is_some_and(|n| (1..=MAX_TTL).contains(&n))
    {
        return Err(invalid());
    }
    Ok(())
}

impl OAuthToken {
    /// Return a token only while its lifetime is valid (30s safety margin).
    fn access_token(&self) -> Result<Option<SecretString>> {
        self.access_at(now()?)
    }
    fn access_at(&self, at: u64) -> Result<Option<SecretString>> {
        Ok(
            (at >= self.0.issued_at && at.saturating_add(30) < self.0.expires_at)
                .then(|| SecretString::new(self.0.access_token.clone())),
        )
    }
    fn has_refresh_token(&self) -> bool {
        self.0.refresh_token.is_some()
    }
}

/// Persist only through an injected secret store. Production callers must
/// honor WIT_KEYRING_DISABLED and use a dedicated keychain service namespace.
fn save_token(store: &dyn SecretStore, binding: &TokenBinding, token: &OAuthToken) -> Result<()> {
    validate_record(&token.0, binding)?;
    let encoded = serde_json::to_string(&token.0).map_err(|_| invalid())?;
    if encoded.len() > MAX_RECORD {
        return Err(invalid());
    }
    store.set(&binding.account()?, &encoded)
}
fn load_token(store: &dyn SecretStore, binding: &TokenBinding) -> Result<Option<OAuthToken>> {
    let Some(raw) = store.get(&binding.account()?)? else {
        return Ok(None);
    };
    if raw.expose().len() > MAX_RECORD {
        return Err(invalid());
    }
    let value: StoredToken = serde_json::from_str(raw.expose()).map_err(|_| invalid())?;
    validate_record(&value, binding)?;
    Ok(Some(OAuthToken(value)))
}
/// Local sign-out only; does not claim remote revocation.
fn forget_token(store: &dyn SecretStore, binding: &TokenBinding) -> Result<()> {
    store.delete(&binding.account()?)
}

fn code_form(binding: &TokenBinding, grant: &AuthorizationGrant) -> Result<String> {
    let request = grant.request_binding.as_ref().ok_or_else(invalid)?;
    if request.server_id != binding.server
        || grant.issuer_identifier != binding.issuer
        || grant.resource.as_str() != binding.resource
        || request.client_id != binding.client
        || request.scopes != binding.scopes
        || request.token_endpoint.as_str() != binding.token_endpoint
    {
        return Err(invalid());
    }
    Ok(url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "authorization_code")
        .append_pair("client_id", &binding.client)
        .append_pair("code", grant.code.expose())
        .append_pair("code_verifier", grant.verifier.expose())
        .append_pair("redirect_uri", grant.redirect.as_str())
        .append_pair("resource", &binding.resource)
        .finish())
}
async fn post_token(binding: &TokenBinding, body: String, origins: &[Origin]) -> Result<Vec<u8>> {
    let endpoint = Url::parse(&binding.token_endpoint).map_err(|_| invalid())?;
    let client = pinned_client(&endpoint, origins).await?;
    post_form(&client, endpoint, body).await
}

async fn post_form(client: &reqwest::Client, endpoint: Url, body: String) -> Result<Vec<u8>> {
    let response = client
        .post(endpoint)
        .header(reqwest::header::ACCEPT, "application/json")
        .header(
            reqwest::header::CONTENT_TYPE,
            "application/x-www-form-urlencoded",
        )
        .body(body)
        .send()
        .await
        .map_err(|_| invalid())?;
    bounded_body(response, MAX_RECORD).await
}
/// Refresh once. Caller MUST serialize refresh per binding, re-read the stored
/// record under that lock, and persist the result before using it.
async fn refresh_token(
    binding: &TokenBinding,
    old: &OAuthToken,
    origins: &[Origin],
) -> Result<OAuthToken> {
    let form = refresh_form(binding, old)?;
    let refresh = old.0.refresh_token.as_deref().ok_or_else(invalid)?;
    let issued = now()?;
    let body = post_token(binding, form, origins).await?;
    parse_token(&body, binding, &old.0.scopes, Some(refresh), issued)
}

fn refresh_form(binding: &TokenBinding, old: &OAuthToken) -> Result<String> {
    validate_record(&old.0, binding)?;
    let refresh = old.0.refresh_token.as_deref().ok_or_else(invalid)?;
    Ok(url::form_urlencoded::Serializer::new(String::new())
        .append_pair("grant_type", "refresh_token")
        .append_pair("client_id", &binding.client)
        .append_pair("refresh_token", refresh)
        .append_pair("resource", &binding.resource)
        .finish())
}

/// Own one manager per application process. A single mutex deliberately
/// serializes all credential transitions (at most 32 configured servers).
/// Multiple independent app processes must not share a refresh lifecycle.
pub struct TokenManager {
    store: std::sync::Arc<dyn SecretStore>,
    gate: tokio::sync::Mutex<()>,
}

impl TokenManager {
    pub fn new(store: std::sync::Arc<dyn SecretStore>) -> Self {
        Self {
            store,
            gate: tokio::sync::Mutex::new(()),
        }
    }

    /// Dedicated keychain namespace. Never fall back to files or environment.
    pub fn keyring() -> Result<Self> {
        if std::env::var("WIT_KEYRING_DISABLED").is_ok_and(|v| {
            matches!(
                v.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        }) {
            return Err(WitError::Secret("OAuth keychain access disabled".into()));
        }
        Ok(Self::new(std::sync::Arc::new(crate::KeyringStore::new(
            format!("{}.mcp-oauth", crate::KEYRING_SERVICE),
        ))))
    }

    pub(crate) async fn authorize_checked(
        &self,
        binding: &TokenBinding,
        grant: AuthorizationGrant,
        origins: &[Origin],
        check: impl Fn() -> Result<()>,
    ) -> Result<()> {
        self.authorize_with(binding, grant, origins, check, |form| {
            post_token(binding, form, origins)
        })
        .await
    }

    // Keep the approval, configuration checks and persistence shared with
    // the composed protocol test. The network closure is private.
    async fn authorize_with<F, Fut>(
        &self,
        binding: &TokenBinding,
        grant: AuthorizationGrant,
        origins: &[Origin],
        check: impl Fn() -> Result<()>,
        send: F,
    ) -> Result<()>
    where
        F: FnOnce(String) -> Fut,
        Fut: std::future::Future<Output = Result<Vec<u8>>>,
    {
        let _guard = self.gate.lock().await;
        binding.approve(origins)?;
        check()?;
        let form = code_form(binding, &grant)?;
        let scopes = &grant.request_binding.as_ref().ok_or_else(invalid)?.scopes;
        let issued = now()?;
        let body = send(form).await?;
        let token = parse_token(&body, binding, scopes, None, issued)?;
        if token.access_token()?.is_none() {
            return Err(invalid());
        }
        check()?;
        save_token(self.store.as_ref(), binding, &token)
    }

    /// Obtain a usable token before a new operation. Never replay MCP calls.
    pub async fn access(
        &self,
        binding: &TokenBinding,
        origins: &[Origin],
    ) -> Result<Option<SecretString>> {
        binding.approve(origins)?;
        self.access_with(binding, |old| async move {
            refresh_token(binding, &old, origins).await
        })
        .await
    }

    async fn access_with<F, Fut>(
        &self,
        binding: &TokenBinding,
        refresh: F,
    ) -> Result<Option<SecretString>>
    where
        F: FnOnce(OAuthToken) -> Fut,
        Fut: std::future::Future<Output = Result<OAuthToken>>,
    {
        let _guard = self.gate.lock().await;
        let Some(old) = load_token(self.store.as_ref(), binding)? else {
            return Ok(None);
        };
        if let Some(access) = old.access_token()? {
            return Ok(Some(access));
        }
        if !old.has_refresh_token() {
            return Ok(None);
        }
        // A refresh request may consume the old refresh token even if the
        // response is lost. Remove it durably before sending; failure or
        // cancellation requires reauthorization, not an ambiguous replay.
        forget_token(self.store.as_ref(), binding)?;
        let fresh = refresh(old).await?;
        let access = fresh.access_token()?.ok_or_else(invalid)?;
        save_token(self.store.as_ref(), binding, &fresh)?;
        Ok(Some(access))
    }

    pub(crate) async fn has_usable_or_refreshable_token(
        &self,
        binding: &TokenBinding,
    ) -> Result<bool> {
        let _guard = self.gate.lock().await;
        let Some(token) = load_token(self.store.as_ref(), binding)? else {
            return Ok(false);
        };
        Ok(token.access_token()?.is_some() || token.has_refresh_token())
    }

    pub async fn logout(&self, binding: &TokenBinding) -> Result<()> {
        let _guard = self.gate.lock().await;
        forget_token(self.store.as_ref(), binding)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        MemoryStore,
        mcp_oauth::PendingAuthorization,
        mcp_oauth_authorization::{authorization_url, consume_callback},
        mcp_oauth_metadata::AuthorizationMetadata,
    };
    fn binding(server: &str) -> TokenBinding {
        TokenBinding::new(
            server,
            "https://auth.example/",
            &Url::parse("https://mcp.example/mcp").unwrap(),
            "client",
            &Url::parse("https://auth.example/token").unwrap(),
            &["read".into()],
        )
        .unwrap()
    }
    const RESPONSE:&[u8]=br#"{"access_token":"fake-access","refresh_token":"fake-refresh","token_type":"Bearer","expires_in":3600,"scope":"read"}"#;
    #[test]
    fn storage_binding_expiry_and_local_logout() {
        let b = binding("server-a");
        let other = binding("server-b");
        let token = parse_token(RESPONSE, &b, &["read".into()], None, 100).unwrap();
        assert!(token.access_at(99).unwrap().is_none());
        assert!(token.access_at(3669).unwrap().is_some());
        assert!(token.access_at(3670).unwrap().is_none());
        assert!(!format!("{token:?}").contains("fake"));
        let store = MemoryStore::default();
        save_token(&store, &b, &token).unwrap();
        assert!(save_token(&store, &other, &token).is_err());
        assert!(load_token(&store, &other).unwrap().is_none());
        assert!(load_token(&store, &b).unwrap().unwrap().has_refresh_token());
        forget_token(&store, &b).unwrap();
        assert!(load_token(&store, &b).unwrap().is_none());
    }
    #[test]
    fn malformed_tokens_and_scope_escalation_rejected() {
        let b = binding("server-a");
        for value in [
            serde_json::json!({"access_token":"fake secret","token_type":"Bearer","expires_in":3600}),
            serde_json::json!({"access_token":"fake","token_type":"DPoP","expires_in":3600}),
            serde_json::json!({"access_token":"fake","token_type":"Bearer","expires_in":0}),
            serde_json::json!({"access_token":"fake","token_type":"Bearer","expires_in":3600,"scope":"write"}),
            serde_json::json!({"access_token":"fake","token_type":"Bearer"}),
        ] {
            let error = parse_token(
                &serde_json::to_vec(&value).unwrap(),
                &b,
                &["read".into()],
                None,
                100,
            )
            .unwrap_err();
            assert!(!error.to_string().contains("fake"));
        }
    }
    #[test]
    fn refresh_rotation_and_omission() {
        let b = binding("server-a");
        let response = br#"{"access_token":"new-access","token_type":"Bearer","expires_in":3600}"#;
        let t = parse_token(response, &b, &["read".into()], Some("old-refresh"), 100).unwrap();
        assert_eq!(t.0.refresh_token.as_deref(), Some("old-refresh"));
        let t = parse_token(RESPONSE, &b, &["read".into()], Some("old-refresh"), 100).unwrap();
        assert_eq!(t.0.refresh_token.as_deref(), Some("fake-refresh"));
    }
    #[test]
    fn grant_bound_to_server_client_and_token_endpoint() {
        let b = binding("server-a");
        let issuer = Url::parse(&b.issuer).unwrap();
        let mut flow = PendingAuthorization::new(
            issuer.clone(),
            Url::parse(&b.resource).unwrap(),
            Url::parse("http://127.0.0.1:49152/oauth/callback").unwrap(),
        )
        .unwrap();
        let meta = AuthorizationMetadata {
            issuer_identifier: issuer.as_str().to_owned(),
            issuer,
            authorization_endpoint: Url::parse("https://auth.example/authorize").unwrap(),
            token_endpoint: Url::parse(&b.token_endpoint).unwrap(),
        };
        authorization_url(&meta, &mut flow, "server-a", "client", &["read".into()]).unwrap();
        let query = format!(
            "state={}&iss=https%3A%2F%2Fauth.example%2F&code=fake-code",
            flow.state()
        );
        let grant = consume_callback(flow, &query).unwrap();
        let form = code_form(&b, &grant).unwrap();
        assert!(form.contains("resource=https%3A%2F%2Fmcp.example%2Fmcp"));
        assert!(form.contains("code=fake-code"));
        assert!(code_form(&binding("server-b"), &grant).is_err());
        let mut other = b.clone();
        other.client = "other".into();
        assert!(code_form(&other, &grant).is_err());
        other = b.clone();
        other.token_endpoint = "https://auth.example/other".into();
        assert!(code_form(&other, &grant).is_err());
    }
    #[tokio::test]
    async fn concurrent_access_refreshes_once_and_persists_rotation() {
        let b = binding("server-a");
        let store = std::sync::Arc::new(MemoryStore::default());
        let old = parse_token(RESPONSE, &b, &["read".into()], None, 100).unwrap();
        save_token(store.as_ref(), &b, &old).unwrap();
        let manager = TokenManager::new(store.clone());
        let count = std::sync::atomic::AtomicUsize::new(0);
        let refresh = |_| async {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            parse_token(RESPONSE, &b, &["read".into()], None, now().unwrap())
        };
        let (a, c) = tokio::join!(
            manager.access_with(&b, refresh),
            manager.access_with(&b, refresh)
        );
        assert!(a.unwrap().is_some());
        assert!(c.unwrap().is_some());
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), 1);
        manager.logout(&b).await.unwrap();
        assert!(load_token(store.as_ref(), &b).unwrap().is_none());
    }
    #[tokio::test]
    async fn failed_refresh_cannot_replay_old_token() {
        let b = binding("server-a");
        let store = std::sync::Arc::new(MemoryStore::default());
        let old = parse_token(RESPONSE, &b, &["read".into()], None, 100).unwrap();
        save_token(store.as_ref(), &b, &old).unwrap();
        let manager = TokenManager::new(store.clone());
        assert!(
            manager
                .access_with(&b, |_| async { Err(invalid()) })
                .await
                .is_err()
        );
        assert!(load_token(store.as_ref(), &b).unwrap().is_none());
        assert!(
            manager
                .access_with(&b, |_| async { panic!("must not retry") })
                .await
                .unwrap()
                .is_none()
        );
    }
    #[tokio::test]
    async fn access_requires_approved_origins_even_for_cached_token() {
        let b = binding("server-a");
        let store = std::sync::Arc::new(MemoryStore::default());
        let fresh = parse_token(RESPONSE, &b, &["read".into()], None, now().unwrap()).unwrap();
        save_token(store.as_ref(), &b, &fresh).unwrap();
        let manager = TokenManager::new(store);
        let auth = Url::parse(&b.issuer).unwrap().origin();
        let resource = Url::parse(&b.resource).unwrap().origin();
        assert!(manager.access(&b, &[]).await.is_err());
        assert!(
            manager
                .access(&b, std::slice::from_ref(&auth))
                .await
                .is_err()
        );
        assert!(
            manager
                .access(&b, &[auth, resource])
                .await
                .unwrap()
                .is_some()
        );
    }
    #[tokio::test]
    async fn token_http_posts_form_and_refuses_redirect() {
        use wiremock::{
            Mock, MockServer, ResponseTemplate,
            matchers::{header, method, path},
        };
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .and(header("Content-Type", "application/x-www-form-urlencoded"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(RESPONSE, "application/json"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/redirect"))
            .respond_with(
                ResponseTemplate::new(307)
                    .insert_header("Location", format!("{}/other", server.uri()).as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let endpoint = Url::parse(&format!("{}/token", server.uri())).unwrap();
        let form = "grant_type=authorization_code&code=fixture-code&resource=https%3A%2F%2Fmcp.example%2Fmcp";
        let body = post_form(&client, endpoint, form.into()).await.unwrap();
        let token = parse_token(&body, &binding("server-a"), &["read".into()], None, 100).unwrap();
        assert!(token.has_refresh_token());
        let endpoint = Url::parse(&format!("{}/redirect", server.uri())).unwrap();
        let err = post_form(&client, endpoint, form.into()).await.unwrap_err();
        assert!(!err.to_string().contains("fixture-code"));
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(requests.iter().all(|r| r.body == form.as_bytes()));
    }
    #[cfg(windows)]
    #[test]
    #[ignore = "writes and removes a unique synthetic Windows keychain entry; explicit opt-in"]
    fn oauth_windows_keychain_roundtrip() {
        let unique = crate::mcp_oauth::PendingAuthorization::new(
            Url::parse("https://auth.example/").unwrap(),
            Url::parse("https://mcp.example/mcp").unwrap(),
            Url::parse("http://127.0.0.1:49152/callback").unwrap(),
        )
        .unwrap();
        let store = crate::KeyringStore::new(format!(
            "{}.oauth-test.{}",
            crate::KEYRING_SERVICE,
            unique.state()
        ));
        let b = binding("fixture-server");
        let token = parse_token(RESPONSE, &b, &["read".into()], None, 100).unwrap();
        let saved = save_token(&store, &b, &token);
        let loaded = load_token(&store, &b);
        let cleanup = forget_token(&store, &b);
        saved.unwrap();
        cleanup.unwrap();
        assert!(loaded.unwrap().unwrap().has_refresh_token());
        assert!(load_token(&store, &b).unwrap().is_none());
    }

    #[tokio::test]
    async fn composed_oauth_callback_exchange_refresh_and_logout() {
        use crate::mcp_oauth_loopback::LoopbackCallback;
        use std::collections::BTreeMap;
        use wiremock::{
            Mock, MockServer, ResponseTemplate,
            matchers::{method, path},
        };
        let binding = binding("server-a");
        let issuer = Url::parse(&binding.issuer).unwrap();
        let resource = Url::parse(&binding.resource).unwrap();
        let origins = [issuer.origin(), resource.origin()];
        let meta = AuthorizationMetadata {
            issuer_identifier: binding.issuer.clone(),
            issuer: issuer.clone(),
            authorization_endpoint: Url::parse("https://auth.example/authorize").unwrap(),
            token_endpoint: Url::parse(&binding.token_endpoint).unwrap(),
        };
        let callback = LoopbackCallback::bind().await.unwrap();
        let mut redirect = callback.redirect().clone();
        let mut flow = PendingAuthorization::new(issuer, resource, redirect.clone()).unwrap();
        let auth = authorization_url(
            &meta,
            &mut flow,
            &binding.server,
            &binding.client,
            &binding.scopes,
        )
        .unwrap();
        let params: BTreeMap<_, _> = auth.query_pairs().into_owned().collect();
        assert_eq!(params["redirect_uri"], redirect.as_str());
        assert_eq!(params["resource"], binding.resource);
        assert_eq!(params["code_challenge_method"], "S256");
        redirect
            .query_pairs_mut()
            .append_pair("state", &params["state"])
            .append_pair("iss", &binding.issuer)
            .append_pair("code", "fixture-code");
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .retry(reqwest::retry::never())
            .build()
            .unwrap();
        let (browser, grant) = tokio::join!(client.get(redirect).send(), callback.receive(flow));
        let browser = browser.unwrap();
        assert_eq!(browser.status().as_u16(), 200);
        assert_eq!(browser.headers()["Cache-Control"], "no-store");
        assert!(!browser.text().await.unwrap().contains("fixture-code"));
        let grant = grant.unwrap();

        // Only this test substitutes the final network hop. Production still
        // calls pinned_client with approved public HTTPS endpoints.
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/token"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(RESPONSE, "application/json"))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("POST")).and(path("/refresh"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                r#"{"access_token":"rotated-access","refresh_token":"rotated-refresh","token_type":"Bearer","expires_in":3600,"scope":"read"}"#,
                "application/json"))
            .expect(1).mount(&server).await;
        let endpoint = Url::parse(&format!("{}/token", server.uri())).unwrap();
        let store = std::sync::Arc::new(MemoryStore::default());
        let manager = TokenManager::new(store.clone());
        let checks = std::sync::atomic::AtomicUsize::new(0);
        let check = || {
            checks.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(())
        };
        manager
            .authorize_with(&binding, grant, &origins, check, |form| async {
                post_form(&client, endpoint, form).await
            })
            .await
            .unwrap();
        assert_eq!(checks.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert_eq!(
            manager
                .access(&binding, &origins)
                .await
                .unwrap()
                .unwrap()
                .expose(),
            "fake-access"
        );

        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        let submitted: BTreeMap<_, _> = url::form_urlencoded::parse(&requests[0].body)
            .into_owned()
            .collect();
        assert_eq!(submitted["grant_type"], "authorization_code");
        assert_eq!(submitted["code"], "fixture-code");
        assert_eq!(submitted["client_id"], params["client_id"]);
        assert_eq!(submitted["redirect_uri"], params["redirect_uri"]);
        assert_eq!(submitted["resource"], params["resource"]);
        assert_eq!(
            crate::mcp_oauth::pkce_s256(&submitted["code_verifier"]).unwrap(),
            params["code_challenge"]
        );

        // Force expiration without sleeping or changing the system clock.
        let expired = parse_token(RESPONSE, &binding, &binding.scopes, None, 100).unwrap();
        save_token(store.as_ref(), &binding, &expired).unwrap();
        let refresh_endpoint = Url::parse(&format!("{}/refresh", server.uri())).unwrap();
        let bound = &binding;
        let http = &client;
        let token = manager
            .access_with(&binding, |old| async move {
                let refresh = old.0.refresh_token.as_deref().ok_or_else(invalid)?;
                let form = refresh_form(bound, &old)?;
                let body = post_form(http, refresh_endpoint, form).await?;
                parse_token(&body, bound, &old.0.scopes, Some(refresh), now()?)
            })
            .await
            .unwrap()
            .unwrap();
        assert_eq!(token.expose(), "rotated-access");
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        let submitted: BTreeMap<_, _> = url::form_urlencoded::parse(&requests[1].body)
            .into_owned()
            .collect();
        assert_eq!(submitted["grant_type"], "refresh_token");
        assert_eq!(submitted["refresh_token"], "fake-refresh");
        assert_eq!(submitted["resource"], binding.resource);
        assert_eq!(
            load_token(store.as_ref(), &binding)
                .unwrap()
                .unwrap()
                .0
                .refresh_token
                .as_deref(),
            Some("rotated-refresh")
        );
        assert_eq!(
            manager
                .access(&binding, &origins)
                .await
                .unwrap()
                .unwrap()
                .expose(),
            "rotated-access"
        );
        manager.logout(&binding).await.unwrap();
        assert!(manager.access(&binding, &origins).await.unwrap().is_none());
        assert_eq!(server.received_requests().await.unwrap().len(), 2);
    }
}
