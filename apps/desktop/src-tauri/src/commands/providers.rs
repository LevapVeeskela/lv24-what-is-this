//! Provider CRUD, connectivity test and model listing commands.
//!
//! Keychain writes happen only on explicit `secret` input to
//! `save_provider`; key material is never returned.

use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::State;

use crate::commands::{require_key_for_network, resolve_key, with_timeout};
use crate::state::{AppState, AppStateDto, mutate_user_config, sanitize_error, snapshot};

/// Provider form input. `secret` is write-only: `Some(non-empty)` stores it
/// in the keychain (requires `api_key = "keyring"`), `Some("")` clears the
/// entry, `None` leaves the keychain untouched. It is never returned.
///
/// `Debug` is hand-written: even a debug log must never carry key material.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderInput {
    pub id: String,
    pub kind: String,
    pub label: String,
    pub base_url: String,
    pub model: String,
    pub api_key: String,
    pub context_window: Option<u32>,
    pub max_output_tokens: u32,
    pub allow_insecure_http: bool,
    pub headers: BTreeMap<String, String>,
    pub secret: Option<String>,
    pub set_as_default: bool,
}

impl std::fmt::Debug for ProviderInput {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderInput")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("label", &self.label)
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key)
            .field("context_window", &self.context_window)
            .field("max_output_tokens", &self.max_output_tokens)
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("headers", &self.headers)
            .field("secret", &self.secret.as_ref().map(|_| "[redacted]"))
            .field("set_as_default", &self.set_as_default)
            .finish()
    }
}

/// Connectivity/model test result. Failures are `ok: false` with a
/// sanitized message, not command errors.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTestDto {
    pub ok: bool,
    pub message: String,
    pub model_count: usize,
}

/// A listed model: its id plus the reasoning-effort levels it accepts
/// (provider metadata, or the static fallback for known model families).
/// An empty list means the model reports no dynamic levels.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelInfoDto {
    pub id: String,
    pub reasoning_efforts: Vec<String>,
}

impl From<wit_core::ModelInfo> for ModelInfoDto {
    fn from(model: wit_core::ModelInfo) -> Self {
        ModelInfoDto {
            id: model.id,
            reasoning_efforts: model.reasoning_efforts,
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn parse_kind(raw: &str) -> wit_core::Result<wit_core::ProviderKind> {
    match raw {
        "openai_compat" => Ok(wit_core::ProviderKind::OpenAiCompat),
        "anthropic" => Ok(wit_core::ProviderKind::Anthropic),
        "gemini" => Ok(wit_core::ProviderKind::Gemini),
        other => Err(wit_core::WitError::Config(format!(
            "unknown provider kind {other:?}: expected openai_compat, anthropic or gemini"
        ))),
    }
}

fn parse_api_key(raw: &str) -> wit_core::Result<wit_core::ApiKeySource> {
    serde_json::from_str::<wit_core::ApiKeySource>(&format!("\"{raw}\"")).map_err(|_| {
        // Never echo `raw`: the input is usually a mistyped raw key.
        wit_core::WitError::Config(
            "invalid api_key source: expected \"none\", \"keyring\" or \"env:NAME\"".to_string(),
        )
    })
}

/// Build the [`wit_core::ProviderConfig`] for `input`, validating every
/// field but touching neither the disk nor the keychain.
pub(crate) fn build_provider_config(
    input: &ProviderInput,
) -> Result<wit_core::ProviderConfig, String> {
    if !valid_id(&input.id) {
        return Err(format!(
            "invalid provider id {:?}: use only [a-z0-9_-]",
            input.id
        ));
    }
    let kind = parse_kind(&input.kind).map_err(|e| sanitize_error(&e))?;
    let api_key = parse_api_key(&input.api_key).map_err(|e| sanitize_error(&e))?;
    if input.secret.as_deref().is_some_and(|s| !s.is_empty())
        && !matches!(api_key, wit_core::ApiKeySource::Keyring)
    {
        return Err("a secret requires api_key \"keyring\"".to_string());
    }
    Ok(wit_core::ProviderConfig {
        kind,
        label: input.label.clone(),
        base_url: input.base_url.clone(),
        model: input.model.clone(),
        api_key,
        context_window: input.context_window,
        max_output_tokens: input.max_output_tokens,
        allow_insecure_http: input.allow_insecure_http,
        headers: input.headers.clone(),
    })
}

/// Create or update a provider in the user layer, then return refreshed state.
///
/// Ordering: the candidate config is validated — including the pre-write
/// merged (user + overlay) validation inside [`persist_user_config`] — and
/// persisted first; only then is the keychain touched, and the menu cache is
/// refreshed best-effort afterwards so the new key presence is visible.
/// Cache failures warn. A refused save therefore never writes key material
/// for a config that is not on disk (review F3).
#[tauri::command(async)]
pub async fn save_provider(
    state: State<'_, AppState>,
    input: ProviderInput,
) -> Result<AppStateDto, String> {
    let store = wit_core::KeyringStore::new(wit_core::KEYRING_SERVICE);
    save_provider_with_store(&state, &input, &store)
}

/// [`save_provider`] with an injectable secret store (tests use an in-memory
/// store to prove a refused save never touches the keychain).
fn save_provider_with_store(
    state: &AppState,
    input: &ProviderInput,
    store: &dyn wit_core::SecretStore,
) -> Result<AppStateDto, String> {
    let cfg = build_provider_config(input)?;
    let id = input.id.clone();
    let set_default = input.set_as_default;
    mutate_user_config(state, |config| {
        config.providers.insert(id.clone(), cfg.clone());
        if set_default {
            config.default_provider = Some(id.clone());
        }
        Ok(())
    })?;
    // Keychain writes only on explicit secret input, after the validated
    // config is safely on disk.
    if let Some(secret) = &input.secret {
        if secret.is_empty() {
            store.delete(&id).map_err(|e| sanitize_error(&e))?;
        } else {
            store.set(&id, secret).map_err(|e| {
                format!(
                    "provider saved but keychain write failed: {}",
                    sanitize_error(&e)
                )
            })?;
        }
    }
    crate::state::refresh_menu_cache(state);
    crate::state::invalidate_menu_status(state);
    snapshot(state)
}

/// Remove a provider from the user layer. The keychain entry is left alone
/// (writes happen only on explicit secret input).
#[tauri::command(async)]
pub async fn remove_provider(
    state: State<'_, AppState>,
    id: String,
) -> Result<AppStateDto, String> {
    mutate_user_config(&state, |cfg| {
        if cfg.providers.remove(&id).is_none() {
            return Err(wit_core::WitError::Config(format!(
                "unknown provider {id:?}"
            )));
        }
        if cfg.default_provider.as_deref() == Some(id.as_str()) {
            cfg.default_provider = None;
        }
        Ok(())
    })?;
    crate::state::refresh_menu_cache(&state);
    crate::state::invalidate_menu_status(&state);
    snapshot(&state)
}

/// Set the default provider (must exist).
#[tauri::command(async)]
pub async fn set_default_provider(
    state: State<'_, AppState>,
    id: String,
) -> Result<AppStateDto, String> {
    mutate_user_config(&state, |cfg| {
        if !cfg.providers.contains_key(&id) {
            return Err(wit_core::WitError::Config(format!(
                "unknown provider {id:?}"
            )));
        }
        cfg.default_provider = Some(id.clone());
        Ok(())
    })?;
    crate::state::refresh_menu_cache(&state);
    snapshot(&state)
}

/// Probe a provider: resolve its key and list models with a 15 s timeout.
/// Transport failures come back as `ok: false`, never as secrets.
#[tauri::command(async)]
pub async fn test_provider(
    state: State<'_, AppState>,
    id: String,
) -> Result<ProviderTestDto, String> {
    let (config, _, _) = crate::state::chat_snapshot(&state)?;
    let cfg = config
        .providers
        .get(&id)
        .ok_or_else(|| format!("unknown provider {id:?}"))?;
    let key = require_key_for_network(cfg, &id)?;
    let client = wit_core::ProviderClient::build(cfg, key).map_err(|e| sanitize_error(&e))?;
    match with_timeout("provider test", client.list_models()).await {
        Ok(models) => Ok(ProviderTestDto {
            ok: true,
            message: format!("{} model{} available", models.len(), plural(models.len())),
            model_count: models.len(),
        }),
        Err(err) => Ok(ProviderTestDto {
            ok: false,
            message: sanitize_error(&err),
            model_count: 0,
        }),
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// List models (ids + reasoning-effort levels), serving the on-disk cache
/// when fresh. `refresh` forces a live fetch (failures then surface as
/// command errors).
#[tauri::command(async)]
pub async fn list_models(
    state: State<'_, AppState>,
    id: String,
    refresh: bool,
) -> Result<Vec<ModelInfoDto>, String> {
    let (config, paths, _) = crate::state::chat_snapshot(&state)?;
    let cfg = config
        .providers
        .get(&id)
        .ok_or_else(|| format!("unknown provider {id:?}"))?;
    let key = resolve_key(cfg, &id).map_err(|e| sanitize_error(&e))?;
    if key.is_none() && !wit_core::providers::is_local_provider(cfg) {
        return Err(sanitize_error(&wit_core::WitError::Secret(format!(
            "no API key for provider {id:?}; add one in Settings"
        ))));
    }
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (models, _) = with_timeout(
        "model list",
        wit_core::list_models_cached(cfg, &id, key, &paths.models_cache_file(), now_unix, refresh),
    )
    .await
    .map_err(|e| sanitize_error(&e))?;
    Ok(models.into_iter().map(ModelInfoDto::from).collect())
}

/// List models for an unsaved provider form (first-run wizard, new
/// provider): the candidate is validated exactly like a save (same config
/// rules, including the plain-HTTP opt-in), but nothing is persisted — no
/// config write, no keychain write, no cache entry.
///
/// The typed `secret`, when non-empty, is used for this preview call only.
#[tauri::command(async)]
pub async fn preview_models(input: ProviderInput) -> Result<Vec<ModelInfoDto>, String> {
    let cfg = build_provider_config(&input)?;
    // Same rules a save would enforce, minus persistence.
    let mut candidate = wit_core::Config::default();
    candidate.providers.insert(input.id.clone(), cfg.clone());
    candidate.validate().map_err(|e| sanitize_error(&e))?;
    // Preview key: the typed secret wins (preview only, never stored),
    // otherwise resolve from the configured source like a live call.
    let key = match input.secret.as_deref().filter(|s| !s.is_empty()) {
        Some(secret) => Some(wit_core::SecretString::new(secret)),
        None => resolve_key(&cfg, &input.id).map_err(|e| sanitize_error(&e))?,
    };
    if key.is_none() && !wit_core::providers::is_local_provider(&cfg) {
        return Err(sanitize_error(&wit_core::WitError::Secret(format!(
            "no API key for provider {:?}; type one above or save first",
            input.id
        ))));
    }
    let client = wit_core::ProviderClient::build(&cfg, key).map_err(|e| sanitize_error(&e))?;
    let models = with_timeout("model preview", client.list_models())
        .await
        .map_err(|e| sanitize_error(&e))?;
    let mut dtos: Vec<ModelInfoDto> = models.into_iter().map(ModelInfoDto::from).collect();
    dtos.sort_by(|a, b| a.id.cmp(&b.id));
    dtos.dedup_by(|a, b| a.id == b.id);
    Ok(dtos)
}

#[cfg(test)]
mod tests {
    use super::*;
    use wit_core::SecretStore;

    fn input(secret: Option<&str>) -> ProviderInput {
        ProviderInput {
            id: "openai".to_string(),
            kind: "openai_compat".to_string(),
            label: "OpenAI".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-4o".to_string(),
            api_key: "keyring".to_string(),
            context_window: Some(128_000),
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
            secret: secret.map(str::to_string),
            set_as_default: false,
        }
    }

    #[test]
    fn refused_save_never_writes_the_keychain() {
        use crate::state::{persist_user_config, test_state_with_layers};

        let dir = tempfile::tempdir().unwrap();
        let paths =
            wit_core::AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        std::fs::create_dir_all(paths.config_dir.clone()).unwrap();
        let user = wit_core::Config::default();
        persist_user_config(&paths, dir.path(), &user).unwrap();
        let state = test_state_with_layers(paths.clone(), dir.path().to_path_buf(), user);
        let store = wit_core::MemoryStore::default();
        // A plain-HTTP non-loopback provider without the opt-in passes the
        // form parsing but fails config validation: the save must be refused
        // before the user file or the keychain is touched.
        let mut invalid = input(Some("sk-live-secret"));
        invalid.id = "corp".to_string();
        invalid.base_url = "http://gateway.corp.example/v1".to_string();
        invalid.allow_insecure_http = false;
        let before = std::fs::read_to_string(paths.config_file()).unwrap();
        let err = save_provider_with_store(&state, &invalid, &store).unwrap_err();
        assert!(!err.is_empty(), "{err}");
        // The refused save wrote neither the provider nor key material.
        assert_eq!(
            std::fs::read_to_string(paths.config_file()).unwrap(),
            before
        );
        assert!(store.get("corp").unwrap().is_none());
    }

    #[test]
    fn debug_never_prints_the_secret() {
        let rendered = format!("{:?}", input(Some("sk-live-secret")));
        assert!(!rendered.contains("sk-live-secret"));
        assert!(rendered.contains("[redacted]"));
        assert!(rendered.contains("openai"));
    }

    #[test]
    fn secret_requires_keyring_source() {
        let mut bad = input(Some("sk-live"));
        bad.api_key = "none".to_string();
        assert!(build_provider_config(&bad).is_err());
        assert!(build_provider_config(&input(Some("sk-live"))).is_ok());
        assert!(build_provider_config(&input(None)).is_ok());
    }

    #[test]
    fn invalid_ids_and_kinds_are_rejected_before_any_write() {
        let mut bad = input(None);
        bad.id = "Bad Id!".to_string();
        assert!(build_provider_config(&bad).is_err());
        let mut bad_kind = input(None);
        bad_kind.kind = "bogus".to_string();
        assert!(build_provider_config(&bad_kind).is_err());
        let mut bad_key = input(None);
        bad_key.api_key = "bogus".to_string();
        assert!(build_provider_config(&bad_key).is_err());
        // `env:` without a name is rejected too.
        let mut bad_env = input(None);
        bad_env.api_key = "env:".to_string();
        assert!(build_provider_config(&bad_env).is_err());
        let mut good_env = input(None);
        good_env.api_key = "env:OPENAI_API_KEY".to_string();
        assert!(build_provider_config(&good_env).is_ok());
    }

    #[test]
    fn model_info_dto_serializes_camel_case_efforts() {
        let dto = ModelInfoDto {
            id: "glm-5.3-flash".to_string(),
            reasoning_efforts: vec!["low".to_string(), "high".to_string()],
        };
        let json = serde_json::to_value(&dto).unwrap();
        assert_eq!(json["id"], "glm-5.3-flash");
        assert_eq!(json["reasoningEfforts"], serde_json::json!(["low", "high"]));
        assert!(json.get("reasoning_efforts").is_none());
        // An empty list survives as an empty JSON array (Auto-only in the UI).
        let empty = serde_json::to_value(ModelInfoDto {
            id: "m".to_string(),
            reasoning_efforts: Vec::new(),
        })
        .unwrap();
        assert_eq!(empty["reasoningEfforts"], serde_json::json!([]));
    }

    #[test]
    fn corporate_http_round_trips_with_the_opt_in_flag() {
        // A corporate plain-HTTP provider validates only with the opt-in;
        // the flag must survive a build so re-saving never breaks it.
        let mut corp = input(None);
        corp.id = "corp".to_string();
        corp.base_url = "http://gateway.corp.example/v1".to_string();
        corp.api_key = "env:CORP_KEY".to_string();
        corp.allow_insecure_http = true;
        corp.headers
            .insert("X-Tenant".to_string(), "acme".to_string());
        let cfg = build_provider_config(&corp).unwrap();
        assert!(cfg.allow_insecure_http);
        assert_eq!(
            cfg.headers.get("X-Tenant").map(String::as_str),
            Some("acme")
        );
        // Candidate-level validation (the same rules a save enforces).
        let mut candidate = wit_core::Config::default();
        candidate.providers.insert("corp".to_string(), cfg);
        candidate.validate().unwrap();
        // ... while the same URL without the flag is rejected.
        let mut plain = corp;
        plain.allow_insecure_http = false;
        let cfg = build_provider_config(&plain).unwrap();
        let mut candidate = wit_core::Config::default();
        candidate.providers.insert("corp".to_string(), cfg);
        assert!(candidate.validate().is_err());
    }
}

/// Explicit read-only loopback discovery; never resolves stored keys.
#[tauri::command]
pub async fn discover_local_providers() -> Result<Vec<wit_core::DiscoveredProvider>, String> {
    wit_core::discover_local_providers()
        .await
        .map_err(|e| sanitize_error(&e))
}
