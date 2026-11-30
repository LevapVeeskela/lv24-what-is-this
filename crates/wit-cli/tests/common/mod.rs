//! Shared harness for CLI contract tests (Task 12, package B).
//!
//! [`TestHome`] isolates each test in a fresh temp dir wired through
//! `WIT_CONFIG_DIR` only. No other process environment is touched and no
//! network is used.

use std::fs;
use std::path::{Path, PathBuf};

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
}
