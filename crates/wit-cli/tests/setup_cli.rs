//! CLI contract tests for Task 15, package B: `setup` wizard and menu cache.
//!
//! Written from `task-15-brief.md` plus the Task 15 review's two Important
//! fixes (package A owns `src/`): the structured menu title schema and the
//! setup user-layer behavior (overlay isolation, `default_provider`
//! only-when-empty, exact `--skip-verify` usage error, keyring seam).
//! Isolation is via `WIT_CONFIG_DIR` only (see `common::TestHome`); no real
//! network is used (`--skip-verify` everywhere) and no real keychain is
//! touched.
//!
//! Assumptions (also recorded in `task-15-b-report.md`):
//! - Non-interactive `setup` requires `--preset` + `--provider`; with
//!   `--skip-verify` it also requires `--model`, enforced by clap
//!   (`requires = "model"`): failure exits exactly 2 and stderr names
//!   `--model`.
//! - `--key-env VAR` records `api_key = "env:VAR"`; `--api-key-stdin`
//!   conflicts with it at the clap level (exit 2).
//! - `setup` reads the merged (user + project overlay) config but writes
//!   only the user layer: project overrides (context values, an existing
//!   provider's model, project `default_provider`) must never leak into the
//!   user `config.toml`. The menu cache is built from the reloaded merged
//!   config, so it reflects the project overrides.
//! - `default_provider` is set only when empty (`None` or `""`): a
//!   pre-existing default survives `setup` for another provider.
//! - The menu cache lives at `<WIT_CONFIG_DIR>/cache/menu-cache.json` and
//!   `config set` refreshes it after a successful write.
//! - Keychain non-interaction for `--key-env` is asserted black-box:
//!   success with no TTY (any `dialoguer` prompt would fail) plus the
//!   `env:` source on disk; no keyring API is reachable from these tests.
//! - A non-local provider set up with no key available must warn on
//!   stderr (never silent); the config still records the keyring source.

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

/// Menu-cache provider ids, sorted.
fn menu_provider_ids(raw: &str) -> Vec<String> {
    let doc: Json = raw.parse().expect("menu cache must be valid JSON");
    let mut ids: Vec<String> = doc["providers"]
        .as_array()
        .expect("menu cache must carry a providers array")
        .iter()
        .filter_map(|p| p["id"].as_str().map(str::to_string))
        .collect();
    ids.sort();
    ids
}

/// Fresh temp dir used as a child-process cwd with no project overlay.
fn clean_workdir() -> tempfile::TempDir {
    tempfile::tempdir().expect("work dir works")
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

    // clap enforces `--skip-verify`'s `requires = "model"`: a usage error,
    // exit exactly 2 (never the runtime config error, exit 3), naming
    // `--model` on stderr.
    home.cmd()
        .args([
            "setup",
            "--preset",
            "ollama",
            "--provider",
            "local",
            "--skip-verify",
        ])
        .assert()
        .failure()
        .code(2)
        .stderr(predicates::str::contains("--model"));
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

/// Review fix 1: `setup` writes only the user layer, while the menu cache
/// reflects the merged (user + project overlay) config.
///
/// The user config already has two providers (`existing`, `keep`) and a
/// user default. A temp project overlay lowers `context.max_files`, retunes
/// the existing `existing` provider's model and switches
/// `default_provider` to `keep` (an overlay may only tune existing
/// providers; it may not define new ones). `setup` runs with cwd inside
/// that project: the user `config.toml` must NOT absorb the overlay (no
/// project model, no `max_files = 7`, no project default), while the menu
/// cache — built from the reloaded merged config — carries all three
/// providers and the merged values.
#[test]
fn setup_writes_user_layer_only_while_menu_cache_uses_merged_config() {
    let home = TestHome::new();
    home.write_config(
        "default_provider = \"existing\"\n\
         \n\
         [providers.existing]\n\
         kind = \"openai_compat\"\n\
         label = \"Existing\"\n\
         base_url = \"http://127.0.0.1:11434/v1\"\n\
         model = \"user-model\"\n\
         api_key = \"none\"\n\
         \n\
         [providers.keep]\n\
         kind = \"openai_compat\"\n\
         label = \"Keep\"\n\
         base_url = \"http://127.0.0.1:11435/v1\"\n\
         model = \"keep-model\"\n\
         api_key = \"none\"\n",
    );
    let project = tempfile::tempdir().expect("project dir works");
    fs::write(
        project.path().join(".what-is-this.toml"),
        "default_provider = \"keep\"\n\
         \n\
         [context]\n\
         max_files = 7\n\
         \n\
         [providers.existing]\n\
         model = \"project-model\"\n",
    )
    .expect("project overlay works");

    home.cmd()
        .current_dir(project.path())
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

    // User layer: the freshly set-up provider, the pre-existing providers
    // and the pre-existing user default ...
    let raw = fs::read_to_string(home.config_file()).expect("config.toml was written");
    assert!(
        raw.contains("[providers.local]"),
        "user config must carry the new provider, got:\n{raw}"
    );
    assert!(
        raw.contains("model = \"qwen\""),
        "user config must carry the new model, got:\n{raw}"
    );
    assert!(
        raw.contains("[providers.existing]"),
        "user config must keep the pre-existing provider, got:\n{raw}"
    );
    assert!(
        raw.contains("model = \"user-model\""),
        "user config must keep the user-layer model, got:\n{raw}"
    );
    assert!(
        raw.contains("default_provider = \"existing\""),
        "pre-existing user default must survive, got:\n{raw}"
    );
    // ... and none of the project overlay leaks into it.
    for needle in [
        "project-model",
        "default_provider = \"keep\"",
        "max_files = 7",
    ] {
        assert!(
            !raw.contains(needle),
            "user config must not absorb the project overlay ({needle:?}), got:\n{raw}"
        );
    }

    // Merged view: the overlay still wins for readers in the project dir.
    home.cmd()
        .current_dir(project.path())
        .args(["config", "get", "default_provider"])
        .assert()
        .success()
        .stdout(predicates::str::diff("keep\n"));
    home.cmd()
        .current_dir(project.path())
        .args(["config", "get", "providers.existing.model"])
        .assert()
        .success()
        .stdout(predicates::str::diff("project-model\n"));
    home.cmd()
        .current_dir(project.path())
        .args(["config", "get", "context.max_files"])
        .assert()
        .success()
        .stdout(predicates::str::diff("7\n"));

    // Menu cache: built from the reloaded merged config, so it carries the
    // overlay values alongside the new provider.
    let menu = fs::read_to_string(menu_cache_file(&home)).expect("menu cache was written");
    assert_eq!(
        menu_provider_ids(&menu),
        vec![
            "existing".to_string(),
            "keep".to_string(),
            "local".to_string()
        ],
        "menu cache must reflect the merged provider set, got:\n{menu}"
    );
    assert_eq!(
        menu_provider(&menu, "existing")["model"],
        "project-model",
        "menu cache must carry the overlay provider model, got:\n{menu}"
    );
    assert_eq!(
        menu_provider(&menu, "keep")["model"],
        "keep-model",
        "menu cache must keep the untouched provider model, got:\n{menu}"
    );
    assert_eq!(
        menu_provider(&menu, "local")["model"],
        "qwen",
        "menu cache must carry the setup model, got:\n{menu}"
    );
}

/// Review fix 2a: `default_provider` is set only when empty — a
/// pre-existing default survives `setup` for another provider.
#[test]
fn setup_keeps_existing_default_provider() {
    let home = TestHome::new();
    home.write_local_provider("keep");
    let work = clean_workdir();

    home.cmd()
        .current_dir(work.path())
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
        raw.contains("default_provider = \"keep\""),
        "pre-existing default must survive, got:\n{raw}"
    );
    assert!(
        raw.contains("[providers.keep]"),
        "pre-existing provider must survive, got:\n{raw}"
    );
    assert!(
        raw.contains("[providers.local]"),
        "new provider must be added, got:\n{raw}"
    );

    let menu = fs::read_to_string(menu_cache_file(&home)).expect("menu cache was written");
    assert_eq!(
        menu_provider_ids(&menu),
        vec!["keep".to_string(), "local".to_string()],
        "menu cache must carry both providers, got:\n{menu}"
    );
}

/// Review fix 2b: under `WIT_KEYRING_DISABLED=1`, `--key-env` setup works
/// without touching the real keychain (the seam forces keyring sources to
/// resolve as unavailable; an env source never consults the store).
#[test]
fn setup_key_env_under_disabled_keyring_writes_env_source() {
    let home = TestHome::new();
    const SECRET: &str = "sk-test-seam-sentinel-4d2c";
    let work = clean_workdir();

    home.cmd()
        .current_dir(work.path())
        .env("WIT_KEYRING_DISABLED", "1")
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
        raw.contains("api_key = \"env:OPENAI_API_KEY\""),
        "key source must be env, got:\n{raw}"
    );
    assert!(!raw.contains(SECRET), "secret value must not be persisted");

    let menu = fs::read_to_string(menu_cache_file(&home)).expect("menu cache was written");
    assert!(
        !menu.contains(SECRET),
        "menu cache must never contain the secret value"
    );
}

/// Review fix 2c: a non-local provider set up with no key available must
/// warn on stderr (never silent success); the config still records the
/// keyring source so a later `setup` can store the key.
#[test]
fn setup_non_local_without_key_warns_on_stderr() {
    let home = TestHome::new();
    let work = clean_workdir();

    // No key anywhere: the conventional env var is removed and the seam
    // disables the OS keychain, so the keyring source resolves to "no key".
    let output = home
        .cmd()
        .current_dir(work.path())
        .env("WIT_KEYRING_DISABLED", "1")
        .env_remove("OPENAI_API_KEY")
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "o",
            "--model",
            "m",
            "--skip-verify",
        ])
        .output()
        .expect("run non-local setup without a key");
    assert!(
        output.status.success(),
        "non-local no-key setup records the keyring source and succeeds: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.to_lowercase().contains("warn"),
        "non-local setup with no key must warn on stderr, got: {stderr}"
    );

    let raw = fs::read_to_string(home.config_file()).expect("config.toml was written");
    assert!(
        raw.contains("api_key = \"keyring\""),
        "key source must stay keyring for a later setup, got:\n{raw}"
    );
}

/// Task-17 residual: `--api-key-stdin` cannot work with a disabled keychain
/// — there is nowhere to store the key. Under `WIT_KEYRING_DISABLED=1`
/// setup must refuse before reading stdin: exit 3, stderr names the seam
/// and suggests `--key-env`, stdout stays empty, and no config is written.
#[test]
fn setup_api_key_stdin_under_disabled_keyring_refuses_with_hint() {
    let home = TestHome::new();
    let work = clean_workdir();

    // Empty piped stdin: the command must fail before reading it, but a
    // not-yet-fixed binary would get EOF instead of blocking.
    let output = home
        .cmd()
        .current_dir(work.path())
        .env("WIT_KEYRING_DISABLED", "1")
        .write_stdin("")
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "openai",
            "--model",
            "gpt-4o",
            "--api-key-stdin",
        ])
        .output()
        .expect("run setup --api-key-stdin under the seam");
    assert!(
        !output.status.success(),
        "storing a key with a disabled keychain must fail"
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "disabled-keychain setup must exit 3, got {:?}: {}",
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
        stderr.contains("WIT_KEYRING_DISABLED"),
        "stderr must name the seam, got: {stderr}"
    );
    assert!(
        stderr.contains("--key-env"),
        "stderr must suggest --key-env, got: {stderr}"
    );
    assert!(
        !home.config_file().exists(),
        "no config may be written when setup refuses the key"
    );
}

/// `allow_insecure_http`: non-interactive setup records the opt-in for a
/// plain-HTTP corporate gateway; without the flag the same URL is rejected
/// (exit 3) and no config is written.
#[test]
fn setup_allow_insecure_http_gates_plain_http_gateway() {
    // With the flag: succeeds and records the opt-in.
    let home = TestHome::new();
    let work = clean_workdir();
    home.cmd()
        .current_dir(work.path())
        .env("WIT_KEYRING_DISABLED", "1")
        .env("TEST_KEY", "sk-test-sentinel")
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "corp",
            "--model",
            "corp-model",
            "--base-url",
            "http://100.64.0.1:8080/v1",
            "--key-env",
            "TEST_KEY",
            "--skip-verify",
            "--allow-insecure-http",
        ])
        .assert()
        .success();

    let raw = fs::read_to_string(home.config_file()).expect("config.toml was written");
    assert!(
        raw.contains("allow_insecure_http = true"),
        "config must record the opt-in, got:\n{raw}"
    );

    // The written config validates through the CLI as well.
    home.cmd()
        .current_dir(work.path())
        .args(["config", "validate"])
        .assert()
        .success();

    // Without the flag: the same gateway URL is rejected (exit 3) and no
    // config is written.
    let bare = TestHome::new();
    let bare_work = clean_workdir();
    bare.cmd()
        .current_dir(bare_work.path())
        .env("WIT_KEYRING_DISABLED", "1")
        .env("TEST_KEY", "sk-test-sentinel")
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "corp",
            "--model",
            "corp-model",
            "--base-url",
            "http://100.64.0.1:8080/v1",
            "--key-env",
            "TEST_KEY",
            "--skip-verify",
        ])
        .assert()
        .failure()
        .code(3);
    assert!(
        !bare.config_file().exists(),
        "no config may be written when validation rejects the URL"
    );
}

#[test]
fn setup_key_env_raw_key_is_rejected_without_echoing_it() {
    let home = TestHome::new();
    let sentinel = "sk-live-SENTINEL-env-abc123";
    let output = home
        .cmd()
        .args([
            "setup",
            "--preset",
            "openai",
            "--provider",
            "openai",
            "--model",
            "gpt-4o",
            "--skip-verify",
            "--no-menu",
            "--key-env",
            sentinel,
        ])
        .output()
        .expect("run setup with a raw key as --key-env");
    assert!(
        !output.status.success(),
        "a raw key is not a valid env name"
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "invalid --key-env must be a config error, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains(sentinel),
        "stdout must never echo the key, got: {stdout}"
    );
    assert!(
        !stderr.contains(sentinel),
        "stderr must never echo the key, got: {stderr}"
    );
    assert!(!stderr.is_empty(), "stderr must explain the failure");
    assert!(
        !home.config_file().exists(),
        "a rejected setup must not write a config"
    );
}

#[test]
fn setup_existing_raw_key_parse_error_does_not_echo_it() {
    let home = TestHome::new();
    let sentinel = "sk-live-SENTINEL-parse-xyz";
    home.write_config(&format!(
        "version = 1\n\
         \n\
         [providers.openai]\n\
         kind = \"openai_compat\"\n\
         label = \"OpenAI\"\n\
         base_url = \"https://api.openai.com/v1\"\n\
         model = \"gpt-4o\"\n\
         api_key = \"{sentinel}\"\n"
    ));
    let before = fs::read(home.config_file()).expect("read raw-key config fixture");

    let output = home
        .cmd()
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
        .output()
        .expect("run setup over a raw-key config");
    assert!(
        !output.status.success(),
        "the raw-key config must be rejected"
    );
    assert_eq!(
        output.status.code(),
        Some(3),
        "a rejected user config is a config error, got {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stdout.contains(sentinel),
        "stdout must never echo the key, got: {stdout}"
    );
    assert!(
        !stderr.contains(sentinel),
        "stderr must never echo the key, got: {stderr}"
    );
    assert!(!stderr.is_empty(), "stderr must explain the failure");
    let after = fs::read(home.config_file()).expect("read config after rejected setup");
    assert_eq!(
        before, after,
        "a rejected setup must leave the user config byte-identical"
    );
}
