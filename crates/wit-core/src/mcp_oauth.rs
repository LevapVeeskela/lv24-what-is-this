//! OAuth primitives for explicit MCP authorization. No network or persistence.
use crate::{Result, SecretString, WitError};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use rand_core::{OsRng, TryRngCore};
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

fn oauth_error(message: &'static str) -> WitError {
    WitError::Provider(message.into())
}

fn random_secret() -> Result<SecretString> {
    let mut bytes = [0u8; 32];
    OsRng
        .try_fill_bytes(&mut bytes)
        .map_err(|_| oauth_error("OAuth entropy unavailable"))?;
    Ok(SecretString::new(URL_SAFE_NO_PAD.encode(bytes)))
}

/// Derive the RFC 7636 S256 challenge from an existing verifier.
pub fn pkce_s256(verifier: &str) -> Result<String> {
    if !(43..=128).contains(&verifier.len())
        || !verifier
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~".contains(&b))
    {
        return Err(oauth_error("invalid OAuth PKCE verifier"));
    }
    Ok(URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())))
}

/// Ephemeral, single-use correlation data; never serialize or log.
pub(crate) struct RequestBinding {
    pub server_id: String,
    pub client_id: String,
    pub scopes: Vec<String>,
    pub token_endpoint: url::Url,
}

pub struct PendingAuthorization {
    pub(crate) request_binding: Option<RequestBinding>,
    state: SecretString,
    verifier: SecretString,
    expires: Instant,
    issuer: url::Url,
    issuer_identifier: String,
    resource: url::Url,
    redirect: url::Url,
}

impl PendingAuthorization {
    /// Create fresh independent state and verifier for a validated flow.
    /// Endpoint trust and discovery must be enforced by the caller.
    pub fn new(issuer: url::Url, resource: url::Url, redirect: url::Url) -> Result<Self> {
        Self::with_issuer_identifier(issuer.as_str(), resource, redirect)
    }

    pub(crate) fn with_issuer_identifier(
        issuer_identifier: &str,
        resource: url::Url,
        redirect: url::Url,
    ) -> Result<Self> {
        let issuer = crate::mcp_oauth_metadata::issuer_url(issuer_identifier)?;
        if issuer.scheme() != "https"
            || resource.scheme() != "https"
            || [&issuer, &resource].iter().any(|u| {
                u.host().is_none()
                    || !u.username().is_empty()
                    || u.password().is_some()
                    || u.fragment().is_some()
                    || u.query().is_some()
            })
            || redirect.scheme() != "http"
            || redirect.host_str() != Some("127.0.0.1")
            || redirect.port().is_none()
            || !redirect.username().is_empty()
            || redirect.password().is_some()
            || redirect.query().is_some()
            || redirect.fragment().is_some()
        {
            return Err(oauth_error("invalid OAuth flow binding"));
        }
        Ok(Self {
            request_binding: None,
            state: random_secret()?,
            verifier: random_secret()?,
            expires: Instant::now() + Duration::from_secs(300),
            issuer,
            issuer_identifier: issuer_identifier.to_owned(),
            resource,
            redirect,
        })
    }

    pub fn issuer(&self) -> &url::Url {
        &self.issuer
    }
    pub fn issuer_identifier(&self) -> &str {
        &self.issuer_identifier
    }
    pub fn resource(&self) -> &url::Url {
        &self.resource
    }
    pub fn redirect(&self) -> &url::Url {
        &self.redirect
    }
    pub fn state(&self) -> &str {
        self.state.expose()
    }
    pub fn challenge(&self) -> Result<String> {
        pkce_s256(self.verifier.expose())
    }

    /// Consume correlation data even on failure; never retry a callback.
    /// The caller must parse callback parameters strictly (including duplicates).
    pub fn complete(
        self,
        state: &str,
        issuer: &str,
        resource: &url::Url,
        redirect: &url::Url,
    ) -> Result<SecretString> {
        if Instant::now() >= self.expires
            || state != self.state.expose()
            || issuer != self.issuer_identifier
            || resource != &self.resource
            || redirect != &self.redirect
        {
            return Err(oauth_error("OAuth callback binding mismatch or expired"));
        }
        Ok(self.verifier)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn urls() -> (url::Url, url::Url, url::Url) {
        (
            url::Url::parse("https://auth.example/").unwrap(),
            url::Url::parse("https://mcp.example/mcp").unwrap(),
            url::Url::parse("http://127.0.0.1:49152/callback").unwrap(),
        )
    }
    #[test]
    fn rfc7636_vector() {
        assert_eq!(
            pkce_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk").unwrap(),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
        assert!(pkce_s256("short").is_err());
        assert!(pkce_s256(&"!".repeat(43)).is_err());
    }
    #[test]
    fn independent_flows_and_valid_binding() {
        let (i, r, d) = urls();
        let a = PendingAuthorization::new(i.clone(), r.clone(), d.clone()).unwrap();
        let b = PendingAuthorization::new(i.clone(), r.clone(), d.clone()).unwrap();
        assert_ne!(a.state(), b.state());
        assert_ne!(a.challenge().unwrap(), b.challenge().unwrap());
        let state = a.state().to_owned();
        let challenge = a.challenge().unwrap();
        let verifier = a.complete(&state, i.as_str(), &r, &d).unwrap();
        assert_eq!(pkce_s256(verifier.expose()).unwrap(), challenge);
        assert!(!format!("{verifier:?}").contains(verifier.expose()));
    }
    #[test]
    fn rejects_mismatched_state_issuer_resource_redirect_and_expiry() {
        let (i, r, d) = urls();
        for n in 0..5 {
            let mut a = PendingAuthorization::new(i.clone(), r.clone(), d.clone()).unwrap();
            let state = if n == 0 {
                "wrong".into()
            } else {
                a.state().to_owned()
            };
            let issuer = if n == 1 {
                "https://other.example/"
            } else {
                i.as_str()
            };
            let resource = if n == 2 {
                url::Url::parse("https://other.example/mcp").unwrap()
            } else {
                r.clone()
            };
            let redirect = if n == 3 {
                url::Url::parse("http://127.0.0.1:49153/callback").unwrap()
            } else {
                d.clone()
            };
            if n == 4 {
                a.expires = Instant::now();
            }
            assert!(a.complete(&state, issuer, &resource, &redirect).is_err());
        }
    }
    #[test]
    fn rejects_non_loopback_callback() {
        let (i, r, _) = urls();
        assert!(
            PendingAuthorization::new(
                i,
                r,
                url::Url::parse("http://localhost:49152/callback").unwrap()
            )
            .is_err()
        );
    }
}
