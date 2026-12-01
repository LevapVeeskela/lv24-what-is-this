//! Daily notify-only check state: `last-check.json`, the single-flight lock,
//! the 24 h interval and the 30 min failure backoff.
//!
//! The state file lives next to the staged updates and holds Unix timestamps
//! only; it never contains tokens, URLs or provider data. A missing or corrupt
//! file means "no state", never an error, so a broken cache cannot block the
//! CLI.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::error::{Result, UpdateError};

/// File name of the daily-check state.
pub const LAST_CHECK_FILE: &str = "last-check.json";
/// File name of the single-flight check lock.
pub const LOCK_FILE: &str = "check.lock";
/// Environment opt-out.
pub const ENV_NO_UPDATE: &str = "WIT_NO_UPDATE";
/// Minimum time between successful background checks.
pub const DAILY_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// Backoff after a failed background check.
pub const RETRY_BACKOFF_SECS: u64 = 30 * 60;
/// A lock older than this is treated as abandoned by a crashed process.
pub const STALE_LOCK_SECS: u64 = 60 * 60;

/// Persisted daily-check state (Unix seconds, UTC).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CheckState {
    /// Last successful lookup.
    #[serde(default)]
    pub last_checked_at: Option<u64>,
    /// Last attempt, successful or not (drives the failure backoff).
    #[serde(default)]
    pub last_attempt_at: Option<u64>,
    /// Version seen by the last successful lookup.
    #[serde(default)]
    pub last_version: Option<String>,
    /// Channel used by the last successful lookup.
    #[serde(default)]
    pub last_channel: Option<String>,
    /// Version already reported to the user (notify at most once per version).
    #[serde(default)]
    pub notified_version: Option<String>,
}

/// Why a background check did not run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkipReason {
    /// `WIT_NO_UPDATE` is set or `[update] check = false`.
    Disabled,
    /// A successful check is younger than the interval.
    Fresh,
    /// A failed check is younger than the backoff.
    Backoff,
    /// Another process holds the single-flight lock.
    Locked,
}

impl SkipReason {
    /// Stable lowercase code for logs and tests.
    pub fn as_str(self) -> &'static str {
        match self {
            SkipReason::Disabled => "disabled",
            SkipReason::Fresh => "fresh",
            SkipReason::Backoff => "backoff",
            SkipReason::Locked => "locked",
        }
    }
}

impl std::fmt::Display for SkipReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Current Unix time in seconds; a pre-epoch clock counts as `0`.
pub fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

/// Read the state; missing, unreadable or corrupt files read as "no state".
pub fn read_state(update_dir: &Path) -> CheckState {
    let path = update_dir.join(LAST_CHECK_FILE);
    let Ok(raw) = fs::read(path) else {
        return CheckState::default();
    };
    serde_json::from_slice(&raw).unwrap_or_default()
}

/// Write the state atomically (temp file + rename).
pub fn write_state(update_dir: &Path, state: &CheckState) -> Result<()> {
    fs::create_dir_all(update_dir)?;
    let path = update_dir.join(LAST_CHECK_FILE);
    let temp = update_dir.join(format!(".{LAST_CHECK_FILE}.{}", std::process::id()));
    let mut file = fs::File::create(&temp)?;
    let raw = serde_json::to_vec_pretty(state)?;
    file.write_all(&raw)?;
    file.write_all(b"\n")?;
    file.flush()?;
    drop(file);
    fs::rename(&temp, &path).map_err(|err| {
        let _ = fs::remove_file(&temp);
        UpdateError::Io(err)
    })
}

/// True when `now` is inside `window` seconds after `timestamp` (a timestamp
/// in the future counts as stale, so a clock change re-runs the check).
pub fn is_fresh(timestamp: Option<u64>, now: u64, window: u64) -> bool {
    match timestamp {
        Some(timestamp) if timestamp <= now => now - timestamp < window,
        _ => false,
    }
}

/// Skip decision for a background check.
pub fn skip_reason(
    state: &CheckState,
    now: u64,
    interval: u64,
    backoff: u64,
) -> Option<SkipReason> {
    if is_fresh(state.last_checked_at, now, interval) {
        return Some(SkipReason::Fresh);
    }
    if is_fresh(state.last_attempt_at, now, backoff) {
        return Some(SkipReason::Backoff);
    }
    None
}

/// Single-flight lock; removed on drop.
#[derive(Debug)]
pub struct CheckLock {
    path: PathBuf,
}

impl CheckLock {
    /// Lock file path.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for CheckLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// Try to take the single-flight lock.
///
/// `Ok(None)` means another process holds a fresh lock (no check runs this
/// time). A lock older than `stale` is taken over once.
pub fn try_lock(update_dir: &Path, now: u64, stale: u64) -> Result<Option<CheckLock>> {
    fs::create_dir_all(update_dir)?;
    let path = update_dir.join(LOCK_FILE);
    if create_lock(&path, now)? {
        return Ok(Some(CheckLock { path }));
    }
    let modified = fs::metadata(&path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs());
    let Some(modified) = modified else {
        return Ok(None);
    };
    // A timestamp in the future (clock skew) is treated as a live lock.
    if modified >= now || now - modified < stale {
        return Ok(None);
    }
    if let Err(err) = fs::remove_file(&path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        return Err(UpdateError::Io(err));
    }
    if create_lock(&path, now)? {
        Ok(Some(CheckLock { path }))
    } else {
        Ok(None)
    }
}

fn create_lock(path: &Path, now: u64) -> Result<bool> {
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            let _ = writeln!(file, "{} {now}", std::process::id());
            Ok(true)
        }
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(err) => Err(UpdateError::Io(err)),
    }
}

/// Record a successful lookup.
pub fn record_success(
    update_dir: &Path,
    state: &CheckState,
    now: u64,
    version: &str,
    channel: &str,
) -> Result<CheckState> {
    let next = CheckState {
        last_checked_at: Some(now),
        last_attempt_at: Some(now),
        last_version: Some(version.to_string()),
        last_channel: Some(channel.to_string()),
        notified_version: state.notified_version.clone(),
    };
    write_state(update_dir, &next)?;
    Ok(next)
}

/// Record a failed lookup (attempt time only; never the error text).
pub fn record_failure(update_dir: &Path, state: &CheckState, now: u64) -> Result<CheckState> {
    let next = CheckState {
        last_attempt_at: Some(now),
        ..state.clone()
    };
    write_state(update_dir, &next)?;
    Ok(next)
}

/// Mark `version` as reported; returns false when it was already reported.
pub fn mark_notified(update_dir: &Path, state: &CheckState, version: &str) -> Result<bool> {
    if state.notified_version.as_deref() == Some(version) {
        return Ok(false);
    }
    let next = CheckState {
        notified_version: Some(version.to_string()),
        ..state.clone()
    };
    write_state(update_dir, &next)?;
    Ok(true)
}

/// Truthy opt-out values: `1`, `true`, `yes`, `on` (any case, surrounding space).
pub fn is_truthy(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// `WIT_NO_UPDATE` opt-out, read through an injected getter for testability.
pub fn updates_disabled(getenv: impl Fn(&str) -> Option<String>) -> bool {
    getenv(ENV_NO_UPDATE).is_some_and(|value| is_truthy(&value))
}

/// `WIT_NO_UPDATE` opt-out from the process environment.
pub fn updates_disabled_from_env() -> bool {
    updates_disabled(|name| std::env::var(name).ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truthy_values_disable_the_background_check() {
        for value in ["1", "true", "YES", " On "] {
            assert!(is_truthy(value), "{value}");
        }
        for value in ["0", "false", "", "off", "nope"] {
            assert!(!is_truthy(value), "{value}");
        }
        assert!(updates_disabled(
            |name| (name == ENV_NO_UPDATE).then(|| "1".into())
        ));
        assert!(!updates_disabled(|_| None));
        assert!(!updates_disabled(|_| Some("0".into())));
    }

    #[test]
    fn state_round_trips_and_corruption_reads_as_default() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_state(dir.path()), CheckState::default());
        let state = CheckState {
            last_checked_at: Some(100),
            last_attempt_at: Some(100),
            last_version: Some("0.2.0".to_string()),
            last_channel: Some("stable".to_string()),
            notified_version: None,
        };
        write_state(dir.path(), &state).unwrap();
        assert_eq!(read_state(dir.path()), state);
        fs::write(dir.path().join(LAST_CHECK_FILE), b"{not json").unwrap();
        assert_eq!(read_state(dir.path()), CheckState::default());
    }

    #[test]
    fn freshness_and_backoff_are_enforced() {
        let now = 1_000_000;
        let fresh = CheckState {
            last_checked_at: Some(now - 60),
            last_attempt_at: Some(now - 60),
            ..CheckState::default()
        };
        assert_eq!(
            skip_reason(&fresh, now, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS),
            Some(SkipReason::Fresh)
        );

        // A failed attempt inside the backoff window blocks the retry.
        let failed = CheckState {
            last_attempt_at: Some(now - 60),
            ..CheckState::default()
        };
        assert_eq!(
            skip_reason(&failed, now, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS),
            Some(SkipReason::Backoff)
        );

        // Outside the backoff the check may run again.
        let old = CheckState {
            last_attempt_at: Some(now - RETRY_BACKOFF_SECS),
            ..CheckState::default()
        };
        assert_eq!(
            skip_reason(&old, now, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS),
            None
        );

        // A successful check younger than the interval wins over the backoff.
        assert_eq!(
            skip_reason(&fresh, now, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS),
            Some(SkipReason::Fresh)
        );
        // A timestamp in the future (clock moved backwards) re-runs the check.
        let future = CheckState {
            last_checked_at: Some(now + 60),
            ..CheckState::default()
        };
        assert_eq!(
            skip_reason(&future, now, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS),
            None
        );
    }

    #[test]
    fn single_flight_lock_is_exclusive_and_released_on_drop() {
        let dir = tempfile::tempdir().unwrap();
        let now = 5_000;
        let lock = try_lock(dir.path(), now, STALE_LOCK_SECS)
            .unwrap()
            .expect("first lock");
        assert!(dir.path().join(LOCK_FILE).exists());
        assert!(
            try_lock(dir.path(), now, STALE_LOCK_SECS)
                .unwrap()
                .is_none()
        );
        drop(lock);
        assert!(!dir.path().join(LOCK_FILE).exists());
        assert!(
            try_lock(dir.path(), now, STALE_LOCK_SECS)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn stale_lock_is_taken_over() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(LOCK_FILE);
        fs::write(&path, b"stale").unwrap();
        let now = now_unix() + STALE_LOCK_SECS + 10;
        assert!(
            try_lock(dir.path(), now, STALE_LOCK_SECS)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn records_update_only_the_intended_fields() {
        let dir = tempfile::tempdir().unwrap();
        let now = 1_700_000_000;
        let state =
            record_success(dir.path(), &CheckState::default(), now, "0.2.0", "stable").unwrap();
        assert_eq!(state.last_checked_at, Some(now));
        assert_eq!(state.last_version.as_deref(), Some("0.2.0"));
        assert_eq!(state.last_channel.as_deref(), Some("stable"));

        let failed = record_failure(dir.path(), &state, now + 30).unwrap();
        assert_eq!(failed.last_attempt_at, Some(now + 30));
        assert_eq!(failed.last_checked_at, Some(now), "success time is kept");
        assert_eq!(failed.last_version.as_deref(), Some("0.2.0"));
        assert_eq!(
            read_state(dir.path()).last_attempt_at,
            Some(now + 30),
            "failure is persisted"
        );
    }

    #[test]
    fn notification_is_sent_once_per_version() {
        let dir = tempfile::tempdir().unwrap();
        let state = CheckState::default();
        assert!(mark_notified(dir.path(), &state, "0.2.0").unwrap());
        let state = read_state(dir.path());
        assert_eq!(state.notified_version.as_deref(), Some("0.2.0"));
        assert!(!mark_notified(dir.path(), &state, "0.2.0").unwrap());
        assert!(mark_notified(dir.path(), &state, "0.3.0").unwrap());
    }
}
