//! Independent contract tests for Task 6 (package B): Anthropic adapter.
//!
//! Written from `task-6-brief.md` and `task-6-b-contract.md`, not from the
//! implementation (package A owns `src/`). Only the public API is used:
//! `ProviderClient::build`, `ProviderClient::list_models`,
//! `ProviderClient::stream_chat`, `ChatRequest`, `ChatMessage`, `ChatRole`,
//! `ChatEvent`, `Usage`, `ProviderConfig`, `ProviderKind`, `ApiKeySource`,
//! `SecretString` and `WitError`, plus `wiremock` for the HTTP mocks. No real
//! network, no env mutation, no private Anthropic types.
//!
//! Assumptions (also recorded in `task-6-b-report.md`):
//! - `base_url` carries the `/v1` prefix, so model listing is
//!   `GET {base}/models?limit=100` (paged with `after_id`) and streaming is
//!   `POST {base}/messages`.
//! - `stream_chat(&self, req: ChatRequest, tx:
//!   tokio::sync::mpsc::Sender<wit_core::Result<ChatEvent>>)` returns
//!   `Result<()>`; per-chunk malformed JSON surfaces as the returned `Err`
//!   (`WitError::Provider` containing `malformed stream chunk`), not only as
//!   an item on the channel.
//! - The request body uses Anthropic names: `"model"`, `"max_tokens"`,
//!   `"stream": true`, `"messages"` with `"role"`/`"content"`, and one
//!   concatenated `"system"` string. The separator used to concatenate
//!   multiple system messages is not pinned by the brief, so tests assert
//!   containment of each part rather than an exact separator.
//! - Usage from `message_start` (`input_tokens`) and `message_delta`
//!   (`output_tokens`) is combined into the single final `Done`, per the
//!   package brief (`input 3, output 2`).
//! - The stream always ends with exactly one `ChatEvent::Done`: `message_stop`
//!   ends the stream immediately (trailing events ignored), and a body that
//!   ends without `message_stop` still yields one `Done` on close.
//! - An in-band `event: error` data chunk fails the call with
//!   `WitError::Provider` keeping the message, rather than ending with a
//!   clean `Done`.
//! - Dropping the receiver turns the next send into a cancellation `Ok(())`;
//!   the cancellation test drops it mid-flight (after the request arrives)
//!   per the package brief's "do not drop before [the call]".
//! - Every streaming test has a timeout so a hung implementation fails
//!   loudly instead of hanging the suite.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::sync::mpsc;
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};
use wit_core::{
    ApiKeySource, ChatEvent, ChatMessage, ChatRequest, ChatRole, ProviderClient, ProviderConfig,
    ProviderKind, SecretString, Usage, WitError,
};

/// API key sent by every streaming test that needs one.
const TEST_KEY: &str = "test-key";
/// Anthropic API version header the adapter must send.
const ANTHROPIC_VERSION: &str = "2023-06-01";
/// Every streaming test must finish quickly; a hung implementation shows up
/// as a timeout failure instead of hanging the suite.
const STREAM_TIMEOUT: Duration = Duration::from_secs(15);

/// A provider config pointing at the mock server, with the `/v1` prefix so
/// streaming must POST to `/v1/messages` and listing must GET `/v1/models`.
fn anthropic_cfg(server: &MockServer) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::Anthropic,
        label: "contract-test".to_string(),
        base_url: format!("{}/v1", server.uri()),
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

/// The happy-path SSE body from the package brief: `message_start` with
/// input usage 3, a `content_block_delta` with text `Hi`, a `message_delta`
/// with output usage 2, then `message_stop`.
fn happy_body() -> String {
    concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":3}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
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
async fn anthropic_sends_api_key_and_version_and_streams_text_deltas() {
    let server = MockServer::start().await;
    // The mock only matches when both headers are present, so a client that
    // omits either gets a 404 and this test fails.
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .and(header("x-api-key", TEST_KEY))
        .and(header("anthropic-version", ANTHROPIC_VERSION))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
    let req = chat_req(vec![
        ChatMessage {
            role: ChatRole::System,
            content: "sys-a".to_string(),
        },
        ChatMessage {
            role: ChatRole::System,
            content: "sys-b".to_string(),
        },
        user_msg("hi"),
        ChatMessage {
            role: ChatRole::Assistant,
            content: "prev".to_string(),
        },
    ]);
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, req, tx).await.expect("streaming works");
    let events = collect_ok(rx).await;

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
        ],
        "happy path must yield the delta then exactly one Done with combined usage"
    );

    let received = server
        .received_requests()
        .await
        .expect("received requests are recorded");
    assert_eq!(received.len(), 1, "exactly one request expected");
    let body: serde_json::Value = received[0].body_json().expect("request body must be JSON");
    assert_eq!(body.get("stream"), Some(&serde_json::json!(true)));
    assert_eq!(body.get("model"), Some(&serde_json::json!("test-model")));
    assert_eq!(body.get("max_tokens"), Some(&serde_json::json!(64)));
    let system = body
        .get("system")
        .and_then(serde_json::Value::as_str)
        .expect("system messages must be concatenated into one system string");
    assert!(
        system.contains("sys-a") && system.contains("sys-b"),
        "system must contain every system message, got: {system:?}"
    );
    let messages = body
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .expect("messages must be an array");
    assert_eq!(messages.len(), 2, "only user/assistant stay in messages");
    assert!(
        messages
            .iter()
            .all(|m| m.get("role") != Some(&serde_json::json!("system"))),
        "no system role may remain in messages: {messages:?}"
    );
    assert_eq!(
        messages[0].get("content"),
        Some(&serde_json::json!("hi")),
        "user message must be sent"
    );
    assert_eq!(
        messages[1].get("content"),
        Some(&serde_json::json!("prev")),
        "assistant message must be sent"
    );
}

#[tokio::test]
async fn anthropic_model_list_follows_pagination() {
    /// Matches the first page: `limit=100` with no `after_id`.
    struct FirstPage;
    impl Match for FirstPage {
        fn matches(&self, request: &Request) -> bool {
            let query: std::collections::HashMap<String, String> =
                request.url.query_pairs().into_owned().collect();
            query.get("limit").map(String::as_str) == Some("100") && !query.contains_key("after_id")
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(FirstPage)
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "a"}],
            "has_more": true,
            "last_id": "a",
        })))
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
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
    let models = tokio::time::timeout(STREAM_TIMEOUT, client.list_models())
        .await
        .expect("list_models timed out")
        .expect("listing works");
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["a", "b"],
        "pagination must collect both pages in order"
    );

    let received = server
        .received_requests()
        .await
        .expect("received requests are recorded");
    assert_eq!(received.len(), 2, "exactly two requests expected");
    let second_query: std::collections::HashMap<String, String> =
        received[1].url.query_pairs().into_owned().collect();
    assert_eq!(
        second_query.get("after_id").map(String::as_str),
        Some("a"),
        "the second request must carry after_id=a"
    );
}

#[tokio::test]
async fn anthropic_request_without_system_messages_has_no_system_field() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect("streaming works");
    drop(rx);

    let received = server
        .received_requests()
        .await
        .expect("received requests are recorded");
    assert_eq!(received.len(), 1, "exactly one request expected");
    let body: serde_json::Value = received[0].body_json().expect("request body must be JSON");
    assert!(
        body.get("system").is_none(),
        "no system field without system messages, got: {body:?}"
    );
    let messages = body
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .expect("messages must be an array");
    assert_eq!(messages.len(), 1, "one message expected");
    assert_eq!(
        messages[0].get("role"),
        Some(&serde_json::json!("user")),
        "the user role must be sent"
    );
}

#[tokio::test]
async fn anthropic_in_band_error_aborts_without_clean_done() {
    let body = concat!(
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
        "event: error\n",
        "data: {\"type\":\"error\",\"error\":{\"message\":\"boom\"}}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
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
async fn anthropic_non_2xx_reports_status_without_key_leak() {
    const KEY: &str = "sk-anthropic-secret";
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": {"message": format!("bad key {KEY}")},
        })))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(KEY));
    let (tx, _rx) = mpsc::channel(8);
    let err = run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect_err("401 must fail");
    let text = provider_message(&err).to_string();
    assert!(text.contains("401"), "must report status, got: {text}");
    assert!(!text.contains(KEY), "must never leak the key, got: {text}");
}

#[tokio::test]
async fn anthropic_malformed_json_chunk_returns_provider_error() {
    let body = concat!(
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"ok\"}}\n\n",
        "data: {oops}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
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
async fn anthropic_message_stop_ends_stream_with_exactly_one_done() {
    // A delta after message_stop must be ignored: the stop ends the stream.
    let body = concat!(
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":2}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"IGNORED\"}}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect("streaming works");
    let events = collect_ok(rx).await;

    let done_count = events
        .iter()
        .filter(|e| matches!(e, ChatEvent::Done { .. }))
        .count();
    assert_eq!(done_count, 1, "exactly one Done expected, got: {events:?}");
    assert!(
        !events.contains(&ChatEvent::Delta("IGNORED".to_string())),
        "events after message_stop must be ignored, got: {events:?}"
    );
    assert_eq!(
        events.first(),
        Some(&ChatEvent::Delta("Hi".to_string())),
        "the delta before the stop must be kept"
    );
}

#[tokio::test]
async fn anthropic_stream_ending_without_stop_still_yields_one_done() {
    // No message_stop and no usage: closing the stream must still produce
    // exactly one Done.
    let body = concat!(
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hi\"}}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(vec![user_msg("hi")]), tx)
        .await
        .expect("streaming works");
    let events = collect_ok(rx).await;

    assert_eq!(
        events,
        vec![
            ChatEvent::Delta("Hi".to_string()),
            ChatEvent::Done { usage: None },
        ],
        "a stream ending without message_stop must still end with exactly one Done"
    );
}

#[tokio::test]
async fn anthropic_cancellation_by_dropping_receiver_returns_ok() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/messages"))
        .respond_with(sse_response(happy_body()).set_delay(Duration::from_millis(200)))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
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

#[tokio::test]
async fn anthropic_model_ids_are_sorted_and_deduped() {
    /// Matches the first page: `limit=100` with no `after_id`.
    struct FirstPage;
    impl Match for FirstPage {
        fn matches(&self, request: &Request) -> bool {
            let query: std::collections::HashMap<String, String> =
                request.url.query_pairs().into_owned().collect();
            query.get("limit").map(String::as_str) == Some("100") && !query.contains_key("after_id")
        }
    }

    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(FirstPage)
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "b"}, {"id": "a"}, {"id": "a"}],
            "has_more": true,
            "last_id": "b",
        })))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(query_param("limit", "100"))
        .and(query_param("after_id", "b"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "data": [{"id": "c"}, {"id": "b"}],
            "has_more": false,
        })))
        .mount(&server)
        .await;

    let client = build_client(&anthropic_cfg(&server), Some(TEST_KEY));
    let models = tokio::time::timeout(STREAM_TIMEOUT, client.list_models())
        .await
        .expect("list_models timed out")
        .expect("listing works");
    assert_eq!(
        models.iter().map(|m| m.id.as_str()).collect::<Vec<_>>(),
        ["a", "b", "c"],
        "model ids must be sorted and deduplicated"
    );
}
