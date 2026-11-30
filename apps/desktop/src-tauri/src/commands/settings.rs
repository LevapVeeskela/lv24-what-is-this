//! Shell-menu install/uninstall commands for the Settings view.
//!
//! These call into `wit_shell` (Task 7 owns its API): install writes the
//! registry fallback first, then the top-level package unless
//! `no_top_level`. Failures surface as sanitized command errors; the menu
//! cache/status refresh is best-effort afterwards.

use tauri::State;

use crate::state::{AppState, AppStateDto, sanitize_error, snapshot};

/// Install the shell-menu integration. `dev` selects the loose `-Register`
/// dev path (needs Developer Mode once); the signed release path is not
/// available in this build. `top_level = false` installs only the registry
/// fallback verbs.
#[tauri::command(async)]
pub async fn install_menu(
    state: State<'_, AppState>,
    dev: bool,
    top_level: bool,
) -> Result<AppStateDto, String> {
    wit_shell::install(dev, None, None, top_level).map_err(|e| sanitize_error(&e))?;
    crate::state::refresh_menu_cache(&state);
    crate::state::invalidate_menu_status(&state);
    snapshot(&state)
}

/// Remove the shell-menu integration (package, registry verbs, cache).
#[tauri::command(async)]
pub async fn uninstall_menu(state: State<'_, AppState>) -> Result<AppStateDto, String> {
    wit_shell::uninstall().map_err(|e| sanitize_error(&e))?;
    crate::state::refresh_menu_cache(&state);
    crate::state::invalidate_menu_status(&state);
    snapshot(&state)
}
