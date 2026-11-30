//! CLI/config contract tests (Task 12, package B).
//!
//! Written from `task-12-brief.md`, not from the implementation. Isolation is
//! via `WIT_CONFIG_DIR` only; no network, no other env mutation.
//!
//! Advisor pins (Tasks 12-15 rulings, Task-12-relevant subset):
//! - Exit map: unknown command 2, invalid config `validate` 3, missing `get`
//!   key nonzero (1 or 3 per implementation) with the key named on stderr.
//! - stdout purity: `set`/`path`/`get` print only the documented output
//!   (nothing extra, no log lines); errors go to stderr, never stdout.
//! - `config path` is load-free: works with a missing or invalid config file.
//! - `--config <file>` is honored exactly; `set` writes that file, not
//!   `config.toml`.
//! - `get` scalars print bare (unquoted); `show` prints valid TOML that
//!   contains the spec defaults.
//!
//! Assumptions (see the package-B report):
//! - `config set` prints nothing on success (no documented output).
//! - `config get` prints the bare scalar plus a single newline; tables print
//!   as a TOML fragment.
//! - A missing key in `config get` is a `Config`-class error, so exit code 3
//!   (exit 1 is also accepted — both are documented nonzero codes).

mod common;

use common::TestHome;
use predicates::prelude::*;
use toml_edit::DocumentMut;

fn parse_toml(raw: &str, what: &str) -> DocumentMut {
    raw.parse()
        .unwrap_or_else(|e| panic!("{what} must be valid TOML ({e}), got:\n{raw}"))
}

#[test]
fn config_path_prints_the_config_file() {
    let home = TestHome::new();
    // Load-free, missing file: no config.toml exists at all.
    assert!(
        !home.config_file().exists(),
        "fixture must start without a config file"
    );

    let expected = format!("{}\n", home.config_file().display());
    home.cmd()
        .args(["config", "path"])
        .assert()
        .success()
        .stdout(predicate::str::diff(expected))
        .stderr(predicate::str::is_empty());
}

#[test]
fn config_set_then_get_round_trips_a_dotted_key() {
    let home = TestHome::new();

    // run config set context.max_files 7 — no documented stdout.
    home.cmd()
        .args(["config", "set", "context.max_files", "7"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());

    // run config get context.max_files -> "7" (bare scalar, nothing else).
    home.cmd()
        .args(["config", "get", "context.max_files"])
        .assert()
        .success()
        .stdout(predicate::str::diff("7\n"))
        .stderr(predicate::str::is_empty());

    // The file is valid TOML carrying the typed new value ...
    let raw = std::fs::read_to_string(home.config_file()).expect("read back config.toml");
    let doc = parse_toml(&raw, "config.toml after set");
    assert_eq!(
        doc["context"]["max_files"].as_integer(),
        Some(7),
        "config file must carry max_files = 7, got:\n{raw}"
    );

    // ... and the result validates.
    home.cmd().args(["config", "validate"]).assert().success();
}

#[test]
fn config_set_dotted_provider_key_round_trips() {
    let home = TestHome::new();
    home.write_valid_provider("openai", "gpt-4o");

    home.cmd()
        .args(["config", "set", "providers.openai.model", "gpt-x"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
    home.cmd()
        .args(["config", "get", "providers.openai.model"])
        .assert()
        .success()
        .stdout(predicate::str::diff("gpt-x\n"))
        .stderr(predicate::str::is_empty());

    // A string with spaces is quoted in the file and reads back unquoted.
    home.cmd()
        .args(["config", "set", "providers.openai.model", "my custom model"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
    home.cmd()
        .args(["config", "get", "providers.openai.model"])
        .assert()
        .success()
        .stdout(predicate::str::diff("my custom model\n"))
        .stderr(predicate::str::is_empty());
    let raw = std::fs::read_to_string(home.config_file()).expect("read back config.toml");
    let doc = parse_toml(&raw, "config.toml after provider set");
    assert_eq!(
        doc["providers"]["openai"]["model"].as_str(),
        Some("my custom model"),
        "model must round-trip, got:\n{raw}"
    );
    assert!(
        raw.contains("\"my custom model\""),
        "value with spaces must be quoted in TOML, got:\n{raw}"
    );

    home.cmd().args(["config", "validate"]).assert().success();
}

#[test]
fn invalid_config_exits_3() {
    let home = TestHome::new();
    home.write_config("default_provider = \"missing\"\n");

    // write default_provider = "missing"; config validate -> exit 3,
    // error on stderr (naming the provider id), nothing on stdout.
    home.cmd()
        .args(["config", "validate"])
        .assert()
        .failure()
        .code(3)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("missing"));

    // config path is load-free: still prints the exact path on invalid config.
    let expected = format!("{}\n", home.config_file().display());
    home.cmd()
        .args(["config", "path"])
        .assert()
        .success()
        .stdout(predicate::str::diff(expected))
        .stderr(predicate::str::is_empty());
}

#[test]
fn unknown_command_exits_2() {
    let home = TestHome::new();
    home.cmd()
        .arg("frobnicate")
        .assert()
        .failure()
        .code(2)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("frobnicate"));
}

#[test]
fn custom_config_flag_is_honored() {
    let home = TestHome::new();
    let custom = home.root().join("custom.toml");

    // config path prints that exact file.
    let expected = format!("{}\n", custom.display());
    home.cmd()
        .arg("--config")
        .arg(&custom)
        .args(["config", "path"])
        .assert()
        .success()
        .stdout(predicate::str::diff(expected))
        .stderr(predicate::str::is_empty());

    // config set writes it and not config.toml.
    home.cmd()
        .arg("--config")
        .arg(&custom)
        .args(["config", "set", "context.max_files", "9"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());
    assert!(custom.is_file(), "custom file must be written");
    assert!(
        !home.config_file().exists(),
        "default config.toml must stay untouched"
    );
    let raw = std::fs::read_to_string(&custom).expect("read back custom.toml");
    let doc = parse_toml(&raw, "custom.toml after set");
    assert_eq!(
        doc["context"]["max_files"].as_integer(),
        Some(9),
        "custom file must carry max_files = 9, got:\n{raw}"
    );

    // --config reads it back, bare scalar only.
    home.cmd()
        .arg("--config")
        .arg(&custom)
        .args(["config", "get", "context.max_files"])
        .assert()
        .success()
        .stdout(predicate::str::diff("9\n"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn config_show_prints_resolved_toml() {
    let home = TestHome::new();
    home.write_valid_provider("openai", "gpt-x");

    let output = home
        .cmd()
        .args(["config", "show"])
        .output()
        .expect("run config show");
    assert!(output.status.success(), "config show must succeed");
    assert!(
        output.stderr.is_empty(),
        "show must not log to stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let doc = parse_toml(&stdout, "config show output");

    // Resolved TOML contains the provider entry ...
    assert_eq!(
        doc["providers"]["openai"]["model"].as_str(),
        Some("gpt-x"),
        "show must contain the provider entry, got:\n{stdout}"
    );
    // ... and the spec defaults.
    assert_eq!(
        doc["version"].as_integer(),
        Some(1),
        "show must contain version = 1, got:\n{stdout}"
    );
    assert_eq!(
        doc["context"]["max_files"].as_integer(),
        Some(500),
        "show must contain the default max_files = 500, got:\n{stdout}"
    );
    assert_eq!(
        doc["ui"]["locale"].as_str(),
        Some("en"),
        "show must contain the default locale, got:\n{stdout}"
    );
}

#[test]
fn config_get_missing_key_fails_with_clear_error() {
    let home = TestHome::new();

    let output = home
        .cmd()
        .args(["config", "get", "no.such.key"])
        .output()
        .expect("run config get");
    assert!(
        !output.status.success(),
        "config get for a missing key must fail"
    );
    let code = output.status.code().expect("exit code");
    assert!(
        code == 1 || code == 3,
        "missing key must exit 1 or 3 (documented nonzero codes), got {code}"
    );
    assert!(
        output.stdout.is_empty(),
        "errors go to stderr, stdout must be empty, got: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("no.such.key"),
        "stderr must name the missing key, got: {stderr}"
    );
}
