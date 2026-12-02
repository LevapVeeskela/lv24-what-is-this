//! Registry-fallback multi-select coalescing, shared by the CLI and the
//! windowed launcher.
//!
//! The HKCU fallback verb runs one process per selected file
//! (`MultiSelectModel=Player`) with the sentinel provider
//! ([`MENU_PROVIDER`]). Left alone, each process would hand a single-path
//! request to the GUI and the single-instance window would end up showing
//! only the last file. This module coalesces the burst:
//!
//! 1. Every process writes its own pending entry (a v1
//!    [`LaunchRequest`](wit_contract::request::LaunchRequest) with the
//!    sentinel provider stripped) into `%TEMP%\what-is-this\pending\`.
//!    `%TEMP%` is per-user, so entries never cross accounts.
//! 2. Processes serialize on a lock file (`pending\.lock`, created
//!    exclusively; a lock left by a crashed process is stolen once it is
//!    older than the stale-lock threshold).
//! 3. The first process to hold the lock (the leader) waits out the burst —
//!    an initial ~200 ms window, extended while new entries keep arriving,
//!    hard-capped at [`Timings::max_wait_ms`] — merges every pending entry
//!    into one contract-valid request and calls the injected launcher
//!    exactly once. Pending entries are consumed only after a successful
//!    launch; on failure the leader drops its own entry and leaves its
//!    siblings for the next process to retry.
//! 4. A later process (follower) finds its entry already consumed, merges
//!    nothing and exits successfully. A straggler that arrives after the
//!    merge window becomes the leader of its own single-path burst — the
//!    GUI single-instance handoff forwards it to the open window.
//!
//! Any infrastructure failure (unwritable pending dir, lock timeout)
//! degrades to the plain single-request launch, so the menu is never *worse*
//! than without coalescing.
//!
//! The engine is generic over the launch error so the CLI can keep its
//! `WitError` mapping while the windowed launcher uses
//! [`SpawnError`](crate::spawn::SpawnError). The algorithm itself lives only
//! here: `what-is-this open --provider wit-menu` (legacy verbs) and
//! `wit-menu-open.exe` (new verbs) both call [`run`].

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use wit_contract::request::{
    LaunchRequest, MAX_REQUEST_BYTES, MAX_REQUEST_PATHS, REQUEST_VERSION, request_dir,
};

/// Provider id embedded in the fallback verb command to mark a shell-menu
/// invocation (`open --provider wit-menu "%1"`). The CLI and the windowed
/// launcher intercept it to coalesce the per-file Explorer burst into one
/// GUI launch and never forward the sentinel to the GUI. Any [a-z0-9_-] id
/// could in principle also be a user-configured provider; this namespaced
/// spelling makes that a deliberate, documented act rather than an accident.
pub const MENU_PROVIDER: &str = "wit-menu";

/// Subdirectory of [`request_dir`] holding coalescing pending entries.
const PENDING_DIR_NAME: &str = "pending";

/// Name of the lock file guarding the merge (never `.json`).
const LOCK_FILE: &str = ".lock";

/// Coalescing windows, injectable for tests ([`Timings::default`] is the
/// production set).
#[derive(Debug, Clone, Copy)]
pub(crate) struct Timings {
    /// Initial wait for the rest of the burst (~200 ms).
    first_window_ms: u64,
    /// Keep waiting only while new entries appear within this gap.
    quiet_window_ms: u64,
    /// Hard cap on the total wait, whatever keeps arriving.
    max_wait_ms: u64,
    /// Give up on the lock after this long and launch un-coalesced.
    lock_timeout_ms: u64,
    /// Poll interval while waiting for the lock.
    lock_retry_ms: u64,
    /// Pending entries older than this are crash leftovers: drop, don't merge.
    stale_pending_ms: u64,
    /// A lock file older than this was left by a crashed process: steal it.
    stale_lock_ms: u64,
}

impl Default for Timings {
    fn default() -> Self {
        Self {
            first_window_ms: 200,
            quiet_window_ms: 120,
            max_wait_ms: 4_000,
            lock_timeout_ms: 5_000,
            lock_retry_ms: 20,
            stale_pending_ms: 30_000,
            stale_lock_ms: 15_000,
        }
    }
}

/// True when this invocation came from the registry fallback verb: the
/// sentinel provider, real paths, no settings navigation.
#[must_use]
pub fn is_menu_invocation(provider: Option<&str>, settings: bool, paths: &[PathBuf]) -> bool {
    provider == Some(MENU_PROVIDER) && !settings && !paths.is_empty()
}

/// Coalesced menu-mode entry point with the production timings.
///
/// `launch` is called at most once, with the merged request. Its error type
/// is the caller's, so the CLI can return `WitError` and the windowed
/// launcher `SpawnError`.
pub fn run<E>(
    request: &LaunchRequest,
    mut launch: impl FnMut(&LaunchRequest) -> Result<(), E>,
) -> Result<(), E> {
    run_in(&pending_dir(), request, &Timings::default(), &mut launch)
}

/// The full protocol with an injected pending dir and launcher (tests point
/// `dir` at a temp path and record instead of spawning the GUI).
fn run_in<E>(
    dir: &Path,
    request: &LaunchRequest,
    timings: &Timings,
    launch: &mut dyn FnMut(&LaunchRequest) -> Result<(), E>,
) -> Result<(), E> {
    if std::fs::create_dir_all(dir).is_err() {
        return launch(request);
    }
    let Some(mine) = announce(request, dir) else {
        return launch(request);
    };
    let Some(_guard) = acquire_lock(dir, timings) else {
        // Lock timeout: degrade to the plain single-request launch instead
        // of making the user wait.
        let _ = std::fs::remove_file(&mine);
        return launch(request);
    };
    // `_guard` (not `_`): the lock must stay held until the merge is done.
    finish_locked(&mine, dir, timings, launch)
}

/// Merge pending entries and launch the GUI once. The caller holds the lock.
fn finish_locked<E>(
    mine: &Path,
    dir: &Path,
    timings: &Timings,
    launch: &mut dyn FnMut(&LaunchRequest) -> Result<(), E>,
) -> Result<(), E> {
    wait_for_siblings(dir, timings);
    let (merged, consumed) = collect_merged(dir, timings);
    if merged.paths.is_empty() {
        // Nothing left to merge: our entry was already handled by another
        // leader process (consumption includes deletion), so exit 0 without
        // a second GUI launch.
        return Ok(());
    }
    match launch(&merged) {
        Ok(()) => {
            for path in &consumed {
                let _ = std::fs::remove_file(path);
            }
            Ok(())
        }
        Err(err) => {
            // Drop our own entry so it cannot leak into a later selection;
            // leave siblings behind for the next process to retry.
            let _ = std::fs::remove_file(mine);
            Err(err)
        }
    }
}

/// Write this invocation's pending entry: a v1 request (paths only, no
/// provider) under a unique collision-free name. Returns the file path.
fn announce(request: &LaunchRequest, dir: &Path) -> Option<PathBuf> {
    let entry = LaunchRequest {
        version: REQUEST_VERSION,
        provider: None,
        paths: request.paths.clone(),
        settings: false,
        setup: false,
    };
    let raw = serde_json::to_vec(&entry).ok()?;
    if raw.len() as u64 > MAX_REQUEST_BYTES {
        return None;
    }
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    for attempt in 0..64u32 {
        // Fixed widths keep lexicographic name order ≈ launch order.
        let path = dir.join(format!("{pid:08x}-{nanos:016x}-{attempt:04x}.json"));
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(mut file) => {
                if file.write_all(&raw).is_err() {
                    let _ = std::fs::remove_file(&path);
                    return None;
                }
                return Some(path);
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Read every fresh pending entry in `dir` (sorted by name ≈ launch order)
/// into one merged request; returns the merged request and the exact files
/// consumed (the caller removes them after a successful launch). Corrupt
/// and stale entries are deleted immediately and never merged; the merged
/// path list is capped at [`MAX_REQUEST_PATHS`] like the contract demands.
fn collect_merged(dir: &Path, timings: &Timings) -> (LaunchRequest, Vec<PathBuf>) {
    let mut paths: Vec<PathBuf> = Vec::new();
    let mut consumed = Vec::new();
    for entry in list_json(dir) {
        if is_older_than(&entry, SystemTime::now(), timings.stale_pending_ms) {
            let _ = std::fs::remove_file(&entry); // crash leftover from an old burst
            continue;
        }
        match std::fs::read(&entry)
            .ok()
            .and_then(|raw| serde_json::from_slice::<LaunchRequest>(&raw).ok())
            .filter(|request| request.version == REQUEST_VERSION)
        {
            Some(request) => {
                for path in request.paths {
                    if paths.len() < MAX_REQUEST_PATHS && !paths.contains(&path) {
                        paths.push(path);
                    }
                }
                consumed.push(entry);
            }
            None => {
                let _ = std::fs::remove_file(&entry); // corrupt: never merge
            }
        }
    }
    let merged = LaunchRequest {
        version: REQUEST_VERSION,
        provider: None,
        paths,
        settings: false,
        setup: false,
    };
    (merged, consumed)
}

/// Wait out the burst while holding the lock: an initial window (~200 ms)
/// so sibling processes can announce, then keep extending while new entries
/// keep appearing, up to [`Timings::max_wait_ms`].
fn wait_for_siblings(dir: &Path, timings: &Timings) {
    let start = Instant::now();
    std::thread::sleep(Duration::from_millis(timings.first_window_ms));
    let mut last = list_json(dir).len();
    while start.elapsed() < Duration::from_millis(timings.max_wait_ms) {
        std::thread::sleep(Duration::from_millis(timings.quiet_window_ms));
        let now = list_json(dir).len();
        if now == last {
            break;
        }
        last = now;
    }
}

/// Acquire the pending-dir lock: exclusive via `create_new`, stale locks are
/// stolen, a timeout degrades to [`None`].
fn acquire_lock(dir: &Path, timings: &Timings) -> Option<LockGuard> {
    let path = dir.join(LOCK_FILE);
    let start = Instant::now();
    loop {
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(_) => return Some(LockGuard { path }),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                if is_older_than(&path, SystemTime::now(), timings.stale_lock_ms) {
                    // Left behind by a crashed leader; steal and retry.
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
                if start.elapsed() >= Duration::from_millis(timings.lock_timeout_ms) {
                    return None;
                }
                std::thread::sleep(Duration::from_millis(timings.lock_retry_ms));
            }
            Err(_) => return None,
        }
    }
}

/// Holds the pending-dir lock; dropping it releases (deletes) the file.
struct LockGuard {
    path: PathBuf,
}

impl Drop for LockGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// `%TEMP%\what-is-this\pending` (under the contract request dir).
fn pending_dir() -> PathBuf {
    request_dir().join(PENDING_DIR_NAME)
}

/// `.json` files directly inside `dir` (pending entries), sorted by name.
fn list_json(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("json"))
        })
        .collect();
    out.sort();
    out
}

/// True when `path`'s mtime is at least `max_age_ms` before `now`.
fn is_older_than(path: &Path, now: SystemTime, max_age_ms: u64) -> bool {
    std::fs::metadata(path)
        .and_then(|meta| meta.modified())
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= Duration::from_millis(max_age_ms))
}

/// Paths from the launcher's argument vector.
///
/// Accepts the historical verb shape (`open [--provider ID] PATH...`) so an
/// existing registration can switch its executable without editing
/// arguments, and plain `PATH...` for manual runs. Unknown `--flags` are
/// ignored; a path that happens to start with `--` is never passed by
/// Explorer's `%1` placeholder.
#[must_use]
pub fn launcher_paths(args: impl IntoIterator<Item = OsString>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut first = true;
    let mut skip_provider_value = false;
    for arg in args {
        let text = arg.to_string_lossy();
        if skip_provider_value {
            skip_provider_value = false;
            continue;
        }
        if first && text == "open" {
            first = false;
            continue;
        }
        first = false;
        if text == "--provider" {
            skip_provider_value = true;
            continue;
        }
        if text.starts_with("--") {
            continue;
        }
        out.push(PathBuf::from(arg));
    }
    out
}

/// Make paths absolute (lexically, against the working directory) and keep
/// only those that still exist. Explorer only passes existing selections;
/// a missing path is a race, not an error worth a dialog in a windowed
/// launcher.
#[must_use]
pub fn absolute_existing_paths(paths: &[PathBuf]) -> Vec<PathBuf> {
    let cwd = std::env::current_dir().ok();
    paths
        .iter()
        .filter_map(|path| {
            let absolute = if path.is_absolute() {
                path.clone()
            } else {
                cwd.as_ref()?.join(path)
            };
            let absolute = normalize(&absolute);
            std::fs::symlink_metadata(&absolute)
                .is_ok()
                .then_some(absolute)
        })
        .collect()
}

/// Lexically resolve `.`/`..` without touching the filesystem (so no
/// `\\?\` verbatim prefix ever leaks into the request on Windows).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fast timings so the waiting tests stay well under a second.
    fn fast_timings() -> Timings {
        Timings {
            first_window_ms: 20,
            quiet_window_ms: 10,
            max_wait_ms: 60,
            lock_timeout_ms: 100,
            lock_retry_ms: 5,
            stale_pending_ms: 60_000, // nothing goes stale mid-test
            stale_lock_ms: 60_000,
        }
    }

    fn path(text: &str) -> PathBuf {
        if cfg!(windows) {
            PathBuf::from(format!(r"C:\wit-menu-test\{text}"))
        } else {
            PathBuf::from(format!("/wit-menu-test/{text}"))
        }
    }

    fn request(paths: &[&str]) -> LaunchRequest {
        LaunchRequest {
            version: REQUEST_VERSION,
            provider: None,
            paths: paths.iter().map(PathBuf::from).collect(),
            settings: false,
            setup: false,
        }
    }

    /// Seed one pending entry with a fixed name; returns its path.
    fn seed(dir: &Path, name: &str, paths: &[&str]) -> PathBuf {
        let entry = LaunchRequest {
            version: REQUEST_VERSION,
            provider: None,
            paths: paths.iter().map(PathBuf::from).collect(),
            settings: false,
            setup: false,
        };
        let path = dir.join(name);
        std::fs::write(&path, serde_json::to_vec(&entry).expect("entry JSON"))
            .expect("seed pending entry");
        path
    }

    #[test]
    fn menu_invocation_needs_sentinel_paths_and_no_settings() {
        let paths = vec![path("a.txt")];
        assert!(is_menu_invocation(Some(MENU_PROVIDER), false, &paths));
        // Any other provider is a plain chat invocation.
        assert!(!is_menu_invocation(Some("openai"), false, &paths));
        assert!(!is_menu_invocation(None, false, &paths));
        // Settings navigation is never coalesced.
        assert!(!is_menu_invocation(Some(MENU_PROVIDER), true, &paths));
        // No paths: nothing to coalesce.
        assert!(!is_menu_invocation(Some(MENU_PROVIDER), false, &[]));
    }

    #[test]
    fn announce_writes_unique_parseable_entries() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        let first = announce(&request(&["a.txt"]), dir.path()).expect("first entry");
        let second = announce(&request(&["b.txt"]), dir.path()).expect("second entry");
        assert_ne!(first, second);
        assert_eq!(first.extension().and_then(|ext| ext.to_str()), Some("json"));
        for (entry, expected) in [(&first, "a.txt"), (&second, "b.txt")] {
            let raw = std::fs::read(entry).expect("entry readable");
            let parsed: LaunchRequest = serde_json::from_slice(&raw).expect("entry parses");
            assert_eq!(parsed.provider, None, "sentinel is stripped");
            assert_eq!(parsed.paths, vec![PathBuf::from(expected)]);
            assert!(!parsed.settings && !parsed.setup);
        }
    }

    #[test]
    fn collect_merges_siblings_in_name_order_and_cleans_garbage() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        seed(dir.path(), "0002.json", &["b.txt"]);
        seed(dir.path(), "0001.json", &["a.txt"]);
        std::fs::write(dir.path().join("0003.json"), "{not json").expect("corrupt entry");
        let (merged, consumed) = collect_merged(dir.path(), &Timings::default());
        assert_eq!(
            merged.paths,
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
            "name order ≈ launch order"
        );
        assert_eq!(merged.provider, None);
        assert_eq!(consumed.len(), 2, "only the valid entries are consumed");
        let left = json_files_left(dir.path());
        assert_eq!(
            left, consumed,
            "corrupt entry deleted; valid ones await the launch"
        );
    }

    #[test]
    fn collect_drops_stale_crash_leftovers() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        let stale = seed(dir.path(), "stale.json", &["old.txt"]);
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&stale)
            .expect("open stale entry");
        let old = SystemTime::now() - Duration::from_secs(120);
        file.set_modified(old).expect("backdate mtime");
        let timings = Timings {
            stale_pending_ms: 60_000,
            ..Timings::default()
        };
        let (merged, consumed) = collect_merged(dir.path(), &timings);
        assert!(merged.paths.is_empty(), "stale entries never merge");
        assert!(consumed.is_empty());
        assert!(!stale.is_file(), "stale entry removed");
    }

    #[test]
    fn collect_caps_the_merged_path_list() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        // One absolute path per entry, one entry more than the contract cap:
        // the merged request must hold exactly the cap and stay valid.
        for i in 0..=(MAX_REQUEST_PATHS) {
            let target = path(&format!("p{i}.txt"));
            seed(
                dir.path(),
                &format!("{i:05}.json"),
                &[target.to_str().expect("test paths are UTF-8")],
            );
        }
        let (merged, consumed) = collect_merged(dir.path(), &Timings::default());
        assert_eq!(merged.paths.len(), MAX_REQUEST_PATHS, "capped");
        assert_eq!(consumed.len(), MAX_REQUEST_PATHS + 1, "all read");
        assert!(merged.validate().is_ok(), "the merged request stays valid");
    }

    #[test]
    fn finish_launches_once_with_all_paths_and_consumes_pending() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        seed(dir.path(), "0001.json", &["a.txt"]);
        let mine = announce(&request(&["b.txt"]), dir.path()).expect("announce");
        let mut launches: Vec<Vec<PathBuf>> = Vec::new();
        let result = finish_locked(&mine, dir.path(), &fast_timings(), &mut |merged| -> Result<
            (),
            String,
        > {
            launches.push(merged.paths.clone());
            Ok(())
        });
        result.expect("leader finish succeeds");
        let mut launched = launches[0].clone();
        launched.sort();
        assert_eq!(
            launched,
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")],
            "exactly one launch ({}) with both selections",
            launches.len()
        );
        assert_eq!(launches.len(), 1, "the GUI launches exactly once");
        assert!(
            json_files_left(dir.path()).is_empty(),
            "pending entries consumed after a successful launch"
        );
    }

    #[test]
    fn finish_as_a_consumed_follower_launches_nothing() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        let mine = announce(&request(&["mine.txt"]), dir.path()).expect("announce");
        // The other process (leader) already consumed our entry.
        std::fs::remove_file(&mine).expect("simulate leader consumption");
        let mut launches: Vec<Vec<PathBuf>> = Vec::new();
        finish_locked(
            &mine,
            dir.path(),
            &fast_timings(),
            &mut |merged: &LaunchRequest| -> Result<(), String> {
                launches.push(merged.paths.clone());
                Ok(())
            },
        )
        .expect("follower finish succeeds");
        assert!(launches.is_empty(), "no second GUI launch");
    }

    #[test]
    fn finish_retries_surviving_siblings_after_a_failed_leader() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        let sibling = seed(dir.path(), "0001.json", &["sibling.txt"]);
        let mine = dir.path().join("absent.json");
        let mut launches: Vec<Vec<PathBuf>> = Vec::new();
        finish_locked(
            &mine,
            dir.path(),
            &fast_timings(),
            &mut |merged: &LaunchRequest| -> Result<(), String> {
                launches.push(merged.paths.clone());
                Ok(())
            },
        )
        .expect("retry leader succeeds");
        assert_eq!(launches, vec![vec![PathBuf::from("sibling.txt")]]);
        assert!(!sibling.is_file(), "consumed after the successful retry");
    }

    #[test]
    fn finish_launch_failure_drops_mine_and_keeps_siblings() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        let sibling = seed(dir.path(), "0001.json", &["sibling.txt"]);
        let mine = announce(&request(&["mine.txt"]), dir.path()).expect("announce");
        let result = finish_locked(&mine, dir.path(), &fast_timings(), &mut |_| -> Result<
            (),
            String,
        > {
            Err("no GUI".to_string())
        });
        assert!(result.is_err(), "the launch error propagates");
        assert!(!mine.is_file(), "own entry dropped");
        assert!(sibling.is_file(), "siblings stay for the next retry");
    }

    #[test]
    fn lock_is_exclusive_and_steals_stale_locks() {
        let dir = tempfile::tempdir().expect("temp pending dir");
        let timings = Timings {
            lock_timeout_ms: 60,
            lock_retry_ms: 5,
            stale_lock_ms: 60_000,
            ..Timings::default()
        };
        let guard = acquire_lock(dir.path(), &timings).expect("first acquire");
        assert!(
            acquire_lock(dir.path(), &timings).is_none(),
            "a held lock blocks until the timeout"
        );
        drop(guard);
        assert!(
            acquire_lock(dir.path(), &timings).is_some(),
            "released lock is acquirable again"
        );
        // A lock file older than the stale threshold is stolen immediately.
        let stale_timings = Timings {
            stale_lock_ms: 1,
            lock_timeout_ms: 1_000,
            lock_retry_ms: 5,
            ..Timings::default()
        };
        let stale = dir.path().join(LOCK_FILE);
        std::fs::write(&stale, b"").expect("seed stale lock");
        let file = std::fs::OpenOptions::new()
            .write(true)
            .open(&stale)
            .expect("open stale lock");
        file.set_modified(SystemTime::now() - Duration::from_secs(60))
            .expect("backdate mtime");
        let stolen = acquire_lock(dir.path(), &stale_timings).expect("stale lock is stolen");
        drop(stolen);
        assert!(!stale.is_file(), "dropped guard removes the lock file");
    }

    #[test]
    fn run_degrades_to_a_plain_launch_when_the_pending_dir_fails() {
        // A path that cannot become the pending dir (a file sits in its
        // place, so `create_dir_all` fails): run_in must fall back to the
        // direct launch.
        let dir = tempfile::tempdir().expect("temp root");
        let blocked = dir.path().join("pending");
        std::fs::write(&blocked, b"not a dir").expect("block the pending dir");
        let mut launches: Vec<Vec<PathBuf>> = Vec::new();
        let result = run_in(
            &blocked,
            &request(&["direct.txt"]),
            &fast_timings(),
            &mut |merged: &LaunchRequest| -> Result<(), String> {
                launches.push(merged.paths.clone());
                Ok(())
            },
        );
        result.expect("degraded run succeeds");
        assert_eq!(launches, vec![vec![PathBuf::from("direct.txt")]]);
    }

    #[test]
    fn launcher_paths_accept_the_old_verb_shape_and_plain_paths() {
        let args = |items: &[&str]| items.iter().map(OsString::from).collect::<Vec<_>>();
        assert_eq!(
            launcher_paths(args(&["open", "--provider", "wit-menu", "a.txt", "b.txt"])),
            vec![PathBuf::from("a.txt"), PathBuf::from("b.txt")]
        );
        assert_eq!(
            launcher_paths(args(&["--provider=wit-menu", "c.txt"])),
            vec![PathBuf::from("c.txt")]
        );
        assert_eq!(
            launcher_paths(args(&["d.txt"])),
            vec![PathBuf::from("d.txt")]
        );
        assert!(launcher_paths(args(&["open", "--provider", "wit-menu"])).is_empty());
    }

    #[test]
    fn absolute_existing_paths_keeps_only_real_files() {
        let dir = tempfile::tempdir().expect("temp root");
        let real = dir.path().join("real.txt");
        std::fs::write(&real, b"x").expect("seed file");
        let missing = dir.path().join("missing.txt");
        let paths = absolute_existing_paths(&[real.clone(), missing]);
        assert_eq!(paths, vec![real]);
    }

    /// Count `.json` files left in a pending dir (test helper).
    fn json_files_left(dir: &Path) -> Vec<PathBuf> {
        list_json(dir)
    }
}
