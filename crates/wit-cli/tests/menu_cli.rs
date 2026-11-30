//! `menu status` contract tests (desktop shell plan, Task 7).
//!
//! Isolation: `WIT_CONFIG_DIR` (via [`common::TestHome`]) points at a fresh
//! temp dir, so the cache probe never sees a real config. `menu status` is
//! read-only everywhere — it never installs a package and never writes the
//! registry — so it is safe on Windows, Linux and CI alike. `menu install`
//! is covered only through its argument validation against a bogus external
//! dir (exit 3 before any write); no real package install runs in automated
//! tests.

mod common;

use assert_cmd::Command;
use common::TestHome;
use predicates::prelude::*;
use tempfile::TempDir;

/// `what-is-this` with an isolated config home.
fn status_cmd(home: &TestHome) -> Command {
    let mut cmd = home.cmd();
    cmd.arg("menu").arg("status");
    cmd
}

#[test]
fn menu_status_on_a_fresh_home_reports_all_fields() {
    let home = TestHome::new();
    status_cmd(&home)
        .assert()
        .success()
        .stdout(predicate::str::contains("installed:"))
        .stdout(predicate::str::contains("top-level:"))
        .stdout(predicate::str::contains("fallback:"))
        .stdout(predicate::str::contains("cache: no"))
        .stdout(predicate::str::contains("gui:"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn menu_status_sees_a_seeded_menu_cache() {
    let home = TestHome::new();
    let cache = home.root().join("cache");
    std::fs::create_dir_all(&cache).expect("create cache dir");
    std::fs::write(
        cache.join("menu-cache.json"),
        r#"{"version":1,"locale":"ru","enabled":true,"show_settings_item":true,"titles":{"en":{"root":"What is this?","settings":"Settings…","setup":"What is this? — Set up…"},"ru":{"root":"Что это?","settings":"Настройки…","setup":"Что это? — Настроить…"},"zh-CN":{"root":"这是什么？","settings":"设置…","setup":"这是什么？— 设置…"}},"providers":[]}"#,
    )
    .expect("seed menu-cache.json");
    status_cmd(&home)
        .assert()
        .success()
        .stdout(predicate::str::contains("cache: yes"));
}

#[test]
fn menu_rejects_an_unknown_action() {
    let home = TestHome::new();
    let mut cmd = home.cmd();
    cmd.args(["menu", "bogus"]).assert().failure().code(2);
}

#[test]
fn menu_install_validates_the_external_dir_before_any_write() {
    // A missing external dir is a config error (exit 3) raised before any
    // registry or package write, so this is side-effect free everywhere.
    let home = TestHome::new();
    let missing = TempDir::new()
        .expect("temp dir")
        .path()
        .join("no-such-external-dir");
    let mut cmd = home.cmd();
    cmd.args(["menu", "install", "--no-top-level", "--external-dir"])
        .arg(&missing)
        .assert()
        .failure()
        .code(3)
        .stderr(predicate::str::contains("external dir"))
        .stdout(predicate::str::is_empty());
}

#[test]
fn menu_install_without_dev_and_with_top_level_is_a_config_error() {
    // The signed release path does not exist in this build: a config error
    // (exit 3), raised after the fallback validation so the message names
    // the remedy. Uses an empty temp external dir so validation fails first
    // without touching the registry.
    let home = TestHome::new();
    let empty = TempDir::new().expect("temp dir");
    let mut cmd = home.cmd();
    cmd.args(["menu", "install", "--external-dir"])
        .arg(empty.path())
        .assert()
        .failure()
        .code(3)
        .stdout(predicate::str::is_empty());
}
