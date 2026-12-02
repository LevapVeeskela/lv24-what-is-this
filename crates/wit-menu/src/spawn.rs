//! GUI discovery and detached launch for menu invocations.
//!
//! [`launch`] writes a v1 [`LaunchRequest`] with
//! [`wit_contract::request::write_request`] and spawns the GUI with
//! `--request-file <path>`, detached so it outlives Explorer and the COM
//! surrogate. No config parsing, no keychain, no network.
//!
//! The GUI path comes from `HKCU\Software\LV24\WhatIsThis\GuiPath` (written
//! by the installer), falling back to a `WhatIsThis` executable next to the
//! current module. The registry lookup uses the Unicode registry API, never
//! `reg.exe` output parsing, so non-ASCII install paths survive.

use std::path::{Path, PathBuf};
use std::process::Command;

use wit_contract::request::{LaunchRequest, RequestError, request_dir};

/// Registry subkey holding the GUI path (under `HKCU`).
pub const REG_SUBKEY: &str = r"Software\LV24\WhatIsThis";
/// Registry value holding the absolute GUI executable path.
pub const REG_VALUE: &str = "GuiPath";

/// Request files older than this are leftovers from a failed launch: sweep
/// them best-effort ([`sweep_stale_requests`]) instead of letting `%TEMP%`
/// accumulate them.
pub const STALE_REQUEST_MAX_AGE_MS: u64 = 24 * 60 * 60 * 1_000;

/// Launch failure: an invalid request, a missing GUI, or a spawn error.
#[derive(Debug, thiserror::Error)]
pub enum SpawnError {
    /// The request failed validation or could not be written.
    #[error("invalid launch request: {0}")]
    Request(#[from] RequestError),
    /// No GUI executable was found via the registry or the sibling path.
    #[error(
        "GUI executable not found; reinstall the app or repair HKCU\\{REG_SUBKEY}\\{REG_VALUE}"
    )]
    NoGui,
    /// The GUI executable exists but could not be started.
    #[error("failed to start {0}: {1}")]
    Io(PathBuf, #[source] std::io::Error),
}

/// Trim surrounding whitespace and quotes; reject empty strings.
#[must_use]
pub fn parse_candidate(raw: &str) -> Option<PathBuf> {
    let trimmed = raw.trim().trim_matches('"').trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(PathBuf::from(trimmed))
    }
}

fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// Pick the GUI executable: the registry path wins when it points at a
/// file, otherwise the sibling executable, otherwise [`None`].
#[must_use]
pub fn select_gui_path(registry: Option<PathBuf>, sibling: Option<PathBuf>) -> Option<PathBuf> {
    match registry {
        Some(path) if is_executable(&path) => Some(path),
        _ => sibling.filter(|path| is_executable(path)),
    }
}

/// `WhatIsThis` executable next to the current module/CLI, when present.
#[must_use]
pub fn sibling_gui_path() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let name = if cfg!(windows) {
        "WhatIsThis.exe"
    } else {
        "WhatIsThis"
    };
    Some(dir.join(name))
}

#[cfg(windows)]
#[allow(unsafe_code)]
// SAFETY: `RegGetValueW` only fills the caller-owned `buf`; `len` is the
// buffer size in bytes on entry and the value size (including the null) on
// exit. No other memory is touched.
fn registry_gui_raw() -> Option<String> {
    use std::ffi::c_void;

    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;

    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * std::mem::size_of::<u16>()) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\LV24\\WhatIsThis"),
            w!("GuiPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast::<c_void>()),
            Some(&mut len),
        )
    };
    if status.0 != 0 {
        return None;
    }
    let units = (len as usize / std::mem::size_of::<u16>())
        .saturating_sub(1)
        .min(buf.len());
    String::from_utf16(&buf[..units]).ok()
}

#[cfg(not(windows))]
fn registry_gui_raw() -> Option<String> {
    None
}

/// GUI path from the registry, when set to a non-empty value.
#[must_use]
pub fn registry_gui_path() -> Option<PathBuf> {
    registry_gui_raw().and_then(|raw| parse_candidate(&raw))
}

/// Resolve the GUI executable: registry first, then the sibling executable.
#[must_use]
pub fn gui_path() -> Option<PathBuf> {
    select_gui_path(registry_gui_path(), sibling_gui_path())
}

/// Write `request` to the request directory and spawn the GUI detached with
/// `--request-file <path>`.
///
/// The GUI is resolved *before* the request file is written: a missing GUI
/// leaves no file behind. A spawn failure removes its own file again and
/// sweeps stale request files, so only a GUI that was started can leave a
/// request file (it deletes it after reading).
pub fn launch(request: &LaunchRequest) -> Result<(), SpawnError> {
    let dir = request_dir();
    // Leftovers from earlier failed launches (e.g. a GUI moved between
    // versions) never accumulate.
    sweep_stale_requests(&dir);
    let gui = gui_path().ok_or(SpawnError::NoGui)?;
    let path = wit_contract::request::write_request(request, &dir)?;
    if let Err(error) = spawn_detached(&gui, &path) {
        let _ = std::fs::remove_file(&path);
        sweep_stale_requests(&dir);
        return Err(SpawnError::Io(gui, error));
    }
    Ok(())
}

/// Best-effort removal of `.json` request files older than
/// [`STALE_REQUEST_MAX_AGE_MS`] directly inside `dir`; returns how many were
/// removed. The `pending\` coalescing subdirectory is never touched (it has
/// its own stale-entry cleanup).
pub fn sweep_stale_requests(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = std::time::SystemTime::now();
    let mut removed = 0;
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let is_json = path.is_file()
            && path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("json"));
        if !is_json {
            continue;
        }
        let is_stale = entry
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age.as_millis() >= u128::from(STALE_REQUEST_MAX_AGE_MS));
        if is_stale && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

fn spawn_detached(gui: &Path, request: &Path) -> std::io::Result<()> {
    let mut command = Command::new(gui);
    command.arg("--request-file").arg(request);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // DETACHED_PROCESS: the GUI must outlive the COM surrogate.
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        command.creation_flags(DETACHED_PROCESS);
    }
    command.spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_candidate_trims_quotes_and_rejects_empty() {
        assert_eq!(
            parse_candidate(r#"  "C:\Program Files\WhatIsThis.exe"  "#),
            Some(PathBuf::from(r"C:\Program Files\WhatIsThis.exe"))
        );
        assert_eq!(parse_candidate(""), None);
        assert_eq!(parse_candidate("   "), None);
        assert_eq!(parse_candidate("\"\""), None);
    }

    #[test]
    fn stale_request_sweep_removes_only_old_json_files() {
        let dir = tempfile::tempdir().expect("temp request dir");
        let stale = dir.path().join("old.json");
        let fresh = dir.path().join("new.json");
        let old_lock = dir.path().join("old.lock");
        std::fs::write(&stale, b"{}").expect("seed stale request");
        std::fs::write(&fresh, b"{}").expect("seed fresh request");
        std::fs::write(&old_lock, b"").expect("seed non-json file");
        for path in [&stale, &old_lock] {
            let file = std::fs::OpenOptions::new()
                .write(true)
                .open(path)
                .expect("open backdated file");
            file.set_modified(
                std::time::SystemTime::now()
                    - std::time::Duration::from_millis(STALE_REQUEST_MAX_AGE_MS + 60_000),
            )
            .expect("backdate mtime");
        }
        let pending = dir.path().join("pending");
        std::fs::create_dir_all(&pending).expect("create pending dir");
        let pending_entry = pending.join("kept.json");
        std::fs::write(&pending_entry, b"{}").expect("seed pending entry");

        assert_eq!(sweep_stale_requests(dir.path()), 1, "only the stale json");
        assert!(!stale.is_file(), "stale request removed");
        assert!(fresh.is_file(), "fresh request kept");
        assert!(old_lock.is_file(), "non-json files are never touched");
        assert!(pending_entry.is_file(), "the pending dir is not swept");
    }

    #[test]
    fn select_gui_path_prefers_a_real_registry_file() {
        let dir = tempfile::tempdir().unwrap();
        let registry_exe = dir.path().join("gui-reg.exe");
        let sibling_exe = dir.path().join("gui-sib.exe");
        std::fs::write(&registry_exe, b"x").unwrap();
        std::fs::write(&sibling_exe, b"x").unwrap();

        assert_eq!(
            select_gui_path(Some(registry_exe.clone()), Some(sibling_exe.clone())),
            Some(registry_exe)
        );
        // Missing registry file falls back to the sibling.
        assert_eq!(
            select_gui_path(
                Some(dir.path().join("absent.exe")),
                Some(sibling_exe.clone())
            ),
            Some(sibling_exe)
        );
        // Nothing usable yields None.
        assert_eq!(
            select_gui_path(
                Some(dir.path().join("a.exe")),
                Some(dir.path().join("b.exe"))
            ),
            None
        );
        assert_eq!(select_gui_path(None, None), None);
    }
}
