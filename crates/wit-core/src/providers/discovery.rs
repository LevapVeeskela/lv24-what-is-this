//! Explicit, credential-free discovery at fixed loopback preset endpoints.

use std::collections::BTreeSet;
use std::time::Duration;

use serde::Serialize;

use super::{http, presets};
use crate::{Result, WitError};

const DEADLINE: Duration = Duration::from_secs(2);

/// Result of a compatible model-list probe; not a product identity assertion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoveryStatus {
    Available,
    Empty,
    AuthRequired,
    Unreachable,
    InvalidResponse,
    HttpError,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredProvider {
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub status: DiscoveryStatus,
    pub models: Vec<String>,
    pub context_window: u32,
    pub max_output_tokens: u32,
}

/// Probe only the four built-in local presets, without reading any config or
/// secrets. All probes run concurrently; no service receives user file data.
pub async fn discover_local_providers() -> Result<Vec<DiscoveredProvider>> {
    let client = discovery_client()?;
    let mut jobs = tokio::task::JoinSet::new();
    for (index, preset) in presets().iter().filter(|p| p.local).enumerate() {
        let client = client.clone();
        jobs.spawn(async move {
            let (status, models) = probe(&client, preset.base_url).await;
            (
                index,
                DiscoveredProvider {
                    id: preset.id.into(),
                    label: preset.label.into(),
                    base_url: preset.base_url.into(),
                    status,
                    models,
                    context_window: preset.context_window,
                    max_output_tokens: preset.max_output_tokens,
                },
            )
        });
    }
    let mut results = Vec::new();
    while let Some(result) = jobs.join_next().await {
        results.push(result.map_err(|_| WitError::Provider("local discovery task failed".into()))?);
    }
    results.sort_by_key(|(index, _)| *index);
    Ok(results.into_iter().map(|(_, provider)| provider).collect())
}

fn discovery_client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(DEADLINE)
        .build()
        .map_err(|_| WitError::Provider("cannot create local discovery client".into()))
}

async fn probe(client: &reqwest::Client, base: &str) -> (DiscoveryStatus, Vec<String>) {
    use DiscoveryStatus::*;
    let result = tokio::time::timeout(DEADLINE, async {
        let Ok(response) = client.get(format!("{base}/models")).send().await else {
            return (Unreachable, Vec::new());
        };
        match response.status().as_u16() {
            401 | 403 => return (AuthRequired, Vec::new()),
            200..=299 => (),
            _ => return (HttpError, Vec::new()),
        }
        let Ok(body) = http::read_body_strict(response, http::MAX_MODELS_BODY_BYTES).await else {
            return (InvalidResponse, Vec::new());
        };
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(&body) else {
            return (InvalidResponse, Vec::new());
        };
        let Some(entries) = value.get("data").and_then(serde_json::Value::as_array) else {
            return (InvalidResponse, Vec::new());
        };
        let mut ids = BTreeSet::new();
        for entry in entries {
            let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else {
                return (InvalidResponse, Vec::new());
            };
            if id.trim().is_empty() || id.len() > 4096 || id.chars().any(char::is_control) {
                return (InvalidResponse, Vec::new());
            }
            ids.insert(id.to_owned());
        }
        let status = if ids.is_empty() { Empty } else { Available };
        (status, ids.into_iter().collect())
    })
    .await;
    result.unwrap_or((Unreachable, Vec::new()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    #[tokio::test]
    async fn distinguishes_valid_empty_invalid_and_auth() {
        for (status, body, expected, ids) in [
            (
                200,
                r#"{"data":[{"id":"z"},{"id":"a"},{"id":"a"}]}"#,
                DiscoveryStatus::Available,
                vec!["a", "z"],
            ),
            (200, r#"{"data":[]}"#, DiscoveryStatus::Empty, vec![]),
            (
                200,
                r#"{"error":"not models"}"#,
                DiscoveryStatus::InvalidResponse,
                vec![],
            ),
            (
                200,
                r#"{"data":[{"id":null}]}"#,
                DiscoveryStatus::InvalidResponse,
                vec![],
            ),
            (401, "not disclosed", DiscoveryStatus::AuthRequired, vec![]),
            (503, "not disclosed", DiscoveryStatus::HttpError, vec![]),
        ] {
            let server = MockServer::start().await;
            Mock::given(method("GET"))
                .and(path("/v1/models"))
                .respond_with(ResponseTemplate::new(status).set_body_string(body))
                .expect(1)
                .mount(&server)
                .await;
            let (found, models) = probe(
                &discovery_client().unwrap(),
                &format!("{}/v1", server.uri()),
            )
            .await;
            assert_eq!(found, expected);
            assert_eq!(models, ids);
        }
    }

    #[tokio::test]
    async fn oversized_success_body_is_rejected_even_with_valid_json_prefix() {
        let server = MockServer::start().await;
        let mut body = String::from(r#"{"data":[]}"#);
        body.push_str(&" ".repeat(http::MAX_MODELS_BODY_BYTES));
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(1)
            .mount(&server)
            .await;
        assert_eq!(
            probe(&discovery_client().unwrap(), &server.uri()).await.0,
            DiscoveryStatus::InvalidResponse
        );
    }

    #[tokio::test]
    async fn redirects_are_not_followed_even_on_loopback() {
        let server = MockServer::start().await;
        let other = MockServer::start().await;
        Mock::given(method("GET"))
            .respond_with(
                ResponseTemplate::new(302).insert_header("Location", other.uri().as_str()),
            )
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .respond_with(ResponseTemplate::new(200))
            .expect(0)
            .mount(&other)
            .await;
        assert_eq!(
            probe(&discovery_client().unwrap(), &server.uri()).await.0,
            DiscoveryStatus::HttpError
        );
    }
}
