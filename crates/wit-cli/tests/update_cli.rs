//! CLI contract tests for `what-is-this update`.
//!
//! The signed-update happy path is covered by `wit-update`'s library tests
//! (injected keys, `wiremock` GitHub API). This build embeds the owner's
//! trusted release key, so the CLI tests cover argument/channel validation,
//! rollback and the daily-check exclusions without making network calls.

mod common;

use common::TestHome;
use predicates::prelude::*;

fn no_update_home() -> TestHome {
    let home = TestHome::new();
    home.write_config("[update]\nchannel = \"stable\"\ncheck = true\n");
    home
}

#[test]
fn update_rollback_without_previous_files_exits_3() {
    let home = no_update_home();
    let install_dir = stateful_install_dir();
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
    let install_dir = stateful_install_dir();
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
    let install_dir = stateful_install_dir();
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

/// Keep the Unix fixture on the executable's filesystem so linking is
/// atomic and never creates an executable opened for writing by a sibling.
fn stateful_install_dir() -> tempfile::TempDir {
    #[cfg(unix)]
    {
        let built = assert_cmd::cargo::cargo_bin("what-is-this");
        tempfile::tempdir_in(built.parent().expect("CLI parent")).expect("fixture directory")
    }
    #[cfg(not(unix))]
    {
        tempfile::tempdir().expect("fixture directory")
    }
}

/// Use a neutral runner name. Rollback modifies only the install payload,
/// never runner.exe. On Unix a hard link avoids ETXTBSY caused by concurrent
/// fork/exec while a sibling test copies the executable.
fn copy_stateful_runner(dir: &std::path::Path) -> std::path::PathBuf {
    let built = assert_cmd::cargo::cargo_bin("what-is-this");
    let runner = dir.join("runner.exe");
    #[cfg(unix)]
    std::fs::hard_link(&built, &runner).expect("link immutable CLI binary");
    #[cfg(not(unix))]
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
fn daily_check_opt_out_never_creates_state() {
    let home = no_update_home();
    let update_dir = home.root().join("updates");
    home.cmd()
        .args(["config", "path"])
        .env("WIT_NO_UPDATE", "1")
        .env("WIT_UPDATE_DIR", &update_dir)
        .assert()
        .code(0)
        .stdout(predicate::str::contains("config.toml"));
    assert!(!update_dir.exists(), "opt-out writes no state");
}

#[test]
fn daily_check_never_runs_for_update_and_menu_commands() {
    let home = no_update_home();
    let update_dir = home.root().join("updates");
    home.cmd()
        .args(["update", "--rollback"])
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
