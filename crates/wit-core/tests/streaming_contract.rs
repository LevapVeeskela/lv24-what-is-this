//! Independent contract tests for Task 5: SSE decoder and OpenAI-compatible
//! streaming.
//!
//! Written from `task-5-brief.md` and `task-5-b-contract.md`, not from the
//! implementation (package A owns `src/`). Only the public API is used:
//! `ProviderClient::build`, `ProviderClient::stream_chat`, `ChatRequest`,
//! `ChatMessage`, `ChatRole`, `ChatEvent`, `Usage`, `ProviderConfig`,
//! `ProviderKind`, `ApiKeySource`, `SecretString` and `WitError`, plus
//! `wiremock` for the HTTP mocks. No real network, no env mutation, no
//! private SSE types.
//!
//! Assumptions (also recorded in `task-5-b-report.md`):
//! - `stream_chat(&self, req: ChatRequest, tx:
//!   tokio::sync::mpsc::Sender<wit_core::Result<ChatEvent>>)` returns
//!   `Result<()>`; per-chunk malformed JSON surfaces as the returned `Err`
//!   (`WitError::Provider` containing `malformed stream chunk`), not only as
//!   an item on the channel.
//! - The request body uses OpenAI-compatible names: `"stream": true`,
//!   `"model"`, `"messages"`, `"max_tokens"`. The `ChatRole` serialization
//!   is not pinned by the brief and is not asserted here.
//! - `Usage { input_tokens, output_tokens }` maps `prompt_tokens` /
//!   `completion_tokens` from the final usage chunk.
//! - The stream always ends with exactly one `ChatEvent::Done`: usage from
//!   the final usage chunk when present, `None` when the stream ends without
//!   usage data; a `[DONE]` marker never produces a second `Done`.
//! - A comment line inside an event block is ignored. A standalone
//!   comment-only block is avoided here because the brief does not pin
//!   whether the decoder emits an empty event for it.
//! - Dropping the receiver makes `send` fail, which is not an error, so
//!   `stream_chat` still returns `Ok(())`.
//! - Tests that expect `stream_chat` to reach an in-stream condition must
//!   hold the receiver alive across the await; dropping it turns the first
//!   send into a cancellation `Ok(())`.
//! - An in-band `{"error": {...}}` data chunk fails the call with
//!   `WitError::Provider` mentioning `stream error`, rather than ending with
//!   a clean `Done`.
//! - Empty `data:` blocks are ignored by the streaming layer, and a usage
//!   chunk with an empty `usage` object does not erase previously seen
//!   counts.

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::sync::mpsc;
use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};
use wit_core::{
    ApiKeySource, ChatEvent, ChatMessage, ChatRequest, ChatRole, ProviderClient, ProviderConfig,
    ProviderKind, SecretString, Usage, WitError,
};

/// Every streaming test must finish quickly; a hung implementation shows up
/// as a timeout failure instead of hanging the suite.
const STREAM_TIMEOUT: Duration = Duration::from_secs(15);

/// A valid provider config pointing at `base_url` with no key source and no
/// extra headers.
fn mock_cfg(base_url: &str) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::OpenAiCompat,
        label: "contract-test".to_string(),
        base_url: base_url.to_string(),
        model: "test-model".to_string(),
        api_key: ApiKeySource::None,
        context_window: None,
        max_output_tokens: 4096,
        allow_insecure_http: false,
        headers: BTreeMap::new(),
    }
}

/// Config whose `base_url` includes the `/v1` version segment, so streaming
/// must POST to `/v1/chat/completions`.
fn v1_cfg(server: &MockServer) -> ProviderConfig {
    mock_cfg(&format!("{}/v1", server.uri()))
}

/// A minimal chat request; `max_output_tokens` is a distinctive value so the
/// request-body test can spot it.
fn chat_req() -> ChatRequest {
    ChatRequest {
        model: "test-model".to_string(),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            content: "hi".to_string(),
        }],
        max_output_tokens: 77,
        reasoning_effort: None,
    }
}

/// The happy-path SSE body from the brief: two deltas, a usage chunk, then
/// `[DONE]`.
fn happy_body() -> String {
    concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string()
}

fn sse_response(body: String) -> ResponseTemplate {
    ResponseTemplate::new(200)
        .insert_header("Content-Type", "text/event-stream")
        .set_body_string(body)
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

/// Matcher accepting only requests that carry no `Authorization` header.
struct NoAuthorizationHeader;

impl Match for NoAuthorizationHeader {
    fn matches(&self, request: &Request) -> bool {
        request.headers.get("authorization").is_none()
    }
}

#[tokio::test]
async fn stream_happy_path_emits_deltas_and_single_done() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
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
        "happy path must yield two deltas then exactly one Done with usage"
    );
}

#[tokio::test]
async fn stream_request_body_carries_stream_model_messages_max_tokens() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
        .await
        .expect("streaming works");
    drop(rx);

    let received = server
        .received_requests()
        .await
        .expect("received requests are recorded");
    assert_eq!(received.len(), 1, "exactly one request expected");
    let body: serde_json::Value = received[0].body_json().expect("request body must be JSON");
    assert_eq!(body.get("stream"), Some(&serde_json::json!(true)));
    assert_eq!(body.get("model"), Some(&serde_json::json!("test-model")));
    assert_eq!(body.get("max_tokens"), Some(&serde_json::json!(77)));
    let messages = body
        .get("messages")
        .and_then(serde_json::Value::as_array)
        .expect("messages must be an array");
    assert_eq!(messages.len(), 1, "one message expected");
    assert_eq!(
        messages[0].get("content"),
        Some(&serde_json::json!("hi")),
        "message content must be sent"
    );
}

#[tokio::test]
async fn stream_sends_bearer_auth_when_key_present() {
    let server = MockServer::start().await;
    // The mock only matches when the Bearer header is present, so a client
    // that omits it gets a 404 and this test fails.
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(header("Authorization", "Bearer sk-test-stream"))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), Some(SecretString::new("sk-test-stream")))
        .expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
        .await
        .expect("streaming with a key works");
    let events = collect_ok(rx).await;
    assert!(
        events.contains(&ChatEvent::Delta("Hel".to_string())),
        "expected deltas, got {events:?}"
    );
}

#[tokio::test]
async fn stream_sends_no_auth_header_without_key() {
    let server = MockServer::start().await;
    // The mock only matches when no Authorization header is present, so a
    // client that sends one gets a 404 and this test fails.
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .and(NoAuthorizationHeader)
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
        .await
        .expect("streaming without a key works");
    let events = collect_ok(rx).await;
    assert!(
        events.contains(&ChatEvent::Delta("Hel".to_string())),
        "expected deltas, got {events:?}"
    );
}

#[tokio::test]
async fn stream_handles_crlf_multiline_data_and_comments() {
    // CRLF line endings, an `event:` line (irrelevant for OpenAI parsing), a
    // comment inside the first block, and one JSON payload split across two
    // `data:` lines (joined with `\n`, still valid JSON).
    let body = concat!(
        "event: message\r\n",
        ": streaming keepalive\r\n",
        "data: {\"choices\": [\r\n",
        "data: {\"delta\": {\"content\": \"Hi\"}}]}\r\n",
        "\r\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":1,\"completion_tokens\":1}}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
        .await
        .expect("streaming works");
    let events = collect_ok(rx).await;

    assert_eq!(
        events,
        vec![
            ChatEvent::Delta("Hi".to_string()),
            ChatEvent::Done {
                usage: Some(Usage {
                    input_tokens: Some(1),
                    output_tokens: Some(1),
                }),
            },
        ],
        "CRLF/multiline/comment framing must still yield the delta and Done"
    );
}

#[tokio::test]
async fn stream_malformed_json_chunk_returns_provider_error() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {oops}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, _rx) = mpsc::channel(8);
    let err = run_stream(&client, chat_req(), tx)
        .await
        .expect_err("malformed JSON must fail");
    let text = provider_message(&err).to_string();
    assert!(
        text.contains("malformed stream chunk"),
        "must report a malformed stream chunk, got: {text}"
    );
}

#[tokio::test]
async fn stream_non_2xx_reports_status_without_key_leak() {
    const KEY: &str = "sk-contract-secret";
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(ResponseTemplate::new(401).set_body_json(serde_json::json!({
            "error": {"message": format!("bad key {KEY}")},
        })))
        .mount(&server)
        .await;

    let client =
        ProviderClient::build(&v1_cfg(&server), Some(SecretString::new(KEY))).expect("build works");
    let (tx, _rx) = mpsc::channel(8);
    let err = run_stream(&client, chat_req(), tx)
        .await
        .expect_err("401 must fail");
    let text = provider_message(&err).to_string();
    assert!(text.contains("401"), "must report status, got: {text}");
    assert!(!text.contains(KEY), "must never leak the key, got: {text}");
}

#[tokio::test]
async fn stream_cancellation_by_dropping_receiver_returns_ok() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(happy_body()))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel::<wit_core::Result<ChatEvent>>(1);
    drop(rx);
    run_stream(&client, chat_req(), tx)
        .await
        .expect("dropping the receiver cancels the stream without error");
}

#[tokio::test]
async fn stream_ending_without_done_marker_still_yields_one_done() {
    // No usage chunk and no `[DONE]`; the closing stream must still produce
    // exactly one `Done` (without usage).
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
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
        "a stream ending without [DONE] must still end with exactly one Done"
    );
}

#[tokio::test]
async fn stream_in_band_error_object_returns_provider_error() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
        "data: {\"error\":{\"message\":\"boom\"}}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    // The receiver must stay alive: dropping it would turn the delta send
    // into a cancellation Ok(()) before the error chunk is reached.
    let (tx, _rx) = mpsc::channel(8);
    let err = run_stream(&client, chat_req(), tx)
        .await
        .expect_err("an in-band error object must fail the stream");
    let text = provider_message(&err).to_string();
    assert!(
        text.contains("stream error"),
        "must report a stream error, got: {text}"
    );
    assert!(text.contains("boom"), "must keep the message, got: {text}");
}

#[tokio::test]
async fn stream_empty_data_block_is_ignored() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
        "data:\n\n",
        "data: {\"choices\":[{\"delta\":{\"content\":\"lo\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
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
        "an empty data block between deltas must not disturb the stream"
    );
}

#[tokio::test]
async fn stream_usage_object_does_not_erase_counts() {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hel\"}}]}\n\n",
        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":2}}\n\n",
        "data: {\"choices\":[],\"usage\":{}}\n\n",
        "data: [DONE]\n\n",
    )
    .to_string();
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(body))
        .mount(&server)
        .await;

    let client = ProviderClient::build(&v1_cfg(&server), None).expect("build works");
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx)
        .await
        .expect("streaming works");
    let events = collect_ok(rx).await;

    assert_eq!(
        events,
        vec![
            ChatEvent::Delta("Hel".to_string()),
            ChatEvent::Done {
                usage: Some(Usage {
                    input_tokens: Some(3),
                    output_tokens: Some(2),
                }),
            },
        ],
        "an empty usage object must not erase previously seen counts"
    );
}

#[tokio::test]
async fn all_adapters_cancel_while_waiting_for_headers() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .respond_with(sse_response(happy_body()).set_delay(Duration::from_secs(10)))
        .expect(3)
        .mount(&server)
        .await;
    let mut receivers = Vec::new();
    let mut tasks = tokio::task::JoinSet::new();
    for kind in [
        ProviderKind::OpenAiCompat,
        ProviderKind::Anthropic,
        ProviderKind::Gemini,
    ] {
        let mut cfg = v1_cfg(&server);
        cfg.kind = kind;
        let client = ProviderClient::build(&cfg, None).unwrap();
        let (tx, rx) = mpsc::channel(8);
        receivers.push(rx);
        tasks.spawn(async move { client.stream_chat(chat_req(), tx).await });
    }
    // Prove that all requests are in flight before cancellation, not merely
    // that the adapters skip requests with an already closed receiver.
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if server.received_requests().await.unwrap().len() == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("all adapters must reach the provider");
    drop(receivers);
    tokio::time::timeout(Duration::from_secs(2), async {
        while let Some(result) = tasks.join_next().await {
            result.unwrap().unwrap();
        }
    })
    .await
    .expect("closed receivers must interrupt pending HTTP requests");
}

#[tokio::test]
async fn split_openai_usage_does_not_erase_previous_counts() {
    let server = MockServer::start().await;
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\n",
        "data: {\"usage\":{\"prompt_tokens\":17}}\n\n",
        "data: {\"usage\":{\"completion_tokens\":5}}\n\n",
        "data: [DONE]"
    );
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(body.to_string()))
        .mount(&server)
        .await;
    let client = ProviderClient::build(&v1_cfg(&server), None).unwrap();
    let (tx, rx) = mpsc::channel(8);
    run_stream(&client, chat_req(), tx).await.unwrap();
    assert_eq!(
        collect_ok(rx).await,
        vec![
            ChatEvent::Delta("ok".to_string()),
            ChatEvent::Done {
                usage: Some(Usage {
                    input_tokens: Some(17),
                    output_tokens: Some(5)
                })
            }
        ]
    );
}

#[tokio::test]
async fn streaming_usage_is_explicit_and_default_shape_unchanged() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/v1/chat/completions"))
        .respond_with(sse_response(happy_body()))
        .expect(2)
        .mount(&server)
        .await;
    let base = ProviderClient::build(&v1_cfg(&server), None).unwrap();
    for client in [base.clone(), base.with_stream_usage()] {
        let (tx, rx) = mpsc::channel(8);
        run_stream(&client, chat_req(), tx).await.unwrap();
        assert!(matches!(
            collect_ok(rx).await.last(),
            Some(ChatEvent::Done { usage: Some(_) })
        ));
    }
    let requests = server.received_requests().await.unwrap();
    let plain: serde_json::Value = requests[0].body_json().unwrap();
    let opted: serde_json::Value = requests[1].body_json().unwrap();
    assert!(plain.get("stream_options").is_none());
    assert_eq!(
        opted["stream_options"],
        serde_json::json!({"include_usage":true})
    );
}
