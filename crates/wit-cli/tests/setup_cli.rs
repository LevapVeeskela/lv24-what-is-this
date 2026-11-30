//! CLI contract tests for Task 15, package B: `setup` wizard and menu cache.
//!
//! Written from `task-15-brief.md` and `task-15-b-contract.md`, not from the
//! implementation (package A owns `src/`). Isolation is via `WIT_CONFIG_DIR`
//! only (see `common::TestHome`); no real network is used (`--skip-verify`
//! everywhere) and no real keychain is touched.
//!
//! Assumptions (also recorded in `task-15-b-report.md`):
//! - Non-interactive `setup` requires `--preset` + `--provider`; with
//!   `--skip-verify` it also requires `--model` (failure is exit 2 or 3).
//! - `--key-env VAR` records `api_key = "env:VAR"`; `--api-key-stdin`
//!   conflicts with it at the clap level (exit 2).
//! - The menu cache lives at `<WIT_CONFIG_DIR>/cache/menu-cache.json` and
//!   `config set` refreshes it after a successful write.
//! - Keychain non-interaction for `--key-env` is asserted black-box:
//!   success with no TTY (any `dialoguer` prompt would fail) plus the
//!   `env:` source on disk; no keyring API is reachable from these tests.

mod common;

use std::fs;

use common::TestHome;
use serde_json::Value as Json;

/// `<WIT_CONFIG_DIR>/cache/menu-cache.json`.
fn menu_cache_file(home: &TestHome) -> std::path::PathBuf {
    home.root().join("cache").join("menu-cache.json")
}

/// Parse the menu cache and return the provider entry with `id`.
fn menu_provider(raw: &str, id: &str) -> Json {
    let doc: Json = raw.parse().expect("menu cache must be valid JSON");
    let providers = doc["providers"]
        .as_array()
        .expect("menu cache must carry a providers array");
    providers
        .iter()
        .find(|p| p["id"] == id)
        .unwrap_or_else(|| panic!("menu cache must contain provider {id:?}, got: {doc}"))
        .clone()
}

#[test]
fn setup_non_interactive_local_preset_writes_config_and_menu_cache() {
    let home = TestHome::new();

    home.cmd()
        .args([
            "setup",
            "--preset",
            "ollama",
            "--provider",
            "local",
            "--model",
            "qwen",
            "--skip-verify",
        ])
        .assert()
        .success();

    let raw = fs::read_to_string(home.config_file()).expect("config.toml was written");
    assert!(
        raw.contains("default_provider = \"local\""),
        "default_provider must be local, got:\n{raw}"
    );
    assert!(
        raw.contains("kind = \"openai_compat\""),
        "ollama preset kind must be openai_compat, got:\n{raw}"
    );
    assert!(
        raw.contains("api_key = \"none\""),
        "local preset must record api_key none, got:\n{raw}"
    );
    assert!(
        raw.contains("model = \"qwen\""),
        "model must be recorded, got:\n{raw}"
    );

    let menu = fs::read_to_string(menu_cache_file(&home)).expect("menu cache was written");
    let entry = menu_provider(&menu, "local");
    assert_eq!(entry["model"], "qwen", "menu cache must carry the model");
    assert!(
        entry["label"].is_string(),
        "menu cache must carry a label, got: {entry}"
    );
}

#[test]
fn setup_env_key_source_is_recorded_without_the_secret() {
    let home = TestHome::new();
    const SECRET: &str = "sk-test-sentinel-9f8b7a-se setup-b";

    home.cmd()
        .env("OPENAI_API_KEY", SECRET)
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "o",
            "--model",
            "m",
            "--key-env",
            "OPENAI_API_KEY",
            "--skip-verify",
        ])
        .assert()
        .success();

    let raw = fs::read_to_string(home.config_file()).expect("config.toml was written");
    assert!(
        raw.contains("env:OPENAI_API_KEY"),
        "config must record the env source, got:\n{raw}"
    );
    assert!(
        !raw.contains(SECRET),
        "config must never contain the secret value"
    );

    // The resolved value also reads back as the env reference, not the secret.
    home.cmd()
        .args(["config", "get", "providers.o.api_key"])
        .assert()
        .success()
        .stdout(predicates::str::diff("env:OPENAI_API_KEY\n"));

    let menu = fs::read_to_string(menu_cache_file(&home)).expect("menu cache was written");
    let entry = menu_provider(&menu, "o");
    assert_eq!(entry["model"], "m", "menu cache must carry the model");
    assert!(
        !menu.contains(SECRET),
        "menu cache must never contain the secret value"
    );
    assert!(
        !menu.contains("OPENAI_API_KEY"),
        "menu cache must not even name the key var, got:\n{menu}"
    );
}

#[test]
fn setup_no_menu_skips_the_menu_cache() {
    let home = TestHome::new();

    home.cmd()
        .args([
            "setup",
            "--preset",
            "ollama",
            "--provider",
            "local",
            "--model",
            "qwen",
            "--skip-verify",
            "--no-menu",
        ])
        .assert()
        .success();

    assert!(
        home.config_file().is_file(),
        "config must still be written with --no-menu"
    );
    assert!(
        !menu_cache_file(&home).exists(),
        "--no-menu must skip the menu cache"
    );
}

#[test]
fn setup_skip_verify_without_model_fails() {
    let home = TestHome::new();

    let output = home
        .cmd()
        .args([
            "setup",
            "--preset",
            "ollama",
            "--provider",
            "local",
            "--skip-verify",
        ])
        .output()
        .expect("run setup without --model");
    assert!(
        !output.status.success(),
        "--skip-verify without --model must fail"
    );
    let code = output.status.code().expect("exit code");
    assert!(
        code == 2 || code == 3,
        "missing model must exit 2 or 3 (documented codes), got {code}"
    );
    assert!(
        !output.stderr.is_empty(),
        "the failure must explain itself on stderr"
    );
}

#[test]
fn setup_key_env_and_api_key_stdin_conflict() {
    let home = TestHome::new();

    // clap rejects the conflict before any stdin is read, so no stdin is piped.
    home.cmd()
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "o",
            "--model",
            "m",
            "--key-env",
            "OPENAI_API_KEY",
            "--api-key-stdin",
            "--skip-verify",
        ])
        .assert()
        .failure()
        .code(2);
}

#[test]
fn config_set_refreshes_the_menu_cache() {
    let home = TestHome::new();
    home.cmd()
        .args([
            "setup",
            "--preset",
            "ollama",
            "--provider",
            "local",
            "--model",
            "qwen-first",
            "--skip-verify",
        ])
        .assert()
        .success();
    let before = fs::read_to_string(menu_cache_file(&home)).expect("menu cache was written");
    assert_eq!(
        menu_provider(&before, "local")["model"],
        "qwen-first",
        "precondition: menu cache carries the setup model"
    );

    home.cmd()
        .args(["config", "set", "providers.local.model", "qwen-second"])
        .assert()
        .success();

    let after = fs::read_to_string(menu_cache_file(&home)).expect("menu cache still there");
    assert_eq!(
        menu_provider(&after, "local")["model"],
        "qwen-second",
        "config set must refresh the menu cache, got:\n{after}"
    );
}

#[test]
fn setup_with_key_env_needs_no_prompt_and_touches_no_keychain() {
    let home = TestHome::new();

    // No TTY under `cargo test` and no stdin is piped: any interactive
    // `dialoguer` prompt would fail, so success proves the `--key-env` path
    // is fully non-interactive (in particular it never falls back to a
    // keychain-backed prompt).
    let output = home
        .cmd()
        .env("OPENAI_API_KEY", "sk-test-no-prompt-sentinel")
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "o",
            "--model",
            "m",
            "--key-env",
            "OPENAI_API_KEY",
            "--skip-verify",
        ])
        .output()
        .expect("run setup with --key-env");
    assert!(
        output.status.success(),
        "--key-env setup must succeed non-interactively: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "no warnings expected on the clean path, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("config.toml"),
        "setup must print the config path, got: {stdout}"
    );

    let raw = fs::read_to_string(home.config_file()).expect("config.toml was written");
    assert!(
        raw.contains("api_key = \"env:OPENAI_API_KEY\""),
        "key source must be env, got:\n{raw}"
    );
    assert!(
        !raw.contains("sk-test-no-prompt-sentinel"),
        "secret value must not be persisted"
    );
}
