//! MCP stdio contract tests (Task 16, package B).
//!
//! Written from `task-16-brief.md`, not from the server implementation.
//! Each test spawns the standalone `what-is-this-mcp` binary with
//! `--config <temp config>` and drives newline-delimited JSON-RPC over
//! stdio with a 10 s timeout per read.
//!
//! The shared [`Session`] reader enforces the stdout-purity rule for every
//! test: each stdout line must parse as a JSON-RPC 2.0 object, otherwise the
//! test fails (no log or progress lines on stdout; diagnostics belong on
//! stderr, which is inherited so failures are visible with `--nocapture`).
//!
//! Assumptions (see the package-B report):
//! - The binary accepts `--config <FILE>` and otherwise discovers paths.
//! - Tool outputs are single `{"type": "text", "text": ...}` content blocks;
//!   `wit_context_preview` returns an object with `roots`, `files`, `tree`,
//!   `total_bytes`, `estimated_tokens`, `truncated` and never file contents
//!   or absolute paths.
//! - Tool-level failures come back as `result` with `isError: true`, never a
//!   JSON-RPC `error` member. That includes malformed tool arguments: rmcp
//!   3.12 converts argument deserialization failures into a tool result whose
//!   text starts with `failed to deserialize parameters:`.
//! - No `wiremock` in this crate's dev-dependencies (and `Cargo.toml` is
//!   outside this package's zone), so the optional live `wit_ask` check is
//!   covered by asserting a clean provider/config tool error instead.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::timeout;

/// Max time to wait for a single stdout line from the server.
const READ_TIMEOUT: Duration = Duration::from_secs(10);

/// Exact tool set the server must expose (brief step 3).
const EXPECTED_TOOLS: [&str; 4] = [
    "wit_ask",
    "wit_list_providers",
    "wit_list_models",
    "wit_context_preview",
];

/// Isolated fixture: a temp dir holding a `config.toml` and `a.txt`.
struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    target: PathBuf,
}

/// Provider [`Fixture::two_providers`] assertions below must match this TOML.
const TWO_PROVIDERS_TOML: &str = "version = 1\n\
     default_provider = \"ollama\"\n\
     \n\
     [providers.ollama]\n\
     kind = \"openai_compat\"\n\
     label = \"Ollama\"\n\
     base_url = \"http://127.0.0.1:11434/v1\"\n\
     model = \"qwen3:8b\"\n\
     api_key = \"none\"\n\
     \n\
     [providers.openai]\n\
     kind = \"openai_compat\"\n\
     label = \"OpenAI\"\n\
     base_url = \"https://api.openai.com/v1\"\n\
     model = \"gpt-4o-mini\"\n\
     api_key = \"env:WIT_TEST_UNSET_KEY\"\n";

impl Fixture {
    /// Temp dir with `config_toml` plus a marker `a.txt`.
    fn with_config(config_toml: &str) -> Self {
        let dir = tempfile::tempdir().expect("create temp dir");
        let config = dir.path().join("config.toml");
        std::fs::write(&config, config_toml).expect("write temp config");
        let target = dir.path().join("a.txt");
        std::fs::write(&target, Self::MARKER).expect("write a.txt fixture");
        Self {
            dir,
            config,
            target,
        }
    }

    /// Empty config (`version = 1`, no providers) plus a marker `a.txt`.
    fn empty_config() -> Self {
        Self::with_config("version = 1\n")
    }

    /// One local plus one cloud provider; `default_provider = "ollama"`.
    /// `WIT_TEST_UNSET_KEY` must stay unset (see [`spawn`]).
    fn two_providers() -> Self {
        Self::with_config(TWO_PROVIDERS_TOML)
    }

    /// A single local provider whose base URL is a dead loopback endpoint.
    fn dead_provider(port: u16) -> Self {
        Self::with_config(&format!(
            "version = 1\n\
             default_provider = \"dead\"\n\
             \n\
             [providers.dead]\n\
             kind = \"openai_compat\"\n\
             label = \"Dead\"\n\
             base_url = \"http://127.0.0.1:{port}/v1\"\n\
             model = \"nope\"\n\
             api_key = \"none\"\n"
        ))
    }

    /// Unique sentinel that must never appear in a context preview.
    const MARKER: &'static str = "MCP contract fixture. Sentinel 9d2c7b41-f4e2-4c11-a6b3-contract.";

    fn cwd(&self) -> &Path {
        self.dir.path()
    }
}

/// A live stdio session with the server under test.
struct Session {
    child: Child,
    stdin: ChildStdin,
    stdout: tokio::io::Lines<BufReader<ChildStdout>>,
    next_id: u64,
    notifications: Vec<Value>,
}

/// Spawn `what-is-this-mcp --config <FILE>` with piped stdio.
async fn spawn(config: &Path, cwd: &Path) -> Session {
    spawn_with_mode(config, cwd, false).await
}
async fn spawn_with_mode(config: &Path, cwd: &Path, modern: bool) -> Session {
    let bin = env!("CARGO_BIN_EXE_what-is-this-mcp");
    let mut command = Command::new(bin);
    if modern {
        command.arg("--modern");
    }
    let mut child = command
        .arg("--config")
        .arg(config)
        .current_dir(cwd)
        .env_remove("WIT_CONFIG_DIR")
        // `two_providers` relies on this staying unset for `has_key == false`.
        .env_remove("WIT_TEST_UNSET_KEY")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("spawn what-is-this-mcp");
    let stdin = child.stdin.take().expect("piped stdin");
    let stdout = child.stdout.take().expect("piped stdout");
    Session {
        child,
        stdin,
        stdout: BufReader::new(stdout).lines(),
        next_id: 0,
        notifications: Vec::new(),
    }
}

impl Session {
    /// Send a JSON-RPC request and return the matching response object.
    ///
    /// Every stdout line seen while waiting must be a valid JSON-RPC 2.0
    /// object; lines with other ids (e.g. unsolicited notifications) are
    /// validated and skipped.
    async fn request(&mut self, method: &str, params: Option<Value>) -> Value {
        self.next_id += 1;
        let id = self.next_id;
        let mut message = json!({"jsonrpc": "2.0", "id": id, "method": method});
        if let Some(params) = params {
            message["params"] = params;
        }
        let line = serde_json::to_string(&message).expect("request serializes");
        self.stdin
            .write_all(line.as_bytes())
            .await
            .expect("write request to server stdin");
        self.stdin
            .write_all(b"\n")
            .await
            .expect("write newline to server stdin");
        self.stdin.flush().await.expect("flush server stdin");
        self.read_response(id).await
    }

    /// Send a JSON-RPC notification (no response is read).
    async fn notify(&mut self, method: &str) {
        let message = json!({"jsonrpc": "2.0", "method": method, "params": {}});
        let line = serde_json::to_string(&message).expect("notification serializes");
        self.stdin
            .write_all(line.as_bytes())
            .await
            .expect("write notification to server stdin");
        self.stdin
            .write_all(b"\n")
            .await
            .expect("write newline to server stdin");
        self.stdin.flush().await.expect("flush server stdin");
    }

    /// Write one raw line (no JSON serialization) to the server's stdin.
    async fn write_raw(&mut self, line: &str) {
        self.stdin
            .write_all(line.as_bytes())
            .await
            .expect("write raw line to server stdin");
        self.stdin
            .write_all(b"\n")
            .await
            .expect("write newline to server stdin");
        self.stdin.flush().await.expect("flush server stdin");
    }

    /// Read stdout lines until the response with `id` arrives.
    async fn read_response(&mut self, id: u64) -> Value {
        loop {
            let line = timeout(READ_TIMEOUT, self.stdout.next_line())
                .await
                .expect("timed out waiting for a stdout line from what-is-this-mcp")
                .expect("failed to read stdout from what-is-this-mcp")
                .expect("what-is-this-mcp closed stdout (EOF)");
            let value: Value = serde_json::from_str(&line)
                .unwrap_or_else(|err| panic!("stdout line is not valid JSON-RPC: {line:?}: {err}"));
            assert!(
                value.is_object() && value.get("jsonrpc") == Some(&json!("2.0")),
                "stdout line is not a JSON-RPC 2.0 object: {line:?}"
            );
            if value.get("id") == Some(&json!(id)) {
                assert!(
                    value.get("result").is_some() || value.get("error").is_some(),
                    "response must carry result or error: {value}"
                );
                return value;
            }
            // Unsolicited notification: validated above, keep waiting.
            self.notifications.push(value);
        }
    }

    /// Stop the server.
    async fn close(mut self) {
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

/// MCP handshake: `initialize` (protocol `2025-11-25`), then `initialized`.
async fn handshake(session: &mut Session) {
    let response = session
        .request(
            "initialize",
            Some(json!({
                "protocolVersion": "2025-11-25",
                "capabilities": {},
                "clientInfo": {"name": "wit-mcp-contract-test", "version": "0.1.0"}
            })),
        )
        .await;
    assert!(
        response.get("error").is_none(),
        "initialize must succeed, got: {response}"
    );
    let result = response.get("result").expect("initialize has result");
    assert!(
        result.get("protocolVersion").is_some_and(|v| v.is_string()),
        "initialize result must carry a protocolVersion string, got: {result}"
    );
    assert!(
        result.get("capabilities").is_some(),
        "initialize result must carry capabilities, got: {result}"
    );
    session.notify("notifications/initialized").await;
}

/// Call a tool and return the raw JSON-RPC response.
async fn call(session: &mut Session, name: &str, arguments: Value) -> Value {
    session
        .request(
            "tools/call",
            Some(json!({"name": name, "arguments": arguments})),
        )
        .await
}

/// Build the minimal valid arguments for a path-taking tool.
fn path_args(tool: &str, paths: &[String]) -> Value {
    if tool == "wit_ask" {
        json!({"paths": paths, "question": "What is this?"})
    } else {
        json!({"paths": paths})
    }
}

/// Find an advertised tool entry by name.
fn find_tool<'a>(tools: &'a [Value], name: &str) -> &'a Value {
    tools
        .iter()
        .find(|tool| tool.get("name") == Some(&json!(name)))
        .unwrap_or_else(|| panic!("{name} must be advertised"))
}

/// Sum of `roots[].files` in a preview payload.
fn root_file_sum(summary: &Value) -> u64 {
    summary["roots"]
        .as_array()
        .expect("preview must carry roots")
        .iter()
        .map(|root| root["files"].as_u64().expect("root files count"))
        .sum()
}

/// Collect every string value in a JSON tree (for leak assertions).
fn collect_strings(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => out.push(text.clone()),
        Value::Array(items) => {
            for item in items {
                collect_strings(item, out);
            }
        }
        Value::Object(map) => {
            for item in map.values() {
                collect_strings(item, out);
            }
        }
        _ => {}
    }
}

/// Names advertised by `tools/list`, sorted.
async fn list_tool_names(session: &mut Session) -> Vec<String> {
    let response = session.request("tools/list", Some(json!({}))).await;
    assert!(
        response.get("error").is_none(),
        "tools/list must succeed, got: {response}"
    );
    let tools = response
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("tools/list result must carry tools array, got: {response}"));
    let mut names: Vec<String> = tools
        .iter()
        .map(|tool| {
            tool.get("name")
                .and_then(Value::as_str)
                .expect("tool entry must have a string name")
                .to_string()
        })
        .collect();
    names.sort();
    names
}

/// `text` of the single content block in a tool result.
///
/// Tool results must be exactly one `{"type": "text", ...}` block; anything
/// else (zero blocks, several blocks, non-text media) is a contract breach.
fn tool_text(response: &Value) -> String {
    let content = response
        .pointer("/result/content")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("tool result must carry content array, got: {response}"));
    assert_eq!(
        content.len(),
        1,
        "tool result content must be exactly one block, got: {response}"
    );
    let block = &content[0];
    assert_eq!(
        block.get("type"),
        Some(&json!("text")),
        "tool result block must be of type text, got: {response}"
    );
    block
        .get("text")
        .and_then(Value::as_str)
        .expect("tool result text block must carry text")
        .to_string()
}

/// Assert a JSON value is an object with exactly the expected keys.
fn assert_exact_keys(value: &Value, expected: &[&str], what: &str) {
    let object = value
        .as_object()
        .unwrap_or_else(|| panic!("{what} must be an object, got: {value}"));
    let mut actual: Vec<&str> = object.keys().map(String::as_str).collect();
    actual.sort_unstable();
    let mut expected_sorted = expected.to_vec();
    expected_sorted.sort_unstable();
    assert_eq!(
        actual, expected_sorted,
        "{what} must carry exactly {expected_sorted:?}"
    );
}

/// A loopback port that is (almost certainly) closed: bind, read, drop.
fn dead_loopback_port() -> u16 {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let port = listener.local_addr().expect("loopback addr").port();
    drop(listener);
    port
}

/// True when the response is a tool-level error (`result.isError: true`).
fn is_tool_error(response: &Value) -> bool {
    response.pointer("/result/isError") == Some(&json!(true))
}

#[tokio::test]
async fn mcp_lists_tools_and_previews_context() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(names, expected, "server must expose exactly the four tools");

    let response = call(
        &mut session,
        "wit_context_preview",
        json!({"paths": [fixture.target.to_string_lossy()]}),
    )
    .await;
    assert!(
        response.get("error").is_none(),
        "wit_context_preview must succeed, got: {response}"
    );
    assert!(
        !is_tool_error(&response),
        "wit_context_preview must not be a tool error, got: {response}"
    );
    let text = tool_text(&response);
    assert!(
        text.contains("a.txt"),
        "preview summary must contain the file name, got: {text}"
    );
    assert!(
        !text.contains(Fixture::MARKER),
        "preview must never include file contents, got: {text}"
    );
    let summary: Value = serde_json::from_str(&text).expect("preview text must be a JSON summary");
    assert_eq!(response["result"]["structuredContent"], summary);
    for key in [
        "roots",
        "files",
        "tree",
        "total_bytes",
        "estimated_tokens",
        "truncated",
    ] {
        assert!(
            summary.get(key).is_some(),
            "preview summary must carry {key}, got: {summary}"
        );
    }
    // The tree is a rendered string of names only: it names the file without
    // ever carrying its contents.
    let tree = summary
        .get("tree")
        .and_then(Value::as_str)
        .expect("preview summary tree must be a string");
    assert!(
        tree.contains("a.txt"),
        "preview tree must name the file, got: {tree}"
    );
    assert!(
        !tree.contains(Fixture::MARKER),
        "preview tree must never include file contents, got: {tree}"
    );

    session.close().await;
}

#[tokio::test]
async fn mcp_providers_and_models_error_paths() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let response = call(&mut session, "wit_list_providers", json!({})).await;
    assert!(
        response.get("error").is_none(),
        "wit_list_providers must succeed, got: {response}"
    );
    assert!(
        !is_tool_error(&response),
        "wit_list_providers must not be a tool error, got: {response}"
    );
    let text = tool_text(&response);
    let value: Value = serde_json::from_str(&text).expect("providers text must be JSON");
    match &value {
        Value::Array(items) => {
            assert!(
                items.is_empty(),
                "empty config must list no providers: {value}"
            );
        }
        Value::Object(map) => match map.get("providers") {
            Some(Value::Array(items)) => {
                assert!(
                    items.is_empty(),
                    "empty config must list no providers: {value}"
                );
            }
            other => panic!("providers object must carry a providers array, got: {other:?}"),
        },
        other => panic!("providers text must be an array or providers object, got: {other}"),
    }

    let response = call(
        &mut session,
        "wit_list_models",
        json!({"provider": "no-such-provider"}),
    )
    .await;
    assert!(
        response.get("error").is_none(),
        "unknown provider must be a tool-level error, not a protocol crash: {response}"
    );
    assert!(
        is_tool_error(&response),
        "unknown provider must set isError, got: {response}"
    );
    let text = tool_text(&response);
    assert!(
        text.contains("no-such-provider"),
        "model-list error must name the provider, got: {text}"
    );

    // The server survived the tool error: listing still works.
    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(names, expected, "server must stay alive after a tool error");

    session.close().await;
}

#[tokio::test]
async fn mcp_lists_populated_providers() {
    let fixture = Fixture::two_providers();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let response = call(&mut session, "wit_list_providers", json!({})).await;
    assert!(
        response.get("error").is_none(),
        "wit_list_providers must succeed, got: {response}"
    );
    assert!(
        !is_tool_error(&response),
        "wit_list_providers must not be a tool error, got: {response}"
    );
    let text = tool_text(&response);
    let providers: Vec<Value> =
        serde_json::from_str(&text).expect("providers text must be a JSON array");
    let ids: Vec<&str> = providers
        .iter()
        .map(|entry| {
            entry
                .get("id")
                .and_then(Value::as_str)
                .expect("provider entry must carry a string id")
        })
        .collect();
    assert_eq!(
        ids,
        vec!["ollama", "openai"],
        "providers must be sorted by id"
    );
    for entry in &providers {
        assert_exact_keys(
            entry,
            &["id", "kind", "label", "default_model", "has_key", "local"],
            "provider entry",
        );
        assert!(
            entry.get("model").is_none(),
            "provider entry must not carry a `model` key, got: {entry}"
        );
    }
    let ollama = &providers[0];
    assert_eq!(ollama.get("kind"), Some(&json!("openai_compat")));
    assert_eq!(ollama.get("label"), Some(&json!("Ollama")));
    assert_eq!(ollama.get("default_model"), Some(&json!("qwen3:8b")));
    assert_eq!(ollama.get("has_key"), Some(&json!(false)));
    assert_eq!(ollama.get("local"), Some(&json!(true)));
    let openai = &providers[1];
    assert_eq!(openai.get("kind"), Some(&json!("openai_compat")));
    assert_eq!(openai.get("label"), Some(&json!("OpenAI")));
    assert_eq!(openai.get("default_model"), Some(&json!("gpt-4o-mini")));
    // `WIT_TEST_UNSET_KEY` is removed from the server environment (see
    // `spawn`), so the cloud key is absent without touching a real secret.
    assert_eq!(openai.get("has_key"), Some(&json!(false)));
    assert_eq!(openai.get("local"), Some(&json!(false)));

    session.close().await;
}

#[tokio::test]
async fn mcp_list_models_refresh_dead_endpoint_reports_tool_error() {
    let port = dead_loopback_port();
    let fixture = Fixture::dead_provider(port);
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    // `refresh: true` forces a live fetch (no cache in a fresh temp dir), so
    // the dead loopback endpoint must surface as a tool-level error.
    let response = call(
        &mut session,
        "wit_list_models",
        json!({"provider": "dead", "refresh": true}),
    )
    .await;
    assert!(
        response.get("error").is_none(),
        "unreachable endpoint must be a tool-level error, not a protocol crash: {response}"
    );
    assert!(
        is_tool_error(&response),
        "unreachable endpoint must set isError: {response}"
    );
    let text = tool_text(&response);
    assert!(
        !text.is_empty(),
        "model-list error must explain the failure"
    );

    // The server survived the failed fetch: listing still works.
    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(names, expected, "server must stay alive after a tool error");

    session.close().await;
}

#[tokio::test]
async fn mcp_rejects_invalid_params_and_stays_alive() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    // rmcp reports malformed tool arguments as a tool-level result
    // (`isError: true`), never a JSON-RPC protocol error.
    for (tool, arguments) in [
        ("wit_ask", json!({})),
        ("wit_ask", json!({"question": "What is this?"})),
        (
            "wit_ask",
            json!({"paths": "not-an-array", "question": "What is this?"}),
        ),
        (
            "wit_ask",
            json!({"paths": [42], "question": "What is this?"}),
        ),
        ("wit_context_preview", json!({})),
        ("wit_context_preview", json!({"paths": "not-an-array"})),
        ("wit_list_models", json!({})),
        ("wit_list_models", json!({"provider": 7})),
    ] {
        let response = call(&mut session, tool, arguments).await;
        assert!(
            response.get("error").is_none(),
            "{tool} with missing params must be a tool-level error, not a protocol error: {response}"
        );
        assert!(
            is_tool_error(&response),
            "{tool} with missing params must set isError: {response}"
        );
        let text = tool_text(&response);
        assert!(
            text.to_lowercase()
                .contains("failed to deserialize parameters"),
            "{tool} error must name the deserialization failure, got: {text}"
        );
    }

    // Unknown parameter names are rejected too, so a typo (`path` instead of
    // `paths`, `providers` instead of `provider`) cannot be silently ignored.
    for (tool, arguments) in [
        (
            "wit_ask",
            json!({"paths": [fixture.target.to_string_lossy()], "question": "q", "path": "typo"}),
        ),
        (
            "wit_context_preview",
            json!({"paths": [fixture.target.to_string_lossy()], "tree": true}),
        ),
        (
            "wit_list_models",
            json!({"provider": "ollama", "refresh": false, "extra": 1}),
        ),
        ("wit_list_providers", json!({"provider": "ollama"})),
    ] {
        let response = call(&mut session, tool, arguments).await;
        assert!(
            response.get("error").is_none(),
            "{tool} with an unknown field must be a tool-level error, not a protocol error: {response}"
        );
        assert!(
            is_tool_error(&response),
            "{tool} with an unknown field must set isError: {response}"
        );
        let text = tool_text(&response);
        assert!(
            text.contains("unknown field"),
            "{tool} must name the unknown field, got: {text}"
        );
    }

    // The server survived the malformed calls: listing still works.
    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(
        names, expected,
        "server must stay alive after invalid params"
    );

    session.close().await;
}

#[tokio::test]
async fn mcp_ask_without_provider_reports_clean_error() {
    // No wiremock in this crate's dev-dependencies (and Cargo.toml is out of
    // zone), so instead of a live answer this pins the deterministic half of
    // the optional `wit_ask` check: the tool is registered and an
    // unconfigured setup fails cleanly at the tool level.
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let response = call(
        &mut session,
        "wit_ask",
        json!({
            "question": "What is this?",
            "paths": [fixture.target.to_string_lossy()],
        }),
    )
    .await;
    assert!(
        response.get("error").is_none(),
        "unconfigured wit_ask must be a tool-level error, not a protocol crash: {response}"
    );
    assert!(
        is_tool_error(&response),
        "unconfigured wit_ask must set isError, got: {response}"
    );
    let text = tool_text(&response);
    assert!(!text.is_empty(), "ask error must explain the failure");
    assert!(
        text.to_lowercase().contains("provider"),
        "ask error should name the provider problem, got: {text}"
    );

    session.close().await;
}

#[tokio::test]
async fn mcp_rejects_path_caps_and_missing_paths() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let too_long = "a".repeat(32_769);
    let missing = fixture
        .dir
        .path()
        .join("nope.txt")
        .to_string_lossy()
        .into_owned();
    let cases: [(&str, Vec<String>, &str); 4] = [
        ("too-long", vec![too_long], "too long"),
        ("empty", vec![String::new()], "must not be empty"),
        ("nul", vec!["bad\0path".to_string()], "NUL"),
        ("missing", vec![missing], "does not exist"),
    ];

    for (label, paths, needle) in cases {
        for tool in ["wit_ask", "wit_context_preview"] {
            let response = call(&mut session, tool, path_args(tool, &paths)).await;
            assert!(
                response.get("error").is_none(),
                "{tool}/{label} must be a tool-level error, not a protocol error: {response}"
            );
            assert!(
                is_tool_error(&response),
                "{tool}/{label} must set isError: {response}"
            );
            let text = tool_text(&response);
            assert!(
                text.contains(needle),
                "{tool}/{label} error must contain {needle:?}, got: {text}"
            );
        }
    }

    // The count cap is exact: 1000 accepted (all duplicates collapse to one
    // root), 1001 rejected before any walk or provider work.
    let at_cap = vec![fixture.target.to_string_lossy().into_owned(); 1000];
    let response = call(
        &mut session,
        "wit_context_preview",
        path_args("wit_context_preview", &at_cap),
    )
    .await;
    assert!(
        !is_tool_error(&response),
        "exactly 1000 paths must be accepted: {response}"
    );
    let summary: Value = serde_json::from_str(&tool_text(&response)).expect("preview JSON");
    assert_eq!(summary["roots"].as_array().expect("roots").len(), 1);
    assert_eq!(summary["files"].as_array().expect("files").len(), 1);

    let over_cap = vec![fixture.target.to_string_lossy().into_owned(); 1001];
    for tool in ["wit_ask", "wit_context_preview"] {
        let response = call(&mut session, tool, path_args(tool, &over_cap)).await;
        assert!(
            response.get("error").is_none(),
            "{tool} over the cap must be a tool-level error: {response}"
        );
        assert!(is_tool_error(&response), "{tool} over the cap: {response}");
        let text = tool_text(&response);
        assert!(text.contains("too many paths"), "{text}");
        assert!(text.contains("1000"), "cap must be named, got: {text}");
    }

    // The server survived every invalid selection.
    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(names, expected, "server must stay alive after path errors");

    session.close().await;
}

#[tokio::test]
async fn mcp_context_preview_reports_roots_and_unique_paths() {
    let fixture = Fixture::empty_config();
    let root_a = fixture.dir.path().join("rootA");
    let root_b = fixture.dir.path().join("rootB");
    std::fs::create_dir_all(&root_a).expect("create rootA");
    std::fs::create_dir_all(&root_b).expect("create rootB");
    let sentinel_a = "export const alpha = 'SENTINEL-ROOT-A';\n";
    let sentinel_b = "export const beta = 'SENTINEL-ROOT-B';\n";
    std::fs::write(root_a.join("index.ts"), sentinel_a).expect("write rootA/index.ts");
    std::fs::write(root_b.join("index.ts"), sentinel_b).expect("write rootB/index.ts");

    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let response = call(
        &mut session,
        "wit_context_preview",
        json!({"paths": [root_a.to_string_lossy(), root_b.to_string_lossy()]}),
    )
    .await;
    assert!(
        response.get("error").is_none(),
        "preview must not be a protocol error: {response}"
    );
    assert!(
        !is_tool_error(&response),
        "two existing roots must preview cleanly: {response}"
    );
    let text = tool_text(&response);
    let summary: Value = serde_json::from_str(&text).expect("preview text must be JSON");

    let roots = summary
        .get("roots")
        .and_then(Value::as_array)
        .expect("preview must carry a roots manifest");
    assert_eq!(roots.len(), 2, "both roots must be listed: {summary}");
    assert_eq!(
        roots[0],
        json!({"name": "rootA", "kind": "directory", "files": 1})
    );
    assert_eq!(
        roots[1],
        json!({"name": "rootB", "kind": "directory", "files": 1})
    );

    let files = summary["files"]
        .as_array()
        .expect("preview files must be an array");
    let paths: Vec<&str> = files
        .iter()
        .map(|file| {
            file.get("path")
                .and_then(Value::as_str)
                .expect("every file needs a string path")
        })
        .collect();
    assert_eq!(
        paths,
        vec!["rootA/index.ts", "rootB/index.ts"],
        "same relative name must stay distinguishable"
    );
    let tree = summary["tree"].as_str().expect("tree must be a string");
    assert!(
        tree.contains("rootA/") && tree.contains("rootB/"),
        "tree must group by root: {tree}"
    );
    assert_eq!(
        root_file_sum(&summary),
        files.len() as u64,
        "every walked file must be attributed to exactly one root"
    );

    // No absolute path and no file body may reach the payload.
    let mut strings = Vec::new();
    collect_strings(&summary, &mut strings);
    let absolute = fixture.dir.path().to_string_lossy().into_owned();
    for value in &strings {
        assert!(
            !value.contains(absolute.as_str()),
            "preview must never leak absolute paths: {value:?}"
        );
        assert!(
            !value.contains("SENTINEL-ROOT-A") && !value.contains("SENTINEL-ROOT-B"),
            "preview must never leak file contents: {value:?}"
        );
    }

    // A single-root direct file keeps its plain root label and path.
    let response = call(
        &mut session,
        "wit_context_preview",
        json!({"paths": [fixture.target.to_string_lossy()]}),
    )
    .await;
    let summary: Value = serde_json::from_str(&tool_text(&response)).expect("preview JSON");
    assert_eq!(
        summary["roots"],
        json!([{"name": "a.txt", "kind": "file", "files": 1}])
    );
    assert_eq!(summary["files"][0]["path"], "a.txt");
    assert_eq!(root_file_sum(&summary), 1);

    // Colliding root basenames are parent-qualified by the core renderer, and
    // the preview must carry those exact labels.
    let team_a = fixture.dir.path().join("teamA").join("proj");
    let team_b = fixture.dir.path().join("teamB").join("proj");
    std::fs::create_dir_all(&team_a).expect("create teamA/proj");
    std::fs::create_dir_all(&team_b).expect("create teamB/proj");
    std::fs::write(team_a.join("index.ts"), "a\n").expect("write teamA index");
    std::fs::write(team_b.join("index.ts"), "b\n").expect("write teamB index");
    let response = call(
        &mut session,
        "wit_context_preview",
        json!({"paths": [team_a.to_string_lossy(), team_b.to_string_lossy()]}),
    )
    .await;
    let summary: Value = serde_json::from_str(&tool_text(&response)).expect("preview JSON");
    assert_eq!(
        summary["roots"],
        json!([
            {"name": "teamA/proj", "kind": "directory", "files": 1},
            {"name": "teamB/proj", "kind": "directory", "files": 1}
        ]),
        "colliding basenames must use the parent-qualified labels: {summary}"
    );
    assert_eq!(
        summary["files"]
            .as_array()
            .expect("files array")
            .iter()
            .map(|file| file["path"].as_str().expect("path"))
            .collect::<Vec<_>>(),
        vec!["teamA/proj/index.ts", "teamB/proj/index.ts"]
    );
    assert_eq!(
        root_file_sum(&summary),
        summary["files"].as_array().expect("files").len() as u64
    );

    // `.` and `..` spellings of the same root collapse to one walk.
    let plain = root_a.to_string_lossy().into_owned();
    let dotted = format!("{plain}/./");
    let parented = format!("{plain}/../rootA");
    let response = call(
        &mut session,
        "wit_context_preview",
        json!({"paths": [plain, dotted, parented]}),
    )
    .await;
    let summary: Value = serde_json::from_str(&tool_text(&response)).expect("preview JSON");
    assert_eq!(
        summary["roots"],
        json!([{"name": "rootA", "kind": "directory", "files": 1}]),
        "repeated spellings must collapse: {summary}"
    );
    assert_eq!(root_file_sum(&summary), 1);

    session.close().await;
}

#[tokio::test]
async fn mcp_tool_schemas_document_optional_params() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let response = session.request("tools/list", Some(json!({}))).await;
    let tools = response
        .pointer("/result/tools")
        .and_then(Value::as_array)
        .expect("tools/list must carry tools");
    let ask = find_tool(tools, "wit_ask");
    assert_eq!(ask["outputSchema"]["type"], "object");
    assert_eq!(
        ask["outputSchema"]["properties"]["context"]["properties"]["files"]["type"],
        "array"
    );
    assert!(
        ask["description"]
            .as_str()
            .is_some_and(|text| !text.is_empty()),
        "tool needs a description: {ask}"
    );
    let schema = &ask["inputSchema"];
    let required = schema["required"]
        .as_array()
        .expect("wit_ask schema needs a required list");
    let mut required: Vec<&str> = required.iter().filter_map(Value::as_str).collect();
    required.sort_unstable();
    assert_eq!(
        required,
        vec!["paths", "question"],
        "provider/model must stay optional: {schema}"
    );
    assert_eq!(schema["properties"]["paths"]["type"], "array");
    assert_eq!(schema["properties"]["paths"]["items"]["type"], "string");
    for optional in ["provider", "model"] {
        assert!(
            schema["properties"].get(optional).is_some(),
            "wit_ask schema must document {optional}: {schema}"
        );
        assert!(
            !required.contains(&optional),
            "{optional} must stay optional: {schema}"
        );
        let kind = &schema["properties"][optional]["type"];
        assert!(
            kind == "string"
                || kind
                    .as_array()
                    .is_some_and(|values| values.contains(&json!("string"))),
            "{optional} must be a string: {schema}"
        );
    }
    assert_eq!(
        schema["additionalProperties"],
        json!(false),
        "unknown parameters must be rejected by the schema: {schema}"
    );

    let preview = find_tool(tools, "wit_context_preview");
    assert_eq!(preview["outputSchema"]["type"], "object");
    assert_eq!(
        preview["outputSchema"]["properties"]["roots"]["type"],
        "array"
    );
    let schema = &preview["inputSchema"];
    let required: Vec<&str> = schema["required"]
        .as_array()
        .expect("preview schema needs a required list")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(required, vec!["paths"], "{schema}");
    assert_eq!(schema["additionalProperties"], json!(false), "{schema}");

    let models = find_tool(tools, "wit_list_models");
    let schema = &models["inputSchema"];
    assert_eq!(schema["properties"]["refresh"]["type"], "boolean");
    assert_eq!(schema["properties"]["refresh"]["default"], json!(false));
    let required: Vec<&str> = schema["required"]
        .as_array()
        .expect("wit_list_models schema needs a required list")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(required, vec!["provider"], "{schema}");

    let providers = find_tool(tools, "wit_list_providers");
    let schema = &providers["inputSchema"];
    assert_eq!(
        schema["additionalProperties"],
        json!(false),
        "the no-argument tool must also reject unknown parameters: {schema}"
    );

    session.close().await;
}

#[tokio::test]
async fn mcp_ask_dead_endpoint_is_a_provider_tool_error() {
    let port = dead_loopback_port();
    let fixture = Fixture::dead_provider(port);
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    let response = call(
        &mut session,
        "wit_ask",
        json!({
            "paths": [fixture.target.to_string_lossy()],
            "question": "What is this?",
        }),
    )
    .await;
    assert!(
        response.get("error").is_none(),
        "a transport failure must be a tool-level error, not a protocol error: {response}"
    );
    assert!(
        is_tool_error(&response),
        "a transport failure must set isError: {response}"
    );
    let text = tool_text(&response);
    assert!(
        text.to_lowercase().contains("provider"),
        "the error must be labelled as a provider failure, got: {text}"
    );
    assert!(
        text.to_lowercase().contains("connection")
            || text.to_lowercase().contains("timed out")
            || text.to_lowercase().contains("request failed"),
        "the error must describe the transport failure, got: {text}"
    );

    // The server survived the failed provider call.
    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(
        names, expected,
        "server must stay alive after a provider error"
    );

    session.close().await;
}

#[tokio::test]
async fn mcp_survives_a_malformed_json_frame() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    // An unparseable JSON-RPC frame is a protocol-level event: rmcp may drop
    // it without a reply. Either way the server must stay alive and every
    // stdout line must remain a JSON-RPC object (the Session validates that).
    session
        .write_raw("{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"tools/call\",\"params\":")
        .await;

    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(
        names, expected,
        "server must stay alive after a malformed frame"
    );

    session.close().await;
}

#[tokio::test]
async fn mcp_handles_omitted_and_non_object_arguments() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    // `arguments` may be omitted (or null): rmcp treats it as `{}` and a
    // no-parameter tool runs normally.
    for params in [
        json!({"name": "wit_list_providers"}),
        json!({"name": "wit_list_providers", "arguments": null}),
    ] {
        let response = session.request("tools/call", Some(params)).await;
        assert!(
            response.get("error").is_none(),
            "omitted/null arguments must not be a protocol error: {response}"
        );
        assert!(
            !is_tool_error(&response),
            "wit_list_providers must accept omitted/null arguments: {response}"
        );
        let text = tool_text(&response);
        let value: Value = serde_json::from_str(&text).expect("providers JSON");
        assert!(value.is_array(), "providers must be an array: {value}");
    }

    // A tool with required params sees omitted arguments as a tool-level
    // deserialization error, not a protocol error.
    let response = session
        .request("tools/call", Some(json!({"name": "wit_context_preview"})))
        .await;
    assert!(
        response.get("error").is_none(),
        "omitted arguments for a required-param tool must be a tool-level error: {response}"
    );
    assert!(is_tool_error(&response), "{response}");
    assert!(
        tool_text(&response).contains("missing field"),
        "the error must name the missing field: {response}"
    );

    // A non-object `arguments` value is rejected by the transport as a
    // JSON-RPC protocol error; the tool handler never runs.
    let response = session
        .request(
            "tools/call",
            Some(json!({"name": "wit_list_providers", "arguments": "not-an-object"})),
        )
        .await;
    assert!(
        response.get("error").is_some(),
        "non-object arguments must be a JSON-RPC protocol error: {response}"
    );
    assert!(
        response.get("result").is_none(),
        "a protocol error must not carry a tool result: {response}"
    );
    assert!(
        response
            .pointer("/error/code")
            .and_then(Value::as_i64)
            .is_some(),
        "the protocol error must carry a code: {response}"
    );

    // The server survived both cases.
    let names = list_tool_names(&mut session).await;
    let mut expected: Vec<String> = EXPECTED_TOOLS.iter().map(ToString::to_string).collect();
    expected.sort();
    assert_eq!(
        names, expected,
        "server must stay alive after omitted and non-object arguments"
    );

    session.close().await;
}

#[tokio::test]
async fn mcp_startup_errors_keep_stdout_protocol_only() {
    let bin = env!("CARGO_BIN_EXE_what-is-this-mcp");
    let dir = tempfile::tempdir().expect("create temp dir");
    let config = dir.path().join("bad.toml");
    std::fs::write(&config, "version = [[[\n").expect("write invalid config");

    let output = Command::new(bin)
        .arg("--config")
        .arg(&config)
        .env_remove("WIT_CONFIG_DIR")
        .output()
        .await
        .expect("run what-is-this-mcp");
    assert_eq!(output.status.code(), Some(1), "startup failure exits 1");
    assert!(
        output.stdout.is_empty(),
        "stdout must stay protocol-only, got: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("error:"),
        "diagnostics must go to stderr, got: {stderr:?}"
    );

    let output = Command::new(bin)
        .arg("--bogus")
        .env_remove("WIT_CONFIG_DIR")
        .output()
        .await
        .expect("run what-is-this-mcp with a bad argument");
    assert_eq!(output.status.code(), Some(1), "bad arguments exit 1");
    assert!(
        output.stdout.is_empty(),
        "stdout must stay protocol-only, got: {:?}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("unexpected argument"),
        "the argument error must be on stderr, got: {stderr:?}"
    );
}

#[tokio::test]
async fn progress_is_token_scoped_monotonic_and_contains_no_private_data() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;
    let args = json!({"paths":[fixture.target.to_string_lossy()]});
    let response = call(&mut session, "wit_context_preview", args.clone()).await;
    assert!(!is_tool_error(&response));
    assert!(
        session
            .notifications
            .iter()
            .all(|n| n["method"] != "notifications/progress")
    );
    session.notifications.clear();
    let response = session.request("tools/call",Some(json!({
        "name":"wit_context_preview","arguments":args,"_meta":{"progressToken":"fixture-progress"}
    }))).await;
    assert!(!is_tool_error(&response), "{response}");
    let updates: Vec<_> = session
        .notifications
        .iter()
        .filter(|n| n["method"] == "notifications/progress")
        .collect();
    assert_eq!(updates.len(), 2, "{updates:?}");
    assert_eq!(updates[0]["params"]["progressToken"], "fixture-progress");
    assert_eq!(updates[0]["params"]["progress"].as_f64(), Some(0.0));
    assert_eq!(updates[1]["params"]["progress"].as_f64(), Some(1.0));
    assert_eq!(updates[1]["params"]["total"].as_f64(), Some(1.0));
    let serialized = serde_json::to_string(&updates).unwrap();
    assert!(!serialized.contains(Fixture::MARKER));
    assert!(!serialized.contains("a.txt"));
    session.notifications.clear();
    let response=session.request("tools/call",Some(json!({
        "name":"wit_context_preview","arguments":{"paths":[]},"_meta":{"progressToken":"failed"}
    }))).await;
    assert!(is_tool_error(&response), "{response}");
    let updates: Vec<_> = session
        .notifications
        .iter()
        .filter(|n| n["method"] == "notifications/progress")
        .collect();
    assert_eq!(updates.len(), 1);
    assert_eq!(updates[0]["params"]["progress"].as_f64(), Some(0.0));
    session.close().await;
}

fn modern_params(mut value: Value) -> Value {
    value["_meta"] = json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28",
        "io.modelcontextprotocol/clientInfo":{"name":"wit-contract","version":"1.0"},
        "io.modelcontextprotocol/clientCapabilities":{}});
    value
}

#[tokio::test]
async fn modern_stdio_server_discovers_and_preserves_tools() {
    let fixture = Fixture::empty_config();
    let mut legacy = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut legacy).await;
    let legacy_list = legacy.request("tools/list", Some(json!({}))).await;
    legacy.close().await;

    let mut session = spawn_with_mode(&fixture.config, fixture.cwd(), true).await;
    let discover = session
        .request("server/discover", Some(modern_params(json!({}))))
        .await;
    assert_eq!(discover["result"]["resultType"], "complete", "{discover}");
    assert_eq!(
        discover["result"]["supportedVersions"],
        json!(["2026-07-28"])
    );
    assert!(discover["result"]["capabilities"]["tools"].is_object());
    assert!(
        discover["result"]["capabilities"]
            .get("extensions")
            .is_none()
    );
    let list = session
        .request("tools/list", Some(modern_params(json!({}))))
        .await;
    assert_eq!(list["result"]["resultType"], "complete", "{list}");
    let mut modern = list["result"]["tools"].as_array().unwrap().clone();
    let mut old = legacy_list["result"]["tools"].as_array().unwrap().clone();
    modern.sort_by_key(|t| t["name"].as_str().unwrap().to_owned());
    old.sort_by_key(|t| t["name"].as_str().unwrap().to_owned());
    assert_eq!(modern, old);
    let mut params =
        modern_params(json!({"name":"wit_context_preview","arguments":{"paths":[fixture.target]}}));
    params["_meta"]["progressToken"] = json!("modern-preview");
    let result = session.request("tools/call", Some(params.clone())).await;
    assert_eq!(result["result"]["resultType"], "complete", "{result}");
    assert!(result["result"]["structuredContent"].is_object());
    assert!(!result.to_string().contains(Fixture::MARKER));
    assert_eq!(
        session
            .notifications
            .iter()
            .filter(|n| n["method"] == "notifications/progress"
                && n["params"]["progressToken"] == "modern-preview")
            .count(),
        2
    );
    let missing = session.request("tools/list", Some(json!({}))).await;
    assert!(missing.get("error").is_some(), "{missing}");
    let mut unsupported = modern_params(json!({}));
    unsupported["_meta"]["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
    let wrong = session.request("tools/list", Some(unsupported)).await;
    assert!(wrong.get("error").is_some(), "{wrong}");
    params["requestState"] = json!("private opaque state");
    let forged = session.request("tools/call", Some(params)).await;
    assert!(forged.get("error").is_some(), "{forged}");
    assert!(!forged.to_string().contains("private opaque state"));
    let tasks = session
        .request(
            "tasks/get",
            Some(modern_params(json!({"taskId":"not-negotiated"}))),
        )
        .await;
    assert!(tasks.get("error").is_some(), "{tasks}");
    let good = session
        .request("tools/list", Some(modern_params(json!({}))))
        .await;
    assert_eq!(good["result"]["resultType"], "complete");
    drop(session.stdin);
    let status = timeout(READ_TIMEOUT, session.child.wait())
        .await
        .unwrap()
        .unwrap();
    assert!(status.success());
}

#[tokio::test]
async fn modern_only_refuses_legacy_initialize() {
    let fixture = Fixture::empty_config();
    let mut session = spawn_with_mode(&fixture.config, fixture.cwd(), true).await;
    let result = session
        .request(
            "initialize",
            Some(json!({"protocolVersion":"2025-11-25",
        "capabilities":{},"clientInfo":{"name":"legacy","version":"1"}})),
        )
        .await;
    assert!(result.get("error").is_some(), "{result}");
    assert!(result.get("result").is_none());
    session.close().await;
}

#[tokio::test]
async fn modern_stdio_server_drops_oversized_frames_and_recovers() {
    let fixture = Fixture::empty_config();
    let mut session = spawn_with_mode(&fixture.config, fixture.cwd(), true).await;
    session.write_raw(&"x".repeat(1024 * 1024 + 1)).await;
    let discover = session
        .request("server/discover", Some(modern_params(json!({}))))
        .await;
    assert_eq!(discover["result"]["resultType"], "complete", "{discover}");
    session.close().await;
}

#[tokio::test]
async fn modern_stdio_cancels_inflight_provider_call_without_late_result() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let fixture = Fixture::dead_provider(port);
    let mut session = spawn_with_mode(&fixture.config, fixture.cwd(), true).await;
    let discover = session
        .request("server/discover", Some(modern_params(json!({}))))
        .await;
    assert_eq!(discover["result"]["resultType"], "complete");
    let mut params = modern_params(
        json!({"name":"wit_ask","arguments":{"paths":[fixture.target],"question":"fixture only"}}),
    );
    params["_meta"]["progressToken"] = json!("cancel-fixture");
    session
        .write_raw(
            &json!({"jsonrpc":"2.0","id":"cancel-me","method":"tools/call","params":params})
                .to_string(),
        )
        .await;
    let (mut socket, _) = timeout(READ_TIMEOUT, listener.accept())
        .await
        .unwrap()
        .unwrap();
    // Wait until an actual request has reached the isolated provider.
    let mut bytes = [0u8; 8192];
    let mut request = Vec::new();
    use tokio::io::AsyncReadExt;
    while !request.windows(4).any(|w| w == b"\r\n\r\n") {
        let n = timeout(READ_TIMEOUT, socket.read(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0);
        request.extend_from_slice(&bytes[..n]);
        assert!(request.len() < 65536);
    }
    session.write_raw(&json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"cancel-me"}}).to_string()).await;
    let list = session
        .request("tools/list", Some(modern_params(json!({}))))
        .await;
    assert_eq!(list["result"]["resultType"], "complete");
    // Cancellation must abort the provider stream; drain any buffered request bytes.
    timeout(READ_TIMEOUT, async {
        loop {
            match socket.read(&mut bytes).await {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
        }
    })
    .await
    .expect("cancelled provider socket did not close");
    let late = timeout(Duration::from_millis(250), session.stdout.next_line()).await;
    assert!(late.is_err(), "unexpected post-cancel frame: {late:?}");
    assert!(session.notifications.iter().all(|n| n["id"] != "cancel-me"));
    assert!(
        session
            .notifications
            .iter()
            .all(|n| n["method"] != "notifications/progress" || n["params"]["progress"] != 2.0)
    );
    drop(session.stdin);
    assert!(
        timeout(READ_TIMEOUT, session.child.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
}

#[tokio::test]
async fn modern_stdio_real_host_to_bundled_server() {
    use wit_core::mcp_host::{Registry, call_selected_tool, list_tools};
    let fixture = Fixture::empty_config();
    let registry = Registry::parse(
        &serde_json::to_vec(&json!({"version":1,"servers":{"wit":{
            "enabled":true,"stdio_protocol":"stateless_2026",
            "command":env!("CARGO_BIN_EXE_what-is-this-mcp"),
            "args":["--modern","--config",fixture.config.to_str().unwrap()],
            "cwd":fixture.cwd()
        }}}))
        .unwrap(),
    )
    .unwrap();
    let tools = list_tools(&registry, "wit").await.unwrap();
    assert_eq!(tools.len(), 4);
    let tool = tools
        .iter()
        .find(|t| t.name == "wit_context_preview")
        .unwrap();
    let result = call_selected_tool(&registry, "wit", tool, json!({"paths":[fixture.target]}))
        .await
        .unwrap();
    assert_eq!(result["resultType"], "complete");
    assert!(result["structuredContent"].is_object());
    assert!(!result.to_string().contains(Fixture::MARKER));
}
