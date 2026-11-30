//! `open` contract tests (desktop shell plan, Task 2).
//!
//! Isolation: `WIT_CONFIG_DIR` (via [`common::TestHome`]) plus a per-test
//! `TMP`/`TEMP` redirect, so `%TEMP%\what-is-this` never touches the real
//! temp dir; `WIT_GUI_PATH` steers GUI discovery. `open` needs no config
//! and no network: chat/settings/stdin requests are written with
//! `wit_contract`, then the GUI is launched — a fake GUI (`cmd.exe`, which
//! exits on its own without touching the request) proves the success path,
//! a dangling path proves the failure path (exit 3, GUI hint on stderr,
//! empty stdout, no leftover request files).

mod common;

use std::fs;
use std::path::PathBuf;

use assert_cmd::Command;
use common::TestHome;
use predicates::prelude::*;
use tempfile::TempDir;
use wit_contract::request::read_request;

/// Fake GUI that spawns successfully and ignores its args: `cmd.exe`
/// starts an interactive shell on the inherited stdio (its banner/prompt
/// may land on our stdout, so success-path tests assert the exit code and
/// the request file only — never stream emptiness) and exits on stdin EOF.
fn fake_gui() -> PathBuf {
    if let Some(comspec) = std::env::var_os("COMSPEC").map(PathBuf::from)
        && comspec.is_file()
    {
        return comspec;
    }
    #[cfg(windows)]
    {
        PathBuf::from(r"C:\Windows\System32\cmd.exe")
    }
    #[cfg(not(windows))]
    {
        PathBuf::from("/bin/true")
    }
}

/// `what-is-this` with an isolated `TMP`/`TEMP`; returns the command and
/// the temp root the request files land under (`<root>/what-is-this`).
fn cmd_with_temp(home: &TestHome) -> (Command, TempDir) {
    let tmp = TempDir::new().expect("temp dir");
    let mut cmd = home.cmd();
    cmd.env("TMP", tmp.path()).env("TEMP", tmp.path());
    (cmd, tmp)
}

/// Request (`.json`) files written under the redirected temp root.
fn request_files(tmp: &TempDir) -> Vec<PathBuf> {
    let dir = tmp.path().join("what-is-this");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| entry.ok().map(|entry| entry.path()))
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
        .collect()
}

#[test]
fn open_without_paths_or_modes_is_a_usage_error() {
    let home = TestHome::new();
    let (mut cmd, _tmp) = cmd_with_temp(&home);
    cmd.arg("open").assert().failure().code(2);
}

#[test]
fn open_request_stdin_conflicts_with_paths() {
    let home = TestHome::new();
    let (mut cmd, _tmp) = cmd_with_temp(&home);
    cmd.args(["open", "--request-stdin", "file.txt"])
        .write_stdin(r#"{"version":1,"paths":[],"settings":true,"setup":false}"#)
        .assert()
        .failure()
        .code(2);
}

#[test]
fn open_settings_without_gui_exits_3_with_hint_and_no_leftovers() {
    let home = TestHome::new();
    let (mut cmd, tmp) = cmd_with_temp(&home);
    let missing = tmp.path().join("no-such-gui.exe");
    cmd.args(["open", "--settings"])
        .env("WIT_GUI_PATH", &missing)
        .assert()
        .failure()
        .code(3)
        .stderr(predicate::str::contains("GUI"))
        .stdout(predicate::str::is_empty());
    assert!(
        request_files(&tmp).is_empty(),
        "a failed launch must not leave request files behind"
    );
}

#[test]
fn open_chat_writes_absolute_paths_and_provider() {
    let home = TestHome::new();
    let (mut cmd, tmp) = cmd_with_temp(&home);
    let target = home.work_file("a.txt", "hello");
    cmd.args(["open", "--provider", "transitcard"])
        .arg(&target)
        .env("WIT_GUI_PATH", fake_gui())
        .assert()
        .success();
    // NOTE: no stdout/stderr assertions here — the fake GUI (`cmd.exe`)
    // inherits our stdio and prints its own banner there; the CLI itself
    // prints nothing (covered by the failure-path tests below).
    let files = request_files(&tmp);
    assert_eq!(files.len(), 1, "one request file, got: {files:?}");
    let request = read_request(&files[0]).expect("written request is valid");
    assert_eq!(request.version, 1);
    assert_eq!(request.provider.as_deref(), Some("transitcard"));
    assert_eq!(request.paths, vec![target]);
    assert!(request.paths[0].is_absolute());
    assert!(!request.settings && !request.setup);
}

#[test]
fn open_relative_path_is_stored_absolute() {
    let home = TestHome::new();
    let (mut cmd, tmp) = cmd_with_temp(&home);
    let target = home.work_file("c.txt", "relative");
    let work = target.parent().expect("work dir").to_path_buf();
    cmd.args(["open", "c.txt"])
        .current_dir(&work)
        .env("WIT_GUI_PATH", fake_gui())
        .assert()
        .success();
    let files = request_files(&tmp);
    assert_eq!(files.len(), 1, "one request file, got: {files:?}");
    let request = read_request(&files[0]).expect("written request is valid");
    assert_eq!(request.paths, vec![target]);
    assert!(request.paths[0].is_absolute());
}

#[test]
fn open_missing_path_is_a_config_error() {
    let home = TestHome::new();
    let (mut cmd, tmp) = cmd_with_temp(&home);
    cmd.args(["open", "no-such-wit-file-xyz.txt"])
        .current_dir(home.root())
        .env("WIT_GUI_PATH", fake_gui())
        .assert()
        .failure()
        .code(3)
        .stderr(predicate::str::contains("does not exist"));
    assert!(
        request_files(&tmp).is_empty(),
        "no request is written when a path is missing"
    );
}

#[test]
fn open_settings_writes_settings_request() {
    let home = TestHome::new();
    let (mut cmd, tmp) = cmd_with_temp(&home);
    cmd.args(["open", "--settings"])
        .env("WIT_GUI_PATH", fake_gui())
        .assert()
        .success();
    // NOTE: see `open_chat_writes_absolute_paths_and_provider` — the fake
    // GUI owns the inherited stdio, so only the exit code is asserted.
    let files = request_files(&tmp);
    assert_eq!(files.len(), 1, "one request file, got: {files:?}");
    let request = read_request(&files[0]).expect("written request is valid");
    assert!(request.settings);
    assert!(!request.setup);
    assert!(request.paths.is_empty());
    assert_eq!(request.provider, None);
}

#[test]
fn open_request_stdin_round_trip() {
    let home = TestHome::new();
    let (mut cmd, tmp) = cmd_with_temp(&home);
    let target = home.work_file("b.txt", "body");
    let doc = serde_json::json!({
        "version": 1,
        "provider": "transitcard",
        "paths": [target.to_string_lossy()],
        "settings": false,
        "setup": false,
    });
    cmd.args(["open", "--request-stdin"])
        .write_stdin(serde_json::to_string(&doc).expect("doc JSON"))
        .env("WIT_GUI_PATH", fake_gui())
        .assert()
        .success();
    // NOTE: see `open_chat_writes_absolute_paths_and_provider` — the fake
    // GUI owns the inherited stdio, so only the exit code is asserted.
    let files = request_files(&tmp);
    assert_eq!(files.len(), 1, "one request file, got: {files:?}");
    let request = read_request(&files[0]).expect("written request is valid");
    assert_eq!(request.provider.as_deref(), Some("transitcard"));
    assert_eq!(request.paths, vec![target]);
    assert!(!request.settings && !request.setup);
}
