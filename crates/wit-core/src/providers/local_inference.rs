//! Explicit local inference only. Never sends credentials or follows redirects.
use crate::{ApiKeySource, ChatMessage, ChatRole, ProviderConfig, ProviderKind, Result, WitError};
use serde_json::{Value, json};
use std::time::Duration;

const RESPONSE_CAP: usize = 4 * 1024 * 1024;
const REQUEST_CAP: usize = 4 * 1024 * 1024;
const MAX_EMBEDDINGS: usize = 33;
const MAX_DIMS: usize = 4096;

#[derive(Clone)]
pub struct LocalInference {
    client: reqwest::Client,
    base: String,
    model: String,
}

fn error(msg: &str) -> WitError {
    WitError::Provider(format!("local inference: {msg}"))
}

impl LocalInference {
    pub fn new(cfg: &ProviderConfig, model: &str) -> Result<Self> {
        let url = url::Url::parse(&cfg.base_url).map_err(|_| error("invalid URL"))?;
        if cfg.kind != ProviderKind::OpenAiCompat
            || cfg.api_key != ApiKeySource::None
            || !cfg.headers.is_empty()
            || !matches!(url.scheme(), "http" | "https")
            || !matches!(url.host_str(), Some("127.0.0.1" | "[::1]"))
            || url.path().trim_end_matches('/') != "/v1"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.query().is_some()
            || url.fragment().is_some()
            || model.trim().is_empty()
            || model.len() > 4096
            || model.chars().any(char::is_control)
        {
            return Err(error(
                "requires a keyless, headerless OpenAI-compatible literal loopback /v1 provider and a valid model",
            ));
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(|_| error("cannot create client"))?;
        Ok(Self {
            client,
            base: url.origin().ascii_serialization(),
            model: model.into(),
        })
    }

    async fn json_request(&self, path: &str, body: Option<Value>) -> Result<Value> {
        let url = format!("{}{path}", self.base);
        let builder = if let Some(body) = body {
            let bytes = serde_json::to_vec(&body)?;
            if bytes.len() > REQUEST_CAP {
                return Err(error("request exceeds byte limit"));
            }
            self.client
                .post(url)
                .header("content-type", "application/json")
                .body(bytes)
        } else {
            self.client.get(url)
        };
        let response = builder
            .send()
            .await
            .map_err(|_| error("request failed or timed out"))?;
        if !response.status().is_success() {
            return Err(error(&format!("HTTP {}", response.status().as_u16())));
        }
        let bytes = super::http::read_body_strict(response, RESPONSE_CAP)
            .await
            .map_err(|_| error("response exceeds limit or could not be read"))?;
        serde_json::from_slice(&bytes).map_err(|_| error("invalid JSON response"))
    }

    /// Return unit-normalized vectors in input order, never server order.
    pub async fn embeddings(&self, inputs: &[String]) -> Result<Vec<Vec<f64>>> {
        if inputs.is_empty()
            || inputs.len() > MAX_EMBEDDINGS
            || inputs.iter().any(|s| s.is_empty() || s.len() > 8192)
        {
            return Err(error("invalid embedding input count or size"));
        }
        let response = self
            .json_request(
                "/v1/embeddings",
                Some(json!({"model":self.model,"input":inputs})),
            )
            .await?;
        parse_embeddings(&response, inputs.len())
    }

    /// Count tokens using a single-model llama.cpp-compatible server.
    /// The caller must use the same configured model and generation template.
    pub async fn count_chat_tokens(&self, messages: &[ChatMessage]) -> Result<usize> {
        tokio::time::timeout(
            Duration::from_secs(30),
            self.count_chat_tokens_inner(messages),
        )
        .await
        .map_err(|_| error("tokenizer deadline exceeded"))?
    }

    async fn count_chat_tokens_inner(&self, messages: &[ChatMessage]) -> Result<usize> {
        let listing = self.json_request("/v1/models", None).await?;
        let models = listing["data"]
            .as_array()
            .ok_or_else(|| error("invalid model list"))?;
        if models.len() != 1 || models[0]["id"].as_str() != Some(self.model.as_str()) {
            return Err(error(
                "tokenizer requires exactly one listed model matching the selected model",
            ));
        }
        let messages:Vec<_>=messages.iter().map(|m|json!({
            "role":match m.role {ChatRole::System=>"system",ChatRole::User=>"user",ChatRole::Assistant=>"assistant"},
            "content":m.content
        })).collect();
        let templated = self
            .json_request(
                "/apply-template",
                Some(json!({"model":self.model,"messages":messages})),
            )
            .await?;
        let prompt = templated["prompt"]
            .as_str()
            .filter(|p| !p.is_empty())
            .ok_or_else(|| error("invalid chat template response"))?;
        let response=self.json_request("/tokenize",Some(json!({
            "model":self.model,"content":prompt,"add_special":true,"parse_special":true,"with_pieces":false
        }))).await?;
        let tokens = response["tokens"]
            .as_array()
            .filter(|a| {
                !a.is_empty()
                    && a.iter()
                        .all(|v| v.as_u64().is_some_and(|n| n <= i32::MAX as u64))
            })
            .ok_or_else(|| error("invalid tokenization response"))?;
        Ok(tokens.len())
    }

    pub async fn check_chat_budget(
        &self,
        messages: &[ChatMessage],
        window: Option<u32>,
        output: u32,
    ) -> Result<usize> {
        let window =
            window.ok_or_else(|| error("local tokenizer requires a configured context window"))?;
        let count = self.count_chat_tokens(messages).await?;
        if count.saturating_add(output as usize) > window as usize {
            return Err(WitError::Context(
                "server-tokenized prompt and output reserve exceed provider window".into(),
            ));
        }
        Ok(count)
    }
}

fn parse_embeddings(value: &Value, count: usize) -> Result<Vec<Vec<f64>>> {
    let entries = value["data"]
        .as_array()
        .filter(|v| v.len() == count)
        .ok_or_else(|| error("invalid embedding count"))?;
    let mut vectors = vec![None; count];
    let mut dimensions = None;
    for entry in entries {
        let index = entry["index"]
            .as_u64()
            .and_then(|i| usize::try_from(i).ok())
            .filter(|i| *i < count)
            .ok_or_else(|| error("invalid embedding index"))?;
        if vectors[index].is_some() {
            return Err(error("duplicate embedding index"));
        }
        let values = entry["embedding"]
            .as_array()
            .filter(|v| !v.is_empty() && v.len() <= MAX_DIMS)
            .ok_or_else(|| error("invalid embedding dimensions"))?;
        if dimensions.is_some_and(|n| n != values.len()) {
            return Err(error("inconsistent embedding dimensions"));
        }
        dimensions = Some(values.len());
        let values: Vec<f64> = values
            .iter()
            .map(|v| {
                v.as_f64()
                    .filter(|n| n.is_finite() && n.abs() <= 1e30)
                    .ok_or_else(|| error("invalid embedding value"))
            })
            .collect::<Result<_>>()?;
        let norm = values.iter().map(|v| v * v).sum::<f64>().sqrt();
        if !norm.is_finite() || norm <= 1e-30 {
            return Err(error("invalid embedding norm"));
        }
        vectors[index] = Some(values.into_iter().map(|v| v / norm).collect());
    }
    vectors
        .into_iter()
        .map(|v| v.ok_or_else(|| error("missing embedding index")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;
    use wiremock::{
        Mock, MockServer, ResponseTemplate,
        matchers::{method, path},
    };
    fn cfg(base: String) -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "local".into(),
            base_url: base,
            model: "fixture".into(),
            api_key: ApiKeySource::None,
            context_window: Some(1024),
            max_output_tokens: 128,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }
    #[test]
    fn remote_credentials_and_redirect_paths_rejected() {
        for url in [
            "http://localhost:8080/v1",
            "https://example.test/v1",
            "http://127.0.0.1/v1?x=1",
            "http://127.0.0.1/other",
            "http://x@127.0.0.1/v1",
        ] {
            assert!(LocalInference::new(&cfg(url.into()), "fixture").is_err());
        }
        let mut c = cfg("http://127.0.0.1:8080/v1".into());
        c.headers.insert("Authorization".into(), "fixture".into());
        assert!(LocalInference::new(&c, "fixture").is_err());
    }
    #[test]
    fn malformed_embeddings_fail_closed() {
        for v in [
            json!({"data":[{"index":0,"embedding":[1,0]},{"index":0,"embedding":[0,1]}]}),
            json!({"data":[{"index":0,"embedding":[1,0]},{"index":1,"embedding":[1]}]}),
            json!({"data":[{"index":0,"embedding":[0,0]},{"index":1,"embedding":[0,1]}]}),
        ] {
            assert!(parse_embeddings(&v, 2).is_err());
        }
        let v = parse_embeddings(
            &json!({"data":[{"index":1,"embedding":[0,4]},{"index":0,"embedding":[3,0]}]}),
            2,
        )
        .unwrap();
        assert_eq!(v, vec![vec![1.0, 0.0], vec![0.0, 1.0]]);
    }
    #[tokio::test]
    async fn tokenizer_uses_template_and_validates_window() {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(200).set_body_json(json!({"data":[{"id":"fixture"}]})),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(path("/apply-template"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"prompt":"formatted"})))
            .mount(&server)
            .await;
        Mock::given(method("POST")).and(path("/tokenize")).and(wiremock::matchers::body_json(json!({
            "model":"fixture","content":"formatted","add_special":true,"parse_special":true,"with_pieces":false
        }))).respond_with(ResponseTemplate::new(200).set_body_json(json!({"tokens":[1,2,3]}))).expect(2).mount(&server).await;
        let client = LocalInference::new(&cfg(format!("{}/v1", server.uri())), "fixture").unwrap();
        let m = [ChatMessage {
            role: ChatRole::User,
            content: "question".into(),
        }];
        assert_eq!(client.check_chat_budget(&m, Some(10), 7).await.unwrap(), 3);
        assert!(client.check_chat_budget(&m, Some(10), 8).await.is_err());
    }
}
