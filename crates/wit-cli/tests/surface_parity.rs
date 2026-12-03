//! Wave 4F: compare the actual CLI and MCP processes against the same
//! isolated tree and loopback LLM. No real credentials or network services.

mod common;

use common::{MockProvider, TestHome, chat_sse};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, Lines};
use tokio::process::{ChildStdin, ChildStdout, Command};
use wiremock::matchers::{body_string_contains, method, path};
use wiremock::{Match, Mock, Request, ResponseTemplate};

struct NoPrivateFixture;

impl Match for NoPrivateFixture {
    fn matches(&self, request: &Request) -> bool {
        !String::from_utf8_lossy(&request.body).contains("PRIVATE_FIXTURE_BODY")
    }
}

async fn send(stdin: &mut ChildStdin, message: Value) {
    let line = format!("{message}\n");
    stdin.write_all(line.as_bytes()).await.unwrap();
    stdin.flush().await.unwrap();
}

async fn receive(stdout: &mut Lines<BufReader<ChildStdout>>, id: u64) -> Value {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let line = stdout
                .next_line()
                .await
                .unwrap()
                .expect("unexpected MCP EOF");
            let value: Value = serde_json::from_str(&line).expect("MCP stdout must be JSON-RPC");
            assert_eq!(value["jsonrpc"], "2.0");
            if value["id"] == id {
                assert!(value.get("error").is_none(), "{value}");
                return value["result"].clone();
            }
        }
    })
    .await
    .expect("MCP response timed out")
}

#[test]
fn cli_and_mcp_agree_on_context_answer_and_usage() {
    let mock = MockProvider::start();
    let home = TestHome::new();
    home.write_mock_provider(
        "local",
        &format!("{}/v1", mock.base_uri()),
        "m",
        "WIT_TEST_PARITY_KEY",
    );
    let first = home.work_file("f000.txt", "PUBLIC_FIXTURE_BODY");
    for i in 1..200 {
        home.work_file(&format!("f{i:03}.txt"), "PUBLIC_FIXTURE_BODY");
    }
    home.work_file(".ENV", "PRIVATE_FIXTURE_BODY");
    let root = first.parent().unwrap();
    mock.mount(
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(body_string_contains("PUBLIC_FIXTURE_BODY"))
            .and(NoPrivateFixture)
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(chat_sse(&["Same ", "answer"], Some((23, 7)))),
            )
            .expect(2),
    );
    let output = home
        .cmd()
        .current_dir(root)
        .env("WIT_TEST_PARITY_KEY", "test-only-key")
        .args(["ask", "-q", "What is this?", "--json"])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let cli: Value = serde_json::from_slice(&output.stdout).unwrap();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mcp = runtime.block_on(async {
        let mut child = Command::new(env!("CARGO_BIN_EXE_what-is-this"))
            .arg("--config")
            .arg(home.config_file())
            .arg("mcp")
            .current_dir(root)
            .env("WIT_TEST_PARITY_KEY", "test-only-key")
            .env_remove("WIT_CONFIG_DIR")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        let mut stdout = BufReader::new(child.stdout.take().unwrap()).lines();
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{
                "protocolVersion":"2025-11-25","capabilities":{},
                "clientInfo":{"name":"wave4-parity","version":"1"}
            }}),
        )
        .await;
        receive(&mut stdout, 1).await;
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","method":"notifications/initialized","params":{}}),
        )
        .await;
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{
                "name":"wit_ask","arguments":{"paths":[root],"question":"What is this?"}
            }}),
        )
        .await;
        let result = receive(&mut stdout, 2).await;
        assert_ne!(result["isError"], true, "{result}");
        let payload: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(result["structuredContent"], payload);
        send(
            &mut stdin,
            json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{
                "name":"wit_context_preview","arguments":{"paths":[root]}
            }}),
        )
        .await;
        let preview = receive(&mut stdout, 3).await;
        assert_ne!(preview["isError"], true, "{preview}");
        let preview: Value =
            serde_json::from_str(preview["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(preview["files"], payload["context"]["files"]);
        assert!(!preview.to_string().contains("PUBLIC_FIXTURE_BODY"));
        assert!(!preview.to_string().contains("PRIVATE_FIXTURE_BODY"));
        child.kill().await.unwrap();
        let _ = child.wait().await;
        payload
    });
    for field in ["answer", "model", "provider", "usage", "context"] {
        assert_eq!(cli[field], mcp[field], "surface mismatch in {field}");
    }
    assert_eq!(cli["answer"], "Same answer");
    let files = cli["context"]["files"].as_array().unwrap();
    assert_eq!(files.len(), 201);
    assert!(
        files
            .iter()
            .any(|file| file["path"] == ".ENV" && file["status"] == json!({"skipped":"secret"}))
    );
    for response in [cli, mcp] {
        assert!(!response.to_string().contains("PRIVATE_FIXTURE_BODY"));
        assert!(!response.to_string().contains("PUBLIC_FIXTURE_BODY"));
    }
}
