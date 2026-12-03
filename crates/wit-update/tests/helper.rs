//! End-to-end tests for the detached `wit-update-helper` binary.
//!
//! Each test drives the real executable with a real flat archive, a real
//! install directory and a log file. `WIT_UPDATE_HELPER_TIMEOUT_SECS` keeps the
//! retry-window tests short; the production default is 120 s.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

/// The helper binary built for this test run.
fn helper() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_wit-update-helper"))
}

/// Write a flat zip archive.
fn zip(path: &Path, entries: &[(&str, &[u8])]) {
    use std::io::Write as _;
    let file = fs::File::create(path).unwrap();
    let mut writer = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, contents) in entries {
        writer.start_file(*name, options).unwrap();
        writer.write_all(contents).unwrap();
    }
    writer.finish().unwrap();
}

/// Run the helper with a short retry window.
fn run(archive: &Path, sha256: &str, install_dir: &Path, log: &Path, extra: &[&str]) -> Output {
    let mut command = Command::new(helper());
    command
        .arg("--archive")
        .arg(archive)
        .arg("--sha256")
        .arg(sha256)
        .arg("--install-dir")
        .arg(install_dir)
        .arg("--log")
        .arg(log)
        .args(extra)
        .env("WIT_UPDATE_HELPER_TIMEOUT_SECS", "2");
    command.output().expect("run wit-update-helper")
}

fn log_text(log: &Path) -> String {
    fs::read_to_string(log).unwrap_or_default()
}

#[test]
fn helper_applies_a_flat_archive_and_tolerates_missing_follow_ups() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("gui.zip");
    zip(
        &archive,
        &[
            ("WhatIsThis.exe", b"new-gui"),
            ("what-is-this.exe", b"new-cli"),
            ("WhatIsThis.Menu.dll", b"new-dll"),
        ],
    );
    let sha = wit_update::sha256_hex(&fs::read(&archive).unwrap());
    let install = root.path().join("install");
    fs::create_dir_all(&install).unwrap();
    fs::write(install.join("WhatIsThis.exe"), b"old-gui").unwrap();
    let log = root.path().join("helper.log");
    let missing = root.path().join("not-installed.exe");

    let output = run(
        &archive,
        &sha,
        &install,
        &log,
        &[
            "--relaunch",
            missing.to_str().unwrap(),
            "--menu-cli",
            missing.to_str().unwrap(),
        ],
    );

    assert_eq!(output.status.code(), Some(0), "{output:?}");
    assert_eq!(
        fs::read(install.join("WhatIsThis.exe")).unwrap(),
        b"new-gui"
    );
    assert_eq!(
        fs::read(install.join("WhatIsThis.exe.previous")).unwrap(),
        b"old-gui"
    );
    assert_eq!(
        fs::read(install.join("what-is-this.exe")).unwrap(),
        b"new-cli"
    );
    let text = log_text(&log);
    assert!(text.contains("applied:"), "{text}");
    assert!(text.contains("menu install skipped"), "{text}");
    assert!(text.contains("relaunch skipped"), "{text}");
    // The private payload and the apply lock are gone.
    assert!(!install.join("apply.lock").exists());
    assert!(
        fs::read_dir(root.path()).unwrap().all(|entry| !entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with('.')),
        "no payload directory is left behind"
    );
}

#[test]
fn helper_never_retries_a_checksum_error() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("gui.zip");
    zip(&archive, &[("WhatIsThis.exe", b"new-gui")]);
    let install = root.path().join("install");
    fs::create_dir_all(&install).unwrap();
    fs::write(install.join("WhatIsThis.exe"), b"old-gui").unwrap();
    let log = root.path().join("helper.log");

    let started = Instant::now();
    // A digest that cannot match: the helper must fail fast, not retry 120 s.
    let output = run(&archive, &"b".repeat(64), &install, &log, &[]);

    assert_eq!(output.status.code(), Some(3), "{output:?}");
    assert!(
        started.elapsed() < Duration::from_secs(30),
        "a checksum error is fatal, elapsed {:?}",
        started.elapsed()
    );
    assert_eq!(
        fs::read(install.join("WhatIsThis.exe")).unwrap(),
        b"old-gui"
    );
    assert!(!install.join("apply.lock").exists());
    let text = log_text(&log);
    assert!(text.contains("sha256 mismatch"), "{text}");
    assert!(!text.contains("attempt 2"), "no retry happened: {text}");
}

#[test]
fn helper_times_out_while_another_applier_holds_the_lock() {
    let root = tempfile::tempdir().unwrap();
    let archive = root.path().join("gui.zip");
    zip(&archive, &[("WhatIsThis.exe", b"new-gui")]);
    let sha = wit_update::sha256_hex(&fs::read(&archive).unwrap());
    let install = root.path().join("install");
    fs::create_dir_all(&install).unwrap();
    // A live per-install lock: every attempt is refused until the window ends.
    fs::write(install.join("apply.lock"), b"held 0\n").unwrap();
    let log = root.path().join("helper.log");

    let started = Instant::now();
    let output = run(&archive, &sha, &install, &log, &[]);
    let elapsed = started.elapsed();

    assert_eq!(output.status.code(), Some(1), "{output:?}");
    assert!(elapsed >= Duration::from_millis(1900), "{elapsed:?}");
    assert!(elapsed < Duration::from_secs(60), "{elapsed:?}");
    assert!(
        !install.join("WhatIsThis.exe").exists(),
        "a timed-out helper applies nothing"
    );
    assert!(
        install.join("apply.lock").exists(),
        "the other applier's lock is left alone"
    );
    let text = log_text(&log);
    assert!(text.contains("timed out"), "{text}");
    assert!(text.contains("attempt 2"), "it did retry: {text}");
}

#[test]
fn helper_rejects_invalid_arguments() {
    let output = Command::new(helper())
        .arg("--archive")
        .arg("gui.zip")
        .output()
        .expect("run wit-update-helper");
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--sha256 is required"), "{stderr}");
}
