#![forbid(unsafe_code)]

//! Read-only status assembly: package registration, registry fallback,
//! menu cache and GUI path.
//!
//! A registered package is not automatically a working top-level menu: the
//! payload behind it can be missing, stale or built for another
//! architecture. [`collect_for`] validates the effective external location
//! (`InstallLocation` and the registered `MenuDllPath`) so `menu status` and
//! `doctor` can say "registered but broken" instead of `yes`.
//!
//! The package probe is tri-state (`present` / `absent` / `unknown`): a
//! timed-out or failed PowerShell must never be reported as "not
//! installed". The fallback verbs are health-checked too: keys whose quoted
//! command target no longer exists are reported as dead.

use std::path::PathBuf;

use wit_core::AppPaths;

use crate::registry::FallbackState;
use crate::{MenuStatus, PACKAGE_NAME, PACKAGE_VERSION, PackageProbeState, msix, registry};

/// Explicit inputs for [`assemble`], so tests can inject a package/registry
/// fixture without touching a real registration.
#[derive(Debug, Clone)]
pub struct StatusInputs {
    /// Tri-state package probe result.
    pub package: msix::PackageProbe,
    /// Health of the core (`*`, `Directory`) fallback verbs.
    pub fallback: FallbackState,
    /// Health of the additive `Directory\Background` verb.
    pub fallback_background: FallbackState,
    /// Resolved GUI executable, when known.
    pub gui_path: Option<PathBuf>,
    /// Registry-recorded menu DLL (`MenuDllPath`), when set.
    pub registered_dll: Option<PathBuf>,
}

/// Package-derived status fields: registration, probe state/error, version,
/// external location and payload health.
#[derive(Debug, Default)]
struct PackageFields {
    top_level: bool,
    probe: PackageProbeState,
    probe_error: Option<String>,
    version: Option<String>,
    location: Option<PathBuf>,
    valid: Option<bool>,
    detail: Option<String>,
}

/// Translate a probe into status fields.
fn package_fields(
    package: msix::PackageProbe,
    registered_dll: Option<&std::path::Path>,
) -> PackageFields {
    match package {
        msix::PackageProbe::Present(info) => {
            let check = msix::check_external_location(&info, registered_dll, PACKAGE_VERSION);
            PackageFields {
                top_level: true,
                probe: PackageProbeState::Present,
                version: info.version,
                location: info
                    .install_location
                    .as_deref()
                    .map(str::trim)
                    .filter(|raw| !raw.is_empty())
                    .map(PathBuf::from),
                valid: Some(check.valid),
                detail: check.detail,
                ..PackageFields::default()
            }
        }
        msix::PackageProbe::Absent => PackageFields::default(),
        msix::PackageProbe::Unknown(error) => PackageFields {
            probe: PackageProbeState::Unknown,
            probe_error: Some(error),
            ..PackageFields::default()
        },
    }
}

/// Fallback health: `(usable, broken detail)`.
fn fallback_fields(state: FallbackState) -> (bool, Option<String>) {
    match state {
        FallbackState::Installed => (true, None),
        FallbackState::Missing => (false, None),
        FallbackState::DeadCommand(detail) => (false, Some(detail)),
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

/// Resolve the GUI executable: the registry value wins when it points at a
/// file, otherwise the sibling executable, otherwise [`None`].
#[must_use]
pub fn resolve_gui_path() -> Option<PathBuf> {
    match registry::read_gui_path() {
        Some(path) if path.is_file() => Some(path),
        _ => sibling_gui_path().filter(|path| path.is_file()),
    }
}

/// Assemble [`MenuStatus`] from explicit inputs.
///
/// Pure apart from filesystem probes, so tests can inject a package/registry
/// fixture and a temp payload instead of touching a real registration.
#[must_use]
pub fn assemble(paths: &AppPaths, inputs: StatusInputs) -> MenuStatus {
    let package = package_fields(inputs.package, inputs.registered_dll.as_deref());
    let (fallback, fallback_broken) = fallback_fields(inputs.fallback);
    let (fallback_background, fallback_background_broken) =
        fallback_fields(inputs.fallback_background);
    MenuStatus {
        installed: package.top_level || fallback || fallback_background,
        top_level: package.top_level,
        top_level_probe: package.probe,
        top_level_probe_error: package.probe_error,
        fallback,
        fallback_broken,
        fallback_background,
        fallback_background_broken,
        cache_present: paths.menu_cache_file().is_file(),
        gui_path: inputs.gui_path,
        package_name: PACKAGE_NAME.to_string(),
        version: package.version,
        external_location: package.location,
        external_location_valid: package.valid,
        external_location_detail: package.detail,
    }
}

/// Assemble [`MenuStatus`] for explicit paths. Never fails: a probe failure
/// is surfaced as [`PackageProbeState::Unknown`], not as absence.
#[must_use]
pub fn collect_for(paths: &AppPaths) -> MenuStatus {
    assemble(
        paths,
        StatusInputs {
            package: msix::probe_package(PACKAGE_NAME),
            fallback: registry::fallback_state(),
            fallback_background: registry::fallback_background_state(),
            gui_path: resolve_gui_path(),
            registered_dll: registry::read_menu_dll_path(),
        },
    )
}

/// Assemble [`MenuStatus`] for the discovered config home.
///
/// Falls back to a degraded status (cache unknown) when discovery itself
/// fails, so `status()` never fails.
#[must_use]
pub fn collect() -> MenuStatus {
    let package = msix::probe_package(PACKAGE_NAME);
    let fallback = registry::fallback_state();
    let fallback_background = registry::fallback_background_state();
    let gui_path = resolve_gui_path();
    let registered_dll = registry::read_menu_dll_path();
    match AppPaths::discover() {
        Ok(paths) => assemble(
            &paths,
            StatusInputs {
                package,
                fallback,
                fallback_background,
                gui_path,
                registered_dll,
            },
        ),
        Err(_) => {
            let package = package_fields(package, registered_dll.as_deref());
            let (fallback, fallback_broken) = fallback_fields(fallback);
            let (fallback_background, fallback_background_broken) =
                fallback_fields(fallback_background);
            MenuStatus {
                installed: package.top_level || fallback || fallback_background,
                top_level: package.top_level,
                top_level_probe: package.probe,
                top_level_probe_error: package.probe_error,
                fallback,
                fallback_broken,
                fallback_background,
                fallback_background_broken,
                cache_present: false,
                gui_path,
                package_name: PACKAGE_NAME.to_string(),
                version: package.version,
                external_location: package.location,
                external_location_valid: package.valid,
                external_location_detail: package.detail,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::msix::{PackageInfo, expected_pe_machine};

    fn fake_pe(machine: u16) -> Vec<u8> {
        let mut bytes = vec![0u8; 0x80];
        bytes[0..2].copy_from_slice(b"MZ");
        bytes[0x3C..0x40].copy_from_slice(&0x40u32.to_le_bytes());
        bytes[0x40..0x44].copy_from_slice(b"PE\0\0");
        bytes[0x44..0x46].copy_from_slice(&machine.to_le_bytes());
        bytes
    }

    fn package(install_location: &std::path::Path) -> PackageInfo {
        PackageInfo {
            name: PACKAGE_NAME.to_string(),
            version: Some(PACKAGE_VERSION.to_string()),
            install_location: Some(install_location.to_string_lossy().into_owned()),
            development_mode: true,
        }
    }

    fn home() -> (tempfile::TempDir, AppPaths) {
        let dir = tempfile::tempdir().expect("temp home");
        let paths = AppPaths::with_roots(dir.path().to_path_buf(), dir.path().to_path_buf());
        (dir, paths)
    }

    fn inputs(package: msix::PackageProbe) -> StatusInputs {
        StatusInputs {
            package,
            fallback: FallbackState::Missing,
            fallback_background: FallbackState::Missing,
            gui_path: None,
            registered_dll: None,
        }
    }

    #[test]
    fn assemble_reports_a_registered_but_broken_package() {
        let (dir, paths) = home();
        let status = assemble(
            &paths,
            inputs(msix::PackageProbe::Present(package(dir.path()))),
        );
        assert!(status.top_level, "registration is still reported");
        assert!(status.installed);
        assert_eq!(status.top_level_probe, PackageProbeState::Present);
        assert_eq!(status.external_location_valid, Some(false));
        assert!(
            status
                .external_location_detail
                .as_deref()
                .is_some_and(|detail| detail.contains("WhatIsThis.Menu.dll")),
            "{:?}",
            status.external_location_detail
        );
    }

    #[test]
    fn assemble_reports_a_healthy_package_with_its_payload() {
        let (dir, paths) = home();
        std::fs::write(
            dir.path().join(crate::registry::MENU_DLL_FILE),
            fake_pe(expected_pe_machine()),
        )
        .expect("seed dll");
        let status = assemble(
            &paths,
            inputs(msix::PackageProbe::Present(package(dir.path()))),
        );
        assert_eq!(status.external_location_valid, Some(true));
        assert_eq!(status.external_location_detail, None);
        assert_eq!(status.version.as_deref(), Some(PACKAGE_VERSION));
    }

    #[test]
    fn assemble_keeps_a_probe_failure_unknown_not_absent() {
        let (_dir, paths) = home();
        let status = assemble(
            &paths,
            inputs(msix::PackageProbe::Unknown(
                "package command timed out after 5s".to_string(),
            )),
        );
        assert!(!status.top_level);
        assert_eq!(status.top_level_probe, PackageProbeState::Unknown);
        assert!(
            status
                .top_level_probe_error
                .as_deref()
                .is_some_and(|error| error.contains("timed out")),
            "{:?}",
            status.top_level_probe_error
        );
        assert_eq!(status.external_location_valid, None);
        assert!(!status.installed);
    }

    #[test]
    fn assemble_marks_a_dead_fallback_as_broken() {
        let (_dir, paths) = home();
        let status = assemble(
            &paths,
            StatusInputs {
                package: msix::PackageProbe::Absent,
                fallback: FallbackState::DeadCommand(
                    "Directory: command target C:\\gone\\wit-menu-open.exe does not exist"
                        .to_string(),
                ),
                fallback_background: FallbackState::DeadCommand(
                    "Directory: command has no quoted executable target".to_string(),
                ),
                gui_path: None,
                registered_dll: None,
            },
        );
        assert!(!status.fallback);
        assert!(
            status
                .fallback_broken
                .as_deref()
                .is_some_and(|detail| detail.contains("does not exist"))
        );
        assert!(!status.fallback_background);
        assert!(status.fallback_background_broken.is_some());
        assert!(!status.installed);
    }

    #[test]
    fn assemble_marks_the_cache_and_fallback_independently() {
        let (_dir, paths) = home();
        std::fs::create_dir_all(paths.menu_cache_file().parent().expect("cache parent"))
            .expect("create cache dir");
        std::fs::write(paths.menu_cache_file(), b"{}").expect("seed cache");
        let status = assemble(
            &paths,
            StatusInputs {
                package: msix::PackageProbe::Absent,
                fallback: FallbackState::Installed,
                fallback_background: FallbackState::Installed,
                gui_path: None,
                registered_dll: None,
            },
        );
        assert!(status.fallback && status.installed && status.cache_present);
        assert!(status.fallback_background);
        assert_eq!(
            status.external_location_valid, None,
            "no package registered"
        );
    }
}
