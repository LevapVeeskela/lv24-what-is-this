//! Registry-fallback multi-select coalescing for `open` (compatibility path).
//!
//! The HKCU fallback verb used to run `"<cli>" open --provider wit-menu "%1"`
//! with `MultiSelectModel=Player`, so Explorer launched **one CLI process per
//! selected file**. That command must keep working for registrations written
//! by older installers, so this module stays as a thin adapter: the
//! coalescing algorithm lives in [`wit_shell::menu_launch`] and is shared
//! with the windowed `wit-menu-open.exe` launcher that new installs use.
//!
//! The sentinel provider id lives in [`wit_shell::registry::MENU_PROVIDER`]:
//! the same constant builds the registry verb command, so the marker cannot
//! drift between installer, CLI and launcher. Any infrastructure failure
//! (unwritable pending dir, lock timeout) degrades to the plain
//! single-request launch, so the menu is never *worse* than without
//! coalescing.

use std::path::PathBuf;

use wit_contract::request::LaunchRequest;

use super::open::write_and_launch;

/// True when this invocation came from the registry fallback verb: the
/// sentinel provider, real paths, no settings navigation.
#[must_use]
pub fn is_menu_invocation(provider: Option<&str>, settings: bool, paths: &[PathBuf]) -> bool {
    wit_shell::menu_launch::is_menu_invocation(provider, settings, paths)
}

/// Coalesced menu-mode entry point: announce, lock, merge, launch once.
pub(super) fn run(request: LaunchRequest) -> wit_core::Result<()> {
    wit_shell::menu_launch::run(&request, write_and_launch)
}
