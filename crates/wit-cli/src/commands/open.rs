#![forbid(unsafe_code)]

//! `open` subcommand: hand files to the desktop GUI via a request file.
//!
//! Chat mode (`open [--provider ID] [PATH]...`) stores the paths absolute,
//! writes a v1 [`LaunchRequest`] with [`write_request`] into [`request_dir`]
//! and spawns the GUI detached with `--request-file <path>`.
//! `--settings` writes a settings-navigation request (no paths needed);
//! `--request-stdin` takes a complete `LaunchRequest` JSON document from
//! stdin instead of building one.
//!
//! Menu mode: the registry fallback verb invokes the CLI once per selected
//! file with the sentinel provider ([`wit_shell::registry::MENU_PROVIDER`]);
//! [`crate::commands::open_menu`] coalesces that Explorer burst into one
//! merged request and a single GUI launch. Any other invocation —
//! including a real provider id — takes the plain path below.
//!
//! [`gui_path`] resolves the GUI executable: `WIT_GUI_PATH` wins (a
//! documented test/portable seam), then the Windows registry value
//! `HKCU\Software\LV24\WhatIsThis\GuiPath`, then `WhatIsThis.exe` next to
//! the CLI. Nothing is printed on success; every failure is a
//! [`WitError::Config`] (exit 3) carrying the GUI install hint.

use std::io::Read as _;
use std::path::{Component, Path, PathBuf};
use std::process::Command;

use wit_contract::request::{
    LaunchRequest, MAX_REQUEST_BYTES, REQUEST_VERSION, request_dir, write_request,
};
use wit_core::WitError;

/// Env var overriding GUI discovery (also the test seam).
pub const GUI_PATH_ENV: &str = "WIT_GUI_PATH";

/// Install hint appended to every GUI-resolution and launch failure.
const INSTALL_HINT: &str = "install the desktop app (`what-is-this menu install`)";

/// Run `open`: build (or read) a [`LaunchRequest`], write it, launch the GUI.
///
/// The request file is written *before* the GUI is resolved so a failure
/// proves the contract stage was reached; any launch failure removes the
/// file again, so a failed launch never leaves leftovers behind. Menu-mode
/// invocations (sentinel provider, see [`super::open_menu`]) are coalesced
/// instead of launched one process at a time.
pub async fn run(
    provider: Option<&str>,
    settings: bool,
    request_stdin: bool,
    paths: &[PathBuf],
) -> wit_core::Result<()> {
    if request_stdin {
        let request = read_stdin_request()?;
        return write_and_launch(&request);
    }
    let mut absolute = Vec::with_capacity(paths.len());
    for path in paths {
        absolute.push(absolutize_existing(path)?);
    }
    if super::open_menu::is_menu_invocation(provider, settings, &absolute) {
        // Registry fallback verb: one process per selected file. Coalesce.
        let request = LaunchRequest {
            version: REQUEST_VERSION,
            provider: None,
            paths: absolute,
            settings: false,
            setup: false,
        };
        return super::open_menu::run(request);
    }
    let request = LaunchRequest {
        version: REQUEST_VERSION,
        provider: provider.map(str::to_string),
        paths: absolute,
        settings,
        setup: false,
    };
    write_and_launch(&request)
}

/// Validate, serialize (size-capped) and write one request file, then spawn
/// the GUI with it; a failed launch removes the file again.
pub(crate) fn write_and_launch(request: &LaunchRequest) -> wit_core::Result<()> {
    let request_path = write_request_file(request)?;
    if let Err(err) = launch_gui(&request_path) {
        let _ = std::fs::remove_file(&request_path);
        return Err(err);
    }
    Ok(())
}

/// Validate, serialize (size-capped) and write one request file.
fn write_request_file(request: &LaunchRequest) -> wit_core::Result<PathBuf> {
    write_request(request, &request_dir())
        .map_err(|err| WitError::Config(format!("cannot write GUI request file: {err}")))
}

/// Make a CLI path absolute (lexically, against the working directory) and
/// reject it when nothing exists there. A missing path is a config error
/// (exit 3); symlinks are kept unresolved so the GUI sees the path the
/// user (or Explorer) selected.
fn absolutize_existing(path: &Path) -> wit_core::Result<PathBuf> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let cwd = std::env::current_dir().map_err(|err| {
            WitError::Config(format!("cannot determine working directory: {err}"))
        })?;
        cwd.join(path)
    };
    let absolute = normalize(&absolute);
    if std::fs::symlink_metadata(&absolute).is_err() {
        return Err(WitError::Config(format!(
            "path does not exist: {}",
            path.display()
        )));
    }
    Ok(absolute)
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

/// Read one size-capped `LaunchRequest` JSON document from stdin.
fn read_stdin_request() -> wit_core::Result<LaunchRequest> {
    let mut raw = String::new();
    std::io::stdin()
        .take(MAX_REQUEST_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|err| WitError::Config(format!("cannot read request from stdin: {err}")))?;
    if raw.len() as u64 > MAX_REQUEST_BYTES {
        return Err(WitError::Config(format!(
            "stdin request exceeds {MAX_REQUEST_BYTES} bytes"
        )));
    }
    let request: LaunchRequest = serde_json::from_str(&raw)
        .map_err(|err| WitError::Config(format!("malformed request on stdin: {err}")))?;
    request
        .validate()
        .map_err(|err| WitError::Config(format!("invalid request on stdin: {err}")))?;
    Ok(request)
}

/// Resolve the GUI executable: `WIT_GUI_PATH`, then the Windows registry,
/// then `WhatIsThis.exe` next to the CLI.
pub fn gui_path() -> wit_core::Result<PathBuf> {
    if let Some(path) = std::env::var_os(GUI_PATH_ENV).map(PathBuf::from) {
        if path.is_file() {
            return Ok(path);
        }
        return Err(WitError::Config(format!(
            "GUI executable not found at {GUI_PATH_ENV}={}; {}",
            path.display(),
            INSTALL_HINT
        )));
    }
    #[cfg(windows)]
    if let Some(path) = gui_path_from_registry()
        && path.is_file()
    {
        return Ok(path);
    }
    let sibling = sibling_gui_path()?;
    if sibling.is_file() {
        return Ok(sibling);
    }
    Err(WitError::Config(format!(
        "GUI executable not found ({}); {INSTALL_HINT}",
        sibling.display()
    )))
}

/// `WhatIsThis.exe` next to the running CLI binary.
fn sibling_gui_path() -> wit_core::Result<PathBuf> {
    let current = std::env::current_exe()
        .map_err(|err| WitError::Config(format!("cannot locate the CLI executable: {err}")))?;
    current
        .parent()
        .map(|dir| dir.join("WhatIsThis.exe"))
        .ok_or_else(|| {
            WitError::Config(format!(
                "GUI executable not found next to the CLI; {INSTALL_HINT}"
            ))
        })
}

/// Read `HKCU\Software\LV24\WhatIsThis\GuiPath` via `reg.exe` (no new
/// crates): parse the `GuiPath    REG_SZ    <path>` line, if any.
#[cfg(windows)]
fn gui_path_from_registry() -> Option<PathBuf> {
    let output = Command::new("reg.exe")
        .args(["query", r"HKCU\Software\LV24\WhatIsThis", "/v", "GuiPath"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    parse_reg_output(&String::from_utf8_lossy(&output.stdout))
}

/// Parse `reg.exe query` output for the `GuiPath  REG_SZ  <path>` line.
#[cfg(windows)]
fn parse_reg_output(text: &str) -> Option<PathBuf> {
    for line in text.lines() {
        let Some(rest) = line.trim_start().strip_prefix("GuiPath") else {
            continue;
        };
        let Some(value) = rest.trim_start().strip_prefix("REG_SZ") else {
            continue;
        };
        let value = value.trim();
        if !value.is_empty() {
            return Some(PathBuf::from(value));
        }
    }
    None
}

/// Spawn `<gui> --request-file <path>` detached (no console window).
fn launch_gui(request: &Path) -> wit_core::Result<()> {
    let gui = gui_path()?;
    let mut command = Command::new(&gui);
    command.arg("--request-file").arg(request);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Never flash a console when spawned from a terminal or the menu.
        command.creation_flags(0x0800_0000);
    }
    command.spawn().map_err(|err| {
        WitError::Config(format!(
            "cannot launch GUI ({}): {err}; {INSTALL_HINT}",
            gui.display()
        ))
    })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_resolves_dots_lexically() {
        let base = Path::new(if cfg!(windows) { r"C:\work" } else { "/work" });
        assert_eq!(normalize(&base.join("a/./b")), base.join("a").join("b"));
        assert_eq!(normalize(&base.join("a/../b")), base.join("b"));
    }

    #[test]
    fn absolutize_rejects_missing_paths() {
        let err = absolutize_existing(Path::new("no-such-wit-file-xyz.txt"))
            .expect_err("missing path must fail");
        assert!(matches!(err, WitError::Config(_)), "exit 3, got: {err}");
        assert!(err.to_string().contains("does not exist"), "{err}");
    }
}
