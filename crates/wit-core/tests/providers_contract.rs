//! Independent contract tests for Task 4: provider presets, HTTP client
//! and OpenAI-compatible model listing.
//!
//! Written from `task-4-brief.md` and `task-4-b-contract.md`, not from the
//! implementation (package A owns `src/`). The exact interfaces under test
//! are: `presets()`, `preset(id)`, `ProviderPreset { id, label, kind,
//! base_url, local, key_env, context_window, max_output_tokens }`,
//! `ModelInfo { id }`, `ProviderClient::build`, `ProviderClient::list_models`,
//! `ProviderClient::stream_chat`, `ChatRequest`, `ChatMessage`, `ChatRole`,
//! and `WitError::Provider`.
//!
//! Assumptions (also recorded in `task-4-b-report.md`):
//! - `presets() -> &'static [ProviderPreset]` and
//!   `preset(id: &str) -> Option<&'static ProviderPreset>` are re-exported
//!   from the `wit_core` root.
//! - `ProviderPreset` exposes public fields `id: &'static str`,
//!   `base_url: &'static str`, `local: bool`,
//!   `key_env: Option<&'static str>`, `context_window: u32` and
//!   `max_output_tokens: u32`.
//! - `ProviderClient::build(cfg: &ProviderConfig, key: Option<SecretString>)`
//!   returns `Result<ProviderClient>`; `list_models(&self)` returns
//!   `Result<Vec<ModelInfo>>` with `ModelInfo { id: String }`.
//! - `stream_chat(&self, req: ChatRequest, tx:
//!   tokio::sync::mpsc::Sender<Result<ChatEvent>>)` returns `Result<()>`.
//! - `ChatRequest { model: String, messages: Vec<ChatMessage>,
//!   max_output_tokens: u32 }`, `ChatMessage { role: ChatRole, content:
//!   String }`, `ChatRole::{System, User, Assistant}`.
//! - `list_models` issues `GET {base_url}/models` with no double slash when
//!   `base_url` ends in `/`, sends `Authorization: Bearer <key>` only when a
//!   key is given, and forwards configured `ProviderConfig::headers`.
//! - Non-2xx responses surface as `WitError::Provider` containing the status
//!   code, with any occurrence of the key replaced by `<redacted>`, and the
//!   body capped at 8 KiB.
//! - `custom` preset: empty base URL, `key_env == None`. The brief does not
//!   pin its `local` flag or `context_window`, so neither is asserted here.
//! - Per-preset `kind` values are not pinned by the brief and are not
//!   asserted here.

use std::collections::{BTreeMap, HashSet};

use wiremock::matchers::{header, method, path};
use wiremock::{Match, Mock, MockServer, Request, ResponseTemplate};
use wit_core::{
    ApiKeySource, ChatMessage, ChatRequest, ChatRole, ProviderClient, ProviderConfig, ProviderKind,
    SecretString, WitError, preset, presets,
};

/// A valid provider config pointing at `base_url`, suitable for mutation by
/// the HTTP-layer tests.
fn mock_cfg(base_url: &str) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::OpenAiCompat,
        label: "contract-test".to_string(),
        base_url: base_url.to_string(),
        model: "test-model".to_string(),
        api_key: ApiKeySource::None,
        context_window: None,
        max_output_tokens: 4096,
        headers: BTreeMap::new(),
    }
}

/// Config whose `base_url` includes the `/v1` version segment, so
/// `list_models` must request `GET /v1/models`.
fn v1_cfg(server: &MockServer) -> ProviderConfig {
    mock_cfg(&format!("{}/v1", server.uri()))
}

/// Extract the message from an expected `WitError::Provider`, panicking with
/// the full error when another variant arrives.
fn provider_message(err: &WitError) -> &str {
    match err {
        WitError::Provider(msg) => msg,
        other => panic!("expected WitError::Provider, got {other:?}"),
    }
}

/// Matcher accepting only requests that carry no `Authorization` header.
struct NoAuthorizationHeader;

impl Match for NoAuthorizationHeader {
    fn matches(&self, request: &Request) -> bool {
        request.headers.get("authorization").is_none()
    }
}

fn models_body() -> serde_json::Value {
    serde_json::json!({"data": [{"id": "m2"}, {"id": "m1"}, {"id": "m2"}]})
}

#[test]
fn presets_cover_hosted_local_and_custom() {
    let ids: Vec<_> = presets().iter().map(|p| p.id).collect();
    // Required by the package brief, plus the extra hosted ids from the full
    // brief's preset data table.
    for id in [
        "openai",
        "anthropic",
        "gemini",
        "openrouter",
        "groq",
        "mistral",
        "deepseek",
        "xai",
        "together",
        "fireworks",
        "ollama",
        "lm-studio",
        "vllm",
        "llama-cpp",
        "custom",
    ] {
        assert!(ids.contains(&id), "missing preset {id}");
    }
    assert!(preset("ollama").unwrap().local);
    assert!(!preset("openai").unwrap().local);
}

#[test]
fn presets_have_unique_ids() {
    let ids: Vec<_> = presets().iter().map(|p| p.id).collect();
    let unique: HashSet<_> = ids.iter().collect();
    assert_eq!(ids.len(), unique.len(), "duplicate preset ids: {ids:?}");
}

#[test]
fn presets_use_the_brief_base_urls() {
    let cases = [
        ("openai", "https://api.openai.com/v1"),
        ("anthropic", "https://api.anthropic.com/v1"),
        ("gemini", "https://generativelanguage.googleapis.com/v1beta"),
        ("openrouter", "https://openrouter.ai/api/v1"),
        ("groq", "https://api.groq.com/openai/v1"),
        ("mistral", "https://api.mistral.ai/v1"),
        ("deepseek", "https://api.deepseek.com/v1"),
        ("xai", "https://api.x.ai/v1"),
        ("together", "https://api.together.xyz/v1"),
        ("fireworks", "https://api.fireworks.ai/inference/v1"),
        ("ollama", "http://127.0.0.1:11434/v1"),
        ("lm-studio", "http://127.0.0.1:1234/v1"),
        ("vllm", "http://127.0.0.1:8000/v1"),
        ("llama-cpp", "http://127.0.0.1:8080/v1"),
        ("custom", ""),
    ];
    for (id, base_url) in cases {
        let found = preset(id).unwrap_or_else(|| panic!("missing preset {id}"));
        assert_eq!(found.base_url, base_url, "wrong base_url for {id}");
    }
}

#[test]
fn presets_distinguish_hosted_and_local_budgets() {
    for id in ["openai", "openrouter", "groq"] {
        let found = preset(id).unwrap_or_else(|| panic!("missing preset {id}"));
        assert!(!found.local, "{id} must not be local");
        assert_eq!(found.context_window, 128_000, "{id} context window");
        assert_eq!(found.max_output_tokens, 4096, "{id} max output tokens");
    }
    for id in ["ollama", "lm-studio", "vllm", "llama-cpp"] {
        let found = preset(id).unwrap_or_else(|| panic!("missing preset {id}"));
        assert!(found.local, "{id} must be local");
        assert_eq!(found.context_window, 32_768, "{id} context window");
        assert_eq!(found.max_output_tokens, 4096, "{id} max output tokens");
    }
}

#[test]
fn presets_key_env_present_for_hosted_absent_for_local_and_custom() {
    for id in ["openai", "anthropic", "gemini", "openrouter", "groq"] {
        let found = preset(id).unwrap_or_else(|| panic!("missing preset {id}"));
        assert!(
            found.key_env.is_some(),
            "{id} must name a key env var, got None"
        );
    }
    for id in ["ollama", "lm-studio", "vllm", "llama-cpp", "custom"] {
        let found = preset(id).unwrap_or_else(|| panic!("missing preset {id}"));
        assert_eq!(found.key_env, None, "{id} must not name a key env var");
    }
}

#[test]
fn preset_returns_none_for_unknown_id() {
    assert!(preset("no-such-preset").is_none());
}

#[tokio::test]
async fn openai_lists_models_sorted_and_deduped_with_bearer() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("Authorization", "Bearer sk-test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(models_body()))
        .mount(&server)
        .await;

    let cfg = v1_cfg(&server);
    let client =
        ProviderClient::build(&cfg, Some(SecretString::new("sk-test"))).expect("build works");
    let models = client.list_models().await.expect("listing works");
    let ids: Vec<_> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["m1", "m2"]);
}

#[tokio::test]
async fn openai_sends_no_auth_header_without_key() {
    let server = MockServer::start().await;
    // The mock only matches when no Authorization header is present, so a
    // client that sends one gets a 404 and this test fails.
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(NoAuthorizationHeader)
        .respond_with(ResponseTemplate::new(200).set_body_json(models_body()))
        .mount(&server)
        .await;

    let cfg = v1_cfg(&server);
    let client = ProviderClient::build(&cfg, None).expect("build works");
    let models = client
        .list_models()
        .await
        .expect("listing without a key works");
    assert_eq!(models.len(), 2);
}

#[tokio::test]
async fn openai_forwards_configured_headers() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .and(header("x-org", "test"))
        .respond_with(ResponseTemplate::new(200).set_body_json(models_body()))
        .mount(&server)
        .await;

    let mut cfg = v1_cfg(&server);
    cfg.headers.insert("x-org".to_string(), "test".to_string());
    let client = ProviderClient::build(&cfg, None).expect("build works");
    let models = client
        .list_models()
        .await
        .expect("configured headers are forwarded");
    assert_eq!(models.len(), 2);
}

#[tokio::test]
async fn openai_tolerates_trailing_slash_in_base_url() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(200).set_body_json(models_body()))
        .mount(&server)
        .await;

    let cfg = mock_cfg(&format!("{}/v1/", server.uri()));
    let client = ProviderClient::build(&cfg, None).expect("build works");
    let models = client
        .list_models()
        .await
        .expect("trailing slash must not produce a double slash");
    assert_eq!(models.len(), 2);
}

#[tokio::test]
async fn http_error_redacts_key_and_reports_status() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(
            ResponseTemplate::new(401)
                .set_body_json(serde_json::json!({"error": {"message": "bad key sk-secret"}})),
        )
        .mount(&server)
        .await;

    let cfg = v1_cfg(&server);
    let client =
        ProviderClient::build(&cfg, Some(SecretString::new("sk-secret"))).expect("build works");
    let err = client.list_models().await.expect_err("401 must fail");
    let text = err.to_string();
    assert!(text.contains("401"), "must report status: {text}");
    assert!(text.contains("bad key"), "must keep message: {text}");
    assert!(
        !text.contains("sk-secret"),
        "must redact the key, got: {text}"
    );
}

#[tokio::test]
async fn http_error_body_is_capped() {
    let server = MockServer::start().await;
    Mock::given(method("GET"))
        .and(path("/v1/models"))
        .respond_with(ResponseTemplate::new(500).set_body_string("e".repeat(200_000)))
        .mount(&server)
        .await;

    let cfg = v1_cfg(&server);
    let client = ProviderClient::build(&cfg, None).expect("build works");
    let err = client.list_models().await.expect_err("500 must fail");
    let text = err.to_string();
    assert!(
        text.len() < 9000,
        "error body must be capped at ~8 KiB, got {} chars",
        text.len()
    );
}

#[test]
fn build_rejects_anthropic_and_gemini_as_not_implemented() {
    for (kind, id) in [
        (ProviderKind::Anthropic, "anthropic"),
        (ProviderKind::Gemini, "gemini"),
    ] {
        let base = preset(id)
            .unwrap_or_else(|| panic!("missing preset {id}"))
            .base_url
            .to_string();
        let mut cfg = mock_cfg(&base);
        cfg.kind = kind;
        let err = ProviderClient::build(&cfg, None)
            .expect_err(&format!("{id} adapter must be unimplemented in task 4"));
        assert_eq!(
            provider_message(&err),
            "adapter not implemented",
            "wrong message for {id}"
        );
    }
}

#[tokio::test]
async fn stream_chat_returns_not_implemented() {
    let server = MockServer::start().await;
    let cfg = v1_cfg(&server);
    let client = ProviderClient::build(&cfg, None).expect("build works");
    let req = ChatRequest {
        model: "test-model".to_string(),
        messages: vec![ChatMessage {
            role: ChatRole::User,
            content: "hi".to_string(),
        }],
        max_output_tokens: 4096,
    };
    let (tx, _rx) = tokio::sync::mpsc::channel(8);
    let err = client
        .stream_chat(req, tx)
        .await
        .expect_err("streaming is not implemented in task 4");
    assert!(
        err.to_string().to_lowercase().contains("not implemented"),
        "wrong streaming error: {err}"
    );
}
