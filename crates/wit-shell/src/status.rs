#![forbid(unsafe_code)]

//! Read-only status assembly: package registration, registry fallback,
//! menu cache and GUI path.

use std::path::PathBuf;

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

/// Assemble [`MenuStatus`]. Never fails: every source degrades to absent.
#[must_use]
pub fn collect() -> MenuStatus {
    let package = msix::query_package(PACKAGE_NAME);
    let top_level = package.is_some();
    let fallback = registry::fallback_present();
    let (cache_present, gui_path) = match wit_core::AppPaths::discover() {
        Ok(paths) => (
            paths.menu_cache_file().is_file(),
            // GUI discovery does not depend on the config home.
            resolve_gui_path(),
        ),
        Err(_) => (false, resolve_gui_path()),
    };
    MenuStatus {
        installed: top_level || fallback,
        top_level,
        fallback,
        cache_present,
        gui_path,
        package_name: PACKAGE_NAME.to_string(),
        version: package.and_then(|info| info.version),
    }
}
