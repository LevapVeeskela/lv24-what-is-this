//! Gemini provider: model listing and streaming chat.

use std::collections::BTreeMap;

use tokio::sync::mpsc;

use crate::config::ProviderConfig;
use crate::error::{Result, WitError};
use crate::providers::ModelInfo;
use crate::providers::http;
use crate::providers::sse::SseEvent;
use crate::providers::{ChatEvent, ChatRequest, ChatRole, Usage};
use crate::secrets::SecretString;

/// Maximum number of model-listing pages followed via `nextPageToken`.
const MAX_LIST_PAGES: usize = 10;

/// Gemini (`gemini`) provider client.
#[derive(Debug, Clone)]
pub struct GeminiProvider {
    base_url: String,
    key: Option<SecretString>,
    headers: BTreeMap<String, String>,
    client: reqwest::Client,
}

impl GeminiProvider {
    /// Create a client for `cfg` with the already-resolved `key`.
    pub fn new(cfg: &ProviderConfig, key: Option<SecretString>) -> Result<Self> {
        Ok(Self {
            base_url: http::normalize_base_url(&cfg.base_url).to_string(),
            key,
            headers: cfg.headers.clone(),
            client: http::provider_http_client(cfg)?,
        })
    }

    /// Apply Gemini auth: `x-goog-api-key` only when a non-empty key was
    /// resolved. The key never goes into the URL query string.
    fn apply_auth(&self, request: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.key {
            Some(key) if !key.expose().is_empty() => request.header("x-goog-api-key", key.expose()),
            _ => request,
        }
    }

    /// One bounded native tool round; no tools are executed by this adapter.
    pub async fn tool_round(
        &self,
        dialogue: &mut super::tool_calls::ToolDialogue,
    ) -> Result<super::tool_calls::ToolRound> {
        use super::tool_calls::native::{Protocol, send};
        dialogue.require_protocol(Protocol::Gemini)?;
        let body = dialogue.body()?;
        let mut url = url::Url::parse(&format!("{}/models", self.base_url))
            .map_err(|_| WitError::Provider("invalid Gemini base URL".into()))?;
        url.path_segments_mut()
            .map_err(|_| WitError::Provider("invalid Gemini model URL".into()))?
            .push(&format!("{}:generateContent", dialogue.model_id()));
        let request = self.apply_auth(self.client.post(url).json(&body));
        let request = http::apply_headers(request, &self.headers)?;
        dialogue.accept_native(send(request).await?)
    }

    /// List models via `GET {base}/models?pageSize=100`.
    ///
    /// Follows `nextPageToken`, capped at 10 pages. Keeps models whose
    /// `supportedGenerationMethods` contains `generateContent`; strips the
    /// `models/` name prefix. Model ids are sorted and deduplicated.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        let mut ids: Vec<String> = Vec::new();
        let mut page_token: Option<String> = None;
        for _ in 0..MAX_LIST_PAGES {
            let mut url = url::Url::parse(&format!("{}/models", self.base_url))
                .map_err(|error| WitError::Provider(format!("invalid base URL: {error}")))?;
            url.query_pairs_mut().append_pair("pageSize", "100");
            if let Some(token) = &page_token {
                url.query_pairs_mut().append_pair("pageToken", token);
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
                    .get("models")
                    .and_then(serde_json::Value::as_array)
                    .map(|entries| {
                        entries
                            .iter()
                            .filter_map(|entry| {
                                let name = entry.get("name")?.as_str()?;
                                let generates = entry
                                    .get("supportedGenerationMethods")?
                                    .as_array()?
                                    .iter()
                                    .any(|method| method.as_str() == Some("generateContent"));
                                if !generates {
                                    return None;
                                }
                                Some(name.strip_prefix("models/").unwrap_or(name).to_string())
                            })
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default(),
            );
            match parsed
                .get("nextPageToken")
                .and_then(serde_json::Value::as_str)
            {
                Some(token) if !token.is_empty() => page_token = Some(token.to_string()),
                _ => break,
            }
        }
        ids.sort();
        ids.dedup();
        // Gemini's model listing carries no reasoning-effort metadata:
        // report no dynamic levels rather than an invented ladder.
        Ok(ids
            .into_iter()
            .map(|id| ModelInfo {
                id,
                reasoning_efforts: Vec::new(),
            })
            .collect())
    }

    /// Stream a chat completion via
    /// `POST {base}/models/{model}:streamGenerateContent?alt=sse`.
    ///
    /// Sends `x-goog-api-key` only when a non-empty key was resolved; the
    /// key never appears in the URL. All `System` messages are concatenated
    /// (`\n\n`) into `systemInstruction` (omitted when empty); `contents`
    /// carries only `user`/`model` roles with `generationConfig` holding
    /// `maxOutputTokens` (no OpenAI-style `stream` flag). Each
    /// `candidates[].content.parts[].text` string becomes a
    /// [`ChatEvent::Delta`]; `usageMetadata` counts merge into the single
    /// [`ChatEvent::Done`] sent at EOF (Gemini sends no `[DONE]` marker).
    /// An in-band `{"error": …}` payload aborts with a redacted
    /// `WitError::Provider`. A dropped receiver cancels the stream and is
    /// `Ok(())`.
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
        let mut url = url::Url::parse(&format!("{}/models", self.base_url))
            .map_err(|error| WitError::Provider(format!("invalid base URL: {error}")))?;
        {
            let mut segments = url.path_segments_mut().map_err(|()| {
                WitError::Provider("invalid base URL: cannot append path".to_string())
            })?;
            segments.push(&format!("{}:streamGenerateContent", req.model));
        }
        url.query_pairs_mut().append_pair("alt", "sse");
        let system = req
            .messages
            .iter()
            .filter(|message| message.role == ChatRole::System)
            .map(|message| message.content.as_str())
            .collect::<Vec<_>>()
            .join("\n\n");
        let contents: Vec<serde_json::Value> = req
            .messages
            .iter()
            .filter(|message| message.role != ChatRole::System)
            .map(|message| {
                serde_json::json!({
                    "role": gemini_role_name(message.role),
                    "parts": [{"text": message.content}],
                })
            })
            .collect();
        let mut body = serde_json::json!({
            "contents": contents,
            "generationConfig": {"maxOutputTokens": req.max_output_tokens},
        });
        if !system.is_empty() {
            body["systemInstruction"] = serde_json::json!({"parts": [{"text": system}]});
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
        while let Some(events) = stream.next_batch(self.key.as_ref()).await? {
            for event in events {
                if handle_stream_event(&event, &tx, &mut usage, self.key.as_ref()).await? {
                    return Ok(());
                }
            }
        }
        if tx.send(Ok(ChatEvent::Done { usage })).await.is_err() {
            // Receiver dropped: cancellation, not an error.
        }
        Ok(())
    }
}

/// Gemini content role for a [`ChatRole`].
///
/// `System` never reaches the wire (it is folded into
/// `systemInstruction`); the fallback keeps the mapping total.
fn gemini_role_name(role: ChatRole) -> &'static str {
    match role {
        ChatRole::System => "user",
        ChatRole::User => "user",
        ChatRole::Assistant => "model",
    }
}

/// Merge token counts from a stream-chunk `usageMetadata` into `usage`.
///
/// Each count is updated only when present, so earlier values are never
/// erased by a later chunk (including `"usageMetadata": {}`).
fn merge_usage(payload: &serde_json::Value, usage: &mut Option<Usage>) {
    let Some(counts) = payload.get("usageMetadata") else {
        return;
    };
    if !counts.is_object() {
        return;
    }
    let current = usage.clone().unwrap_or(Usage {
        input_tokens: None,
        output_tokens: None,
    });
    let mut merged = current.clone();
    let mut seen = current.input_tokens.is_some() || current.output_tokens.is_some();
    if let Some(value) = counts
        .get("promptTokenCount")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
    {
        merged.input_tokens = Some(value);
        seen = true;
    }
    if let Some(value) = counts
        .get("candidatesTokenCount")
        .and_then(serde_json::Value::as_u64)
        .and_then(|value| u32::try_from(value).ok())
    {
        merged.output_tokens = Some(value);
        seen = true;
    }
    if seen {
        *usage = Some(merged);
    }
}

/// In-band stream error message (`{"error": {"message": …}}` or
/// `{"error": "…"}`), matching the Gemini `Status` payload shape.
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

/// Process one SSE event: an in-band `error` payload aborts with
/// `WitError::Provider`; otherwise each
/// `candidates[].content.parts[].text` string becomes a `Delta` and any
/// `usageMetadata` is remembered for the final `Done`. Empty data blocks
/// (stray keepalives) are skipped; Gemini sends no `[DONE]`, so the single
/// `Done` is emitted by the caller at EOF.
///
/// Returns `Ok(true)` when streaming must stop: the receiver was dropped
/// (cancellation, not an error).
async fn handle_stream_event(
    event: &SseEvent,
    tx: &mpsc::Sender<Result<ChatEvent>>,
    usage: &mut Option<Usage>,
    key: Option<&SecretString>,
) -> Result<bool> {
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
    merge_usage(&payload, usage);
    if let Some(candidates) = payload
        .get("candidates")
        .and_then(serde_json::Value::as_array)
    {
        for candidate in candidates {
            let parts = candidate
                .get("content")
                .and_then(|content| content.get("parts"))
                .and_then(serde_json::Value::as_array);
            let Some(parts) = parts else { continue };
            for part in parts {
                if let Some(text) = part.get("text").and_then(serde_json::Value::as_str)
                    && !text.is_empty()
                    && tx
                        .send(Ok(ChatEvent::Delta(text.to_string())))
                        .await
                        .is_err()
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::{ApiKeySource, ProviderKind};
    use crate::providers::{ChatEvent, ChatMessage, ProviderClient};

    fn cfg(server_uri: &str) -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::Gemini,
            label: "test".to_string(),
            base_url: format!("{server_uri}/v1beta"),
            model: "gemini-x".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    fn stream_req() -> ChatRequest {
        ChatRequest {
            model: "gemini-x".to_string(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                content: "hi".to_string(),
            }],
            max_output_tokens: 64,
            reasoning_effort: None,
        }
    }

    #[tokio::test]
    async fn gemini_uses_header_auth_and_never_the_query_param() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        /// Matches only when `alt=sse` is present and no `key` query
        /// parameter leaks the API key into the URL.
        struct HeaderAuthOnly;

        impl Match for HeaderAuthOnly {
            fn matches(&self, request: &Request) -> bool {
                let pairs: Vec<(String, String)> = request
                    .url
                    .query_pairs()
                    .map(|(k, v)| (k.into_owned(), v.into_owned()))
                    .collect();
                pairs.iter().any(|(k, v)| k == "alt" && v == "sse")
                    && !pairs.iter().any(|(k, _)| k == "key")
                    && !request.url.query().unwrap_or_default().contains("key=")
            }
        }

        let server = MockServer::start().await;
        let sse_body = "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}]}}]}\n\n";
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
            .and(header("x-goog-api-key", "test-key"))
            .and(HeaderAuthOnly)
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .expect(1)
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new("test-key")))
                .unwrap();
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
                ChatEvent::Done { usage: None },
            ]
        );
    }

    #[tokio::test]
    async fn gemini_lists_generate_content_models_without_the_prefix() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .and(header("x-goog-api-key", "test-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    {"name": "models/gemini-x", "supportedGenerationMethods": ["generateContent"]},
                    {"name": "models/embed", "supportedGenerationMethods": ["embedContent"]},
                ],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new("test-key")))
                .unwrap();
        let models = client.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gemini-x"]
        );
    }

    #[tokio::test]
    async fn gemini_streams_parts_text_and_usage() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let sse_body = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}\n\n",
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]}}],",
            "\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2}}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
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
    async fn gemini_list_follows_next_page_token() {
        use wiremock::matchers::{method, path, query_param};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        /// Matches only requests without a `pageToken` query parameter, so
        /// the first-page mock does not shadow the second-page mock.
        struct NoPageToken;

        impl Match for NoPageToken {
            fn matches(&self, request: &Request) -> bool {
                !request
                    .url
                    .query_pairs()
                    .any(|(name, _)| name == "pageToken")
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .and(query_param("pageSize", "100"))
            .and(NoPageToken)
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    {"name": "models/gemini-b", "supportedGenerationMethods": ["generateContent"]},
                ],
                "nextPageToken": "tok",
            })))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .and(query_param("pageSize", "100"))
            .and(query_param("pageToken", "tok"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    {"name": "models/gemini-a", "supportedGenerationMethods": ["generateContent", "countTokens"]},
                    {"name": "models/no-methods"},
                ],
            })))
            .expect(1)
            .mount(&server)
            .await;
        let provider = GeminiProvider::new(&cfg(&server.uri()), None).unwrap();
        let models = provider.list_models().await.unwrap();
        // Sorted, deduped; entries without `supportedGenerationMethods`
        // cannot be confirmed for `generateContent` and are excluded.
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gemini-a", "gemini-b"]
        );
    }

    #[tokio::test]
    async fn empty_key_sends_no_goog_header() {
        use wiremock::matchers::{method, path};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        struct NoGoogHeader;

        impl Match for NoGoogHeader {
            fn matches(&self, request: &Request) -> bool {
                request.headers.get("x-goog-api-key").is_none()
            }
        }

        let server = MockServer::start().await;
        // Only matches when no `x-goog-api-key` header is present, so
        // sending the header for an empty key yields a 404 and fails.
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .and(NoGoogHeader)
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    {"name": "models/gemini-x", "supportedGenerationMethods": ["generateContent"]},
                ],
            })))
            .mount(&server)
            .await;
        let provider =
            GeminiProvider::new(&cfg(&server.uri()), Some(SecretString::new(""))).unwrap();
        let models = provider.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["gemini-x"]
        );
    }

    #[tokio::test]
    async fn gemini_stream_error_payload_is_redacted() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        let sse_body = concat!(
            "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}]}}]}\n\n",
            "data: {\"error\":{\"code\":400,\"message\":\"boom test-key\",\"status\":\"INVALID_ARGUMENT\"}}\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let provider =
            GeminiProvider::new(&cfg(&server.uri()), Some(SecretString::new("test-key"))).unwrap();
        let (tx, mut rx) = mpsc::channel(8);
        let err = provider.stream_chat(stream_req(), tx).await.unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("stream error"),
            "must name the failure: {text}"
        );
        assert!(text.contains("boom"), "must keep the message: {text}");
        assert!(
            !text.contains("test-key"),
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
    async fn gemini_malformed_stream_chunk_errors() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("data: not-json\n\n"),
            )
            .mount(&server)
            .await;
        let provider = GeminiProvider::new(&cfg(&server.uri()), None).unwrap();
        let (tx, _rx) = mpsc::channel(8);
        let err = provider.stream_chat(stream_req(), tx).await.unwrap_err();
        assert!(
            err.to_string().contains("malformed stream chunk"),
            "unexpected error: {err}"
        );
    }

    #[tokio::test]
    async fn gemini_dropped_receiver_is_cancellation_not_error() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(
                        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hi\"}]}}]}\n\n",
                    ),
            )
            .mount(&server)
            .await;
        let provider = GeminiProvider::new(&cfg(&server.uri()), None).unwrap();
        let (tx, rx) = mpsc::channel(8);
        drop(rx);
        provider.stream_chat(stream_req(), tx).await.unwrap();
    }

    #[tokio::test]
    async fn gemini_request_body_uses_model_roles_and_system_instruction() {
        use wiremock::matchers::{method, path};
        use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};

        struct GeminiBody;

        impl Match for GeminiBody {
            fn matches(&self, request: &Request) -> bool {
                let body: serde_json::Value = match serde_json::from_slice(&request.body) {
                    Ok(body) => body,
                    Err(_) => return false,
                };
                // No OpenAI-style `stream` flag.
                if body.get("stream").is_some() {
                    return false;
                }
                if body.get("generationConfig") != Some(&serde_json::json!({"maxOutputTokens": 64}))
                {
                    return false;
                }
                if body.get("systemInstruction")
                    != Some(&serde_json::json!({"parts": [{"text": "sys"}]}))
                {
                    return false;
                }
                match body.get("contents").and_then(|c| c.as_array()) {
                    Some(contents) => {
                        contents.len() == 2
                            && contents[0].get("role") == Some(&serde_json::json!("user"))
                            && contents[0].get("parts")
                                == Some(&serde_json::json!([{"text": "hi"}]))
                            && contents[1].get("role") == Some(&serde_json::json!("model"))
                            && contents[1].get("parts")
                                == Some(&serde_json::json!([{"text": "yo"}]))
                    }
                    None => false,
                }
            }
        }

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
            .and(GeminiBody)
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("data: {}\n\n"),
            )
            .expect(1)
            .mount(&server)
            .await;
        let provider = GeminiProvider::new(&cfg(&server.uri()), None).unwrap();
        let req = ChatRequest {
            model: "gemini-x".to_string(),
            messages: vec![
                ChatMessage {
                    role: ChatRole::System,
                    content: "sys".to_string(),
                },
                ChatMessage {
                    role: ChatRole::User,
                    content: "hi".to_string(),
                },
                ChatMessage {
                    role: ChatRole::Assistant,
                    content: "yo".to_string(),
                },
            ],
            max_output_tokens: 64,
            reasoning_effort: None,
        };
        let (tx, mut rx) = mpsc::channel(8);
        provider.stream_chat(req, tx).await.unwrap();
        let mut events = Vec::new();
        while let Some(event) = rx.recv().await {
            events.push(event.unwrap());
        }
        // Empty `{}` payload: no text, no usage — exactly one `Done`.
        assert_eq!(events, vec![ChatEvent::Done { usage: None }]);
    }

    #[tokio::test]
    async fn gemini_never_sends_reasoning_effort() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1beta/models/gemini-x:streamGenerateContent"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string("data: {}\n\n"),
            )
            .mount(&server)
            .await;
        let provider = GeminiProvider::new(&cfg(&server.uri()), None).unwrap();
        let mut req = stream_req();
        // Gemini controls reasoning through `generationConfig.thinkingConfig`;
        // the OpenAI-style field must never be sent.
        req.reasoning_effort = Some("high".to_string());
        let (tx, mut rx) = mpsc::channel(8);
        provider.stream_chat(req, tx).await.unwrap();
        while rx.recv().await.is_some() {}
        let requests = server
            .received_requests()
            .await
            .expect("request recording is enabled");
        assert_eq!(requests.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&requests[0].body).expect("JSON body");
        assert!(
            body.get("reasoning_effort").is_none(),
            "gemini bodies must not carry reasoning_effort: {body}"
        );
        assert!(
            body.get("generationConfig").is_some(),
            "generationConfig stays intact: {body}"
        );
    }

    #[tokio::test]
    async fn provider_client_builds_and_dispatches_gemini() {
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/v1beta/models"))
            .and(header("x-goog-api-key", "test-key"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "models": [
                    {"name": "models/b", "supportedGenerationMethods": ["generateContent"]},
                    {"name": "models/a", "supportedGenerationMethods": ["generateContent"]},
                ],
            })))
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&cfg(&server.uri()), Some(SecretString::new("test-key")))
                .unwrap();
        assert!(matches!(client, ProviderClient::Gemini(_)));
        let models = client.list_models().await.unwrap();
        assert_eq!(
            models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
            ["a", "b"]
        );
    }
}
