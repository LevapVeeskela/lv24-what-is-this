#![cfg_attr(windows, windows_subsystem = "windows")]
#![forbid(unsafe_code)]

//! Detached apply helper for the updater (spec §12).
//!
//! The GUI downloads and stages a signed archive, then spawns this helper
//! detached and exits (or hides) so the running images can be replaced. The
//! helper retries [`wit_update::apply_archive`] for up to 120 s, 500 ms apart,
//! until a long-lived process (the GUI itself, the MCP server, Explorer with
//! the menu DLL loaded) releases the files. Checksum, archive and manifest
//! errors are never retried: they cannot fix themselves.
//!
//! Arguments, parsed from `std::env` so the helper needs no dependencies:
//!
//! - `--archive <path>` (required): the staged archive to apply.
//! - `--sha256 <hex>` (required): the digest from the signed manifest.
//! - `--install-dir <path>` (required): directory whose files are replaced.
//! - `--relaunch <path>` (optional): GUI executable to start detached after a
//!   successful apply.
//! - `--menu-cli <path>` (optional): CLI used for
//!   `menu install --no-top-level`; defaults to `<install-dir>/what-is-this.exe`
//!   (the freshly installed binary, not the one that staged the update).
//! - `--log <path>` (optional): append secret-free progress and errors here;
//!   the file is truncated once it grows past 64 KiB.
//!
//! `--flag=value` and `--flag value` are both accepted.
//!
//! Exit codes: `0` applied (a best-effort follow-up step may still have
//! failed), `1` the retry window expired, `2` invalid arguments, `3` a fatal
//! apply error (checksum, archive, configuration).
//!
//! `WIT_UPDATE_HELPER_TIMEOUT_SECS` overrides the 120 s window (clamped to
//! 1..=3600). It exists for tests and for support on very slow disks; it is
//! never read from a file or a remote source.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use wit_update::{ApplyReport, UpdateError, apply_archive, is_valid_sha256, now_unix};

/// Retry window for locked files (spec §12).
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(120);
/// Pause between apply attempts.
const RETRY_INTERVAL: Duration = Duration::from_millis(500);
/// Upper bound for the `menu install` follow-up.
const MENU_TIMEOUT: Duration = Duration::from_secs(30);
/// Cap for the helper log; the file is rewritten once it grows past this.
const MAX_LOG_BYTES: u64 = 64 * 1024;
/// Environment override for the retry window (seconds, clamped 1..=3600).
const ENV_TIMEOUT_SECS: &str = "WIT_UPDATE_HELPER_TIMEOUT_SECS";
/// CLI file name used for the menu follow-up when `--menu-cli` is absent.
#[cfg(windows)]
const CLI_NAME: &str = "what-is-this.exe";
/// CLI file name used for the menu follow-up when `--menu-cli` is absent.
#[cfg(not(windows))]
const CLI_NAME: &str = "what-is-this";
/// `CREATE_NO_WINDOW`: never flash a console for the console-subsystem CLI.
#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// `DETACHED_PROCESS`: the relaunched GUI must not inherit a console.
#[cfg(windows)]
const DETACHED_PROCESS: u32 = 0x0000_0008;

const USAGE: &str = "usage: wit-update-helper --archive <path> --sha256 <hex> \
--install-dir <path> [--relaunch <path>] [--menu-cli <path>] [--log <path>]";

fn main() {
    std::process::exit(run(std::env::args().skip(1)));
}

/// Run one helper invocation and return its process exit code.
fn run<I: Iterator<Item = String>>(args: I) -> i32 {
    let args = match Args::parse(args) {
        Ok(Some(args)) => args,
        Ok(None) => {
            eprintln!("{USAGE}");
            return 0;
        }
        Err(message) => {
            eprintln!("wit-update-helper: {message}");
            eprintln!("{USAGE}");
            return 2;
        }
    };
    let log = Log::new(args.log.as_deref());
    log.line(&format!(
        "start: archive={} sha256={} install-dir={} timeout={}s",
        args.archive.display(),
        args.sha256,
        args.install_dir.display(),
        args.timeout.as_secs()
    ));
    match wait_for_apply(&args, &log) {
        Ok(report) => {
            log.line(&format!("applied: {}", report.applied.join(", ")));
            install_menu(&args, &log);
            relaunch(&args, &log);
            0
        }
        Err(Failure::Timeout(attempts)) => {
            log.line(&format!(
                "timed out after {}s and {attempts} attempt(s); no new build was applied",
                args.timeout.as_secs()
            ));
            1
        }
        Err(Failure::Fatal(err)) => {
            log.line(&format!("apply failed: {err}"));
            3
        }
    }
}

/// Parsed command line.
#[derive(Debug)]
struct Args {
    archive: PathBuf,
    sha256: String,
    install_dir: PathBuf,
    relaunch: Option<PathBuf>,
    menu_cli: Option<PathBuf>,
    log: Option<PathBuf>,
    timeout: Duration,
}

impl Args {
    /// Parse the arguments; `Ok(None)` means `--help` was requested.
    fn parse<I: Iterator<Item = String>>(mut args: I) -> std::result::Result<Option<Self>, String> {
        let mut archive = None;
        let mut sha256 = None;
        let mut install_dir = None;
        let mut relaunch = None;
        let mut menu_cli = None;
        let mut log = None;
        while let Some(arg) = args.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name.to_string(), Some(value.to_string())),
                None => (arg, None),
            };
            match name.as_str() {
                "--archive" => archive = Some(PathBuf::from(value_of(&mut args, &name, inline)?)),
                "--sha256" => sha256 = Some(value_of(&mut args, &name, inline)?),
                "--install-dir" => {
                    install_dir = Some(PathBuf::from(value_of(&mut args, &name, inline)?));
                }
                "--relaunch" => relaunch = Some(PathBuf::from(value_of(&mut args, &name, inline)?)),
                "--menu-cli" => menu_cli = Some(PathBuf::from(value_of(&mut args, &name, inline)?)),
                "--log" => log = Some(PathBuf::from(value_of(&mut args, &name, inline)?)),
                "-h" | "--help" => return Ok(None),
                other => return Err(format!("unknown argument {other:?}")),
            }
        }
        let sha256 = sha256.ok_or("--sha256 is required")?;
        if !is_valid_sha256(&sha256) {
            return Err(format!(
                "--sha256 must be a 64-character hex digest, got {sha256:?}"
            ));
        }
        Ok(Some(Self {
            archive: archive.ok_or("--archive is required")?,
            sha256,
            install_dir: install_dir.ok_or("--install-dir is required")?,
            relaunch,
            menu_cli,
            log,
            timeout: timeout_from_env(),
        }))
    }
}

/// Read one flag value: inline (`--flag=value`) or the next argument.
fn value_of<I: Iterator<Item = String>>(
    args: &mut I,
    name: &str,
    inline: Option<String>,
) -> std::result::Result<String, String> {
    match inline {
        Some(value) => Ok(value),
        None => args.next().ok_or_else(|| format!("{name} needs a value")),
    }
}

/// Why the retry loop stopped without applying.
enum Failure {
    /// The window expired after this many attempts.
    Timeout(u32),
    /// The error cannot fix itself; retrying would only burn the window.
    Fatal(UpdateError),
}

/// Retry [`apply_archive`] until it succeeds, fails fatally or the window ends.
fn wait_for_apply(args: &Args, log: &Log) -> std::result::Result<ApplyReport, Failure> {
    let deadline = Instant::now() + args.timeout;
    let mut attempt = 0u32;
    loop {
        attempt += 1;
        match apply_archive(&args.archive, &args.sha256, &args.install_dir) {
            Ok(report) => return Ok(report),
            Err(err) if !retryable(&err) => return Err(Failure::Fatal(err)),
            Err(err) => {
                log.line(&format!("attempt {attempt} failed: {err}"));
                if Instant::now() >= deadline {
                    return Err(Failure::Timeout(attempt));
                }
                std::thread::sleep(RETRY_INTERVAL);
            }
        }
    }
}

/// Only "the file is still held" style failures are retried.
///
/// A changed digest, a malformed archive or an invalid manifest can never
/// start passing, so they are reported at once (spec §12).
fn retryable(err: &UpdateError) -> bool {
    matches!(err, UpdateError::Io(_) | UpdateError::ApplyInProgress(_))
}

/// Append-only, size-capped helper log.
///
/// Receives paths, digests, counts and `wit-update` error strings only; never
/// tokens, config values or file contents.
struct Log {
    path: Option<PathBuf>,
}

impl Log {
    fn new(path: Option<&Path>) -> Self {
        Self {
            path: path.map(Path::to_path_buf),
        }
    }

    /// Append one timestamped line, truncating the file once it passes the cap.
    fn line(&self, message: &str) {
        let Some(path) = &self.path else {
            return;
        };
        if fs::metadata(path).is_ok_and(|meta| meta.len() > MAX_LOG_BYTES) {
            let _ = fs::write(path, b"[log truncated]\n");
        }
        let Ok(mut file) = fs::OpenOptions::new().create(true).append(true).open(path) else {
            return;
        };
        let _ = writeln!(file, "[{}] {message}", now_unix());
    }
}

/// Refresh the Explorer menu with the freshly installed CLI (best effort).
///
/// `--no-top-level` keeps this unprivileged: the registry fallback is enough
/// after a binary replacement and never needs Developer Mode.
fn install_menu(args: &Args, log: &Log) {
    let cli = args
        .menu_cli
        .clone()
        .unwrap_or_else(|| args.install_dir.join(CLI_NAME));
    if !cli.is_file() {
        log.line(&format!(
            "menu install skipped: {} is missing",
            cli.display()
        ));
        return;
    }
    let mut command = Command::new(&cli);
    command
        .args(["menu", "install", "--no-top-level"])
        .current_dir(&args.install_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    let outcome = command
        .spawn()
        .and_then(|child| wait_bounded(child, MENU_TIMEOUT));
    match outcome {
        Ok(true) => log.line("menu install: exit 0"),
        Ok(false) => log.line("menu install: non-zero exit (binaries are current)"),
        Err(err) => log.line(&format!(
            "menu install failed: {err} (binaries are current)"
        )),
    }
}

/// Wait for a child with a deadline; kill it when the deadline passes.
fn wait_bounded(mut child: Child, timeout: Duration) -> std::io::Result<bool> {
    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait()? {
            Some(status) => return Ok(status.success()),
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "menu install did not finish",
                ));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// Start the GUI again after a successful apply (best effort).
fn relaunch(args: &Args, log: &Log) {
    let Some(gui) = &args.relaunch else {
        return;
    };
    if !gui.is_file() {
        log.line(&format!("relaunch skipped: {} is missing", gui.display()));
        return;
    }
    let mut command = Command::new(gui);
    command
        .current_dir(&args.install_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        command.creation_flags(DETACHED_PROCESS);
    }
    match command.spawn() {
        Ok(child) => log.line(&format!(
            "relaunched {} (pid {})",
            gui.display(),
            child.id()
        )),
        Err(err) => log.line(&format!("relaunch failed: {err}")),
    }
}

/// Retry window from the environment, clamped to a sane range.
fn timeout_from_env() -> Duration {
    timeout_from(std::env::var(ENV_TIMEOUT_SECS).ok().as_deref())
}

/// Parse a raw retry window; missing or invalid values keep the default.
fn timeout_from(raw: Option<&str>) -> Duration {
    raw.and_then(|raw| raw.trim().parse::<u64>().ok())
        .map(|secs| Duration::from_secs(secs.clamp(1, 3600)))
        .unwrap_or(DEFAULT_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(values: &[&str]) -> std::result::Result<Option<Args>, String> {
        Args::parse(values.iter().map(|value| value.to_string()))
    }

    #[test]
    fn parses_required_and_optional_arguments_in_both_forms() {
        let digest = "a".repeat(64);
        let sha_flag = format!("--sha256={digest}");
        let args = parse(&[
            "--archive",
            "gui.zip",
            &sha_flag,
            "--install-dir=C:\\app",
            "--relaunch",
            "WhatIsThis.exe",
            "--menu-cli",
            "what-is-this.exe",
            "--log=helper.log",
        ])
        .unwrap()
        .expect("not help");
        assert_eq!(args.archive, PathBuf::from("gui.zip"));
        assert_eq!(args.sha256, digest);
        assert_eq!(args.install_dir, PathBuf::from("C:\\app"));
        assert_eq!(args.relaunch, Some(PathBuf::from("WhatIsThis.exe")));
        assert_eq!(args.menu_cli, Some(PathBuf::from("what-is-this.exe")));
        assert_eq!(args.log, Some(PathBuf::from("helper.log")));
    }

    #[test]
    fn requires_the_mandatory_arguments_and_a_valid_digest() {
        assert!(parse(&[]).is_err());
        assert!(parse(&["--archive", "gui.zip"]).is_err());
        let err = parse(&[
            "--archive",
            "gui.zip",
            "--sha256",
            "not-a-digest",
            "--install-dir",
            "app",
        ])
        .unwrap_err();
        assert!(err.contains("64-character"), "{err}");
        let digest = "a".repeat(64);
        assert!(
            parse(&[
                "--archive",
                "gui.zip",
                "--sha256",
                &digest,
                "--install-dir",
                "app",
            ])
            .is_ok()
        );
    }

    #[test]
    fn help_and_unknown_flags_are_distinguished() {
        assert!(parse(&["--help"]).unwrap().is_none());
        let err = parse(&["--wat"]).unwrap_err();
        assert!(err.contains("unknown argument"), "{err}");
    }

    #[test]
    fn only_lock_failures_are_retried() {
        assert!(retryable(&UpdateError::Io(std::io::Error::other("locked"))));
        assert!(retryable(&UpdateError::ApplyInProgress("app".to_string())));
        assert!(!retryable(&UpdateError::Checksum {
            path: "gui.zip".to_string(),
            expected: "a".repeat(64),
            actual: "b".repeat(64),
        }));
        assert!(!retryable(&UpdateError::Archive("nested".to_string())));
        assert!(!retryable(&UpdateError::Manifest("bad sha".to_string())));
        assert!(!retryable(&UpdateError::Config("bad".to_string())));
    }

    #[test]
    fn the_retry_window_is_clamped_and_defaults() {
        assert_eq!(timeout_from(None), DEFAULT_TIMEOUT);
        assert_eq!(timeout_from(Some("nope")), DEFAULT_TIMEOUT);
        assert_eq!(timeout_from(Some("0")), Duration::from_secs(1));
        assert_eq!(timeout_from(Some("5")), Duration::from_secs(5));
        assert_eq!(timeout_from(Some("999999")), Duration::from_secs(3600));
    }

    #[test]
    fn the_log_is_capped_and_still_takes_new_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("helper.log");
        fs::write(&path, vec![b'x'; MAX_LOG_BYTES as usize + 1]).unwrap();
        let log = Log::new(Some(&path));
        log.line("after truncation");
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.starts_with("[log truncated]"), "{text}");
        assert!(text.contains("after truncation"), "{text}");
        assert!(text.len() < MAX_LOG_BYTES as usize, "{}", text.len());
    }
}
