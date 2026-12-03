//! Anthropic provider: model listing and streaming chat.

use std::collections::BTreeMap;

use tokio::sync::mpsc;

use crate::config::ProviderConfig;
use crate::error::{Result, WitError};
use crate::providers::ModelInfo;
use crate::providers::http;
use crate::providers::sse::SseEvent;
use crate::providers::{ChatEvent, ChatRequest, ChatRole, Usage};
use crate::secrets::SecretString;

/// Value of the `anthropic-version` header sent on every request.
pub const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Maximum number of model-listing pages followed via `after_id`.
const MAX_LIST_PAGES: usize = 10;

/// Anthropic (`anthropic`) provider client.
#[derive(Debug, Clone)]
pub struct AnthropicProvider {
    base_url: String,
    key: Option<SecretString>,
    headers: BTreeMap<String, String>,
    client: reqwest::Client,
}

impl AnthropicProvider {
    /// Create a client for `cfg` with the already-resolved `key`.
    pub fn new(cfg: &ProviderConfig, key: Option<SecretString>) -> Result<Self> {
        Ok(Self {
            base_url: http::normalize_base_url(&cfg.base_url).to_string(),
            key,
            headers: cfg.headers.clone(),
            client: http::provider_http_client(cfg)?,
        })
    }

    /// Apply Anthropic auth headers: `x-api-key` only when a non-empty key
    /// was resolved, `anthropic-version` always.
    fn apply_auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        let mut request = request;
        if let Some(key) = &self.key
            && !key.expose().is_empty()
        {
            request = request.header("x-api-key", key.expose());
        }
        request.header("anthropic-version", ANTHROPIC_VERSION)
    }

    /// One bounded native tool round; no tools are executed by this adapter.
    pub async fn tool_round(
        &self,
        dialogue: &mut super::tool_calls::ToolDialogue,
    ) -> Result<super::tool_calls::ToolRound> {
        use super::tool_calls::native::{Protocol, send};
        dialogue.require_protocol(Protocol::Anthropic)?;
        let body = dialogue.body()?;
        let url = format!("{}/messages", self.base_url);
        let request = self.apply_auth(self.client.post(url).json(&body));
        let request = http::apply_headers(request, &self.headers)?;
        dialogue.accept_native(send(request).await?)
    }

    /// List models via `GET {base}/models?limit=100`.
    ///
    /// Follows `has_more` with `after_id` (URL-encoded via `url`), capped at
    /// 10 pages. Model ids are sorted and deduplicated.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let mut ids: Vec<String> = Vec::new();
        let mut after_id: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let mut url = url::Url::parse(&format!("{}/models", self.base_url))
                .map_err(|error| WitError::Provider(format!("invalid base URL: {error}")))?;
            url.query_pairs_mut().append_pair("limit", "100");
            if let Some(cursor) = &after_id {
                url.query_pairs_mut().append_pair("after_id", cursor);
            }
            let mut request = self.client.get(url);
            request = self.apply_auth(request);
            request = http::apply_headers(request, &self.headers)?;
            let response = http::send_models(request)
                .await
                .map_err(|error| http::transport_error(error, self.key.as_ref()))?;
            let status = response.status();
            if !status.is_success() {
                let body = http::read_body_capped(response, http::MAX_ERROR_BODY_BYTES).await?;
                return Err(http::provider_http_error(status, &body, self.key.as_ref()));
            }
            let body = http::read_body_strict(response, http::MAX_MODELS_BODY_BYTES).await?;
            let parsed: serde_json::Value = serde_json::from_slice(&body)
                .map_err(|error| WitError::Provider(format!("invalid models response: {error}")))?;
            ids.extend(
                parsed
                    .get("data")
                    .and_then(serde_json::Value::as_array)
                    .map(|entries| {
                        entries
                            .iter()
                            .filter_map(|entry| entry.get("id"))
                            .filter_map(serde_json::Value::as_str)
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            );
            let has_more = parsed
                .get("has_more")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let last_id = parsed
                .get("last_id")
                .and_then(serde_json::Value::as_str)
                .map(str::to_string);
            match (has_more, last_id) {
                (true, Some(id)) if !id.is_empty() => after_id = Some(id),
                _ => break,
            }
        }
        ids.sort();
        ids.dedup();
        // Anthropic's model listing carries no reasoning-effort metadata:
        // report no dynamic levels rather than an invented ladder.
        Ok(ids
            .into_iter()
            .map(|id| ModelInfo {
                id,
                reasoning_efforts: Vec::new(),
            })
            .collect())
    }

    /// Stream a chat completion via `POST {base}/messages`.
    ///
    /// All `System` messages are concatenated (`\n\n`) into one `system`
    /// string (omitted when empty); `messages` carries only `user` /
    /// `assistant` roles. `content_block_delta` text becomes a
    /// [`ChatEvent::Delta`]; exactly one [`ChatEvent::Done`] (with the
    /// merged usage, when any) ends the stream. A dropped receiver cancels
    /// the stream and is `Ok(())`.
    pub async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<Result<ChatEvent>>,
    ) -> Result<()> {
        // Cancellation must also interrupt connecting, waiting for headers,
        // or an idle body, not just a later successful event send.
        tokio::select! {
            biased;
            () = tx.closed() => Ok(()),
            result = self.stream_chat_inner(req, tx.clone()) => result,
        }
    }

    async fn stream_chat_inner(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<Result<ChatEvent>>,
    ) -> Result<()> {
        let url = format!("{}/messages", self.base_url);
        let system = req
            .messages
            .iter()
            .filter(|message| message.role == ChatRole::System)
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let messages: Vec<serde_json::Value> = req
            .messages
            .iter()
            .filter(|message| message.role != ChatRole::System)
            .map(|message| {
                serde_json::json!({
                    "role": anthropic_role_name(message.role),
                    "content": message.content,
                })
            })
            .collect();
        let mut body = serde_json::json!({
            "model": req.model,
            "messages": messages,
            "max_tokens": req.max_output_tokens,
            "stream": true,
        });
        if !system.is_empty() {
            body["system"] = serde_json::Value::String(system);
        }
        let mut request = self.client.post(url).json(&body);
        request = self.apply_auth(request);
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
        let mut stream = http::SseStream::new(response);
        let mut usage: Option<Usage> = None;
        let mut done_sent = false;
        while let Some(events) = stream.next_batch(self.key.as_ref()).await? {
            for event in events {
                if handle_stream_event(&event, &tx, &mut usage, &mut done_sent, self.key.as_ref())
                    .await?
                {
                    return Ok(());
                }
            }
        }
        if !done_sent && tx.send(Ok(ChatEvent::Done { usage })).await.is_err() {
            // Receiver dropped: cancellation, not an error.
        }
        Ok(())
    }
}

/// Anthropic chat role name for a [`ChatRole`].
///
/// `System` never reaches the wire (it is folded into `system`); the
/// fallback keeps the mapping total.
fn anthropic_role_name(role: ChatRole) -> &'static str {
    match role {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
    }
}

/// Merge token counts from a stream-chunk payload into `usage`.
///
/// Reads both `usage` (on `message_delta`) and `message.usage` (on
/// `message_start`); each count is updated only when present, so earlier
/// values are never erased by a later chunk (including `{}`).
fn merge_usage(payload: &serde_json::Value, usage: &mut Option<Usage>) {
    let current = usage.clone().unwrap_or(Usage {
        input_tokens: None,
        output_tokens: None,
    });
    let mut merged = current.clone();
    let mut seen = current.input_tokens.is_some() || current.output_tokens.is_some();
    for candidate in [
        payload.get("usage"),
        payload
            .get("message")
            .and_then(|message| message.get("usage")),
    ] {
        let Some(counts) = candidate else { continue };
        if !counts.is_object() {
            continue;
        }
        if let Some(value) = counts
            .get("input_tokens")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
        {
            merged.input_tokens = Some(value);
            seen = true;
        }
        if let Some(value) = counts
            .get("output_tokens")
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
        {
            merged.output_tokens = Some(value);
            seen = true;
        }
    }
    if seen {
        *usage = Some(merged);
    }
}

/// In-band stream error message: `{"error": {"message": …}}` or
/// `{"error": "…"}`.
fn stream_error_message(payload: &serde_json::Value) -> Option<String> {
    match payload.get("error") {
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(entry) => entry
            .get("message")
            .and_then(serde_json::Value::as_str)
            .map(str::to_string),
        None => None,
    }
}

/// Process one SSE event.
///
/// `content_block_delta` text becomes a `Delta`; usage counts merge into
/// `usage` without erasing; `message_stop` (or wire `[DONE]`) ends the
/// stream with a single `Done`; an `error` event aborts with
/// `WitError::Provider`. `ping` and other events are ignored; malformed
/// JSON becomes `WitError::Provider("malformed stream chunk: …")`.
///
/// Returns `Ok(true)` when streaming must stop: `message_stop` was consumed
/// or the receiver was dropped (cancellation, not an error).
async fn handle_stream_event(
    event: &SseEvent,
    tx: &mpsc::Sender<Result<ChatEvent>>,
    usage: &mut Option<Usage>,
    done_sent: &mut bool,
    key: Option<&SecretString>,
) -> Result<bool> {
    if event.data.trim() == "[DONE]" {
        if !*done_sent {
            *done_sent = true;
            if tx
                .send(Ok(ChatEvent::Done {
                    usage: usage.clone(),
                }))
                .await
                .is_err()
            {
                // Receiver dropped: cancellation, not an error.
            }
        }
        return Ok(true);
    }
    if event.data.trim().is_empty() {
        return Ok(false);
    }
    let payload: serde_json::Value = serde_json::from_str(&event.data)
        .map_err(|error| WitError::Provider(format!("malformed stream chunk: {error}")))?;
    let is_error = event.event.as_deref() == Some("error")
        || payload.get("type") == Some(&serde_json::json!("error"));
    if is_error {
        let message = stream_error_message(&payload).unwrap_or_default();
        let message = http::redact(message.trim(), key);
        let message = if message.is_empty() {
            "unknown stream error".to_string()
        } else {
            message
        };
        return Err(WitError::Provider(format!("stream error: {message}")));
    }
    merge_usage(&payload, usage);
    let is_stop = event.event.as_deref() == Some("message_stop")
        || payload.get("type") == Some(&serde_json::json!("message_stop"));
    if let Some(text) = payload
        .get("delta")
        .and_then(|delta| delta.get("text"))
        .and_then(serde_json::Value::as_str)
        && !text.is_empty()
        && tx
            .send(Ok(ChatEvent::Delta(text.to_string())))
            .await
            .is_err()
    {
        return Ok(true);
    }
    if is_stop {
        if !*done_sent {
            *done_sent = true;
            if tx
                .send(Ok(ChatEvent::Done {
                    usage: usage.clone(),
                }))
                .await
                .is_err()
            {
                // Receiver dropped: cancellation, not an error.
            }
        }
        return Ok(true);
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::{ApiKeySource, ProviderKind};
    use crate::providers::ChatMessage;

    fn cfg(server_uri: &str) -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::Anthropic,
            label: "test".to_string(),
            base_url: format!("{server_uri}/v1"),
            model: "m1".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    fn stream_req() -> ChatRequest {
        ChatRequest {
            model: "m1".to_string(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                content: "hi".to_string(),
            }],
            max_output_tokens: 64,
            reasoning_effort: None,
        }
    }

    async fn collect_events(
        provider: &AnthropicProvider,
        req: ChatRequest,
    ) -> (Result<()>, Vec<ChatEvent>) {
        let (tx, mut rx) = mpsc::channel(8);
        let outcome = provider.stream_chat(req, tx).await;
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event.unwrap());
        }
        (outcome, events)
    }

    #[tokio::test]
    async fn anthropic_sends_api_key_and_version_and_streams_text_deltas() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        struct MessagesRequest;

        impl Match for MessagesRequest {
            fn matches(&self, request: &Request) -> bool {
                let body: serde_json::Value = match serde_json::from_slice(&request.body) {
                    Ok(body) => body,
                    Err(_) => return false,
                };
                if body.get("stream") != Some(&serde_json::Value::Bool(true)) {
                    return false;
                }
                if body.get("model") != Some(&serde_json::json!("m1")) {
                    return false;
                }
                if body.get("max_tokens") != Some(&serde_json::json!(64)) {
                    return false;
                }
                // System messages are concatenated into one `system` string;
                // `messages` carries only user/assistant roles.
                if body.get("system") != Some(&serde_json::json!("sys1\n\nsys2")) {
                    return false;
                }
                match body.get("messages").and_then(|m| m.as_array()) {
                    Some(messages) => {
                        messages.len() == 2
                            && messages[0].get("role") == Some(&serde_json::json!("user"))
                            && messages[0].get("content") == Some(&serde_json::json!("hi"))
                            && messages[1].get("role") == Some(&serde_json::json!("assistant"))
                            && messages[1].get("content") == Some(&serde_json::json!("yo"))
                    }
                    None => false,
                }
            }
        }

        let server = MockServer::start().await;
        let sse_body = concat!(
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":5}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .and(header("x-api-key", "test-key"))
            .and(header("anthropic-version", "2023-06-01"))
            .and(MessagesRequest)
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let provider =
            AnthropicProvider::new(&cfg(&server.uri()), Some(SecretString::new("test-key")))
                .unwrap();
        let req = ChatRequest {
            model: "m1".to_string(),
            messages: vec![
                ChatMessage {
                    role: ChatRole::System,
                    content: "sys1".to_string(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    content: "hi".to_string(),
                },
                ChatMessage {
                    role: ChatRole::System,
                    content: "sys2".to_string(),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    content: "yo".to_string(),
                },
            ],
            max_output_tokens: 64,
            reasoning_effort: None,
        };
        let (outcome, events) = collect_events(&provider, req).await;
        outcome.unwrap();
        assert_eq!(
            events,
            vec![
                ChatEvent::Delta("Hi".to_string()),
                ChatEvent::Done {
                    usage: Some(Usage {
                        input_tokens: None,
                        output_tokens: Some(5),
                    }),
                },
            ]
        );
    }

    #[tokio::test]
    async fn anthropic_never_sends_reasoning_effort() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let sse_body = concat!(
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let provider =
            AnthropicProvider::new(&cfg(&server.uri()), Some(SecretString::new("test-key")))
                .unwrap();
        let mut req = stream_req();
        // The hint is OpenAI-compatible only: Anthropic controls thinking via
        // its own `thinking` field, so the key must never appear here.
        req.reasoning_effort = Some("high".to_string());
        let (outcome, _events) = collect_events(&provider, req).await;
        outcome.unwrap();
        let requests = server
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert_eq!(requests.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("JSON body");
        assert!(
            body.get("reasoning_effort").is_none(),
            "anthropic bodies must not carry reasoning_effort: {body}"
        );
    }

    #[tokio::test]
    async fn anthropic_model_list_follows_pagination() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        /// Matches only requests without an `after_id` query parameter, so
        /// the first-page mock does not shadow the second-page mock.
        struct NoAfterId;

        impl Match for NoAfterId {
            fn matches(&self, request: &Request) -> bool {
                !request
                    .url
                    .query_pairs()
                    .any(|(name, _)| name == "after_id")
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(query_param("limit", "100"))
            .and(NoAfterId)
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "a"}],
                "has_more": true,
                "last_id": "a",
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(query_param("limit", "100"))
            .and(query_param("after_id", "a"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "b"}],
                "has_more": false,
            })))
            .expect(1)
            .mount(&server)
            .await;
        let provider = AnthropicProvider::new(&cfg(&server.uri()), None).unwrap();
        let models = provider.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[tokio::test]
    async fn usage_merges_input_and_output_without_erasing() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let sse_body = concat!(
            "event: message_start\n",
            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3}}}\n\n",
            "event: ping\n",
            "data: {\"type\":\"ping\"}\n\n",
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":2}}\n\n",
            // An empty usage object must not erase the counts above.
            "event: message_delta\n",
            "data: {\"type\":\"message_delta\",\"usage\":{}}\n\n",
            "event: message_stop\n",
            "data: {\"type\":\"message_stop\"}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let provider = AnthropicProvider::new(&cfg(&server.uri()), None).unwrap();
        let (outcome, events) = collect_events(&provider, stream_req()).await;
        outcome.unwrap();
        assert_eq!(
            events,
            vec![
                ChatEvent::Delta("Hi".to_string()),
                ChatEvent::Done {
                    usage: Some(Usage {
                        input_tokens: Some(3),
                        output_tokens: Some(2),
                    }),
                },
            ]
        );
    }

    #[tokio::test]
    async fn malformed_stream_chunk_errors() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("event: content_block_delta\ndata: not-json\n\n"),
            )
            .mount(&server)
            .await;
        let provider = AnthropicProvider::new(&cfg(&server.uri()), None).unwrap();
        let (tx, _rx) = mpsc::channel(8);
        let err = provider.stream_chat(stream_req(), tx).await.unwrap_err();
        assert!(
            err.to_string().contains("malformed stream chunk"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn error_event_aborts_with_redacted_message() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let sse_body = concat!(
            "event: content_block_delta\n",
            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
            "event: error\n",
            "data: {\"type\":\"error\",\"error\":{\"type\":\"api_error\",\"message\":\"boom sk-secret\"}}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let provider =
            AnthropicProvider::new(&cfg(&server.uri()), Some(SecretString::new("sk-secret")))
                .unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        let err = provider.stream_chat(stream_req(), tx).await.unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("stream error"),
            "must name the failure: {text}"
        );
        assert!(text.contains("boom"), "must keep the message: {text}");
        assert!(
            !text.contains("sk-secret"),
            "must never leak the key: {text}"
        );
        // The partial delta arrived before the error aborted the stream.
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event.unwrap());
        }
        assert_eq!(events, vec![ChatEvent::Delta("Hi".to_string())]);
    }

    #[tokio::test]
    async fn eof_without_message_stop_sends_one_done() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "event: content_block_delta\n\
                         data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
                    ),
            )
            .mount(&server)
            .await;
        let provider = AnthropicProvider::new(&cfg(&server.uri()), None).unwrap();
        let (outcome, events) = collect_events(&provider, stream_req()).await;
        outcome.unwrap();
        assert_eq!(
            events,
            vec![
                ChatEvent::Delta("Hi".to_string()),
                ChatEvent::Done { usage: None },
            ]
        );
    }

    #[tokio::test]
    async fn dropped_receiver_is_cancellation_not_error() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/messages"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "event: content_block_delta\n\
                         data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
                    ),
            )
            .mount(&server)
            .await;
        let provider = AnthropicProvider::new(&cfg(&server.uri()), None).unwrap();
        let (tx, rx) = mpsc::channel(8);
        drop(rx);
        provider.stream_chat(stream_req(), tx).await.unwrap();
    }

    #[tokio::test]
    async fn huge_error_body_is_capped_and_key_is_redacted() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(500)
                    .set_body_string(format!("failure sk-secret {}", "e".repeat(200_000))),
            )
            .mount(&server)
            .await;
        let provider =
            AnthropicProvider::new(&cfg(&server.uri()), Some(SecretString::new("sk-secret")))
                .unwrap();
        let err = provider.list_models().await.unwrap_err();
        let text = err.to_string();
        assert!(text.contains("500"), "must name the status: {text}");
        assert!(
            text.len() < 9000,
            "error body must be capped at ~8 KiB, got {} chars",
            text.len()
        );
        assert!(
            !text.contains("sk-secret"),
            "must never leak the key: {text}"
        );
    }

    #[tokio::test]
    async fn provider_client_builds_and_dispatches_anthropic() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::providers::ProviderClient;

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .and(header("anthropic-version", "2023-06-01"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{"id": "b"}, {"id": "a"}],
                "has_more": false,
            })))
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new("test-key")))
                .unwrap();
        assert!(matches!(client, ProviderClient::Anthropic(_)));
        let models = client.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }

    #[tokio::test]
    async fn cross_origin_redirect_never_forwards_the_api_key() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let origin = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1/models"))
            .respond_with(
                ResponseTemplate::new(302)
                    .insert_header("location", format!("{}/v1/models", target.uri())),
            )
            .mount(&origin)
            .await;

        let provider =
            AnthropicProvider::new(&cfg(&origin.uri()), Some(SecretString::new("SENTINEL")))
                .unwrap();
        let err = provider.list_models().await.unwrap_err();
        let text = err.to_string();
        assert!(text.contains("redirect"), "must name the redirect: {text}");
        assert!(
            text.contains("cross-origin"),
            "must say why the redirect was refused: {text}"
        );
        assert!(
            !text.contains("SENTINEL"),
            "must never forward or echo the key: {text}"
        );
        let requests = target
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert!(
            requests.is_empty(),
            "the redirect target must receive no request, got {}",
            requests.len()
        );
    }
}
