//! OAuth authorization request and callback parsing. No browser launch.
use crate::mcp_oauth::PendingAuthorization;
use crate::mcp_oauth_metadata::AuthorizationMetadata;
use crate::{Result, SecretString, WitError};
use std::collections::BTreeMap;
use url::Url;

fn invalid() -> WitError {
    WitError::Provider("invalid OAuth authorization request or callback".into())
}

fn bounded(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && !value.chars().any(char::is_control)
}

/// Builds an authorization URL from validated metadata and the bound flow.
/// Caller must explicitly approve browser launch and the selected scopes.
pub fn authorization_url(
    metadata: &AuthorizationMetadata,
    flow: &mut PendingAuthorization,
    server_id: &str,
    client_id: &str,
    scopes: &[String],
) -> Result<Url> {
    let mut url = metadata.authorization_endpoint.clone();
    if !crate::mcp_host::valid_id(server_id)
        || flow.request_binding.is_some()
        || metadata.issuer != *flow.issuer()
        || metadata.issuer_identifier != flow.issuer_identifier()
        || url.scheme() != "https"
        || url.origin() != metadata.issuer.origin()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
        || !bounded(client_id, 1024)
        || scopes.len() > 32
        || scopes.iter().any(|s| {
            !bounded(s, 128)
                || !s
                    .bytes()
                    .all(|b| matches!(b, 0x21 | 0x23..=0x5b | 0x5d..=0x7e))
        })
    {
        return Err(invalid());
    }
    let challenge = flow.challenge()?;
    {
        let mut query = url.query_pairs_mut();
        query
            .append_pair("response_type", "code")
            .append_pair("client_id", client_id)
            .append_pair("redirect_uri", flow.redirect().as_str())
            .append_pair("resource", flow.resource().as_str())
            .append_pair("state", flow.state())
            .append_pair("code_challenge", &challenge)
            .append_pair("code_challenge_method", "S256");
        if !scopes.is_empty() {
            query.append_pair("scope", &scopes.join(" "));
        }
    }
    crate::mcp_oauth_discovery::approved_destination(
        &metadata.token_endpoint,
        &[metadata.issuer.origin()],
    )?;
    flow.request_binding = Some(crate::mcp_oauth::RequestBinding {
        server_id: server_id.to_owned(),
        client_id: client_id.to_owned(),
        scopes: scopes.to_vec(),
        token_endpoint: metadata.token_endpoint.clone(),
    });
    Ok(url)
}

/// Contains credentials for one token exchange. Never serialize or log.
pub struct AuthorizationGrant {
    pub(crate) request_binding: Option<crate::mcp_oauth::RequestBinding>,
    pub(crate) issuer_identifier: String,
    pub(crate) resource: Url,
    pub(crate) redirect: Url,
    pub(crate) code: SecretString,
    pub(crate) verifier: SecretString,
}

/// Strictly parse one callback query and consume the pending flow.
/// Reject duplicates, malformed escapes, OAuth errors and issuer mismatch.
pub fn consume_callback(flow: PendingAuthorization, query: &str) -> Result<AuthorizationGrant> {
    if query.len() > 8192
        || query.is_empty()
        || !query.is_ascii()
        || query.bytes().any(|b| b.is_ascii_control())
    {
        return Err(invalid());
    }
    let bytes = query.as_bytes();
    for (i, b) in bytes.iter().enumerate() {
        if *b == b'%'
            && (i + 2 >= bytes.len()
                || !bytes[i + 1].is_ascii_hexdigit()
                || !bytes[i + 2].is_ascii_hexdigit())
        {
            return Err(invalid());
        }
    }
    let mut values = BTreeMap::new();
    for (key, value) in url::form_urlencoded::parse(bytes) {
        if key.contains('\u{fffd}')
            || value.contains('\u{fffd}')
            || !bounded(&key, 128)
            || !bounded(&value, 4096)
            || values
                .insert(key.into_owned(), value.into_owned())
                .is_some()
        {
            return Err(invalid());
        }
    }
    let state = values.get("state").ok_or_else(invalid)?;
    let issuer = values.get("iss").ok_or_else(invalid)?;
    let resource = flow.resource().clone();
    let redirect = flow.redirect().clone();
    let mut flow = flow;
    let request_binding = flow.request_binding.take();
    let bound_issuer = flow.issuer_identifier().to_owned();
    let verifier = flow.complete(state, issuer, &resource, &redirect)?;
    if values.contains_key("error") {
        return Err(invalid());
    }
    let code = values.remove("code").ok_or_else(invalid)?;
    Ok(AuthorizationGrant {
        request_binding,
        issuer_identifier: bound_issuer,
        resource,
        redirect,
        code: SecretString::new(code),
        verifier,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn setup() -> (PendingAuthorization, AuthorizationMetadata) {
        let issuer = Url::parse("https://auth.example/").unwrap();
        let flow = PendingAuthorization::new(
            issuer.clone(),
            Url::parse("https://mcp.example/mcp").unwrap(),
            Url::parse("http://127.0.0.1:49152/callback").unwrap(),
        )
        .unwrap();
        let meta = AuthorizationMetadata {
            issuer_identifier: issuer.as_str().to_owned(),
            issuer,
            authorization_endpoint: Url::parse("https://auth.example/authorize").unwrap(),
            token_endpoint: Url::parse("https://auth.example/token").unwrap(),
        };
        (flow, meta)
    }
    #[test]
    fn url_binds_resource_and_pkce() {
        let (mut flow, meta) = setup();
        let url = authorization_url(
            &meta,
            &mut flow,
            "server-a",
            "client&safe",
            &["read".into()],
        )
        .unwrap();
        let q: BTreeMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(q["client_id"], "client&safe");
        assert_eq!(q["state"], flow.state());
        assert_eq!(q["code_challenge"], flow.challenge().unwrap());
        assert_eq!(q["code_challenge_method"], "S256");
        assert_eq!(q["resource"], flow.resource().as_str());
        assert_eq!(q["redirect_uri"], flow.redirect().as_str());
        assert_eq!(q["scope"], "read");
        assert!(!q.contains_key("code_verifier"));
    }
    #[test]
    fn rejects_invalid_authorization_inputs() {
        let (mut flow, mut meta) = setup();
        assert!(
            authorization_url(
                &meta,
                &mut flow,
                "server-a",
                "client",
                &["read write".into()]
            )
            .is_err()
        );
        meta.authorization_endpoint = Url::parse("https://evil.example/authorize").unwrap();
        assert!(authorization_url(&meta, &mut flow, "server-a", "client", &[]).is_err());
    }
    #[test]
    fn valid_callback_consumes_flow() {
        let (flow, _) = setup();
        let q = format!(
            "state={}&iss=https%3A%2F%2Fauth.example%2F&code=opaque-code",
            flow.state()
        );
        let challenge = flow.challenge().unwrap();
        let grant = consume_callback(flow, &q).unwrap();
        assert_eq!(grant.code.expose(), "opaque-code");
        assert_eq!(
            crate::mcp_oauth::pkce_s256(grant.verifier.expose()).unwrap(),
            challenge
        );
    }
    #[test]
    fn callback_fails_closed() {
        for tail in [
            "&code=abc&code=def",
            "&code=%ZZ",
            "&code=%FF",
            "&code=%00",
            "&error=access_denied",
            "&code=abc&iss=https%3A%2F%2Fevil.example",
        ] {
            let (flow, _) = setup();
            let q = format!(
                "state={}&iss=https%3A%2F%2Fauth.example%2F{tail}",
                flow.state()
            );
            assert!(consume_callback(flow, &q).is_err());
        }
        let (flow, _) = setup();
        assert!(
            consume_callback(
                flow,
                "state=wrong&iss=https%3A%2F%2Fauth.example%2F&code=abc"
            )
            .is_err()
        );
    }
}
