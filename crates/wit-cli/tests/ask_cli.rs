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
fn ndjson_stream_is_versioned_and_excludes_reasoning_and_context_bodies() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let target = home.work_file("a.txt", "PRIVATE_CONTEXT_FIXTURE");
    let proxy = MockProvider::start();
    proxy.mount(
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0),
    );
    let body = format!(
        "data: {{\"choices\":[{{\"delta\":{{\"reasoning_content\":\"PRIVATE_REASONING\"}}}}]}}\n\n{}",
        chat_sse(&["Hello\n", "world"], Some((3, 2)))
    );
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(ResponseTemplate::new(200).set_body_string(body))
            .expect(1),
    );
    let out = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .env("HTTP_PROXY", proxy.base_uri())
        .env("HTTPS_PROXY", proxy.base_uri())
        .env("ALL_PROXY", proxy.base_uri())
        .env("NO_PROXY", "")
        .args(ask_args(&target, &["--ndjson"]))
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(!text.contains("PRIVATE_"));
    let records: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(
        records
            .iter()
            .map(|r| r["type"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["start", "delta", "delta", "done"]
    );
    assert!(records.iter().all(|r| r["version"] == 1));
    assert_eq!(records[0]["provider"], "openai");
    assert_eq!(records[0]["context"]["files"][0]["path"], "a.txt");
    assert_eq!(records[1]["text"], "Hello\n");
    assert_eq!(records[2]["text"], "world");
    assert_eq!(records[3]["usage"]["output_tokens"], 2);
}

#[test]
fn ndjson_partial_stream_has_no_done_on_error() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let target = home.work_file("a.txt", "context");
    mock.mount(
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_string(concat!(
                "data: {\"choices\":[{\"delta\":{\"content\":\"part\"}}]}\n\n",
                "data: {\"error\":{\"message\":\"failed\"}}\n\n"
            )))
            .expect(1),
    );
    let out = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &["--ndjson"]))
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(4));
    let records: Vec<Value> = String::from_utf8(out.stdout)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(records.len(), 2);
    assert_eq!(records[1]["text"], "part");
    assert!(String::from_utf8_lossy(&out.stderr).contains("failed"));
    home.cmd()
        .args(ask_args(&target, &["--ndjson", "--json"]))
        .assert()
        .code(2)
        .stdout("");
}

#[test]
fn oversized_question_fails_before_provider_request() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    home.write_config(&format!("version = 1\n[providers.openai]\nkind = \"openai_compat\"\nlabel = \"Mock\"\nbase_url = \"{}/v1\"\nmodel = \"m\"\napi_key = \"none\"\ncontext_window = 2048\nmax_output_tokens = 512\n",mock.base_uri()));
    let target = home.work_file("a.txt", "fixture");
    mock.mount(
        Mock::given(method("POST"))
            .respond_with(ResponseTemplate::new(500))
            .expect(0),
    );
    home.cmd()
        .args(["ask", "--provider", "openai", "-q", &"x".repeat(6000)])
        .arg(target)
        .assert()
        .code(3)
        .stdout("")
        .stderr(predicate::str::contains("exceed the provider window"));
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
fn ask_nonexistent_path_exits_3_and_names_it() {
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
        Some(3),
        "a missing selection is a config error (exit 3, symmetric with `open`), got {:?}: {}",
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
    assert!(
        stderr.contains("does not exist"),
        "stderr must say the path does not exist, got: {stderr}"
    );
}

#[test]
fn ask_plain_warns_when_context_is_truncated() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    // A tiny total byte budget forces the file block to be cut at a line
    // boundary; the provider still runs and the answer is unaffected.
    home.write_config(&format!(
        "default_provider = \"openai\"\n\
         \n\
         [context]\n\
         max_file_bytes = 131072\n\
         max_total_bytes = 400\n\
         max_files = 500\n\
         use_gitignore = true\n\
         follow_symlinks = false\n\
         skip_secret_files = true\n\
         extra_ignore = [\".git\", \"node_modules\", \".venv\", \"target\", \"dist\", \"build\"]\n\
         \n\
         [providers.openai]\n\
         kind = \"openai_compat\"\n\
         label = \"Mock\"\n\
         base_url = \"{}/v1\"\n\
         model = \"gpt-x\"\n\
         api_key = \"env:{KEY_ENV}\"\n",
        mock.base_uri()
    ));
    let target = home.work_file(
        "big.txt",
        &"a line of text that will not fit the tiny budget\n".repeat(200),
    );
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["Hello"], None)),
            ),
    );

    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &[]))
        .output()
        .expect("run ask with a truncated context");
    assert!(
        output.status.success(),
        "a truncated selection succeeds with a warning: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    // stdout stays pure answer text: exactly the answer plus one newline.
    assert_eq!(
        output.stdout,
        b"Hello\n",
        "stdout must stay pure answer text, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        stderr.lines().count(),
        1,
        "plain ask must print exactly one summary line, got:\n{stderr}"
    );
    assert!(
        stderr.starts_with("warn: context: "),
        "the summary must name the context outcome, got: {stderr}"
    );
    assert!(
        stderr.contains("1 truncated"),
        "the summary must count the truncated file, got: {stderr}"
    );
    assert!(
        stderr.contains("--json"),
        "the warning must point at --json for per-file details, got: {stderr}"
    );
    assert!(
        !stderr.contains("model budget"),
        "no misleading model-budget wording, got: {stderr}"
    );

    // `--json` carries the same accounting but never the stderr warning.
    let json = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(ask_args(&target, &["--json"]))
        .output()
        .expect("run ask --json with a truncated context");
    assert!(
        json.status.success(),
        "ask --json must succeed: {}",
        String::from_utf8_lossy(&json.stderr)
    );
    assert!(
        json.stderr.is_empty(),
        "--json must not print the summary, got: {}",
        String::from_utf8_lossy(&json.stderr)
    );
    let value: Value = serde_json::from_str(String::from_utf8_lossy(&json.stdout).trim())
        .expect("stdout must parse as one JSON object");
    assert_eq!(value["context"]["truncated"], true);
}

#[test]
fn ask_plain_summary_reports_skip_only_context() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    // `max_files = 1` drops the other two text files (TooManyFiles) without
    // truncating any file body: the summary must name the cap, not a budget.
    home.write_config(&format!(
        "default_provider = \"openai\"\n\
         \n\
         [context]\n\
         max_file_bytes = 131072\n\
         max_total_bytes = 1048576\n\
         max_files = 1\n\
         use_gitignore = true\n\
         follow_symlinks = false\n\
         skip_secret_files = true\n\
         extra_ignore = [\".git\", \"node_modules\", \".venv\", \"target\", \"dist\", \"build\"]\n\
         \n\
         [providers.openai]\n\
         kind = \"openai_compat\"\n\
         label = \"Mock\"\n\
         base_url = \"{}/v1\"\n\
         model = \"gpt-x\"\n\
         api_key = \"env:{KEY_ENV}\"\n",
        mock.base_uri()
    ));
    let a = home.work_file("a.txt", "first");
    let b = home.work_file("b.txt", "second");
    let c = home.work_file("c.txt", "third");
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["Hello"], None)),
            ),
    );

    let mut args = ask_args(&a, &[]);
    args.push(b.to_string_lossy().into_owned());
    args.push(c.to_string_lossy().into_owned());
    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(args)
        .output()
        .expect("run ask with a skip-only context");
    assert!(
        output.status.success(),
        "a skip-only selection succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"Hello\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("1 included"), "{stderr}");
    assert!(stderr.contains("2 skipped (too_many_files 2)"), "{stderr}");
    assert!(!stderr.contains("model budget"), "{stderr}");
}

#[test]
fn ask_plain_summary_groups_skip_reasons() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    mock_openai(&home, &mock);
    let included = home.work_file("a.txt", "visible");
    let secret = home.work_file(".env", "TOKEN=topsecret\n");
    let binary = home.work_file("blob.bin", "before\0after");
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["Hello"], None)),
            ),
    );

    let mut args = ask_args(&included, &[]);
    args.push(secret.to_string_lossy().into_owned());
    args.push(binary.to_string_lossy().into_owned());
    let output = home
        .cmd()
        .env(KEY_ENV, KEY_VALUE)
        .args(args)
        .output()
        .expect("run ask with grouped skip reasons");
    assert!(
        output.status.success(),
        "a mixed selection with one included file succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(output.stdout, b"Hello\n");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(stderr.lines().count(), 1, "{stderr}");
    assert!(stderr.contains("1 included"), "{stderr}");
    assert!(
        stderr.contains("2 skipped (binary 1, secret 1)"),
        "reasons must be grouped in label order, got: {stderr}"
    );
}

#[test]
fn ask_invalid_extra_ignore_glob_exits_3() {
    let home = TestHome::new();
    home.write_config(
        "default_provider = \"local\"\n\
         \n\
         [context]\n\
         max_file_bytes = 131072\n\
         max_total_bytes = 1048576\n\
         max_files = 500\n\
         use_gitignore = true\n\
         follow_symlinks = false\n\
         skip_secret_files = true\n\
         extra_ignore = [\"[bad\"]\n\
         \n\
         [providers.local]\n\
         kind = \"openai_compat\"\n\
         label = \"Local\"\n\
         base_url = \"http://127.0.0.1:11434/v1\"\n\
         model = \"m\"\n\
         api_key = \"none\"\n",
    );
    let target = home.work_file("a.txt", "hello");

    let output = home
        .cmd()
        .args(ask_args_for("local", &target, &[]))
        .output()
        .expect("run ask with an invalid extra_ignore glob");
    assert!(!output.status.success(), "invalid glob must fail");
    assert_eq!(
        output.status.code(),
        Some(3),
        "an invalid config glob is a config error, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stdout.is_empty(),
        "errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("extra_ignore"), "{stderr}");
}

#[test]
fn ask_missing_path_matrix_exits_3() {
    let home = TestHome::new();
    home.write_local_provider("local");
    let existing = home.work_file("ok.txt", "hello");
    let missing_abs = home.root().join("nope-absolute.txt");
    let mut multi = ask_args_for("local", &existing, &[]);
    multi.push(missing_abs.to_string_lossy().into_owned());
    let cases: Vec<(Vec<String>, &str)> = vec![
        (
            ask_args_for("local", std::path::Path::new("nope-relative.txt"), &[]),
            "nope-relative.txt",
        ),
        (
            ask_args_for("local", &missing_abs, &[]),
            "nope-absolute.txt",
        ),
        (multi, "nope-absolute.txt"),
        (
            ask_args_for("local", &missing_abs, &["--json"]),
            "nope-absolute.txt",
        ),
    ];

    for (args, name) in cases {
        let output = home
            .cmd()
            .current_dir(home.root())
            .args(&args)
            .output()
            .expect("run ask with a missing path");
        assert_eq!(
            output.status.code(),
            Some(3),
            "missing path {name} must exit 3, got {:?}: {}",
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
            stderr.contains(name),
            "stderr must name {name}, got: {stderr}"
        );
        assert!(
            stderr.contains("does not exist"),
            "stderr must say the path does not exist, got: {stderr}"
        );
    }
}
