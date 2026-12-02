#![cfg_attr(windows, windows_subsystem = "windows")]

//! Windowed launcher for the registry fallback verb (`wit-menu-open.exe`).
//!
//! Explorer starts this binary once per selected file
//! (`MultiSelectModel=Player`). It shares [`wit_menu::menu_launch`] with the
//! CLI: the burst is coalesced into one request and the GUI is spawned
//! detached. Because this target is GUI-subsystem, no console window flashes
//! — the reason the verb no longer points at the console `what-is-this.exe`.
//!
//! Arguments: the historical verb shape (`open [--provider ID] PATH...`) or
//! plain `PATH...`. `what-is-this open --provider wit-menu` keeps working for
//! registrations written by older installers.
//!
//! Failures are silent by design (no console, and one dialog per selected
//! file would be worse than none): run `what-is-this menu status` to diagnose
//! a missing GUI or a broken installation.

use wit_contract::request::{LaunchRequest, REQUEST_VERSION};
use wit_menu::{menu_launch, spawn};

fn main() {
    let mut args = std::env::args_os();
    let _exe = args.next();
    let paths = menu_launch::absolute_existing_paths(&menu_launch::launcher_paths(args));
    if paths.is_empty() {
        // Explorer invoked the verb with no usable selection (or all paths
        // vanished between the menu and the launch): nothing to open.
        return;
    }
    let request = LaunchRequest {
        version: REQUEST_VERSION,
        provider: None,
        paths,
        settings: false,
        setup: false,
    };
    if menu_launch::run(&request, spawn::launch).is_err() {
        // No console to print to; exit non-zero for installer/support
        // scripts that wait on the process.
        std::process::exit(1);
    }
}
