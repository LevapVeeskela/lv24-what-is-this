//! OpenAI-compatible provider: `GET {base}/models`.

use std::collections::BTreeMap;

use crate::config::ProviderConfig;
use crate::error::{Result, WitError};
use crate::providers::ModelInfo;
use crate::providers::http;
use crate::secrets::SecretString;

/// OpenAI-compatible (`openai_compat`) provider client.
#[derive(Debug, Clone)]
pub struct OpenAiProvider {
    base_url: String,
    key: Option<SecretString>,
    headers: BTreeMap<String, String>,
    client: reqwest::Client,
}

impl OpenAiProvider {
    /// Create a client for `cfg` with the already-resolved `key`.
    pub fn new(cfg: &ProviderConfig, key: Option<SecretString>) -> Result<Self> {
        Ok(Self {
            base_url: http::normalize_base_url(&cfg.base_url).to_string(),
            key,
            headers: cfg.headers.clone(),
            client: http::http_client()?,
        })
    }

    /// List models via `GET {base}/models`.
    ///
    /// Sends `Authorization: Bearer <key>` only when a non-empty key was
    /// resolved. Model ids are sorted and deduplicated.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let url = format!("{}/models", self.base_url);
        let mut request = self.client.get(url);
        if let Some(key) = &self.key
            && !key.expose().is_empty()
        {
            request = request.bearer_auth(key.expose());
        }
        request = http::apply_headers(request, &self.headers)?;
        let response = request
            .send()
            .await
            .map_err(|error| http::transport_error(error, self.key.as_ref()))?;
        let status = response.status();
        if !status.is_success() {
            let body = http::read_body_capped(response, http::MAX_ERROR_BODY_BYTES).await?;
            return Err(http::provider_http_error(status, &body, self.key.as_ref()));
        }
        let body = http::read_body_capped(response, http::MAX_MODELS_BODY_BYTES).await?;
        let parsed: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|error| WitError::Provider(format!("invalid models response: {error}")))?;
        let mut ids: Vec<String> = parsed
            .get("data")
            .and_then(serde_json::Value::as_array)
            .map(|entries| {
                entries
                    .iter()
                    .filter_map(|entry| entry.get("id"))
                    .filter_map(serde_json::Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        ids.sort();
        ids.dedup();
        Ok(ids.into_iter().map(|id| ModelInfo { id }).collect())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::{ApiKeySource, ProviderKind};
    use crate::providers::ProviderClient;

    fn cfg(server_uri: &str) -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "test".to_string(),
            base_url: format!("{server_uri}/v1"),
            model: "m1".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 4096,
            headers: BTreeMap::new(),
        }
    }

    #[tokio::test]
    async fn openai_lists_models_and_sends_bearer_token() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("Authorization", "Bearer sk-test"))
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m2"}, {"id": "m1"}]})),
            )
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new("sk-test"))).unwrap();
        let models = client.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m1", "m2"]
        );
    }

    #[tokio::test]
    async fn empty_key_sends_no_authorization_header() {
        use wiremock::matchers::{method, path};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        struct NoAuthorizationHeader;

        impl Match for NoAuthorizationHeader {
            fn matches(&self, request: &Request) -> bool {
                request.headers.get("authorization").is_none()
            }
        }

        let server = MockServer::start().await;
        // Only matches when no Authorization header is present, so sending
        // `Bearer ` for an empty key yields a 404 and fails this test.
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(NoAuthorizationHeader)
            .respond_with(
                ResponseTemplate::new(200)
                    .set_body_json(serde_json::json!({"data": [{"id": "m1"}]})),
            )
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new(""))).unwrap();
        let models = client.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["m1"]
        );
    }

    #[tokio::test]
    async fn huge_error_body_is_capped_before_mapping() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(ResponseTemplate::new(500).set_body_string("e".repeat(200_000)))
            .mount(&server)
            .await;
        let client = ProviderClient::build(&cfg(&server.uri()), None).unwrap();
        let err = client.list_models().await.unwrap_err();
        let text = err.to_string();
        assert!(text.contains("500"), "must name the status: {text}");
        assert!(
            text.len() < 9000,
            "error body must be capped at ~8 KiB, got {} chars",
            text.len()
        );
    }

    #[tokio::test]
    async fn http_error_keeps_the_provider_message_and_never_the_key() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(401)
                    .set_body_json(serde_json::json!({"error": {"message": "bad key sk-secret"}})),
            )
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new("sk-secret")))
                .unwrap();
        let err = client.list_models().await.unwrap_err();
        let text = err.to_string();
        assert!(text.contains("401"), "must name the status: {text}");
        assert!(text.contains("bad key"), "must keep the message: {text}");
        assert!(
            !text.contains("sk-secret"),
            "must never leak the key: {text}"
        );
    }
}
