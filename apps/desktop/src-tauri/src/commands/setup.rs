//! First-run wizard backend: provider presets and one-shot setup.
//!
//! `list_presets` exposes the built-in [`wit_core`] provider presets.
//! `setup_complete` creates the first provider (validating before any
//! keychain write, persisting config before the keychain/cache), sets it as
//! default, stores the wizard locale choice and optionally installs the
//! shell menu (best-effort: a menu failure warns instead of failing setup).

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, State};

use crate::commands::providers::ProviderInput;
use crate::state::{AppState, AppStateDto, mutate_user_config, sanitize_error, snapshot};

/// Secret-free preset description for the wizard picker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PresetDto {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub base_url: String,
    pub local: bool,
    pub key_env: Option<String>,
    pub context_window: u32,
    pub max_output_tokens: u32,
}

/// Wizard completion input. `secret` is write-only (keychain); an empty key
/// with `manual_model` lets keyless/local or later-key flows through.
///
/// `Debug` is hand-written: even a debug log must never carry key material.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupInput {
    pub preset: String,
    pub id: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub secret: Option<String>,
    pub locale: String,
    pub allow_insecure_http: bool,
    pub install_menu: bool,
    pub dev_menu: bool,
}

impl std::fmt::Debug for SetupInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SetupInput")
            .field("preset", &self.preset)
            .field("id", &self.id)
            .field("label", &self.label)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key)
            .field("secret", &self.secret.as_ref().map(|_| "[redacted]"))
            .field("locale", &self.locale)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("install_menu", &self.install_menu)
            .field("dev_menu", &self.dev_menu)
            .finish()
    }
}

/// Setup result: refreshed state plus an optional (non-fatal) menu warning.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SetupResultDto {
    pub state: AppStateDto,
    pub menu_warning: Option<String>,
}

/// Built-in provider presets (no network, no secrets).
#[tauri::command(async)]
pub async fn list_presets() -> Result<Vec<PresetDto>, String> {
    Ok(wit_core::providers::presets()
        .iter()
        .map(|p| PresetDto {
            id: p.id.to_string(),
            label: p.label.to_string(),
            kind: match p.kind {
                wit_core::ProviderKind::OpenAiCompat => "openai_compat".to_string(),
                wit_core::ProviderKind::Anthropic => "anthropic".to_string(),
                wit_core::ProviderKind::Gemini => "gemini".to_string(),
            },
            base_url: p.base_url.to_string(),
            local: p.local,
            key_env: p.key_env.map(str::to_string),
            context_window: p.context_window,
            max_output_tokens: p.max_output_tokens,
        })
        .collect())
}

/// Complete the first-run wizard: create the provider, set it as default,
/// persist the locale choice and (optionally) install the shell menu.
#[tauri::command(async)]
pub async fn setup_complete(
    app: AppHandle,
    state: State<'_, AppState>,
    input: SetupInput,
) -> Result<SetupResultDto, String> {
    if input.locale != "system" && !wit_core::SUPPORTED_LOCALES.contains(&input.locale.as_str()) {
        return Err(format!(
            "ui.locale must be system, en, ru or zh-CN, got {:?}",
            input.locale
        ));
    }
    if input.model.trim().is_empty() {
        return Err("model must not be empty".to_string());
    }
    let provider_input = ProviderInput {
        id: input.id.clone(),
        kind: preset_kind(&input.preset, &input.base_url)?,
        label: input.label.clone(),
        base_url: input.base_url.clone(),
        model: input.model.clone(),
        api_key: input.api_key.clone(),
        context_window: preset_window(&input.preset),
        max_output_tokens: preset_max_output(&input.preset),
        allow_insecure_http: input.allow_insecure_http,
        headers: std::collections::BTreeMap::new(),
        secret: input.secret.clone(),
        set_as_default: true,
    };
    // Reuse the provider save path: validate → persist config → keychain.
    super::providers::save_provider(state.clone(), provider_input).await?;
    mutate_user_config(&state, |cfg| {
        cfg.ui.locale.clone_from(&input.locale);
        Ok(())
    })?;
    let mut menu_warning = None;
    if input.install_menu
        && let Err(e) =
            wit_shell::install(input.dev_menu, None, None, true).map_err(|e| sanitize_error(&e))
    {
        menu_warning = Some(e);
    }
    crate::state::refresh_menu_cache(&state);
    crate::state::invalidate_menu_status(&state);
    // The locale is already validated above: retitle from the input instead
    // of paying for a keychain + shell-status snapshot.
    super::state::apply_window_title(&app, &input.locale);
    let dto = snapshot(&state)?;
    Ok(SetupResultDto {
        state: dto,
        menu_warning,
    })
}

fn preset_kind(preset_id: &str, base_url: &str) -> Result<String, String> {
    if preset_id == "custom" {
        if base_url.trim().is_empty() {
            return Err("custom providers need a base URL".to_string());
        }
        return Ok("openai_compat".to_string());
    }
    let preset = wit_core::providers::preset(preset_id)
        .ok_or_else(|| format!("unknown preset {preset_id:?}"))?;
    Ok(match preset.kind {
        wit_core::ProviderKind::OpenAiCompat => "openai_compat".to_string(),
        wit_core::ProviderKind::Anthropic => "anthropic".to_string(),
        wit_core::ProviderKind::Gemini => "gemini".to_string(),
    })
}

fn preset_window(preset_id: &str) -> Option<u32> {
    wit_core::providers::preset(preset_id).map(|p| p.context_window)
}

fn preset_max_output(preset_id: &str) -> u32 {
    wit_core::providers::preset(preset_id).map_or(4096, |p| p.max_output_tokens)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_local_hosted_and_custom() {
        let ids: Vec<&str> = wit_core::providers::presets()
            .iter()
            .map(|p| p.id)
            .collect();
        for id in ["openai", "ollama", "custom"] {
            assert!(ids.contains(&id), "missing preset {id}");
        }
    }

    #[test]
    fn custom_needs_a_base_url_and_unknown_presets_fail() {
        assert!(preset_kind("custom", "").is_err());
        assert!(preset_kind("custom", "https://x.example.com/v1").is_ok());
        assert_eq!(
            preset_kind("openai", "https://api.openai.com/v1").unwrap(),
            "openai_compat"
        );
        assert!(preset_kind("ghost", "https://x.example.com/v1").is_err());
    }

    #[test]
    fn setup_debug_never_prints_the_secret() {
        let input = SetupInput {
            preset: "openai".to_string(),
            id: "openai".to_string(),
            label: "OpenAI".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o".to_string(),
            api_key: "keyring".to_string(),
            secret: Some("sk-live-secret".to_string()),
            locale: "system".to_string(),
            allow_insecure_http: false,
            install_menu: false,
            dev_menu: false,
        };
        let rendered = format!("{input:?}");
        assert!(!rendered.contains("sk-live-secret"));
        assert!(rendered.contains("[redacted]"));
    }
}
