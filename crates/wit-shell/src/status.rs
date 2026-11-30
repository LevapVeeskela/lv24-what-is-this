#![forbid(unsafe_code)]

//! Read-only status assembly: package registration, registry fallback,
//! menu cache and GUI path.

use std::path::PathBuf;

use wit_core::AppPaths;

use crate::{MenuStatus, PACKAGE_NAME, msix, registry};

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

/// Assemble [`MenuStatus`] for explicit paths. Never fails: every source
/// degrades to absent.
#[must_use]
pub fn collect_for(paths: &AppPaths) -> MenuStatus {
    let package = msix::query_package(PACKAGE_NAME);
    let top_level = package.is_some();
    let fallback = registry::fallback_present();
    let cache_present = paths.menu_cache_file().is_file();
    MenuStatus {
        installed: top_level || fallback,
        top_level,
        fallback,
        cache_present,
        gui_path: resolve_gui_path(),
        package_name: PACKAGE_NAME.to_string(),
        version: package.and_then(|info| info.version),
    }
}

/// Assemble [`MenuStatus`] for the discovered config home.
///
/// Falls back to a degraded status (cache unknown) when discovery itself
/// fails, so `status()` never fails.
#[must_use]
pub fn collect() -> MenuStatus {
    match AppPaths::discover() {
        Ok(paths) => collect_for(&paths),
        Err(_) => {
            let package = msix::query_package(PACKAGE_NAME);
            let top_level = package.is_some();
            let fallback = registry::fallback_present();
            MenuStatus {
                installed: top_level || fallback,
                top_level,
                fallback,
                cache_present: false,
                gui_path: resolve_gui_path(),
                package_name: PACKAGE_NAME.to_string(),
                version: package.and_then(|info| info.version),
            }
        }
    }
}
