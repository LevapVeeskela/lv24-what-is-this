//! Shell-menu install/status/uninstall shared by the CLI `menu` command and
//! the desktop app.
//!
//! Task 3 delivers the `MenuStatus` shape and a not-installed `status()`
//! stub; Task 7 fills in the registry fallback, sparse-MSIX registration
//! and cache inspection.

#![forbid(unsafe_code)]

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use wit_core::{Result, WitError};

/// Name of the sparse-MSIX package (Task 7 reads it via `Get-AppxPackage`).
pub const PACKAGE_NAME: &str = "LV24.WhatIsThis";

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

/// Report menu installation status.
///
/// Task 3 stub: always returns the not-installed default. Task 7 inspects
/// the package registration, registry keys, menu cache and GUI path.
#[must_use]
pub fn status() -> MenuStatus {
    MenuStatus::default()
}

/// Install the shell-menu integration (Task 7; stubbed for now).
///
/// # Errors
///
/// Always fails until Task 7 implements registration.
pub fn install(_dev: bool) -> Result<MenuStatus> {
    Err(WitError::Config(
        "menu install is not implemented yet".to_string(),
    ))
}

/// Remove the shell-menu integration (Task 7; stubbed for now).
///
/// # Errors
///
/// Always fails until Task 7 implements removal.
pub fn uninstall() -> Result<MenuStatus> {
    Err(WitError::Config(
        "menu uninstall is not implemented yet".to_string(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_status_is_not_installed() {
        let status = status();
        assert!(!status.installed);
        assert!(!status.top_level);
        assert!(!status.fallback);
        assert!(!status.cache_present);
        assert_eq!(status.gui_path, None);
        assert_eq!(status.package_name, PACKAGE_NAME);
        assert_eq!(status.version, None);
    }

    #[test]
    fn stubs_report_unimplemented() {
        assert!(install(false).is_err());
        assert!(install(true).is_err());
        assert!(uninstall().is_err());
    }
}
