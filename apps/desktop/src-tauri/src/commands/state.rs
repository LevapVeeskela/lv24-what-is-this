//! `get_state` and `save_settings` commands.

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager, State};

use crate::state::{AppState, AppStateDto, mutate_user_config, snapshot, window_title_for};

/// Settings form input. `default_provider = None` clears the default;
/// `max_context_tokens = None` removes the per-request token cap.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsInput {
    pub default_provider: Option<String>,
    pub locale: String,
    pub theme: String,
    pub max_files: usize,
    pub max_file_bytes: usize,
    pub max_total_bytes: usize,
    pub max_context_tokens: Option<u32>,
    pub use_gitignore: bool,
    pub skip_secret_files: bool,
    pub extra_ignore: Vec<String>,
    pub menu_enabled: bool,
    pub menu_show_settings_item: bool,
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

/// Full UI state snapshot. Consumes any pending settings/setup navigation
/// exactly once.
#[tauri::command(async)]
pub async fn get_state(state: State<'_, AppState>) -> Result<AppStateDto, String> {
    snapshot(&state)
}

/// Validate and save user settings (user layer only), refresh the native
/// window title to the new locale, then return the refreshed state.
#[tauri::command(async)]
pub async fn save_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    input: SettingsInput,
) -> Result<AppStateDto, String> {
    if input.locale != "system" && !wit_core::SUPPORTED_LOCALES.contains(&input.locale.as_str()) {
        return Err(format!(
            "ui.locale must be system, en, ru or zh-CN, got {:?}",
            input.locale
        ));
    }
    if !["system", "light", "dark"].contains(&input.theme.as_str()) {
        return Err(format!(
            "theme must be system, light or dark, got {:?}",
            input.theme
        ));
    }
    if let Some(ref id) = input.default_provider
        && !valid_id(id)
    {
        return Err(format!("invalid provider id {id:?}"));
    }
    if input.max_context_tokens == Some(0) {
        return Err("context.max_context_tokens must be positive when set".to_string());
    }
    mutate_user_config(&state, |cfg| {
        if let Some(id) = &input.default_provider
            && !cfg.providers.contains_key(id)
        {
            return Err(wit_core::WitError::Config(format!(
                "unknown default_provider {id:?}"
            )));
        }
        cfg.default_provider.clone_from(&input.default_provider);
        cfg.ui.locale.clone_from(&input.locale);
        cfg.ui.theme.clone_from(&input.theme);
        cfg.context.max_files = input.max_files;
        cfg.context.max_file_bytes = input.max_file_bytes;
        cfg.context.max_total_bytes = input.max_total_bytes;
        cfg.context.max_context_tokens = input.max_context_tokens;
        cfg.context.use_gitignore = input.use_gitignore;
        cfg.context.skip_secret_files = input.skip_secret_files;
        cfg.context.extra_ignore.clone_from(&input.extra_ignore);
        cfg.menu.enabled = input.menu_enabled;
        cfg.menu.show_settings_item = input.menu_show_settings_item;
        Ok(())
    })?;
    crate::state::refresh_menu_cache(&state);
    crate::state::invalidate_menu_status(&state);
    // The new locale is already validated above: retitle from the input
    // instead of paying for a keychain + shell-status snapshot.
    apply_window_title(&app, &input.locale);
    snapshot(&state)
}

/// Localize the native window title (I-3). `document.title` is only a
/// fallback: the OS chrome reads the Rust-side title.
pub fn apply_window_title(app: &AppHandle, locale: &str) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.set_title(&window_title_for(locale));
    }
}
