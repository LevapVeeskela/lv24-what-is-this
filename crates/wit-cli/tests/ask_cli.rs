//! One-shot `ask` contract tests (Tasks 13+14 package B, ask half).
//!
//! Written from `task-14-brief.md`, not from the implementation. Isolation is
//! via `WIT_CONFIG_DIR` plus controlled child-process `env:` key values;
//! answers come from [`common::MockProvider`] loopback SSE servers — no real
//! network, never the real keychain.
//!
//! Advisor pins applied here: exact exit map (config 3, provider 4, no
//! usable context 5); stdout purity (plain mode prints exactly the answer
//! plus one newline; `--json` prints exactly one object, no delta text
//! outside it; stderr empty on success); errors on stderr, never stdout, and
//! never echoing key values.
//!
//! Assumptions (see the package-B report):
//! - A missing cloud key is a `Secret`-class error (exit 4) naming the
//!   `what-is-this setup` hint with empty stdout (advisor contract ruling).

mod common;

use common::{MockProvider, TestHome, chat_sse};
use predicates::prelude::*;
use serde_json::Value;
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Mock, ResponseTemplate};

const KEY_ENV: &str = "WIT_TEST_API_KEY";
const KEY_VALUE: &str = "sk-test-fake-secret-value";

fn mock_openai(home: &TestHome, mock: &MockProvider) {
    home.write_mock_provider(
        "openai",
        &format!("{}/v1", mock.base_uri()),
        "gpt-x",
        KEY_ENV,
    );
}

fn ask_args_for(provider: &str, target: &std::path::Path, extra: &[&str]) -> Vec<String> {
    let mut args = vec![
        "ask".to_string(),
        "-q".to_string(),
        "What is this?".to_string(),
        "--provider".to_string(),
        provider.to_string(),
    ];
    args.extend(extra.iter().map(ToString::to_string));
    args.push(target.to_string_lossy().into_owned());
    args
}

fn ask_args(target: &std::path::Path, extra: &[&str]) -> Vec<String> {
    ask_args_for("openai", target, extra)
}

#[test]
fn ask_streams_plain_text_to_stdout() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let target = home.work_file("a.txt", "hello context");
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["Hello"], None)),
            ),
    );

    home.cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &[]))
        .assert()
        .success()
        .stdout(predicate::str::diff("Hello\n"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn ask_json_stdout_is_exactly_one_object() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let target = home.work_file("a.txt", "hello context");
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["Hello"], Some((3, 2)))),
            ),
    );

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &["--json"]))
        .output()
        .expect("run ask --json");
    assert!(
        output.status.success(),
        "ask --json must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "success must not log to stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // Exactly one JSON object: a full parse of the trimmed stdout, with
    // braces proving no delta text leaked outside it.
    let stdout = String::from_utf8_lossy(&output.stdout);
    let trimmed = stdout.trim();
    assert!(
        trimmed.starts_with('{') && trimmed.ends_with('}'),
        "stdout must be exactly one object, got:\n{stdout}"
    );
    let value: Value = serde_json::from_str(trimmed).expect("stdout must parse as one JSON object");

    assert_eq!(value["version"], 1, "json must carry version 1");
    assert_eq!(value["provider"], "openai");
    assert_eq!(value["model"], "gpt-x");
    assert_eq!(value["answer"], "Hello");
    assert_eq!(value["usage"]["input_tokens"], 3);
    assert_eq!(value["usage"]["output_tokens"], 2);
    let files = value["context"]["files"]
        .as_array()
        .expect("context.files must be an array");
    assert_eq!(files.len(), 1, "one file selected, got: {files:?}");
    let path = files[0]["path"].as_str().expect("file path is a string");
    assert!(
        path.ends_with("a.txt"),
        "file entry must name a.txt, got: {path}"
    );
    assert_eq!(files[0]["bytes"], 13);
    assert_eq!(files[0]["included_bytes"], 13);
    assert_eq!(files[0]["status"], "included");
    assert!(value["context"]["total_bytes"].is_number());
    assert!(value["context"]["estimated_tokens"].is_number());
    assert!(value["context"]["truncated"].is_boolean());
}

#[test]
fn ask_secret_only_selection_exits_5() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    // `.env` matches the secret-name globs: the only selected file is
    // skipped, so no usable context remains.
    let target = home.work_file(".env", "SECRET=topsecret\n");

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &[]))
        .output()
        .expect("run ask");
    assert!(!output.status.success(), "secret-only selection must fail");
    assert_eq!(
        output.status.code(),
        Some(5),
        "no usable context must exit 5, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!output.stderr.is_empty(), "stderr must explain the failure");
}

#[test]
fn ask_provider_error_exits_4_and_does_not_leak_the_key() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let target = home.work_file("a.txt", "hello context");
    let live_key = "sk-live-secret-999";
    // 500 body echoes the key: the CLI must surface the status/message
    // while redacting the secret.
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(500).set_body_json(serde_json::json!({
                "error": {"message": format!("bad key {live_key}")}
            }))),
    );

    let output = home
        .cmd()
        .env(KEY_ENV, live_key)
        .args(ask_args(&target, &[]))
        .output()
        .expect("run ask");
    assert!(!output.status.success(), "provider 500 must fail");
    assert_eq!(
        output.status.code(),
        Some(4),
        "provider failure must exit 4, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("500"),
        "stderr must name the status, got: {stderr}"
    );
    assert!(
        !stderr.contains(live_key),
        "stderr must never leak the key, got: {stderr}"
    );
}

#[test]
fn ask_missing_cloud_key_hints_setup() {
    let home = TestHome::new();
    // Cloud provider whose env key is absent.
    home.write_mock_provider(
        "openai",
        "https://api.example.com/v1",
        "gpt-x",
        "WIT_TEST_MISSING_KEY_XYZ",
    );
    let target = home.work_file("a.txt", "hello context");

    let output = home
        .cmd()
        .env_remove("WIT_TEST_MISSING_KEY_XYZ")
        .args(ask_args(&target, &[]))
        .output()
        .expect("run ask");
    assert!(!output.status.success(), "ask with no key must fail");
    assert_eq!(
        output.status.code(),
        Some(4),
        "missing cloud key is a secret error and must exit 4, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("what-is-this setup"),
        "stderr must hint at `what-is-this setup`, got: {stderr}"
    );
}

#[test]
fn ask_invalid_config_exits_3() {
    let home = TestHome::new();
    home.write_config("default_provider = \"ghost\"\n");
    let target = home.work_file("a.txt", "hello context");

    let output = home
        .cmd()
        .args(ask_args(&target, &[]))
        .output()
        .expect("run ask");
    assert!(
        !output.status.success(),
        "ask with an invalid config must fail"
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "config failure must exit 3, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn ask_without_paths_is_a_usage_error() {
    let home = TestHome::new();

    // `paths` is required (`num_args(1..)`, `value_name = "PATH"`): clap
    // rejects the invocation before any config is loaded, so no fixture
    // is needed.
    let output = home
        .cmd()
        .args(["ask", "-q", "What is this?"])
        .output()
        .expect("run ask without paths");
    assert!(!output.status.success(), "ask without paths must fail");
    assert_eq!(
        output.status.code(),
        Some(2),
        "missing paths must exit 2, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "usage errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("PATH"),
        "stderr must name the required PATH argument, got: {stderr}"
    );
}

#[test]
fn ask_provider_flag_selects_the_other_provider() {
    let mock_a = MockProvider::start();
    let mock_b = MockProvider::start();
    let home = TestHome::new();
    // Two providers, default A. Only B serves chat: if the CLI used the
    // default instead of `--provider b`, the request would 404 and fail.
    home.write_config(&format!(
        r#"
default_provider = "a"

[providers.a]
kind = "openai_compat"
label = "A"
base_url = "{}/v1"
model = "gpt-a"
api_key = "env:{KEY_ENV}"

[providers.b]
kind = "openai_compat"
label = "B"
base_url = "{}/v1"
model = "gpt-b"
api_key = "env:{KEY_ENV}"
"#,
        mock_a.base_uri(),
        mock_b.base_uri()
    ));
    let target = home.work_file("a.txt", "hello context");
    mock_b.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["answer-b"], None)),
            ),
    );

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args_for("b", &target, &["--json"]))
        .output()
        .expect("run ask --provider b --json");
    assert!(
        output.status.success(),
        "ask --provider b must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
        .expect("stdout must parse as one JSON object");
    assert_eq!(value["provider"], "b");
    assert_eq!(value["model"], "gpt-b");
    assert_eq!(value["answer"], "answer-b");
}

#[test]
fn ask_model_flag_overrides_the_request_and_the_report() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let target = home.work_file("a.txt", "hello context");
    // The mock only matches when the request actually sends model "other",
    // so a hit proves the flag reached the wire; the JSON report must agree.
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_string_contains("\"model\":\"other\""))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["model-other"], None)),
            ),
    );

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &["--model", "other", "--json"]))
        .output()
        .expect("run ask --model other --json");
    assert!(
        output.status.success(),
        "ask --model other must succeed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let value: Value = serde_json::from_str(String::from_utf8_lossy(&output.stdout).trim())
        .expect("stdout must parse as one JSON object");
    assert_eq!(value["model"], "other");
    assert_eq!(value["answer"], "model-other");
}

#[test]
fn ask_partial_output_is_kept_but_the_command_still_fails() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let target = home.work_file("a.txt", "hello context");
    // One SSE delta, then an in-band stream error (no [DONE]): the CLI has
    // already printed the delta, then must fail with the error on stderr.
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(concat!(
                        "data: {\"choices\":[{\"delta\":{\"content\":\"partial-text\"}}]}\n\n",
                        "data: {\"error\":{\"message\":\"boom mid-stream\"}}\n\n",
                    )),
            ),
    );

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &[]))
        .output()
        .expect("run ask");
    assert!(!output.status.success(), "mid-stream error must fail");
    assert_eq!(
        output.status.code(),
        Some(4),
        "stream failure must exit 4, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    // The partial delta stays on stdout with no trailing newline (the final
    // newline only prints on Done); the error goes to stderr alone.
    assert_eq!(
        output.stdout,
        b"partial-text",
        "stdout must be exactly the partial text, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("boom mid-stream"),
        "stderr must carry the stream error, got: {stderr}"
    );
}

#[test]
fn ask_nonexistent_path_exits_1_and_names_it() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    // Never created on disk.
    let missing = home.root().join("work").join("nope.txt");

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&missing, &[]))
        .output()
        .expect("run ask");
    assert!(
        !output.status.success(),
        "ask with a missing path must fail"
    );
    assert_eq!(
        output.status.code(),
        Some(1),
        "unreadable path must exit 1, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("nope.txt"),
        "stderr must name the missing path, got: {stderr}"
    );
}
