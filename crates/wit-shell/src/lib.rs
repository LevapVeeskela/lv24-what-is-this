//! Shell-menu install/status/uninstall shared by the CLI `menu` command and
//! the desktop app.
//!
//! Two mechanisms, in priority order:
//!
//! 1. **Top-level menu** — the sparse-MSIX package (`LV24.WhatIsThis`)
//!    serving `WhatIsThis.Menu.dll` (`IExplorerCommand`) for files (`*`)
//!    and directories. The dev path registers the loose manifest with
//!    `Add-AppxPackage -Register` and needs Developer Mode exactly once;
//!    the signed release path is a future build.
//! 2. **Registry fallback verb** — per-user (`HKCU`, no admin, no identity)
//!    verbs under `*\shell` and `Directory\shell` that land in the classic
//!    "Show more options" menu; the label is the localized literal from the
//!    secret-free menu cache.
//!
//! Install writes the fallback first, then (unless `--no-top-level`) the
//! package. Uninstall removes in the reverse dependency order — package,
//! registry, cache — so no dead or duplicate entries remain.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wit_core::{Result, WitError};

pub mod msix;
pub mod registry;
pub mod status;

/// Name of the sparse-MSIX package (`Get-AppxPackage -Name`).
pub const PACKAGE_NAME: &str = "LV24.WhatIsThis";

/// Legacy `wit_menu.dll` build output, renamed into the external location.
pub const LEGACY_DLL_FILE: &str = "wit_menu.dll";

/// Installation status of the Windows shell-menu integration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuStatus {
    /// Any menu wiring (top-level package or registry fallback) is present.
    pub installed: bool,
    /// The sparse-MSIX top-level package is registered.
    pub top_level: bool,
    /// The HKCU registry fallback entries are present.
    pub fallback: bool,
    /// `menu-cache.json` exists in the cache directory.
    pub cache_present: bool,
    /// Resolved GUI executable path, when known.
    pub gui_path: Option<PathBuf>,
    /// Sparse-MSIX package name.
    pub package_name: String,
    /// Installed package version, when known.
    pub version: Option<String>,
}

impl Default for MenuStatus {
    fn default() -> Self {
        Self {
            installed: false,
            top_level: false,
            fallback: false,
            cache_present: false,
            gui_path: None,
            package_name: PACKAGE_NAME.to_string(),
            version: None,
        }
    }
}

/// Report menu installation status. Never fails: every source degrades to
/// absent (safe on non-Windows and on machines without PowerShell).
#[must_use]
pub fn status() -> MenuStatus {
    status::collect()
}

/// Install the shell-menu integration.
///
/// `external_dir` defaults to the directory holding the running CLI (dev:
/// `target\release`; installed: the per-user program dir). `manifest_path`
/// defaults to `AppxManifest.xml` next to the external dir, then to
/// `packaging/windows/msix/AppxManifest.xml` above the CLI. With `top_level`
/// (default) the sparse package is registered too: `dev` selects the loose
/// `-Register` dev path (Developer Mode required), while the signed release
/// path is not available in this build.
///
/// The external dir must already hold `WhatIsThis.exe`, `what-is-this.exe`
/// and `WhatIsThis.Menu.dll`; `wit_menu.dll` is copied over when that is the
/// only piece missing.
///
/// # Errors
///
/// [`WitError::Config`] (exit 3) for missing files, a missing Developer Mode
/// or the unavailable signed path; [`WitError::Provider`] (exit 4) when a
/// registry or package command fails.
pub fn install(
    dev: bool,
    external_dir: Option<&Path>,
    manifest_path: Option<&Path>,
    top_level: bool,
) -> Result<MenuStatus> {
    #[cfg(not(windows))]
    {
        let _ = (dev, external_dir, manifest_path, top_level);
        return Err(WitError::Config(
            "shell menu install is only supported on Windows".to_string(),
        ));
    }
    #[cfg(windows)]
    install_windows(dev, external_dir, manifest_path, top_level)
}

#[cfg(windows)]
fn install_windows(
    dev: bool,
    external_dir: Option<&Path>,
    manifest_path: Option<&Path>,
    top_level: bool,
) -> Result<MenuStatus> {
    // PowerShell (`Add-AppxPackage`) and the registry verbs need absolute
    // paths; the CLI accepts relative ones for ergonomics.
    let dir = absolutize(&resolve_external_dir(external_dir)?)?;
    ensure_external_files(&dir)?;
    registry::write_fallback(&dir, &registry::fallback_title()).map_err(command_error)?;
    registry::write_app_paths(&dir).map_err(command_error)?;
    if top_level {
        if !dev {
            return Err(WitError::Config(
                "signed top-level install is not available in this build; \
                 use `what-is-this menu install --dev` (Developer Mode) \
                 or `--no-top-level` for the registry fallback only"
                    .to_string(),
            ));
        }
        msix::require_dev_mode()?;
        let manifest = resolve_manifest(manifest_path, &dir)?;
        let manifest = absolutize(&manifest)?;
        msix::register_dev(&manifest, &dir)?;
    }
    Ok(status())
}

/// Make a path absolute against the working directory, resolving `.`/`..`
/// lexically so no `\\?\` verbatim prefix ever leaks into registry values
/// or PowerShell commands.
#[cfg(windows)]
fn absolutize(path: &Path) -> Result<PathBuf> {
    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let cwd = std::env::current_dir().map_err(|err| {
            WitError::Config(format!("cannot determine working directory: {err}"))
        })?;
        cwd.join(path)
    };
    let mut out = PathBuf::new();
    for component in joined.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

/// Remove the shell-menu integration: package, then registry verbs, then the
/// menu cache. Steps that find nothing are no-ops; the returned status is
/// the after-state.
///
/// The cache file (`menu-cache.json`) is removed only at its well-known
/// managed path — the file the menu owns — and is recreated by the next
/// `config`/`setup` write.
///
/// # Errors
///
/// [`WitError::Provider`] (exit 4) when a package or registry command
/// fails; [`WitError::Config`] (exit 3) off Windows.
pub fn uninstall() -> Result<MenuStatus> {
    #[cfg(not(windows))]
    {
        return Err(WitError::Config(
            "shell menu uninstall is only supported on Windows".to_string(),
        ));
    }
    #[cfg(windows)]
    uninstall_windows()
}

#[cfg(windows)]
fn uninstall_windows() -> Result<MenuStatus> {
    msix::remove_package(PACKAGE_NAME)?;
    registry::remove_fallback().map_err(command_error)?;
    remove_menu_cache();
    Ok(status())
}

/// Resolve the external location: the explicit dir (must exist), else the
/// directory holding the running CLI.
#[cfg(windows)]
fn resolve_external_dir(external_dir: Option<&Path>) -> Result<PathBuf> {
    if let Some(dir) = external_dir {
        if dir.is_dir() {
            return Ok(dir.to_path_buf());
        }
        return Err(WitError::Config(format!(
            "external dir does not exist: {} (pass --external-dir)",
            dir.display()
        )));
    }
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .ok_or_else(|| {
            WitError::Config("cannot locate the CLI executable; pass --external-dir".to_string())
        })
}

/// Ensure the external dir holds the GUI, the CLI and the menu DLL.
///
/// `wit_menu.dll` (the raw `cargo build -p wit-menu` output name) is copied
/// to `WhatIsThis.Menu.dll` when that is the only piece missing; anything
/// else missing is a config error naming the build that provides it.
#[cfg(windows)]
fn ensure_external_files(dir: &Path) -> Result<()> {
    let (gui, cli, dll) = registry::external_files(dir);
    let mut missing = Vec::new();
    if !gui.is_file() {
        missing.push(format!(
            "{} (build the desktop app first)",
            registry::GUI_FILE
        ));
    }
    if !cli.is_file() {
        missing.push(format!(
            "{} (run `cargo build -p wit-cli --release`)",
            registry::CLI_FILE
        ));
    }
    if !dll.is_file() {
        let legacy = dir.join(LEGACY_DLL_FILE);
        if legacy.is_file() {
            std::fs::copy(&legacy, &dll).map_err(|err| {
                WitError::Provider(format!(
                    "cannot copy {} to {}: {err}",
                    legacy.display(),
                    dll.display()
                ))
            })?;
        } else {
            missing.push(format!(
                "{} (run `cargo build -p wit-menu --release`)",
                registry::MENU_DLL_FILE
            ));
        }
    }
    if missing.is_empty() {
        Ok(())
    } else {
        Err(WitError::Config(format!(
            "external dir {} is missing {}; see packaging/windows/msix/README.md",
            dir.display(),
            missing.join(", ")
        )))
    }
}

/// Resolve the manifest: explicit, then next to the external dir, then the
/// repo `packaging/windows/msix/AppxManifest.xml` above the CLI.
#[cfg(windows)]
fn resolve_manifest(manifest_path: Option<&Path>, external_dir: &Path) -> Result<PathBuf> {
    if let Some(path) = manifest_path {
        if path.is_file() {
            return Ok(path.to_path_buf());
        }
        return Err(WitError::Config(format!(
            "manifest does not exist: {} (pass --manifest)",
            path.display()
        )));
    }
    let sibling = external_dir.join("AppxManifest.xml");
    if sibling.is_file() {
        return Ok(sibling);
    }
    let mut cursor = std::env::current_exe().ok();
    for _ in 0..6 {
        let Some(exe) = cursor else { break };
        let candidate = exe
            .parent()
            .map(|dir| dir.join(r"packaging\windows\msix\AppxManifest.xml"));
        if let Some(path) = candidate
            && path.is_file()
        {
            return Ok(path);
        }
        cursor = exe.parent().map(Path::to_path_buf);
    }
    Err(WitError::Config(
        "cannot find AppxManifest.xml; pass --manifest packaging\\windows\\msix\\AppxManifest.xml"
            .to_string(),
    ))
}

/// Best-effort removal of the managed menu cache (never fails uninstall).
#[cfg(windows)]
fn remove_menu_cache() {
    if let Ok(paths) = wit_core::AppPaths::discover() {
        let cache = paths.menu_cache_file();
        if cache.is_file() {
            let _ = std::fs::remove_file(cache);
        }
    }
}

#[cfg(windows)]
fn command_error(err: WitError) -> WitError {
    match err {
        WitError::Provider(_) | WitError::Secret(_) => err,
        WitError::Io(err) => WitError::Provider(format!("shell menu command failed: {err}")),
        other => WitError::Provider(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_status_is_not_installed() {
        let status = MenuStatus::default();
        assert!(!status.installed);
        assert!(!status.top_level);
        assert!(!status.fallback);
        assert!(!status.cache_present);
        assert_eq!(status.gui_path, None);
        assert_eq!(status.package_name, PACKAGE_NAME);
        assert_eq!(status.version, None);
    }

    #[test]
    fn status_never_fails() {
        // No package install, no registry writes: pure observation.
        let status = status();
        assert_eq!(status.package_name, PACKAGE_NAME);
        assert_eq!(status.installed, status.top_level || status.fallback);
    }

    #[test]
    fn install_rejects_a_missing_external_dir_before_any_write() {
        // Validation runs before any registry/package write, so an absent
        // dir is side-effect free on every platform.
        let missing = Path::new(if cfg!(windows) {
            r"C:\no-such-wit-external-dir-xyz"
        } else {
            "/no-such-wit-external-dir-xyz"
        });
        for top_level in [false, true] {
            let err = install(true, Some(missing), Some(missing), top_level)
                .expect_err("missing paths must fail");
            assert!(
                matches!(err, WitError::Config(_)),
                "missing paths are exit 3, got: {err}"
            );
        }
    }
}
