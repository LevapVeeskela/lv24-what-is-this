#![forbid(unsafe_code)]

//! `menu` subcommand: install, inspect and remove the Windows shell-menu
//! integration (registry fallback verb plus the sparse-MSIX top-level menu).
//!
//! All state changes go through [`wit_shell`]; this module only maps results
//! to stdout lines. Failures surface as [`WitError`]: config/Developer Mode
//! problems exit 3, registry and package-command failures exit 4 (see
//! `main.rs`).

use crate::cli::MenuAction;

/// Run `menu`: install, status or uninstall.
pub async fn run(action: &MenuAction) -> wit_core::Result<()> {
    match action {
        MenuAction::Install {
            dev,
            external_dir,
            manifest,
            no_top_level,
        } => {
            let after = wit_shell::install(
                *dev,
                external_dir.as_deref(),
                manifest.as_deref(),
                !no_top_level,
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
            let status = wit_shell::status();
            println!("installed: {}", yes_no(status.installed));
            println!("top-level: {}", yes_no(status.top_level));
            if let Some(version) = status.version {
                println!("version: {version}");
            }
            println!("fallback: {}", yes_no(status.fallback));
            println!("cache: {}", yes_no(status.cache_present));
            match status.gui_path {
                Some(path) => println!("gui: {}", path.display()),
                None => println!("gui: not found"),
            }
            Ok(())
        }
        MenuAction::Uninstall => {
            let before = wit_shell::status();
            let cache_before = wit_core::AppPaths::discover()
                .map(|paths| paths.menu_cache_file().is_file())
                .unwrap_or(false);
            wit_shell::uninstall()?;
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
            println!(
                "ok: menu cache {}",
                if cache_before {
                    "removed"
                } else {
                    "was not present"
                }
            );
            Ok(())
        }
    }
}

fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
