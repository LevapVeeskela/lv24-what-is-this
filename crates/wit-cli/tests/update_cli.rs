//! CLI contract tests for `what-is-this update`.
//!
//! The signed-update happy path is covered by `wit-update`'s library tests
//! (injected keys, `wiremock` GitHub API). This build embeds no trusted
//! release key, so the CLI tests cover the refusal path, argument validation,
//! channel validation and the "no key, no network, no state" rule for the
//! daily background check.

mod common;

use common::TestHome;
use predicates::prelude::*;

fn no_update_home() -> TestHome {
    let home = TestHome::new();
    home.write_config("[update]\nchannel = \"stable\"\ncheck = true\n");
    home
}

#[test]
fn update_check_refuses_without_a_trusted_key() {
    let home = no_update_home();
    home.cmd()
        .args(["update", "--check"])
        .env("WIT_NO_UPDATE", "1")
        .assert()
        .code(3)
        .stdout(predicate::str::is_empty())
        .stderr(predicate::str::contains(
            "no trusted release keys; reinstall from a signed release",
        ));
}

#[test]
fn plain_update_behaves_like_check_and_still_refuses() {
    let home = no_update_home();
    home.cmd()
        .arg("update")
        .env("WIT_NO_UPDATE", "1")
        .assert()
        .code(3)
        .stderr(predicate::str::contains("no trusted release keys"));
}

#[test]
fn update_rollback_without_previous_files_exits_3() {
    let home = no_update_home();
    let install_dir = tempfile::tempdir().unwrap();
    let runner = copy_stateful_runner(install_dir.path());
    cmd_for(&home, &runner)
        .args(["update", "--rollback"])
        .env("WIT_NO_UPDATE", "1")
        .env("WIT_UPDATE_DIR", home.root().join("updates"))
        .assert()
        .code(3)
        .stderr(predicate::str::contains(
            "no previous files to roll back to",
        ));
}

#[test]
fn update_rollback_restores_previous_files_and_keeps_the_copy() {
    let home = no_update_home();
    let install_dir = tempfile::tempdir().unwrap();
    std::fs::write(install_dir.path().join("what-is-this.exe"), b"current").unwrap();
    std::fs::write(
        install_dir.path().join("what-is-this.exe.previous"),
        b"previous",
    )
    .unwrap();
    let runner = copy_stateful_runner(install_dir.path());
    cmd_for(&home, &runner)
        .args(["update", "--rollback"])
        .env("WIT_NO_UPDATE", "1")
        .env("WIT_UPDATE_DIR", home.root().join("updates"))
        .assert()
        .code(0)
        .stdout(predicate::str::contains("rolled back: what-is-this.exe"))
        .stdout(predicate::str::contains("rolled back 1 file(s) in"));
    assert_eq!(
        std::fs::read(install_dir.path().join("what-is-this.exe")).unwrap(),
        b"previous"
    );
    // Kept for retries.
    assert!(
        install_dir
            .path()
            .join("what-is-this.exe.previous")
            .exists()
    );
}

#[test]
fn update_rollback_refuses_while_another_applier_holds_the_lock() {
    let home = no_update_home();
    let install_dir = tempfile::tempdir().unwrap();
    let runner = copy_stateful_runner(install_dir.path());
    // A live per-install lock: rollback must not rename files concurrently.
    std::fs::write(install_dir.path().join("apply.lock"), b"held 0\n").unwrap();
    cmd_for(&home, &runner)
        .args(["update", "--rollback"])
        .env("WIT_NO_UPDATE", "1")
        .env("WIT_UPDATE_DIR", home.root().join("updates"))
        .assert()
        .code(3)
        .stderr(predicate::str::contains(
            "another update is already being applied",
        ));
}

/// Copy the built CLI into `dir` under a neutral name so its install
/// directory (the parent of the running executable) is the temp dir.
fn copy_stateful_runner(dir: &std::path::Path) -> std::path::PathBuf {
    let built = assert_cmd::cargo::cargo_bin("what-is-this");
    let runner = dir.join("runner.exe");
    std::fs::copy(&built, &runner).expect("copy CLI binary");
    runner
}

/// Command running an arbitrary binary with this test's config home.
fn cmd_for(home: &TestHome, binary: &std::path::Path) -> assert_cmd::Command {
    let mut cmd = assert_cmd::Command::new(binary);
    cmd.env("WIT_CONFIG_DIR", home.root());
    cmd
}

#[test]
fn update_flags_are_mutually_exclusive() {
    let home = no_update_home();
    for args in [
        vec!["update", "--check", "--yes"],
        vec!["update", "--check", "--rollback"],
        vec!["update", "--yes", "--rollback"],
    ] {
        home.cmd()
            .args(&args)
            .env("WIT_NO_UPDATE", "1")
            .assert()
            .code(2);
    }
}

#[test]
fn update_help_lists_the_flags() {
    let home = no_update_home();
    home.cmd()
        .args(["update", "--help"])
        .env("WIT_NO_UPDATE", "1")
        .assert()
        .code(0)
        .stdout(predicate::str::contains("--check"))
        .stdout(predicate::str::contains("--yes"))
        .stdout(predicate::str::contains("--rollback"))
        .stdout(predicate::str::contains("--channel"));
}

#[test]
fn invalid_update_channel_exits_3() {
    let home = TestHome::new();
    home.write_config("[update]\nchannel = \"nightly\"\ncheck = true\n");
    home.cmd()
        .args(["update", "--check"])
        .env("WIT_NO_UPDATE", "1")
        .assert()
        .code(3)
        .stderr(predicate::str::contains("unknown update channel"));
}

#[test]
fn invalid_channel_flag_exits_3() {
    let home = no_update_home();
    home.cmd()
        .args(["update", "--check", "--channel", "nightly"])
        .env("WIT_NO_UPDATE", "1")
        .assert()
        .code(3)
        .stderr(predicate::str::contains("unknown update channel"));
}

#[test]
fn daily_check_without_keys_never_creates_state_or_delays_the_command() {
    let home = no_update_home();
    let update_dir = home.root().join("updates");
    home.cmd()
        .args(["config", "path"])
        .env_remove("WIT_NO_UPDATE")
        .env("WIT_UPDATE_DIR", &update_dir)
        .assert()
        .code(0)
        .stdout(predicate::str::contains("config.toml"));
    // No embedded key means the background check refuses before any lookup:
    // no lock, no `last-check.json`, no network.
    assert!(!update_dir.exists(), "no state may be written");
}

#[test]
fn daily_check_never_runs_for_update_and_menu_commands() {
    let home = no_update_home();
    let update_dir = home.root().join("updates");
    home.cmd()
        .args(["update", "--check"])
        .env_remove("WIT_NO_UPDATE")
        .env("WIT_UPDATE_DIR", &update_dir)
        .assert()
        .code(3);
    home.cmd()
        .args(["menu", "status"])
        .env_remove("WIT_NO_UPDATE")
        .env("WIT_UPDATE_DIR", &update_dir)
        .assert()
        .code(predicate::in_iter([0, 1, 3]));
    assert!(!update_dir.exists(), "excluded commands write no state");
}
