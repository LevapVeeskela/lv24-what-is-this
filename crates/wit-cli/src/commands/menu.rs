#![forbid(unsafe_code)]

//! `menu` subcommand: install, inspect and remove the Windows shell-menu
//! integration (registry fallback verb plus the sparse-MSIX top-level menu).
//!
//! All state changes go through [`wit_shell`]; this module only maps results
//! to stdout lines. Failures surface as [`WitError`]: config/Developer Mode
//! problems exit 3, registry and package-command failures exit 4 (see
//! `main.rs`).
//!
//! The global `--config <FILE>` redirects the config home used for the
//! menu-cache/title refresh: `install` refreshes the cache from that home
//! (an explicit file makes refresh failures errors), `status` probes that
//! home for `menu-cache.json`, and `uninstall` removes the cache there.

use std::path::Path;

use wit_core::AppPaths;

use crate::cli::MenuAction;

/// Run `menu`: install, status or uninstall.
///
/// `config` is the global `--config <FILE>` override (`None` = discovery).
/// Install and uninstall forward it to `wit_shell`; status uses it for the
/// cache probe (package/registry/GUI readings are machine-global either
/// way).
pub async fn run(action: &MenuAction, config: Option<&Path>) -> wit_core::Result<()> {
    match action {
        MenuAction::Install {
            dev,
            external_dir,
            manifest,
            no_top_level,
        } => {
            let after = wit_shell::install_with_config(
                *dev,
                external_dir.as_deref(),
                manifest.as_deref(),
                !no_top_level,
                config,
            )?;
            println!("ok: registry fallback installed");
            if !no_top_level {
                println!("ok: top-level menu registered (dev)");
            }
            if let Some(version) = after.version {
                println!("version: {version}");
            }
            Ok(())
        }
        MenuAction::Status => {
            let status = match config {
                Some(file) => wit_shell::status_for(&AppPaths::from_config_file(file)),
                None => AppPaths::discover()
                    .map(|paths| wit_shell::status_for(&paths))
                    .unwrap_or_else(|_| wit_shell::status()),
            };
            println!("installed: {}", installed_label(&status));
            println!("top-level: {}", top_level_label(&status));
            if let Some(location) = &status.external_location {
                println!("install location: {}", location.display());
            }
            if let Some(version) = status.version {
                println!("version: {version}");
            }
            println!(
                "fallback: {}",
                fallback_label(status.fallback, status.fallback_broken.as_deref())
            );
            println!(
                "fallback background: {}",
                fallback_label(
                    status.fallback_background,
                    status.fallback_background_broken.as_deref()
                )
            );
            println!("cache: {}", yes_no(status.cache_present));
            match status.gui_path {
                Some(path) => println!("gui: {}", path.display()),
                None => println!("gui: not found"),
            }
            Ok(())
        }
        MenuAction::Uninstall => {
            let before = wit_shell::status();
            let cache_before = config
                .map(AppPaths::from_config_file)
                .or_else(|| AppPaths::discover().ok())
                .map(|paths| paths.menu_cache_file().is_file())
                .unwrap_or(false);
            let app_before = app_paths_present();
            let after = wit_shell::uninstall_with_config(config)?;
            // `uninstall` already verified the after-state; wording here only
            // distinguishes "removed" from "was not present".
            println!(
                "ok: top-level package {}",
                if before.top_level {
                    "removed"
                } else {
                    "was not registered"
                }
            );
            println!(
                "ok: registry fallback {}",
                if before.fallback {
                    "removed"
                } else {
                    "was not present"
                }
            );
            if before.fallback || app_before || after.gui_path.is_some() {
                println!(
                    "ok: app paths {}",
                    if app_before {
                        "removed"
                    } else {
                        "were not present"
                    }
                );
            }
            println!(
                "ok: menu cache {}",
                if cache_before && !after.cache_present {
                    "removed"
                } else {
                    "was not present"
                }
            );
            Ok(())
        }
    }
}

/// True when the `HKCU\Software\LV24\WhatIsThis` values exist (Windows only;
/// used for uninstall wording, never fails).
fn app_paths_present() -> bool {
    #[cfg(windows)]
    {
        wit_shell::registry::app_values_present()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}

/// Installed line: a failed package probe is `unknown`, never `no`.
fn installed_label(status: &wit_shell::MenuStatus) -> &'static str {
    if status.installed {
        "yes"
    } else if status.top_level_probe == wit_shell::PackageProbeState::Unknown {
        "unknown (package probe failed)"
    } else {
        "no"
    }
}

/// Top-level line: a failed probe is `unknown` (never `no`); a registered
/// package whose payload cannot be resolved is `registered but broken`.
fn top_level_label(status: &wit_shell::MenuStatus) -> String {
    match status.top_level_probe {
        wit_shell::PackageProbeState::Absent => "no".to_string(),
        wit_shell::PackageProbeState::Unknown => format!(
            "unknown (package probe failed: {})",
            status
                .top_level_probe_error
                .as_deref()
                .unwrap_or("no detail")
        ),
        wit_shell::PackageProbeState::Present => match status.external_location_valid {
            Some(true) => "yes".to_string(),
            Some(false) => format!(
                "registered but broken ({})",
                status
                    .external_location_detail
                    .as_deref()
                    .unwrap_or("payload could not be validated")
            ),
            None => "yes (payload not checked)".to_string(),
        },
    }
}

/// `yes` / `no`, or `registered but broken (…)` when the keys exist but the
/// command target is dead.
fn fallback_label(installed: bool, broken: Option<&str>) -> String {
    if installed {
        "yes".to_string()
    } else if let Some(detail) = broken {
        format!("registered but broken ({detail})")
    } else {
        "no".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wit_shell::{MenuStatus, PackageProbeState};

    #[test]
    fn unknown_probe_is_never_rendered_as_no() {
        let status = MenuStatus {
            top_level_probe: PackageProbeState::Unknown,
            top_level_probe_error: Some("package command timed out after 5s".to_string()),
            ..MenuStatus::default()
        };
        let label = top_level_label(&status);
        assert!(label.starts_with("unknown"), "{label}");
        assert!(!label.starts_with("no"), "{label}");
        assert_eq!(installed_label(&status), "unknown (package probe failed)");
        // A definitively absent package still renders `no`.
        let absent = MenuStatus {
            top_level_probe: PackageProbeState::Absent,
            ..MenuStatus::default()
        };
        assert_eq!(top_level_label(&absent), "no");
        assert_eq!(installed_label(&absent), "no");
    }

    #[test]
    fn dead_fallback_is_rendered_as_broken() {
        assert_eq!(
            fallback_label(
                false,
                Some("Directory: target C:\\gone\\launcher.exe does not exist")
            ),
            "registered but broken (Directory: target C:\\gone\\launcher.exe does not exist)"
        );
        assert_eq!(fallback_label(false, None), "no");
        assert_eq!(fallback_label(true, None), "yes");
    }
}
