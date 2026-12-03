//! Pure validation for OAuth discovery documents. Does not fetch URLs.
use crate::{Result, WitError};
use serde::Deserialize;
use url::{Host, Url};

const MAX_METADATA_BYTES: usize = 64 * 1024;

fn invalid() -> WitError {
    WitError::Provider("invalid or unsupported OAuth metadata".into())
}

/// Conservative first increment: HTTPS DNS endpoints only, without credentials,
/// queries or fragments. Network callers must additionally pin validated DNS
/// addresses and reject private destinations and redirects.
fn endpoint(raw: &str) -> Result<Url> {
    if raw.len() > 2048 || raw.chars().any(char::is_control) {
        return Err(invalid());
    }
    let url = Url::parse(raw).map_err(|_| invalid())?;
    if url.scheme() != "https"
        || !matches!(url.host(), Some(Host::Domain(d)) if d.contains('.') && !d.ends_with(".localhost") && !d.ends_with(".local"))
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(url)
}

#[derive(Deserialize)]
struct ResourceDocument {
    resource: String,
    authorization_servers: Vec<String>,
}

/// Preserve the RFC 9207 issuer identifier verbatim. The URL parser adds
/// a slash to bare HTTPS origins; both identifiers are valid but distinct.
pub(crate) fn issuer_url(raw: &str) -> Result<Url> {
    let url = endpoint(raw)?;
    if url.as_str() != raw && !(url.path() == "/" && url.as_str().strip_suffix('/') == Some(raw)) {
        return Err(invalid());
    }
    Ok(url)
}

/// Validate exact resource identity and enumerate candidate issuers.
/// Returned origins are not implicitly authorized for network access.
pub fn resource_issuers(body: &[u8], expected_resource: &str) -> Result<Vec<String>> {
    if body.len() > MAX_METADATA_BYTES {
        return Err(invalid());
    }
    let doc: ResourceDocument = serde_json::from_slice(body).map_err(|_| invalid())?;
    endpoint(expected_resource)?;
    if doc.resource != expected_resource
        || doc.authorization_servers.is_empty()
        || doc.authorization_servers.len() > 16
    {
        return Err(invalid());
    }
    for issuer in &doc.authorization_servers {
        issuer_url(issuer)?;
    }
    let mut seen = std::collections::BTreeSet::new();
    if doc
        .authorization_servers
        .iter()
        .any(|issuer| !seen.insert(issuer))
    {
        return Err(invalid());
    }
    Ok(doc.authorization_servers)
}

#[derive(Deserialize)]
struct ServerDocument {
    issuer: String,
    authorization_endpoint: String,
    token_endpoint: String,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
    #[serde(default)]
    response_types_supported: Vec<String>,
    #[serde(default)]
    authorization_response_iss_parameter_supported: bool,
    #[serde(default)]
    token_endpoint_auth_methods_supported: Vec<String>,
}

/// Validated metadata for a pre-registered public client with S256 and RFC 9207.
/// Deliberately restrict endpoints to issuer origin until cross-origin approval exists.
pub struct AuthorizationMetadata {
    pub issuer_identifier: String,
    pub issuer: Url,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
}

pub fn authorization_metadata(body: &[u8], expected_issuer: &str) -> Result<AuthorizationMetadata> {
    if body.len() > MAX_METADATA_BYTES {
        return Err(invalid());
    }
    let doc: ServerDocument = serde_json::from_slice(body).map_err(|_| invalid())?;
    if doc.issuer != expected_issuer
        || !doc
            .code_challenge_methods_supported
            .iter()
            .any(|s| s == "S256")
        || !doc.response_types_supported.iter().any(|s| s == "code")
        || !doc.authorization_response_iss_parameter_supported
        || !doc
            .token_endpoint_auth_methods_supported
            .iter()
            .any(|s| s == "none")
    {
        return Err(invalid());
    }
    let issuer = issuer_url(&doc.issuer)?;
    let authorization_endpoint = endpoint(&doc.authorization_endpoint)?;
    let token_endpoint = endpoint(&doc.token_endpoint)?;
    if authorization_endpoint.origin() != issuer.origin()
        || token_endpoint.origin() != issuer.origin()
    {
        return Err(invalid());
    }
    Ok(AuthorizationMetadata {
        issuer_identifier: doc.issuer,
        issuer,
        authorization_endpoint,
        token_endpoint,
    })
}

/// RFC 8414 path insertion (not path suffix).
pub fn server_metadata_url(issuer: &str) -> Result<Url> {
    let mut url = issuer_url(issuer)?;
    let path = if url.path() == "/" {
        String::new()
    } else {
        url.path().to_owned()
    };
    url.set_path(&format!("/.well-known/oauth-authorization-server{path}"));
    Ok(url)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn metadata() -> serde_json::Value {
        json!({"issuer":"https://auth.example/tenant","authorization_endpoint":"https://auth.example/authorize","token_endpoint":"https://auth.example/token","code_challenge_methods_supported":["S256"],"response_types_supported":["code"],"authorization_response_iss_parameter_supported":true,"token_endpoint_auth_methods_supported":["none"]})
    }
    #[test]
    fn validates_public_client_metadata() {
        let m = authorization_metadata(
            &serde_json::to_vec(&metadata()).unwrap(),
            "https://auth.example/tenant",
        )
        .unwrap();
        assert_eq!(m.token_endpoint.as_str(), "https://auth.example/token");
        assert_eq!(
            server_metadata_url("https://auth.example/tenant")
                .unwrap()
                .as_str(),
            "https://auth.example/.well-known/oauth-authorization-server/tenant"
        );
    }
    #[test]
    fn rejects_unsafe_or_unsupported_metadata() {
        for (key, value) in [
            ("issuer", json!("https://evil.example/")),
            ("token_endpoint", json!("https://evil.example/token")),
            ("token_endpoint", json!("https://auth.example:444/token")),
            (
                "authorization_endpoint",
                json!("http://auth.example/authorize"),
            ),
            ("code_challenge_methods_supported", json!(["plain"])),
            (
                "authorization_response_iss_parameter_supported",
                json!(false),
            ),
            (
                "token_endpoint_auth_methods_supported",
                json!(["client_secret_basic"]),
            ),
        ] {
            let mut m = metadata();
            m[key] = value;
            assert!(
                authorization_metadata(
                    &serde_json::to_vec(&m).unwrap(),
                    "https://auth.example/tenant"
                )
                .is_err(),
                "{key}"
            );
        }
        assert!(
            authorization_metadata(
                &vec![b' '; MAX_METADATA_BYTES + 1],
                "https://auth.example/tenant"
            )
            .is_err()
        );
    }
    #[test]
    fn resource_identity_is_exact() {
        let doc = json!({"resource":"https://mcp.example/mcp","authorization_servers":["https://auth.example/tenant"]});
        let body = serde_json::to_vec(&doc).unwrap();
        assert_eq!(
            resource_issuers(&body, "https://mcp.example/mcp")
                .unwrap()
                .len(),
            1
        );
        assert!(resource_issuers(&body, "https://mcp.example/other").is_err());
        let bad = json!({"resource":"https://mcp.example/mcp","authorization_servers":["https://127.0.0.1/"]});
        assert!(
            resource_issuers(
                &serde_json::to_vec(&bad).unwrap(),
                "https://mcp.example/mcp"
            )
            .is_err()
        );
    }
}
