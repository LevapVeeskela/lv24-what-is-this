//! Shared harness for CLI contract tests (Tasks 12–14, package B).
//!
//! [`TestHome`] isolates each test in a fresh temp dir wired through
//! `WIT_CONFIG_DIR` only. No other process environment is touched (child
//! processes may receive controlled `env:` key values via [`Command::env`]);
//! no real network is used, only [`MockProvider`] loopback servers.
//!
//! Mock servers run on a dedicated Tokio runtime on a background thread so
//! blocking `assert_cmd` waits on the test thread never stall them; tests
//! using [`MockProvider`] must therefore be synchronous `#[test]`s.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use assert_cmd::Command;
use tempfile::TempDir;

/// Isolated config home: `<dir>/config.toml` plus `<dir>/cache`.
pub struct TestHome {
    dir: TempDir,
}

impl TestHome {
    /// Fresh temp dir; the CLI is run with `WIT_CONFIG_DIR` set to it.
    pub fn new() -> Self {
        Self {
            dir: tempfile::tempdir().expect("create temp dir"),
        }
    }

    /// Temp root (for `--config` custom paths and path assertions).
    #[allow(dead_code)]
    pub fn root(&self) -> &Path {
        self.dir.path()
    }

    /// Expected default user config path (`<dir>/config.toml`).
    pub fn config_file(&self) -> PathBuf {
        self.dir.path().join("config.toml")
    }

    /// Write the user config file verbatim.
    pub fn write_config(&self, raw: &str) {
        fs::write(self.config_file(), raw).expect("write config.toml fixture");
    }

    /// Minimal valid config with a single `openai_compat` provider.
    #[allow(dead_code)]
    pub fn write_valid_provider(&self, id: &str, model: &str) {
        let raw = format!(
            "[providers.{id}]\n\
             kind = \"openai_compat\"\n\
             label = \"Test\"\n\
             base_url = \"https://api.example.com/v1\"\n\
             model = \"{model}\"\n\
             api_key = \"none\"\n"
        );
        self.write_config(&raw);
    }

    /// `what-is-this` with `WIT_CONFIG_DIR` pointed at this home.
    pub fn cmd(&self) -> Command {
        let mut cmd = Command::cargo_bin("what-is-this").expect("find what-is-this binary");
        cmd.env("WIT_CONFIG_DIR", self.dir.path());
        cmd
    }

    /// Config with one `openai_compat` provider whose key comes from the
    /// named env var; `default_provider` is set to it.
    #[allow(dead_code)]
    pub fn write_mock_provider(&self, id: &str, base_url: &str, model: &str, key_env: &str) {
        let raw = format!(
            "default_provider = \"{id}\"\n\
             \n\
             [providers.{id}]\n\
             kind = \"openai_compat\"\n\
             label = \"Mock\"\n\
             base_url = \"{base_url}\"\n\
             model = \"{model}\"\n\
             api_key = \"env:{key_env}\"\n"
        );
        self.write_config(&raw);
    }

    /// Config with one local loopback provider (`api_key = "none"`;
    /// `default_provider` is set to it). Needs no network and no key.
    #[allow(dead_code)]
    pub fn write_local_provider(&self, id: &str) {
        let raw = format!(
            "default_provider = \"{id}\"\n\
             \n\
             [providers.{id}]\n\
             kind = \"openai_compat\"\n\
             label = \"Local\"\n\
             base_url = \"http://127.0.0.1:11434/v1\"\n\
             model = \"local-model\"\n\
             api_key = \"none\"\n"
        );
        self.write_config(&raw);
    }

    /// Expected models-cache path (`<dir>/cache/models-cache.json`).
    #[allow(dead_code)]
    pub fn cache_file(&self) -> PathBuf {
        self.dir.path().join("cache").join("models-cache.json")
    }

    /// Seed `models-cache.json` for one provider (creates `cache/` as needed).
    #[allow(dead_code)]
    pub fn write_models_cache(&self, provider_id: &str, fetched_at_unix: u64, models: &[&str]) {
        let cache = self.cache_file();
        if let Some(parent) = cache.parent() {
            fs::create_dir_all(parent).expect("create cache dir");
        }
        let cfg = wit_core::Config::load(
            &wit_core::AppPaths::from_config_file(self.config_file()),
            self.root(),
        )
        .unwrap()
        .config;
        let scope = wit_core::providers::model_cache_scope(&cfg.providers[provider_id], true);
        let raw = serde_json::json!({
            "version": 1,
            "providers": {
                provider_id: {
                    "fetched_at_unix": fetched_at_unix,
                    "scope": scope,
                    "models": models,
                }
            }
        });
        fs::write(
            &cache,
            serde_json::to_string_pretty(&raw).expect("cache JSON"),
        )
        .expect("write models-cache.json fixture");
    }

    /// Write `content` to `<root>/work/<name>` (creating `work/`), returning
    /// the file path for use as an `ask` positional argument.
    #[allow(dead_code)]
    pub fn work_file(&self, name: &str, content: &str) -> PathBuf {
        let dir = self.dir.path().join("work");
        fs::create_dir_all(&dir).expect("create work dir");
        let path = dir.join(name);
        fs::write(&path, content).expect("write work fixture");
        path
    }
}

/// Current Unix time in seconds (for seeding a fresh models cache).
#[allow(dead_code)]
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time")
        .as_secs()
}

/// SSE body for `POST /v1/chat/completions`: one `data:` block per delta,
/// an optional usage block, then `[DONE]`.
#[allow(dead_code)]
pub fn chat_sse(deltas: &[&str], usage: Option<(u32, u32)>) -> String {
    let mut body = String::new();
    for delta in deltas {
        let payload = serde_json::json!({"choices": [{"delta": {"content": delta}}]});
        body.push_str(&format!("data: {payload}\n\n"));
    }
    if let Some((input, output)) = usage {
        body.push_str(&format!(
            "data: {{\"choices\":[],\"usage\":{{\"prompt_tokens\":{input},\"completion_tokens\":{output}}}}}\n\n"
        ));
    }
    body.push_str("data: [DONE]\n\n");
    body
}

type MountRequest = (wiremock::Mock, tokio::sync::oneshot::Sender<()>);

/// Mock provider server on a dedicated Tokio runtime thread.
///
/// The runtime lives on a background thread so blocking `assert_cmd` waits
/// on the test thread never stall the mock server. Tests using this helper
/// must be synchronous `#[test]`s (`blocking_recv` panics inside a Tokio
/// runtime context).
#[allow(dead_code)]
pub struct MockProvider {
    base_uri: String,
    mount_tx: tokio::sync::mpsc::UnboundedSender<MountRequest>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

#[allow(dead_code)]
impl MockProvider {
    /// Start the server; blocks until the base URI is known.
    pub fn start() -> Self {
        let (uri_tx, uri_rx) = std::sync::mpsc::channel::<String>();
        let (mount_tx, mut mount_rx) = tokio::sync::mpsc::unbounded_channel::<MountRequest>();
        let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();
        let thread = std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("mock Tokio runtime");
            rt.block_on(async move {
                let server = wiremock::MockServer::start().await;
                uri_tx.send(server.uri()).expect("mock uri receiver alive");
                let mut shutdown_rx = shutdown_rx;
                loop {
                    tokio::select! {
                        _ = &mut shutdown_rx => break,
                        msg = mount_rx.recv() => match msg {
                            Some((mock, ack)) => {
                                mock.mount(&server).await;
                                let _ = ack.send(());
                            }
                            None => break,
                        },
                    }
                }
            });
        });
        let base_uri = uri_rx.recv().expect("mock server started");
        Self {
            base_uri,
            mount_tx,
            shutdown_tx: Some(shutdown_tx),
            thread: Some(thread),
        }
    }

    /// Base URI of the mock server (append `/v1` for an OpenAI-style base).
    pub fn base_uri(&self) -> &str {
        &self.base_uri
    }

    /// Mount a mock; blocks until it is active.
    pub fn mount(&self, mock: wiremock::Mock) {
        let (ack_tx, ack_rx) = tokio::sync::oneshot::channel::<()>();
        self.mount_tx
            .send((mock, ack_tx))
            .expect("mock runtime alive");
        ack_rx.blocking_recv().expect("mount applied");
    }
}

impl Drop for MockProvider {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
