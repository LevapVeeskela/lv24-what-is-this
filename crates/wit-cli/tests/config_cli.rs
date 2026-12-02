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
        Some("system"),
        "show must contain the default locale, got:\n{stdout}"
    );
}

#[test]
fn config_show_discloses_the_project_overlay() {
    let home = TestHome::new();
    home.write_valid_provider("openai", "gpt-x");
    let project = home.root().join("project");
    std::fs::create_dir_all(&project).expect("create project dir");
    let overlay = project.join(".what-is-this.toml");
    std::fs::write(&overlay, "[context]\nmax_files = 7\n").expect("write overlay");

    let output = home
        .cmd()
        .current_dir(&project)
        .args(["config", "show"])
        .output()
        .expect("run config show from an overlaid project");
    assert!(output.status.success(), "config show must succeed");
    assert!(
        output.stderr.is_empty(),
        "show must not log to stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let first = stdout.lines().next().expect("show output is not empty");
    assert_eq!(
        first,
        format!("# project overlay: {}", overlay.display()),
        "show must name the applied project overlay, got:\n{stdout}"
    );
    // The comment is valid TOML, and the merged value comes from the overlay.
    let doc = parse_toml(&stdout, "config show output with overlay");
    assert_eq!(
        doc["context"]["max_files"].as_integer(),
        Some(7),
        "show must reflect the overlay value, got:\n{stdout}"
    );
}

#[test]
fn config_set_warns_when_a_project_overlay_is_active() {
    let home = TestHome::new();
    let project = home.root().join("project");
    std::fs::create_dir_all(&project).expect("create project dir");
    std::fs::write(
        project.join(".what-is-this.toml"),
        "[context]\nmax_files = 7\n",
    )
    .expect("write overlay");

    home.cmd()
        .current_dir(&project)
        .args(["config", "set", "context.max_files", "900"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("project overlay").and(predicate::str::contains("may shadow")),
        );

    // The write landed in the user file ...
    let raw = std::fs::read_to_string(home.config_file()).expect("read config.toml");
    let doc = parse_toml(&raw, "config.toml after shadowed set");
    assert_eq!(
        doc["context"]["max_files"].as_integer(),
        Some(900),
        "set must still write the user file, got:\n{raw}"
    );

    // ... but the merged value still comes from the overlay (exit 0).
    home.cmd()
        .current_dir(&project)
        .args(["config", "get", "context.max_files"])
        .assert()
        .success()
        .stdout(predicate::str::diff("7\n"));
}

#[test]
fn config_set_warns_only_for_overlay_shadowable_keys() {
    let home = TestHome::new();
    home.write_valid_provider("openai", "gpt-4o");
    let project = home.root().join("project");
    std::fs::create_dir_all(&project).expect("create project dir");
    std::fs::write(
        project.join(".what-is-this.toml"),
        "[context]\nmax_files = 7\n",
    )
    .expect("write overlay");

    // User-layer-only keys cannot be shadowed by an overlay: no warning.
    for (key, value) in [
        ("ui.theme", "dark"),
        ("update.channel", "beta"),
        ("providers.openai.base_url", "https://api.example.com/v2"),
    ] {
        home.cmd()
            .current_dir(&project)
            .args(["config", "set", key, value])
            .assert()
            .success()
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::is_empty());
    }

    // Keys the overlay schema can carry do warn.
    for (key, value) in [
        ("providers.openai.model", "gpt-y"),
        ("context.max_files", "900"),
    ] {
        home.cmd()
            .current_dir(&project)
            .args(["config", "set", key, value])
            .assert()
            .success()
            .stdout(predicate::str::is_empty())
            .stderr(predicate::str::contains("may shadow").and(predicate::str::contains(key)));
    }
}

#[test]
fn config_validate_rejects_invalid_extra_ignore_glob() {
    let home = TestHome::new();
    home.write_config(
        "version = 1\n\
         \n\
         [context]\n\
         max_file_bytes = 131072\n\
         max_total_bytes = 1048576\n\
         max_files = 500\n\
         use_gitignore = true\n\
         follow_symlinks = false\n\
         skip_secret_files = true\n\
         extra_ignore = [\"[bad\"]\n",
    );

    home.cmd()
        .args(["config", "validate"])
        .assert()
        .failure()
        .code(3)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("extra_ignore"));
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

// --- Task 12 review regression pins (Important fixes + behaviours) ---
//
// These tests pin the review fixes; they are written from the brief/spec,
// not from the pre-fix implementation.

#[test]
fn set_datetime_like_value_stays_a_string_and_config_loads() {
    let home = TestHome::new();
    home.write_valid_provider("openai", "gpt-4o");

    // A date-shaped value must be stored as a string, not a TOML datetime.
    home.cmd()
        .args(["config", "set", "providers.openai.model", "2026-11-30"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());

    // The resulting file must still load: validation passes ...
    home.cmd().args(["config", "validate"]).assert().success();

    // ... and the value reads back verbatim.
    home.cmd()
        .args(["config", "get", "providers.openai.model"])
        .assert()
        .success()
        .stdout(predicate::str::diff("2026-11-30\n"))
        .stderr(predicate::str::is_empty());

    let raw = std::fs::read_to_string(home.config_file()).expect("read back config.toml");
    let doc = parse_toml(&raw, "config.toml after datetime-like set");
    assert_eq!(
        doc["providers"]["openai"]["model"].as_str(),
        Some("2026-11-30"),
        "datetime-like value must stay a TOML string, got:\n{raw}"
    );
}

#[test]
fn show_and_get_inspect_an_invalid_config() {
    let home = TestHome::new();
    home.write_config("default_provider = \"missing\"\n");

    // Inspection does not validate: `show` succeeds and shows the value.
    let output = home
        .cmd()
        .args(["config", "show"])
        .output()
        .expect("run config show");
    assert!(
        output.status.success(),
        "config show must succeed on an invalid config"
    );
    assert!(
        output.stderr.is_empty(),
        "show must not log to stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let _doc = parse_toml(&stdout, "config show output on invalid config");
    assert!(
        stdout.contains("missing"),
        "show must surface the configured value, got:\n{stdout}"
    );

    // ... and so does `get` for the offending scalar.
    home.cmd()
        .args(["config", "get", "default_provider"])
        .assert()
        .success()
        .stdout(predicate::str::diff("missing\n"))
        .stderr(predicate::str::is_empty());

    // Validation still rejects the same file with exit code 3.
    home.cmd()
        .args(["config", "validate"])
        .assert()
        .failure()
        .code(3)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains("missing"));
}

#[test]
fn set_preserves_comments_when_target_section_is_absent() {
    let home = TestHome::new();
    home.write_config(
        "# keep me: hand-tuned providers\n\
         default_provider = \"openai\"\n\
         \n\
         [providers.openai]\n\
         kind = \"openai_compat\"\n\
         label = \"Test\"\n\
         base_url = \"https://api.example.com/v1\"\n\
         model = \"gpt-4o\"\n\
         api_key = \"none\"\n",
    );

    home.cmd()
        .args(["config", "set", "context.max_files", "9"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());

    let raw = std::fs::read_to_string(home.config_file()).expect("read back config.toml");
    assert!(
        raw.contains("# keep me: hand-tuned providers"),
        "set must preserve comments, got:\n{raw}"
    );
    let doc = parse_toml(&raw, "config.toml after set with absent section");
    assert_eq!(
        doc["context"]["max_files"].as_integer(),
        Some(9),
        "context.max_files must be 9, got:\n{raw}"
    );
    // The touched section is completed from defaults so the file loads ...
    assert_eq!(
        doc["context"]["max_file_bytes"].as_integer(),
        Some(131_072),
        "context must be completed from defaults, got:\n{raw}"
    );
    // ... but untouched sections stay absent (defaults apply at load).
    for section in ["[ui]", "[menu]", "[update]"] {
        assert!(
            !raw.contains(section),
            "only the context section may be completed, found {section} in:\n{raw}"
        );
    }
    // Pre-existing values survive the completion.
    assert_eq!(
        doc["providers"]["openai"]["model"].as_str(),
        Some("gpt-4o"),
        "provider entry must survive, got:\n{raw}"
    );

    home.cmd().args(["config", "validate"]).assert().success();
    home.cmd()
        .args(["config", "get", "context.max_files"])
        .assert()
        .success()
        .stdout(predicate::str::diff("9\n"))
        .stderr(predicate::str::is_empty());
}

#[test]
fn failed_set_leaves_file_byte_identical() {
    let home = TestHome::new();
    home.write_valid_provider("openai", "gpt-4o");
    let before = std::fs::read(home.config_file()).expect("read config.toml fixture");

    // Setting a key under an unknown provider cannot validate: exit 3,
    // nothing on stdout (errors go to stderr).
    home.cmd()
        .args(["config", "set", "providers.missing.model", "x"])
        .assert()
        .failure()
        .code(3)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty().not());

    let after = std::fs::read(home.config_file()).expect("read config.toml");
    assert_eq!(
        before, after,
        "a failed set must leave the config file byte-identical"
    );

    // No atomic-write temp leftovers may remain in the config dir.
    let leftovers: Vec<_> = std::fs::read_dir(home.root())
        .expect("read config dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path() != home.config_file())
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temp files may remain after a failed set, found: {leftovers:?}"
    );
}

#[test]
fn get_table_prints_fragment() {
    let home = TestHome::new();
    home.write_valid_provider("openai", "gpt-4o");

    let output = home
        .cmd()
        .args(["config", "get", "context"])
        .output()
        .expect("run config get context");
    assert!(
        output.status.success(),
        "config get for a table must succeed"
    );
    assert!(
        output.stderr.is_empty(),
        "get must not log to stderr, got: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("max_files"),
        "table fragment must contain max_files, got:\n{stdout}"
    );
    assert!(
        stdout.contains("extra_ignore"),
        "table fragment must contain extra_ignore, got:\n{stdout}"
    );
}

#[test]
fn set_into_existing_section_preserves_comments() {
    let home = TestHome::new();
    home.write_config(
        "# context tuning below\n\
         \n\
         [context]\n\
         max_file_bytes = 131072\n\
         max_total_bytes = 1048576\n\
         max_files = 500\n\
         use_gitignore = true\n\
         follow_symlinks = false\n\
         skip_secret_files = true\n\
         extra_ignore = [\".git\"]\n\
         \n\
         # provider section\n\
         [providers.openai]\n\
         kind = \"openai_compat\"\n\
         label = \"Test\"\n\
         base_url = \"https://api.example.com/v1\"\n\
         model = \"gpt-4o\"\n\
         api_key = \"none\"\n",
    );

    home.cmd()
        .args(["config", "set", "context.max_files", "9"])
        .assert()
        .success()
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::is_empty());

    let raw = std::fs::read_to_string(home.config_file()).expect("read back config.toml");
    assert!(
        raw.contains("# context tuning below"),
        "set must keep the section comment, got:\n{raw}"
    );
    assert!(
        raw.contains("# provider section"),
        "set must keep unrelated comments, got:\n{raw}"
    );
    let doc = parse_toml(&raw, "config.toml after in-section set");
    assert_eq!(
        doc["context"]["max_files"].as_integer(),
        Some(9),
        "context.max_files must be 9, got:\n{raw}"
    );
    assert_eq!(
        doc["context"]["max_file_bytes"].as_integer(),
        Some(131_072),
        "sibling values must survive, got:\n{raw}"
    );
    assert_eq!(
        doc["providers"]["openai"]["model"].as_str(),
        Some("gpt-4o"),
        "provider entry must survive, got:\n{raw}"
    );

    home.cmd().args(["config", "validate"]).assert().success();
}

#[test]
fn config_set_refuses_to_write_past_the_config_size_cap() {
    let home = TestHome::new();
    // Just under the loader cap; adding the `[ui]` section pushes the
    // serialized result past it.
    let padding = wit_core::config::MAX_CONFIG_BYTES - 30;
    home.write_config(&format!("# {}\nversion = 1\n", "x".repeat(padding)));
    let before = std::fs::read(home.config_file()).expect("read near-cap config");

    home.cmd()
        .args(["config", "set", "ui.theme", "dark"])
        .assert()
        .failure()
        .code(3)
        .stdout(predicate::str::is_empty())
        .stderr(
            predicate::str::contains("config limit").and(predicate::str::contains(
                wit_core::config::MAX_CONFIG_BYTES.to_string(),
            )),
        );

    let after = std::fs::read(home.config_file()).expect("read config after rejected set");
    assert_eq!(
        before, after,
        "an over-cap set must not touch the config file"
    );
    // No atomic-write temp leftovers either.
    let leftovers: Vec<_> = std::fs::read_dir(home.root())
        .expect("read config dir")
        .filter_map(Result::ok)
        .filter(|entry| entry.path() != home.config_file())
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temp files may remain after a rejected set, found: {leftovers:?}"
    );
}
