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
    pub fn new(cfg: &ProviderConfig, key: Option<SecretString>) -> Self {
        Self {
            base_url: http::normalize_base_url(&cfg.base_url).to_string(),
            key,
            headers: cfg.headers.clone(),
            client: http::http_client(),
        }
    }

    /// List models via `GET {base}/models`.
    ///
    /// Sends `Authorization: Bearer <key>` only when a key was resolved.
    /// Model ids are sorted and deduplicated.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let url = format!("{}/models", self.base_url);
        let mut request = self.client.get(url);
        if let Some(key) = &self.key {
            request = request.bearer_auth(key.expose());
        }
        request = http::apply_headers(request, &self.headers)?;
        let response = request
            .send()
            .await
            .map_err(|error| http::transport_error(error, self.key.as_ref()))?;
        let status = response.status();
        let body = response
            .bytes()
            .await
            .map_err(|error| http::transport_error(error, self.key.as_ref()))?;
        if !status.is_success() {
            return Err(http::provider_http_error(status, &body, self.key.as_ref()));
        }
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
