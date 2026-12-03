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

#[cfg(windows)]
#[test]
#[ignore = "requires explicit paths to old installed and new staged release binaries; copies only"]
fn live_release_payload_apply_and_rollback() {
    use wit_update::GUI_ASSET_FILES;
    let old = PathBuf::from(std::env::var_os("WIT_TEST_OLD_RELEASE").expect("old release source"));
    let new = PathBuf::from(std::env::var_os("WIT_TEST_NEW_RELEASE").expect("new release source"));
    assert!(old.is_absolute() && new.is_absolute());
    assert_ne!(old.canonicalize().unwrap(), new.canonicalize().unwrap());
    let root = tempfile::tempdir().unwrap();
    let target = root.path().join("install");
    fs::create_dir(&target).unwrap();
    let archive = root.path().join("release.zip");
    let log = root.path().join("helper.log");
    let mut entries = Vec::new();
    let mut originals = Vec::new();
    for &name in GUI_ASSET_FILES {
        let previous = fs::read(old.join(name)).unwrap();
        let next = fs::read(new.join(name)).unwrap();
        assert!(
            previous.starts_with(b"MZ") && next.starts_with(b"MZ"),
            "{name}"
        );
        fs::write(target.join(name), &previous).unwrap();
        originals.push((name, previous));
        entries.push((name, next));
    }
    assert!(originals.iter().zip(&entries).any(|(a, b)| a.1 != b.1));
    let borrowed: Vec<_> = entries.iter().map(|(n, b)| (*n, b.as_slice())).collect();
    zip(&archive, &borrowed);
    let sha = wit_update::sha256_hex(&fs::read(&archive).unwrap());
    let marker = target.join("user-data.fixture");
    fs::write(&marker, b"do not modify").unwrap();
    // Run the real release helper from outside the scratch install.
    // Explicit nonexistent menu CLI disables actual Explorer registration.
    let no_menu = root.path().join("never-execute.exe");
    let release_helper = new.join("wit-update-helper.exe");
    let invoke = |digest: &str| {
        Command::new(&release_helper)
            .arg("--archive")
            .arg(&archive)
            .arg("--sha256")
            .arg(digest)
            .arg("--install-dir")
            .arg(&target)
            .arg("--log")
            .arg(&log)
            .arg("--menu-cli")
            .arg(&no_menu)
            .env("WIT_UPDATE_HELPER_TIMEOUT_SECS", "5")
            .output()
            .unwrap()
    };
    assert_eq!(invoke(&"0".repeat(64)).status.code(), Some(3));
    for (name, bytes) in &originals {
        assert_eq!(fs::read(target.join(name)).unwrap(), *bytes);
    }
    assert_eq!(invoke(&sha).status.code(), Some(0));
    for ((name, next), (_, previous)) in entries.iter().zip(&originals) {
        assert_eq!(fs::read(target.join(name)).unwrap(), *next);
        assert_eq!(
            fs::read(target.join(format!("{name}.previous"))).unwrap(),
            *previous
        );
    }
    let cli = target.join("what-is-this.exe");
    let version = Command::new(&cli).arg("--version").output().unwrap();
    assert!(version.status.success());
    let expected = Command::new(new.join("what-is-this.exe"))
        .arg("--version")
        .output()
        .unwrap();
    assert_eq!(version.stdout, expected.stdout);
    let report = wit_update::rollback(&target).unwrap();
    assert_eq!(report.restored.len(), GUI_ASSET_FILES.len());
    for (name, bytes) in &originals {
        assert_eq!(fs::read(target.join(name)).unwrap(), *bytes);
        assert_eq!(fs::read(old.join(name)).unwrap(), *bytes);
    }
    assert_eq!(fs::read(marker).unwrap(), b"do not modify");
    assert!(!target.join("apply.lock").exists());
    assert!(log_text(&log).contains("menu install skipped"));
    println!(
        "REAL_RELEASE_APPLY_ROLLBACK=PASS files={}",
        GUI_ASSET_FILES.len()
    );
}
