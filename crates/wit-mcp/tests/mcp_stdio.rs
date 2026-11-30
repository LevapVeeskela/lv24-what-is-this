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
//! - Tool outputs are JSON strings; `wit_context_preview` returns an object
//!   with `files`, `tree`, `total_bytes`, `estimated_tokens`, `truncated`
//!   and never file contents.
//! - Tool-level failures come back as `result` with `isError: true`
//!   (never a JSON-RPC `error` member); malformed params may come back as
//!   either a JSON-RPC `error` or a tool-level error.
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

/// Isolated fixture: a temp dir holding an empty `config.toml` and `a.txt`.
struct Fixture {
    dir: tempfile::TempDir,
    config: PathBuf,
    target: PathBuf,
}

impl Fixture {
    /// Empty config (`version = 1`, no providers) plus a marker `a.txt`.
    fn empty_config() -> Self {
        let dir = tempfile::tempdir().expect("create temp dir");
        let config = dir.path().join("config.toml");
        std::fs::write(&config, "version = 1\n").expect("write temp config");
        let target = dir.path().join("a.txt");
        std::fs::write(&target, Self::MARKER).expect("write a.txt fixture");
        Self {
            dir,
            config,
            target,
        }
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
}

/// Spawn `what-is-this-mcp --config <FILE>` with piped stdio.
async fn spawn(config: &Path, cwd: &Path) -> Session {
    let bin = env!("CARGO_BIN_EXE_what-is-this-mcp");
    let mut child = Command::new(bin)
        .arg("--config")
        .arg(config)
        .current_dir(cwd)
        .env_remove("WIT_CONFIG_DIR")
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

/// Concatenated `text` of all content blocks in a tool result.
fn tool_text(response: &Value) -> String {
    let content = response
        .pointer("/result/content")
        .and_then(Value::as_array)
        .unwrap_or_else(|| panic!("tool result must carry content array, got: {response}"));
    assert!(
        !content.is_empty(),
        "tool result content must not be empty: {response}"
    );
    content
        .iter()
        .map(|block| {
            block
                .get("text")
                .and_then(Value::as_str)
                .expect("content block must carry text")
        })
        .collect::<Vec<_>>()
        .join("\n")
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
    for key in [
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
async fn mcp_rejects_invalid_params_and_stays_alive() {
    let fixture = Fixture::empty_config();
    let mut session = spawn(&fixture.config, fixture.cwd()).await;
    handshake(&mut session).await;

    for (tool, arguments) in [("wit_ask", json!({})), ("wit_context_preview", json!({}))] {
        let response = call(&mut session, tool, arguments).await;
        assert!(
            response.get("error").is_some() || is_tool_error(&response),
            "{tool} with missing params must be an error, got: {response}"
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
