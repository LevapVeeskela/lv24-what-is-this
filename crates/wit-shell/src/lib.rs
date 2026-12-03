//! Shell-menu install/status/uninstall shared by the CLI `menu` command and
//! the desktop app.
//!
//! Two mechanisms, in priority order:
//!
//! 1. **Top-level menu** — the sparse-MSIX package (`LV24.WhatIsThis`)
//!    serving `WhatIsThis.Menu.dll` (`IExplorerCommand`) for files (`*`),
//!    directories and a folder's empty background (`Directory\Background`).
//!    The dev path registers the loose manifest with
//!    `Add-AppxPackage -Register` and needs Developer Mode exactly once;
//!    the signed release path is a future build (no certificate ships).
//! 2. **Registry fallback verb** — per-user (`HKCU`, no admin, no identity)
//!    verbs under `*\shell`, `Directory\shell` and
//!    `Directory\Background\shell` that land in the classic "Show more
//!    options" menu; the label is the localized literal from the secret-free
//!    menu cache.
//!
//! Install validates everything first (external dir and files, manifest,
//! Developer Mode, `--dev` support) and only then writes: DLL sync, menu
//! cache, registry fallback, package registration. A failed install leaves
//! no half-written fallback. Uninstall removes in the reverse dependency
//! order — package, registry verbs and app values, cache — verifies the
//! package and verbs are actually gone, and returns the after-state.
//!
//! ## Desktop contract
//!
//! `menu install` refreshes `menu-cache.json` from the user config and
//! writes the localized `MUIVerb` itself, so a fresh install always matches
//! the configured locale. After the desktop changes `ui.locale` (or the
//! provider set) via Settings/wizard, it calls [`refresh_fallback_title`]
//! (Windows) to refresh the cache and re-write `MUIVerb` without
//! reinstalling anything else. The global `--config <FILE>` redirects the
//! config home used for the cache/title refresh: with an explicit file,
//! refresh failures are errors; with discovery, they are best-effort.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use wit_core::{AppPaths, Result, WitError};

pub mod msix;
pub mod registry;
pub mod status;

pub use wit_menu::menu_launch;

/// Name of the sparse-MSIX package (`Get-AppxPackage -Name`).
pub const PACKAGE_NAME: &str = "LV24.WhatIsThis";

/// The single source of the package version.
///
/// Mirrored verbatim in `packaging/windows/msix/AppxManifest.xml`
/// (`Identity/@Version`, four numeric parts); a unit test fails when the two
/// drift. `menu status`/`doctor` compare the installed package version with
/// this constant and report "registered but broken" on a mismatch.
///
/// Do not bump this unless the installer/release flow requires it: a signed
/// package cannot be re-registered under the same identity with a lower
/// version (`0x80073CF9`), and the dev `-Register` path has the same
/// constraint. The workspace/Tauri app version (`[workspace.package]` in
/// `Cargo.toml`, mirrored in `tauri.conf.json`) is a separate product version
/// and is not the MSIX package version. `menu-cache.json`'s `version` is the
/// cache schema version ([`wit_contract::menu`]), not this.
pub const PACKAGE_VERSION: &str = "1.0.0.0";

/// Legacy `wit_menu.dll` build output, renamed into the external location.
pub const LEGACY_DLL_FILE: &str = "wit_menu.dll";

/// Env var disabling OS-keychain access (same test/CI seam as the CLI).
const KEYRING_DISABLED_ENV: &str = "WIT_KEYRING_DISABLED";

/// Tri-state result of the installed-package probe.
///
/// `menu status`/`doctor` must never collapse [`Self::Unknown`] into
/// "not installed": a wedged or missing PowerShell is a probe failure, not
/// proof that the package is absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PackageProbeState {
    /// PowerShell answered and no package matched.
    #[default]
    Absent,
    /// The package is registered.
    Present,
    /// The probe failed or timed out; the package state is unknown.
    Unknown,
}

/// Installation status of the Windows shell-menu integration.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuStatus {
    /// Any menu wiring (top-level package or registry fallback) is present.
    pub installed: bool,
    /// The sparse-MSIX top-level package is registered (only `true` for a
    /// successful [`PackageProbeState::Present`] probe).
    pub top_level: bool,
    /// Tri-state package probe result.
    #[serde(default)]
    pub top_level_probe: PackageProbeState,
    /// Probe failure detail when [`Self::top_level_probe`] is
    /// [`PackageProbeState::Unknown`].
    #[serde(default)]
    pub top_level_probe_error: Option<String>,
    /// The HKCU registry fallback entries for files and directories are
    /// complete (`*` and `Directory`, label + command) and their command
    /// targets exist.
    pub fallback: bool,
    /// Why the core fallback verbs are registered but unusable (e.g. the
    /// command target file is gone), when [`Self::fallback`] is `false` but
    /// the keys exist.
    #[serde(default)]
    pub fallback_broken: Option<String>,
    /// The additive `Directory\Background` fallback verb is present and its
    /// command target exists.
    #[serde(default)]
    pub fallback_background: bool,
    /// Why the `Directory\Background` verb is registered but unusable.
    #[serde(default)]
    pub fallback_background_broken: Option<String>,
    /// `menu-cache.json` exists in the cache directory.
    pub cache_present: bool,
    /// Resolved GUI executable path, when known.
    pub gui_path: Option<PathBuf>,
    /// Sparse-MSIX package name.
    pub package_name: String,
    /// Installed package version, when known.
    pub version: Option<String>,
    /// Registered sparse-MSIX external location (`Get-AppxPackage`
    /// `InstallLocation`), when a package is installed.
    #[serde(default)]
    pub external_location: Option<PathBuf>,
    /// Health of the top-level menu payload at [`Self::external_location`]:
    /// the menu DLL exists and matches the expected architecture and package
    /// version. `None` when no package is registered.
    #[serde(default)]
    pub external_location_valid: Option<bool>,
    /// Why the registered top-level menu is unusable ("registered but
    /// broken"), when [`Self::external_location_valid`] is `Some(false)`.
    #[serde(default)]
    pub external_location_detail: Option<String>,
}

impl Default for MenuStatus {
    fn default() -> Self {
        Self {
            installed: false,
            top_level: false,
            top_level_probe: PackageProbeState::Absent,
            top_level_probe_error: None,
            fallback: false,
            fallback_broken: None,
            fallback_background: false,
            fallback_background_broken: None,
            cache_present: false,
            gui_path: None,
            package_name: PACKAGE_NAME.to_string(),
            version: None,
            external_location: None,
            external_location_valid: None,
            external_location_detail: None,
        }
    }
}

/// Report menu installation status for the discovered config home. Never
/// fails: every source degrades to absent (safe on non-Windows and on
/// machines without PowerShell).
#[must_use]
pub fn status() -> MenuStatus {
    status::collect()
}

/// Report menu installation status for explicit paths. Never fails; the
/// cache probe uses `paths` while package/registry/GUI readings are global.
#[must_use]
pub fn status_for(paths: &AppPaths) -> MenuStatus {
    status::collect_for(paths)
}

/// Install the shell-menu integration (discovered config home).
///
/// See [`install_with_config`]; `config_file` is `None`.
pub fn install(
    dev: bool,
    external_dir: Option<&Path>,
    manifest_path: Option<&Path>,
    top_level: bool,
) -> Result<MenuStatus> {
    install_with_config(dev, external_dir, manifest_path, top_level, None)
}

/// Install the shell-menu integration.
///
/// `external_dir` defaults to the directory holding the running CLI (dev:
/// `target\release`; installed: the per-user program dir). `manifest_path`
/// defaults to `AppxManifest.xml` next to the external dir, then to
/// `packaging/windows/msix/AppxManifest.xml` above the CLI. With `top_level`
/// (default) the sparse package is registered too: `dev` selects the loose
/// `-Register` dev path (Developer Mode required), while the signed release
/// path is not available in this build. Registry-only mode (`top_level ==
/// false`) needs only the GUI and the CLI — no menu DLL.
///
/// `config_file` (`--config`) redirects the config home used for the
/// cache/title refresh: an explicit file makes refresh failures errors,
/// discovery makes them best-effort.
///
/// The external dir must hold `WhatIsThis.exe` and `what-is-this.exe`, plus
/// `WhatIsThis.Menu.dll` when `top_level`; a stale `WhatIsThis.Menu.dll` is
/// refreshed from `wit_menu.dll` whenever the source differs. When the
/// windowed `wit-menu-open.exe` launcher is present (the shipped layout),
/// the fallback verb targets it instead of the console CLI; without it the
/// verb keeps the legacy `what-is-this.exe open --provider wit-menu` target
/// so an incremental upgrade never leaves a dead menu entry.
///
/// # Errors
///
/// [`WitError::Config`] (exit 3) for missing files, a missing Developer Mode
/// or the unavailable signed path; [`WitError::Provider`] (exit 4) when a
/// registry or package command fails.
pub fn install_with_config(
    dev: bool,
    external_dir: Option<&Path>,
    manifest_path: Option<&Path>,
    top_level: bool,
    config_file: Option<&Path>,
) -> Result<MenuStatus> {
    #[cfg(not(windows))]
    {
        let _ = (dev, external_dir, manifest_path, top_level, config_file);
        return Err(WitError::Config(
            "shell menu install is only supported on Windows".to_string(),
        ));
    }
    #[cfg(windows)]
    install_windows(dev, external_dir, manifest_path, top_level, config_file)
}

#[cfg(windows)]
#[allow(clippy::too_many_arguments)]
fn install_windows(
    dev: bool,
    external_dir: Option<&Path>,
    manifest_path: Option<&Path>,
    top_level: bool,
    config_file: Option<&Path>,
) -> Result<MenuStatus> {
    // Resolve everything first; no side effects below this line may precede
    // a validation failure.
    let paths = resolve_paths(config_file)?;
    // PowerShell (`Add-AppxPackage`) and the registry verbs need absolute
    // paths; the CLI accepts relative ones for ergonomics.
    let dir = absolutize(&resolve_external_dir(external_dir)?)?;
    check_external_files(&dir, top_level)?;
    let manifest = if top_level {
        if !dev {
            return Err(WitError::Config(
                "signed top-level install is not available in this build; \
                 use `what-is-this menu install --dev` (Developer Mode) \
                 or `--no-top-level` for the registry fallback only"
                    .to_string(),
            ));
        }
        msix::require_dev_mode()?;
        Some(absolutize(&resolve_manifest(manifest_path, &dir)?)?)
    } else {
        None
    };
    // All validations passed: content sync, cache, registry, package.
    sync_menu_dll(&dir, top_level)?;
    if config_file.is_some() {
        refresh_menu_cache(&paths)?;
    } else {
        let _ = refresh_menu_cache(&paths);
    }
    registry::write_fallback(&dir, &registry::fallback_title_for(&paths)).map_err(command_error)?;
    registry::write_app_paths(&dir).map_err(command_error)?;
    if let Some(manifest) = manifest {
        msix::register_dev(&manifest, &dir)?;
    }
    Ok(status_for(&paths))
}

/// Make a path absolute against the working directory, resolving `.`/`..`
/// lexically so no `\\?\` verbatim prefix ever leaks into registry values
/// or PowerShell commands.
#[cfg(any(windows, test))]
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

/// Remove the shell-menu integration (discovered config home).
///
/// See [`uninstall_with_config`]; `config_file` is `None`.
pub fn uninstall() -> Result<MenuStatus> {
    uninstall_with_config(None)
}

/// Remove the shell-menu integration: package, then registry verbs and app
/// values, then the menu cache. Steps that find nothing are no-ops; the
/// returned status is the verified after-state.
///
/// # Errors
///
/// [`WitError::Provider`] (exit 4) when the package or verbs survive removal
/// or a package/registry command fails; [`WitError::Config`] (exit 3) off
/// Windows.
pub fn uninstall_with_config(config_file: Option<&Path>) -> Result<MenuStatus> {
    #[cfg(not(windows))]
    {
        let _ = config_file;
        return Err(WitError::Config(
            "shell menu uninstall is only supported on Windows".to_string(),
        ));
    }
    #[cfg(windows)]
    uninstall_windows(config_file)
}

#[cfg(windows)]
fn uninstall_windows(config_file: Option<&Path>) -> Result<MenuStatus> {
    let paths = resolve_paths(config_file)?;
    msix::remove_package(PACKAGE_NAME)?;
    registry::remove_fallback().map_err(command_error)?;
    registry::remove_app_values().map_err(command_error)?;
    remove_menu_cache(&paths);
    let after = status_for(&paths);
    verify_uninstalled(&after)?;
    Ok(after)
}

/// Fail when the after-state still shows package or fallback wiring.
#[cfg(any(windows, test))]
fn verify_uninstalled(after: &MenuStatus) -> Result<()> {
    if after.top_level {
        return Err(WitError::Provider(format!(
            "package {} is still registered after uninstall; remove it manually with \
             `Get-AppxPackage -Name {} | Remove-AppxPackage`",
            after.package_name, after.package_name
        )));
    }
    if after.fallback
        || after.fallback_background
        || after.fallback_broken.is_some()
        || after.fallback_background_broken.is_some()
    {
        return Err(WitError::Provider(
            "registry fallback is still present after uninstall; remove \
             HKCU\\Software\\Classes\\*\\shell\\LV24WhatIsThis, \
             HKCU\\Software\\Classes\\Directory\\shell\\LV24WhatIsThis and \
             HKCU\\Software\\Classes\\Directory\\Background\\shell\\LV24WhatIsThis manually"
                .to_string(),
        ));
    }
    Ok(())
}

/// Refresh `menu-cache.json` from the user config at `paths`.
///
/// A missing config file means defaults (fresh machine: locale resolves from
/// the OS, zero providers → setup tree). Returns whether the cache was
/// written; a malformed config or an unwritable cache is an error.
///
/// Prefer [`refresh_fallback_title`] after a locale change: it refreshes
/// best-effort and always re-writes `MUIVerb`.
pub fn refresh_menu_cache(paths: &AppPaths) -> Result<bool> {
    refresh_menu_cache_inner(paths, keyring_disabled())
}

/// [`refresh_menu_cache`] with an explicit keyring seam (the flag cannot come
/// from the process environment in unit tests: `unsafe` is forbidden here).
fn refresh_menu_cache_inner(paths: &AppPaths, keyring_disabled: bool) -> Result<bool> {
    let cwd = std::env::current_dir().unwrap_or_else(|_| paths.config_dir.clone());
    let loaded = wit_core::Config::load(paths, &cwd).map_err(|err| {
        WitError::Config(format!(
            "cannot load {}: {err}",
            paths.config_file().display()
        ))
    })?;
    loaded.config.validate().map_err(|err| {
        WitError::Config(format!(
            "invalid config {}: {err}",
            paths.config_file().display()
        ))
    })?;
    let presence = wit_core::menu::key_presence(&loaded.config, keyring_disabled);
    wit_core::menu::write_menu_cache(paths, &loaded.config, &presence).map_err(|err| {
        WitError::Config(format!(
            "cannot write {}: {err}",
            paths.menu_cache_file().display()
        ))
    })?;
    Ok(true)
}

/// Refresh the menu cache best-effort, then re-write the fallback `MUIVerb`
/// from the (possibly stale) cache. Returns the installed title.
///
/// The desktop calls this after changing `ui.locale` or the provider set so
/// the verb label follows without a reinstall. Errors when the fallback was
/// never installed (run `menu install` first).
///
/// Off Windows: [`WitError::Config`].
pub fn refresh_fallback_title(paths: &AppPaths) -> Result<String> {
    #[cfg(not(windows))]
    {
        let _ = paths;
        return Err(WitError::Config(
            "shell menu refresh is only supported on Windows".to_string(),
        ));
    }
    #[cfg(windows)]
    {
        let _ = refresh_menu_cache(paths);
        let title = registry::fallback_title_for(paths);
        if registry::retitle_fallback(&title).map_err(command_error)? {
            Ok(title)
        } else {
            Err(WitError::Config(
                "registry fallback is not installed; run `what-is-this menu install` first"
                    .to_string(),
            ))
        }
    }
}

/// True when the `WIT_KEYRING_DISABLED` test/CI seam is active.
fn keyring_disabled() -> bool {
    std::env::var(KEYRING_DISABLED_ENV)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Resolve the config home: the explicit `--config` file wins, otherwise
/// platform discovery.
#[cfg(windows)]
fn resolve_paths(config_file: Option<&Path>) -> Result<AppPaths> {
    match config_file {
        Some(path) => Ok(AppPaths::from_config_file(path)),
        None => AppPaths::discover(),
    }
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

/// DLL presence at the external location: usable as-is, refreshable from the
/// raw build output, or absent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(windows, test))]
enum DllState {
    /// `WhatIsThis.Menu.dll` is present.
    Present,
    /// Only `wit_menu.dll` is present; it will be copied over.
    FromLegacy,
    /// Neither file is present.
    Missing,
}

/// Validate external files without writing anything.
///
/// The GUI and CLI are always required (fallback command and icon). The menu
/// DLL is required only for the top-level package; registry-only mode skips
/// it entirely.
#[cfg(any(windows, test))]
fn check_external_files(dir: &Path, top_level: bool) -> Result<DllState> {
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
    let dll_state = if dll.is_file() {
        DllState::Present
    } else if dir.join(LEGACY_DLL_FILE).is_file() {
        DllState::FromLegacy
    } else {
        DllState::Missing
    };
    if top_level && dll_state == DllState::Missing {
        missing.push(format!(
            "{} (run `cargo build -p wit-menu --release`)",
            registry::MENU_DLL_FILE
        ));
    }
    if missing.is_empty() {
        Ok(dll_state)
    } else {
        Err(WitError::Config(format!(
            "external dir {} is missing {}; see packaging/windows/msix/README.md",
            dir.display(),
            missing.join(", ")
        )))
    }
}

/// Whether the installed DLL must be (re)copied from the build output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg(any(windows, test))]
enum DllSync {
    /// Copy `wit_menu.dll` over `WhatIsThis.Menu.dll`.
    Copy,
    /// Contents are identical; nothing to do.
    UpToDate,
    /// No build output to copy from.
    NoSource,
}

/// Compare the build output against the installed DLL by content: missing
/// target or differing bytes mean copy; identical bytes mean keep (a merely
/// newer mtime with identical content needs no rewrite).
#[cfg(any(windows, test))]
fn dll_sync_action(legacy: &Path, dll: &Path) -> DllSync {
    let Some(legacy_bytes) = std::fs::read(legacy).ok() else {
        return DllSync::NoSource;
    };
    match std::fs::read(dll).ok() {
        None => DllSync::Copy,
        Some(current) if current != legacy_bytes => DllSync::Copy,
        Some(_) => DllSync::UpToDate,
    }
}

/// Copy `wit_menu.dll` over `WhatIsThis.Menu.dll` when the source is
/// newer/different; a no-op for registry-only mode and for identical DLLs.
#[cfg(windows)]
fn sync_menu_dll(dir: &Path, top_level: bool) -> Result<()> {
    if !top_level {
        return Ok(());
    }
    let legacy = dir.join(LEGACY_DLL_FILE);
    let (_, _, dll) = registry::external_files(dir);
    match dll_sync_action(&legacy, &dll) {
        DllSync::UpToDate | DllSync::NoSource => Ok(()),
        DllSync::Copy => std::fs::copy(&legacy, &dll).map(|_| ()).map_err(|err| {
            WitError::Provider(format!(
                "cannot copy {} to {}: {err}",
                legacy.display(),
                dll.display()
            ))
        }),
    }
}

/// Resolve the manifest: explicit, then next to the external dir, then its
/// `msix\` subdirectory (the NSIS bundle layout), then the repo
/// `packaging/windows/msix/AppxManifest.xml` above the CLI.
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
    let msix_subdir = external_dir.join(r"msix\AppxManifest.xml");
    if msix_subdir.is_file() {
        return Ok(msix_subdir);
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
fn remove_menu_cache(paths: &AppPaths) {
    let cache = paths.menu_cache_file();
    if cache.is_file() {
        let _ = std::fs::remove_file(cache);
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

    fn seed_external_dir(dir: &Path, with_legacy_dll: bool) {
        std::fs::write(dir.join(registry::GUI_FILE), b"gui").expect("seed gui");
        std::fs::write(dir.join(registry::CLI_FILE), b"cli").expect("seed cli");
        if with_legacy_dll {
            std::fs::write(dir.join(LEGACY_DLL_FILE), b"dll").expect("seed legacy dll");
        }
    }

    #[test]
    fn default_status_is_not_installed() {
        let status = MenuStatus::default();
        assert!(!status.installed);
        assert!(!status.top_level);
        assert_eq!(status.top_level_probe, PackageProbeState::Absent);
        assert_eq!(status.top_level_probe_error, None);
        assert!(!status.fallback);
        assert_eq!(status.fallback_broken, None);
        assert!(!status.fallback_background);
        assert_eq!(status.fallback_background_broken, None);
        assert!(!status.cache_present);
        assert_eq!(status.gui_path, None);
        assert_eq!(status.package_name, PACKAGE_NAME);
        assert_eq!(status.version, None);
        assert_eq!(status.external_location, None);
        assert_eq!(status.external_location_valid, None);
        assert_eq!(status.external_location_detail, None);
    }

    /// The MSIX manifest `Identity/@Version` must match
    /// [`PACKAGE_VERSION`]; this is the single-version-source guard.
    #[test]
    fn package_version_matches_the_msix_manifest() {
        let manifest_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../packaging/windows/msix/AppxManifest.xml");
        let manifest = std::fs::read_to_string(&manifest_path)
            .unwrap_or_else(|err| panic!("cannot read {}: {err}", manifest_path.display()));
        let identity = manifest
            .split("<Identity")
            .nth(1)
            .expect("an Identity element is present");
        let version = identity
            .split("Version=\"")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .expect("Identity/@Version is present");
        assert_eq!(
            version, PACKAGE_VERSION,
            "AppxManifest.xml Identity/@Version and wit_shell::PACKAGE_VERSION drifted"
        );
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
            let err = install_with_config(true, Some(missing), Some(missing), top_level, None)
                .expect_err("missing paths must fail");
            assert!(
                matches!(err, WitError::Config(_)),
                "missing paths are exit 3, got: {err}"
            );
        }
    }

    #[test]
    fn registry_only_mode_needs_no_menu_dll() {
        let dir = tempfile::tempdir().expect("temp external dir");
        // GUI + CLI present, no DLL at all: registry-only passes validation.
        std::fs::write(dir.path().join(registry::GUI_FILE), b"gui").expect("seed gui");
        std::fs::write(dir.path().join(registry::CLI_FILE), b"cli").expect("seed cli");
        assert_eq!(
            check_external_files(dir.path(), false).expect("registry-only needs no DLL"),
            DllState::Missing
        );
        // The same dir fails for the top-level package, naming the DLL.
        let err = check_external_files(dir.path(), true).expect_err("top-level needs the DLL");
        assert!(err.to_string().contains(registry::MENU_DLL_FILE), "{err}");
    }

    #[test]
    fn missing_gui_and_cli_are_reported() {
        let dir = tempfile::tempdir().expect("temp external dir");
        let err = check_external_files(dir.path(), false).expect_err("empty dir must fail");
        let message = err.to_string();
        assert!(message.contains(registry::GUI_FILE), "{message}");
        assert!(message.contains(registry::CLI_FILE), "{message}");
    }

    #[test]
    fn legacy_dll_satisfies_top_level_validation() {
        let dir = tempfile::tempdir().expect("temp external dir");
        seed_external_dir(dir.path(), true);
        assert_eq!(
            check_external_files(dir.path(), true).expect("legacy dll is enough"),
            DllState::FromLegacy
        );
    }

    /// The NSIS bundle keeps the manifest in an `msix\` subdirectory of the
    /// install dir; a later `menu install --dev` from there must find it.
    #[cfg(windows)]
    #[test]
    fn manifest_resolution_finds_the_msix_subdir_of_the_install_dir() {
        let dir = tempfile::tempdir().expect("temp external dir");
        let manifest = dir.path().join("msix").join("AppxManifest.xml");
        std::fs::create_dir_all(manifest.parent().expect("parent")).expect("create msix dir");
        std::fs::write(&manifest, b"<manifest/>").expect("seed manifest");
        assert_eq!(
            resolve_manifest(None, dir.path()).expect("msix subdir is discovered"),
            manifest
        );
    }

    #[test]
    fn dll_sync_copies_on_difference_only() {
        let dir = tempfile::tempdir().expect("temp external dir");
        let legacy = dir.path().join(LEGACY_DLL_FILE);
        let (_, _, dll) = registry::external_files(dir.path());
        // No source at all: nothing to do.
        assert_eq!(dll_sync_action(&legacy, &dll), DllSync::NoSource);
        // Missing target: copy.
        std::fs::write(&legacy, b"v2").expect("seed legacy");
        assert_eq!(dll_sync_action(&legacy, &dll), DllSync::Copy);
        // Identical contents: keep, even if the source was touched after.
        std::fs::write(&dll, b"v2").expect("seed dll");
        assert_eq!(dll_sync_action(&legacy, &dll), DllSync::UpToDate);
        // Rebuilt source: copy again.
        std::fs::write(&legacy, b"v3").expect("rebuild legacy");
        assert_eq!(dll_sync_action(&legacy, &dll), DllSync::Copy);
    }

    #[test]
    fn uninstall_verification_rejects_leftovers() {
        let clean = MenuStatus::default();
        assert!(verify_uninstalled(&clean).is_ok());
        let lingering_package = MenuStatus {
            top_level: true,
            installed: true,
            ..MenuStatus::default()
        };
        let err = verify_uninstalled(&lingering_package).expect_err("package leftover must fail");
        assert!(
            matches!(err, WitError::Provider(_)),
            "leftovers are exit 4, got: {err}"
        );
        assert!(err.to_string().contains("still registered"), "{err}");
        let lingering_fallback = MenuStatus {
            fallback: true,
            installed: true,
            ..MenuStatus::default()
        };
        let err = verify_uninstalled(&lingering_fallback).expect_err("fallback leftover must fail");
        assert!(matches!(err, WitError::Provider(_)), "{err}");
        assert!(err.to_string().contains("still present"), "{err}");
        let lingering_background = MenuStatus {
            fallback_background: true,
            installed: true,
            ..MenuStatus::default()
        };
        let err =
            verify_uninstalled(&lingering_background).expect_err("background leftover must fail");
        assert!(err.to_string().contains("Background"), "{err}");
    }

    #[test]
    fn cache_refresh_writes_a_secret_free_cache() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = AppPaths::with_roots(home.path().to_path_buf(), home.path().to_path_buf());
        std::fs::write(
            paths.config_file(),
            "default_provider = \"local\"\n\
             \n\
             [providers.local]\n\
             kind = \"openai_compat\"\n\
             label = \"Local\"\n\
             base_url = \"http://127.0.0.1:11434/v1\"\n\
             model = \"local-model\"\n\
             api_key = \"none\"\n",
        )
        .expect("seed config");
        assert!(
            refresh_menu_cache_inner(&paths, true).expect("refresh writes the cache"),
            "missing cache counts as written"
        );
        let raw = std::fs::read(paths.menu_cache_file()).expect("cache exists");
        let cache: wit_core::menu::MenuCache = serde_json::from_slice(&raw).expect("cache parses");
        assert!(!cache.locale.is_empty(), "locale is concrete");
        assert_eq!(cache.providers.len(), 1);
        assert!(
            cache.providers[0].has_key,
            "local keyless provider is usable"
        );
        let text = String::from_utf8(raw).expect("cache is UTF-8");
        assert!(!text.contains("127.0.0.1"), "no base URLs in the cache");
        assert!(!text.contains("api_key"), "no key sources in the cache");
    }

    #[test]
    fn cache_refresh_rejects_a_malformed_config() {
        let home = tempfile::tempdir().expect("temp home");
        let paths = AppPaths::with_roots(home.path().to_path_buf(), home.path().to_path_buf());
        std::fs::write(paths.config_file(), "providers = [unclosed").expect("seed config");
        let err = refresh_menu_cache_inner(&paths, true).expect_err("malformed config fails");
        assert!(matches!(err, WitError::Config(_)), "{err}");
    }

    /// Read the fallback verbs (label + command) for before/after comparison.
    #[cfg(windows)]
    fn snapshot_verbs() -> Vec<(String, Option<String>)> {
        let root = winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER);
        let mut out = Vec::new();
        for scope in ["*", "Directory"] {
            let base = format!(r"Software\Classes\{scope}\shell\LV24WhatIsThis");
            for (key_path, value) in [
                (base.clone(), "MUIVerb".to_string()),
                (format!(r"{base}\command"), String::new()),
            ] {
                let got = root
                    .open_subkey(&key_path)
                    .ok()
                    .and_then(|key| key.get_value::<String, _>(&value).ok());
                out.push((format!("{key_path}!{value}"), got));
            }
        }
        out
    }

    /// A failed install must not touch the registry: temp external dir with
    /// dummy GUI/CLI/legacy files passes file validation, the isolated temp
    /// config home keeps the cache refresh off the real home, and the missing
    /// `--dev` support check fails before any write. The installed dev menu
    /// (if any) is only read, never written.
    #[cfg(windows)]
    #[test]
    fn failed_install_leaves_the_registry_untouched() {
        let ext = tempfile::tempdir().expect("temp external dir");
        seed_external_dir(ext.path(), true);
        let home = tempfile::tempdir().expect("temp config home");
        let config = home.path().join("config.toml"); // missing file → defaults
        let real_cache: Option<Vec<u8>> = AppPaths::discover()
            .ok()
            .and_then(|paths| std::fs::read(paths.menu_cache_file()).ok());
        let before = snapshot_verbs();
        let err = install_with_config(false, Some(ext.path()), None, true, Some(&config))
            .expect_err("signed top-level is unavailable in this build");
        assert!(err.to_string().contains("signed"), "{err}");
        assert_eq!(
            snapshot_verbs(),
            before,
            "failed install must not touch the fallback verbs"
        );
        // The cache refresh runs only after all validations pass, so the
        // isolated temp home must be untouched too — no write of any kind
        // precedes the failure.
        assert!(
            !home.path().join("cache").join("menu-cache.json").is_file(),
            "no cache write precedes validation"
        );
        let real_after: Option<Vec<u8>> = AppPaths::discover()
            .ok()
            .and_then(|paths| std::fs::read(paths.menu_cache_file()).ok());
        assert_eq!(real_after, real_cache, "real cache untouched");
    }
}
