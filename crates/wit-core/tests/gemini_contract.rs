//! Independent contract tests for Task 7 (package B): Gemini adapter.
//!
//! Written from `task-7-brief.md` and `task-7-b-contract.md`, not from the
//! implementation (package A owns `src/`). Only the public API is used:
//! `ProviderClient::build`, `ProviderClient::list_models`,
//! `ProviderClient::stream_chat`, `ChatRequest`, `ChatMessage`, `ChatRole`,
//! `ChatEvent`, `Usage`, `ProviderConfig`, `ProviderKind`, `ApiKeySource`,
//! `SecretString` and `WitError`, plus `wiremock` for the HTTP mocks. No real
//! network, no env mutation, no private Gemini types.
//!
//! Assumptions (also recorded in `task-7-b-report.md`):
//! - `base_url` carries the `/v1beta` prefix, so model listing is
//!   `GET {base}/models?pageSize=100` (paged with `pageToken`) and streaming
//!   is `POST {base}/models/{model}:streamGenerateContent?alt=sse`.
//! - Auth is the `x-goog-api-key` header; the key must never appear as a
//!   `key=` query parameter.
//! - `stream_chat(&self, req: ChatRequest, tx:
//!   tokio::sync::mpsc::Sender<wit_core::Result<ChatEvent>>)` returns
//!   `Result<()>`; per-chunk malformed JSON surfaces as the returned `Err`
//!   (`WitError::Provider` containing `malformed stream chunk`), not only as
//!   an item on the channel.
//! - The request body uses Gemini names: `"contents"` with `"role"` values
//!   `"user"`/`"model"` and `"parts": [{"text": ...}]`, system messages
//!   folded into `"systemInstruction"` (absent from `contents`), and
//!   `"generationConfig": {"maxOutputTokens": N}` with no top-level
//!   `"stream"` flag.
//! - Candidate text arrives as
//!   `{"candidates":[{"content":{"parts":[{"text":"..."}]}}]}`; usage arrives
//!   as `"usageMetadata": {"promptTokenCount": N, "candidatesTokenCount": M}`
//!   and is reported as `Usage { input_tokens, output_tokens }`.
//! - The stream always ends with exactly one `ChatEvent::Done`: Gemini sends
//!   no `[DONE]` marker, so closing the body must still yield one `Done`.
//! - An in-band `{"error":{"message":"..."}}` data chunk fails the call with
//!   `WitError::Provider` keeping the message, rather than ending with a
//!   clean `Done`.
//! - Dropping the receiver turns the next send into a cancellation `Ok(())`;
//!   the cancellation test drops it mid-flight (after the request arrives)
//!   with a delayed mock body.
//! - Every streaming/listing call has a timeout so a hung implementation
//!   fails loudly instead of hanging the suite.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::sync::mpsc;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};
use wit_core::{
    ApiKeySource, ChatEvent, ChatMessage, ChatRequest, ChatRole, ProviderClient, ProviderConfig,
    ProviderKind, SecretString, Usage, WitError,
};

/// API key sent by every test that needs one.
const TEST_KEY: &str = "test-key";
/// Every test must finish quickly; a hung implementation shows up as a
/// timeout failure instead of hanging the suite.
const STREAM_TIMEOUT: Duration = Duration::from_secs(15);

/// A provider config pointing at the mock server, with the `/v1beta` prefix
/// so streaming must POST under `/v1beta/models/...` and listing must GET
/// `/v1beta/models`.
fn gemini_cfg(server: &MockServer) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::Gemini,
        label: "contract-test".to_string(),
        base_url: format!("{}/v1beta", server.uri()),
        model: "test-model".to_string(),
        api_key: ApiKeySource::None,
        context_window: None,
        max_output_tokens: 4096,
        allow_insecure_http: false,
        headers: BTreeMap::new(),
    }
}

fn build_client(cfg: &ProviderConfig, key: Option<&str>) -> ProviderClient {
    ProviderClient::build(cfg, key.map(SecretString::new)).expect("build works")
}

fn chat_req(messages: Vec<ChatMessage>) -> ChatRequest {
    ChatRequest {
        model: "test-model".to_string(),
        messages,
        max_output_tokens: 64,
        reasoning_effort: None,
    }
}

fn user_msg(content: &str) -> ChatMessage {
    ChatMessage {
        role: ChatRole::User,
        content: content.to_string(),
    }
}

fn sse_response(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("Content-Type", "text/event-stream")
        .set_body_string(body)
}

/// The happy-path SSE body from the package brief: two candidate text parts
/// (`Hel`, `lo`) and usage (`promptTokenCount` 3, `candidatesTokenCount` 2)
/// on the second chunk. Gemini sends no `[DONE]` marker.
fn happy_body() -> String {
    concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]}}],",
        "\"usageMetadata\":{\"promptTokenCount\":3,\"candidatesTokenCount\":2}}\n\n",
    )
    .to_string()
}

/// Extract the message from an expected `WitError::Provider`, panicking with
/// the full error when another variant arrives.
fn provider_message(err: &WitError) -> &str {
    match err {
        WitError::Provider(msg) => msg,
        other => panic!("expected WitError::Provider, got {other:?}"),
    }
}

/// Run `stream_chat` with a timeout so a hung implementation fails loudly.
async fn run_stream(
    client: &ProviderClient,
    req: ChatRequest,
    tx: mpsc::Sender<wit_core::Result<ChatEvent>>,
) -> wit_core::Result<()> {
    tokio::time::timeout(STREAM_TIMEOUT, client.stream_chat(req, tx))
        .await
        .expect("stream_chat timed out")
}

/// Drain the receiver until the sender is dropped, unwrapping each item:
/// any transport of an `Err` over the channel fails the test with context.
async fn collect_ok(mut rx: mpsc::Receiver<wit_core::Result<ChatEvent>>) -> Vec<ChatEvent> {
    let mut events = Vec::new();
    while let Some(event) = rx.recv().await {
        events.push(event.expect("channel item must be Ok"));
    }
    events
}

#[tokio::test]
async fn gemini_uses_header_auth_and_never_the_query_param() {
    let server = MockServer::start().await;
    // The mock only matches when the header is present, so a client that
    // puts the key anywhere else gets a 404 and this test fails.
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .and(header("x-goog-api-key", TEST_KEY))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect("streaming works");
    let events = collect_ok(rx).await;
    assert_eq!(events.len(), 3, "happy path must yield 3 events");

    let received = server
        .received_requests()
        .await
        .expect("received requests are recorded");
    assert_eq!(received.len(), 1, "exactly one request expected");
    let query: std::collections::HashMap<String, String> =
        received[0].url.query_pairs().into_owned().collect();
    assert_eq!(
        query.get("alt").map(String::as_str),
        Some("sse"),
        "the stream URL must carry alt=sse, got: {query:?}"
    );
    assert!(
        !query.contains_key("key"),
        "the key must never appear as a query parameter, got: {query:?}"
    );
}

#[tokio::test]
async fn gemini_request_body_uses_contents_system_instruction_and_generation_config() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let req = chat_req(vec![
        ChatMessage {
            role: ChatRole::System,
            content: "be brief".to_string(),
        },
        user_msg("hi"),
        ChatMessage {
            role: ChatRole::Assistant,
            content: "prev".to_string(),
        },
    ]);
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, req, tx).await.expect("streaming works");
    drop(rx);

    let received = server
        .received_requests()
        .await
        .expect("received requests are recorded");
    assert_eq!(received.len(), 1, "exactly one request expected");
    let body: serde_json::Value = received[0].body_json().expect("request body must be JSON");

    let contents = body
        .get("contents")
        .and_then(serde_json::Value::as_array)
        .expect("contents must be an array");
    assert_eq!(contents.len(), 2, "only user/model stay in contents");
    assert!(
        contents
            .iter()
            .all(|m| m.get("role") != Some(&serde_json::json!("system"))),
        "no system role may remain in contents: {contents:?}"
    );
    assert_eq!(
        contents[0].get("role"),
        Some(&serde_json::json!("user")),
        "the user role must be sent"
    );
    assert_eq!(
        contents[0]
            .get("parts")
            .and_then(serde_json::Value::as_array)
            .and_then(|p| p.first())
            .and_then(|p| p.get("text")),
        Some(&serde_json::json!("hi")),
        "user text must ride in parts[0].text"
    );
    assert_eq!(
        contents[1].get("role"),
        Some(&serde_json::json!("model")),
        "the assistant role must map to model"
    );

    let system = body
        .get("systemInstruction")
        .expect("system messages must be folded into systemInstruction");
    let system_text = system.to_string();
    assert!(
        system_text.contains("be brief"),
        "systemInstruction must contain the system text, got: {system:?}"
    );

    assert_eq!(
        body.get("generationConfig")
            .and_then(|g| g.get("maxOutputTokens")),
        Some(&serde_json::json!(64)),
        "generationConfig.maxOutputTokens must be sent"
    );
    assert!(
        body.get("stream").is_none(),
        "no stream flag may be sent, got: {body:?}"
    );
}

#[tokio::test]
async fn gemini_streams_parts_text_and_usage() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect("streaming works");
    let events = collect_ok(rx).await;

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
        ],
        "two text parts then exactly one Done with usage (input 3, output 2)"
    );
}

#[tokio::test]
async fn gemini_lists_generate_content_models_without_the_prefix() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1beta/models"))
        .and(query_param("pageSize", "100"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "models": [
                {"name": "models/gemini-x", "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/embed", "supportedGenerationMethods": ["embedContent"]},
            ],
        })))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let models = tokio::time::timeout(STREAM_TIMEOUT, client.list_models())
        .await
        .expect("list_models timed out")
        .expect("listing works");
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["gemini-x"],
        "only generateContent models survive, with the models/ prefix stripped"
    );

    let received = server
        .received_requests()
        .await
        .expect("received requests are recorded");
    assert_eq!(received.len(), 1, "exactly one request expected");
    let query: std::collections::HashMap<String, String> =
        received[0].url.query_pairs().into_owned().collect();
    assert_eq!(
        query.get("pageSize").map(String::as_str),
        Some("100"),
        "listing must request pageSize=100, got: {query:?}"
    );
}

#[tokio::test]
async fn gemini_model_list_follows_pages_and_dedupes() {
    /// Matches the first page: `pageSize=100` with no `pageToken`.
    struct FirstPage;
    impl Match for FirstPage {
        fn matches(&self, request: &Request) -> bool {
            let query: std::collections::HashMap<String, String> =
                request.url.query_pairs().into_owned().collect();
            query.get("pageSize").map(String::as_str) == Some("100")
                && !query.contains_key("pageToken")
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1beta/models"))
        .and(FirstPage)
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "models": [
                {"name": "models/b", "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/a", "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/a", "supportedGenerationMethods": ["generateContent"]},
            ],
            "nextPageToken": "tok",
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1beta/models"))
        .and(query_param("pageSize", "100"))
        .and(query_param("pageToken", "tok"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "models": [
                {"name": "models/c", "supportedGenerationMethods": ["generateContent"]},
                {"name": "models/b", "supportedGenerationMethods": ["generateContent"]},
            ],
        })))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let models = tokio::time::timeout(STREAM_TIMEOUT, client.list_models())
        .await
        .expect("list_models timed out")
        .expect("listing works");
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c"],
        "pagination must be followed and ids sorted/deduped"
    );
}

#[tokio::test]
async fn gemini_in_band_error_aborts_without_clean_done() {
    let body = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}\n\n",
        "data: {\"error\":{\"message\":\"boom\"}}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    // The receiver stays alive: dropping it would turn the delta send into
    // a cancellation Ok(()) before the error chunk is reached.
    let (tx, _rx) = mpsc::channel(8);
    let err = run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect_err("an in-band error must fail the stream");
    let text = provider_message(&err).to_string();
    assert!(
        !text.contains(TEST_KEY),
        "must never leak the key, got: {text}"
    );
    assert!(text.contains("boom"), "must keep the message, got: {text}");
}

#[tokio::test]
async fn gemini_non_2xx_reports_status_without_key_leak() {
    const KEY: &str = "gemini-secret-key";
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .respond_with(ResponseTemplate::new(403).set_body_json(serde_json::json!({
            "error": {"message": format!("bad key {KEY}")},
        })))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(KEY));
    let (tx, _rx) = mpsc::channel(8);
    let err = run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect_err("403 must fail");
    let text = provider_message(&err).to_string();
    assert!(text.contains("403"), "must report status, got: {text}");
    assert!(!text.contains(KEY), "must never leak the key, got: {text}");
}

#[tokio::test]
async fn gemini_malformed_json_chunk_returns_provider_error() {
    let body = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"ok\"}]}}]}\n\n",
        "data: {oops}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let (tx, _rx) = mpsc::channel(8);
    let err = run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect_err("malformed JSON must fail");
    let text = provider_message(&err).to_string();
    assert!(
        text.contains("malformed stream chunk"),
        "must report a malformed stream chunk, got: {text}"
    );
}

#[tokio::test]
async fn gemini_stream_ending_after_candidate_yields_exactly_one_done() {
    // No usage, no marker: closing the body after a candidate must still
    // produce exactly one Done.
    let body = concat!(
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"Hel\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"lo\"}]}}]}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect("streaming works");
    let events = collect_ok(rx).await;

    assert_eq!(
        events,
        vec![
            ChatEvent::Delta("Hel".to_string()),
            ChatEvent::Delta("lo".to_string()),
            ChatEvent::Done { usage: None },
        ],
        "a stream ending after a candidate must end with exactly one Done"
    );
}

#[tokio::test]
async fn gemini_cancellation_by_dropping_receiver_returns_ok() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1beta/models/test-model:streamGenerateContent"))
        .respond_with(sse_response(happy_body()).set_delay(Duration::from_millis(200)))
        .mount(&server)
        .await;

    let client = build_client(&gemini_cfg(&server), Some(TEST_KEY));
    let (tx, rx) = mpsc::channel::<wit_core::Result<ChatEvent>>(8);
    // Run the stream in the background and hold the receiver only until the
    // request is in flight; the delayed mock body keeps stream_chat awaiting
    // chunks, so dropping the receiver cancels mid-stream with Ok(()),
    // never an error.
    let handle =
        tokio::spawn(async move { client.stream_chat(chat_req(vec![user_msg("hi")]), tx).await });
    let arrived = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let received = server.received_requests().await.expect("recorded");
            if !received.is_empty() {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert!(arrived.is_ok(), "the request must reach the mock server");
    drop(rx);
    let outcome = tokio::time::timeout(STREAM_TIMEOUT, handle)
        .await
        .expect("stream_chat with a dropped receiver must return")
        .expect("the spawned task must not panic");
    outcome.expect("dropping the receiver cancels the stream without error");
}
