//! Real published MCP SDK v2 interoperability, explicit opt-in.
use serde_json::json;
use std::{path::PathBuf, process::Stdio, time::Duration};
use tokio::io::{AsyncBufReadExt, BufReader};
use wit_core::mcp_host::{Registry, call_selected_tool, list_tools};

#[tokio::test]
#[ignore = "requires installed Node.js and isolated npm ci of scripts/fixtures/mcp-modern-sdk"]
async fn live_modern_sdk_json_and_sse() {
    let root = PathBuf::from(
        std::env::var_os("WIT_LIVE_MODERN_MCP_SDK").expect("explicit fixture directory"),
    );
    assert!(
        root.is_absolute()
            && root
                .join("node_modules/@modelcontextprotocol/server/package.json")
                .is_file()
    );
    let pkg: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join("node_modules/@modelcontextprotocol/server/package.json"))
            .unwrap(),
    )
    .unwrap();
    assert_eq!(pkg["version"], "2.4.0");
    let script = include_str!("../../../scripts/fixtures/mcp-modern-sdk/server.mjs");
    let node = std::env::var_os("WIT_LIVE_MODERN_NODE").expect("explicit absolute Node executable");
    assert!(PathBuf::from(&node).is_absolute());
    let mut cmd = tokio::process::Command::new(node);
    cmd.current_dir(root)
        .args(["--input-type=module", "-e", script])
        .env_clear()
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    for key in [
        "SystemRoot",
        "WINDIR",
        "PATH",
        "TEMP",
        "TMP",
        "USERPROFILE",
        "LOCALAPPDATA",
        "APPDATA",
    ] {
        if let Some(value) = std::env::var_os(key) {
            cmd.env(key, value);
        }
    }
    let mut child = cmd.spawn().unwrap();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let base = tokio::time::timeout(Duration::from_secs(10), lines.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    assert!(base.starts_with("http://127.0.0.1:"));
    assert_eq!(
        std::env::var("WIT_LIVE_MODERN_MCP_BEARER").as_deref(),
        Ok("wit-modern-sdk-fixture")
    );
    for (index, mode) in ["json", "sse"].into_iter().enumerate() {
        let mut registry=Registry::parse(&serde_json::to_vec(&json!({"version":1,"servers":{"remote":{"enabled":true,"http":{"url":format!("{base}/{mode}"),"protocol":"stateless_2026"}}}})).unwrap()).unwrap();
        assert!(list_tools(&registry, "remote").await.is_err());
        registry
            .servers
            .get_mut("remote")
            .unwrap()
            .http
            .as_mut()
            .unwrap()
            .bearer_env = Some("WIT_LIVE_MODERN_MCP_BEARER".into());
        let tools = list_tools(&registry, "remote").await.unwrap();
        assert_eq!(tools.len(), 1);
        assert_eq!(tools[0].name, "echo");
        assert!(tools[0].read_only);
        let result = call_selected_tool(
            &registry,
            "remote",
            &tools[0],
            json!({"text":"modern-evidence"}),
        )
        .await
        .unwrap();
        assert_eq!(
            result["content"][0]["text"],
            format!("modern-evidence:{}", index + 1)
        );
        println!("MODERN_SDK_{}=PASS", mode.to_ascii_uppercase());
    }
    child.kill().await.unwrap();
    child.wait().await.unwrap();
}
