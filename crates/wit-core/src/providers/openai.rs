//! OpenAI-compatible provider: model listing and streaming chat.

use std::collections::BTreeMap;

use tokio::sync::mpsc;

use crate::config::ProviderConfig;
use crate::error::{Result, WitError};
use crate::providers::http;
use crate::providers::sse::SseEvent;
use crate::providers::{
    ChatEvent, ChatRequest, ChatRole, ModelInfo, Usage, canonical_reasoning_efforts,
    known_reasoning_efforts,
};
use crate::secrets::SecretString;

/// OpenAI-compatible (`openai_compat`) provider client.
#[derive(Debug, Clone)]
pub struct OpenAiProvider {
    base_url: String,
    key: Option<SecretString>,
    headers: BTreeMap<String, String>,
    client: reqwest::Client,
    stream_usage: bool,
}

impl OpenAiProvider {
    /// Create a client for `cfg` with the already-resolved `key`.
    pub fn new(cfg: &ProviderConfig, key: Option<SecretString>) -> Result<Self> {
        Ok(Self {
            base_url: http::normalize_base_url(&cfg.base_url).to_string(),
            key,
            headers: cfg.headers.clone(),
            client: http::provider_http_client(cfg)?,
            stream_usage: false,
        })
    }

    /// Explicitly request streaming usage from a compatible server.
    pub(super) fn enable_stream_usage(&mut self) {
        self.stream_usage = true;
    }

    /// List models via `GET {base}/models`.
    ///
    /// Sends `Authorization: Bearer <key>` only when a non-empty key was
    /// resolved. Model ids are sorted and deduplicated.
    ///
    /// Each model also carries the reasoning-effort levels it accepts, read
    /// (in this order of precedence) from `capabilities.reasoning.effort`, a
    /// top-level `reasoning_efforts` on the model entry, or a top-level
    /// `reasoning_efforts` on the response. Values are filtered to
    /// [`REASONING_EFFORTS`], deduplicated and kept in provider order. When
    /// the response reports no levels at all, [`known_reasoning_efforts`]
    /// supplies the static fallback; an unknown model keeps an empty list.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let url = format!("{}/models", self.base_url);
        let mut request = self.client.get(url);
        if let Some(key) = &self.key
            && !key.expose().is_empty()
        {
            request = request.bearer_auth(key.expose());
        }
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
        // Sorted + deduplicated by id (first entry wins), like the id-only
        // listing this replaces; the efforts travel with their model.
        let mut models: BTreeMap<String, Vec<String>> = BTreeMap::new();
        if let Some(entries) = parsed.get("data").and_then(serde_json::Value::as_array) {
            for entry in entries {
                let Some(id) = entry.get("id").and_then(serde_json::Value::as_str) else {
                    continue;
                };
                if models.contains_key(id) {
                    continue;
                }
                models.insert(id.to_string(), model_reasoning_efforts(id, entry, &parsed));
            }
        }
        Ok(models
            .into_iter()
            .map(|(id, reasoning_efforts)| ModelInfo {
                id,
                reasoning_efforts,
            })
            .collect())
    }

    /// One native tool round. It never executes a tool and does not retry
    /// POST on failure. The ordinary streaming adapter remains unchanged.
    pub async fn tool_round(
        &self,
        dialogue: &mut super::tool_calls::ToolDialogue,
    ) -> Result<super::tool_calls::ToolRound> {
        dialogue.require_protocol(super::tool_calls::native::Protocol::OpenAi)?;
        let body = dialogue.body()?;
        let url = format!("{}/chat/completions", self.base_url);
        let mut request = self.client.post(url).json(&body);
        if let Some(key) = &self.key
            && !key.expose().is_empty()
        {
            request = request.bearer_auth(key.expose());
        }
        request = http::apply_headers(request, &self.headers)?;
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(180), async {
            let response = request
                .send()
                .await
                .map_err(|error| http::transport_error(error, self.key.as_ref()))?;
            let status = response.status();
            if !status.is_success() {
                // Do not reflect tool arguments or potentially sensitive
                // result text from a provider's error response.
                return Err(WitError::Provider(format!("tool round HTTP {status}")));
            }
            http::read_body_strict(response, super::tool_calls::MAX_ROUND_BODY).await
        })
        .await
        .map_err(|_| WitError::Provider("tool round timed out".into()))??;
        let parsed = serde_json::from_slice(&bytes)
            .map_err(|_| WitError::Provider("invalid tool round response JSON".into()))?;
        dialogue.accept(parsed)
    }

    /// Stream a chat completion via `POST {base}/chat/completions`.
    ///
    /// Sends `stream: true` with the model, messages and `max_tokens`;
    /// `Authorization: Bearer <key>` only when a non-empty key was resolved.
    /// [`ChatRequest::reasoning_effort`] is included as `reasoning_effort`
    /// only when it is `Some` and non-empty — the field is absent otherwise,
    /// so providers that reject unknown fields keep working.
    /// Each `choices[0].delta.content` string becomes a [`ChatEvent::Delta`];
    /// `choices[0].delta.reasoning_content` (and `reasoning`, when a provider
    /// uses that spelling) becomes [`ChatEvent::Reasoning`] — emitted before
    /// any content of the same delta, never as part of the answer. One
    /// [`ChatEvent::Done`] (with the last usage seen, when any) ends the
    /// stream. A dropped receiver cancels the stream and is `Ok(())`.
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
        let url = format!("{}/chat/completions", self.base_url);
        let messages: Vec<serde_json::Value> = req
            .messages
            .iter()
            .map(|message| {
                serde_json::json!({
                    "role": role_name(message.role),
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
        if self.stream_usage {
            body["stream_options"] = serde_json::json!({"include_usage":true});
        }
        // Optional field: absent when unset/blank, so a strict provider never
        // sees a key it did not ask for.
        if let Some(effort) = req
            .reasoning_effort
            .as_deref()
            .map(str::trim)
            .filter(|effort| !effort.is_empty())
        {
            body["reasoning_effort"] = serde_json::Value::String(effort.to_string());
        }
        let mut request = self.client.post(url).json(&body);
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

/// Reasoning-effort levels for one `/models` entry.
///
/// Precedence: `capabilities.reasoning.effort` (OpenCode Go), then the
/// entry's own top-level `reasoning_efforts`, then a response-level
/// `reasoning_efforts` (applies to every model). The first source that
/// yields at least one valid level wins. A gateway that reports nothing
/// falls back to [`known_reasoning_efforts`] for the model family; an
/// unknown model gets an empty list rather than an invented ladder.
fn model_reasoning_efforts(
    id: &str,
    entry: &serde_json::Value,
    response: &serde_json::Value,
) -> Vec<String> {
    let nested = entry
        .get("capabilities")
        .and_then(|capabilities| capabilities.get("reasoning"))
        .and_then(|reasoning| reasoning.get("effort"));
    for reported in [
        nested,
        entry.get("reasoning_efforts"),
        response.get("reasoning_efforts"),
    ] {
        let names: Vec<&str> = reported
            .and_then(serde_json::Value::as_array)
            .map(|values| {
                values
                    .iter()
                    .filter_map(serde_json::Value::as_str)
                    .collect()
            })
            .unwrap_or_default();
        let efforts = canonical_reasoning_efforts(names);
        if !efforts.is_empty() {
            return efforts;
        }
    }
    known_reasoning_efforts(id)
}

/// OpenAI chat role name for a [`ChatRole`].
fn role_name(role: ChatRole) -> &'static str {
    match role {
        ChatRole::System => "system",
        ChatRole::User => "user",
        ChatRole::Assistant => "assistant",
    }
}

/// Token usage from a stream-chunk payload, when the provider reported it.
///
/// Only `Some` when at least one token count is present: an empty `{}`
/// object must not overwrite counts captured from an earlier chunk.
fn parse_usage(payload: &serde_json::Value) -> Option<Usage> {
    let usage = payload.get("usage")?;
    if !usage.is_object() {
        return None;
    }
    let tokens = |name: &str| {
        usage
            .get(name)
            .and_then(serde_json::Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
    };
    let reported = Usage {
        input_tokens: tokens("prompt_tokens"),
        output_tokens: tokens("completion_tokens"),
    };
    if reported.input_tokens.is_none() && reported.output_tokens.is_none() {
        return None;
    }
    Some(reported)
}

/// In-band stream error message (`{"error": {"message": …}}` or
/// `{"error": "…"}`), sent by some proxies mid-stream with HTTP 200.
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

/// Process one SSE event: `data: [DONE]` ends the stream with a single
/// `Done`; an in-band `error` payload aborts with `WitError::Provider`;
/// otherwise each `choices[0].delta.reasoning_content`/`reasoning` string
/// becomes a `Reasoning` (emitted before any content of the same delta),
/// each `content` string becomes a `Delta`, and any `usage` is remembered
/// for the final `Done`. Empty data blocks (stray keepalives) are skipped.
///
/// Returns `Ok(true)` when streaming must stop: `[DONE]` was consumed or
/// the receiver was dropped (cancellation, not an error).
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
    if let Some(message) = stream_error_message(&payload) {
        let message = http::redact(message.trim(), key);
        let message = if message.is_empty() {
            "unknown stream error".to_string()
        } else {
            message
        };
        return Err(WitError::Provider(format!("stream error: {message}")));
    }
    if let Some(reported) = parse_usage(&payload) {
        let current = usage.get_or_insert(Usage {
            input_tokens: None,
            output_tokens: None,
        });
        current.input_tokens = reported.input_tokens.or(current.input_tokens);
        current.output_tokens = reported.output_tokens.or(current.output_tokens);
    }
    let Some(delta) = payload
        .get("choices")
        .and_then(serde_json::Value::as_array)
        .and_then(|choices| choices.first())
        .and_then(|choice| choice.get("delta"))
    else {
        return Ok(false);
    };
    // Reasoning chunks (`reasoning_content`, or `reasoning` on some
    // providers) precede the answer in every delta that carries both:
    // emit them first, never as `Delta` (reasoning is not the answer).
    // Empty strings are skipped.
    for field in ["reasoning_content", "reasoning"] {
        if let Some(text) = delta.get(field).and_then(serde_json::Value::as_str)
            && !text.is_empty()
            && tx
                .send(Ok(ChatEvent::Reasoning(text.to_string())))
                .await
                .is_err()
        {
            return Ok(true);
        }
    }
    if let Some(text) = delta.get("content").and_then(serde_json::Value::as_str)
        && !text.is_empty()
        && tx
            .send(Ok(ChatEvent::Delta(text.to_string())))
            .await
            .is_err()
    {
        return Ok(true);
    }
    Ok(false)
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
            allow_insecure_http: false,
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

    #[tokio::test]
    async fn openai_stream_emits_deltas_and_done() {
        use tokio::sync::mpsc;
        use wiremock::matchers::{method, path};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        use crate::providers::{ChatEvent, ChatMessage, ChatRequest, ChatRole, Usage};

        struct StreamRequest;

        impl Match for StreamRequest {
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
                match body.get("messages").and_then(|m| m.as_array()) {
                    Some(messages) => {
                        messages.len() == 2
                            && messages[0].get("role") == Some(&serde_json::json!("system"))
                            && messages[0].get("content") == Some(&serde_json::json!("sys"))
                            && messages[1].get("role") == Some(&serde_json::json!("user"))
                            && messages[1].get("content") == Some(&serde_json::json!("hi"))
                    }
                    None => false,
                }
            }
        }

        let server = MockServer::start().await;
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(StreamRequest)
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let client = ProviderClient::build(&cfg(&server.uri()), None).unwrap();
        let req = ChatRequest {
            model: "m1".to_string(),
            messages: vec![
                ChatMessage {
                    role: ChatRole::System,
                    content: "sys".to_string(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    content: "hi".to_string(),
                },
            ],
            max_output_tokens: 64,
            reasoning_effort: None,
        };
        let (tx, mut rx) = mpsc::channel(8);
        client.stream_chat(req, tx).await.unwrap();
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event.unwrap());
        }
        assert_eq!(
            events,
            vec![
                ChatEvent::Delta("Hel".to_string()),
                ChatEvent::Delta("lo".to_string()),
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
    async fn openai_stream_emits_reasoning_before_content_and_one_done() {
        use tokio::sync::mpsc;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::providers::ChatEvent;

        let server = MockServer::start().await;
        // Reasoning arrives first, sometimes under either spelling, and a
        // delta can carry reasoning and content together: reasoning must be
        // emitted first and never as answer text.
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Think\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"ing\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\" ahead\",\"content\":\"An\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"swer\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let client = ProviderClient::build(&cfg(&server.uri()), None).unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        client.stream_chat(stream_req(), tx).await.unwrap();
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event.unwrap());
        }
        assert_eq!(
            events,
            vec![
                ChatEvent::Reasoning("Think".to_string()),
                ChatEvent::Reasoning("ing".to_string()),
                ChatEvent::Reasoning(" ahead".to_string()),
                ChatEvent::Delta("An".to_string()),
                ChatEvent::Delta("swer".to_string()),
                ChatEvent::Done { usage: None },
            ]
        );
    }

    fn stream_req() -> ChatRequest {
        use crate::providers::{ChatMessage, ChatRequest, ChatRole};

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

    #[tokio::test]
    async fn reasoning_effort_is_sent_only_when_set_and_non_blank() {
        use tokio::sync::mpsc;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("data: [DONE]\n\n"),
            )
            .mount(&server)
            .await;
        let client = ProviderClient::build(&cfg(&server.uri()), None).unwrap();

        let mut efforts = Vec::new();
        for effort in [Some("high"), Some(" high "), None, Some(""), Some("   ")] {
            let mut req = stream_req();
            req.reasoning_effort = effort.map(str::to_string);
            efforts.push(effort.map(str::trim).filter(|e| !e.is_empty()));
            let (tx, _rx) = mpsc::channel(8);
            client.stream_chat(req, tx).await.unwrap();
        }

        let requests = server
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert_eq!(requests.len(), efforts.len());
        for (request, effort) in requests.iter().zip(efforts) {
            let body: serde_json::Value = serde_json::from_slice(&request.body).expect("JSON body");
            match effort {
                Some(effort) => assert_eq!(
                    body.get("reasoning_effort"),
                    Some(&serde_json::json!(effort)),
                    "effort must be sent verbatim: {body}"
                ),
                None => assert!(
                    body.get("reasoning_effort").is_none(),
                    "unset/blank effort must omit the field: {body}"
                ),
            }
        }
    }

    #[tokio::test]
    async fn in_band_stream_error_aborts_with_redacted_message() {
        use tokio::sync::mpsc;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::providers::ChatEvent;

        let server = MockServer::start().await;
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
            "data: {\"error\":{\"message\":\"boom sk-secret\"}}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new("sk-secret")))
                .unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        let err = client.stream_chat(stream_req(), tx).await.unwrap_err();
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
    async fn empty_keepalive_and_empty_usage_do_not_break_stream() {
        use tokio::sync::mpsc;
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        use crate::providers::{ChatEvent, Usage};

        let server = MockServer::start().await;
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
            "data:\n\n",
            "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
            "data: {\"choices\":[],\"usage\":{}}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let client = ProviderClient::build(&cfg(&server.uri()), None).unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        client.stream_chat(stream_req(), tx).await.unwrap();
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event.unwrap());
        }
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
}
