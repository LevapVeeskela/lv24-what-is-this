//! Shared backend state for the desktop app.
//!
//! [`AppState`] owns the resolved paths, the merged [`Config`], the current
//! selection paths, an optional in-flight chat task and a pending
//! settings/setup navigation request. All config writes go through
//! [`persist_user_config`]: user layer only (the overlay is never promoted),
//! validated, saved atomically and reloaded merged, with the menu cache
//! refreshed from a locally computed key-presence map.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use wit_core::{AppPaths, ChatSession, Config, WitError};

/// Env var disabling OS-keychain access: a test/CI seam shared with the CLI
/// (`wit-cli` `common::KEYRING_DISABLED_ENV`).
///
/// When set to a truthy value (`1`, `true`, `yes` or `on`, any case),
/// keyring-backed lookups never touch the OS keychain: menu key presence
/// counts them as absent and key resolution yields "no key" without an
/// error. Local (loopback) providers stay usable keyless.
pub const KEYRING_DISABLED_ENV: &str = "WIT_KEYRING_DISABLED";

/// True when [`KEYRING_DISABLED_ENV`] holds a truthy value.
#[must_use]
pub fn keyring_disabled() -> bool {
    std::env::var(KEYRING_DISABLED_ENV)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// View the frontend should navigate to instead of starting a chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum PendingView {
    Settings,
    Setup,
}

/// Secret-free provider summary for the webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderDto {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub base_url: String,
    pub model: String,
    pub has_key: bool,
    pub local: bool,
}

/// Context totals for the header (paths only; no file contents).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextSummaryDto {
    pub file_count: usize,
    pub total_bytes: usize,
    pub estimated_tokens: usize,
}

/// Secret-free menu status for the webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuStatusDto {
    pub installed: bool,
    pub top_level: bool,
    pub fallback: bool,
    pub cache_present: bool,
    pub gui_path: Option<PathBuf>,
    pub package_name: String,
    pub version: Option<String>,
}

/// Full UI state returned by `get_state`. Never carries secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStateDto {
    pub providers: Vec<ProviderDto>,
    pub default_provider: Option<String>,
    pub locale: String,
    pub system_locale: String,
    pub menu_status: MenuStatusDto,
    pub gui_path: Option<PathBuf>,
    pub version: String,
    pub window_title: String,
    pub context_summary: ContextSummaryDto,
    pub session_paths: Vec<PathBuf>,
    pub pending_view: Option<PendingView>,
}

/// Mutable backend state behind [`AppState`].
#[derive(Debug)]
struct Inner {
    paths: AppPaths,
    config: Config,
    session_paths: Vec<PathBuf>,
    pending_view: Option<PendingView>,
    chat: Option<tauri::async_runtime::JoinHandle<()>>,
    session: Option<ChatSession>,
}

/// Shared backend state: paths, merged config, session and chat task.
#[derive(Debug)]
pub struct AppState {
    inner: Mutex<Inner>,
}

impl AppState {
    /// Discover paths and load the merged config (missing file means
    /// defaults). The merged config is kept even when invalid; writes
    /// validate before saving.
    pub fn load() -> wit_core::Result<Self> {
        let paths = AppPaths::discover()?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| paths.config_dir.clone());
        let loaded = Config::load(&paths, &cwd)?;
        Ok(Self {
            inner: Mutex::new(Inner {
                paths,
                config: loaded.config,
                session_paths: Vec::new(),
                pending_view: None,
                chat: None,
                session: None,
            }),
        })
    }

    /// Fallback state with default config when path discovery fails.
    #[must_use]
    pub fn load_fallback() -> Self {
        Self {
            inner: Mutex::new(Inner {
                paths: AppPaths::with_roots(
                    std::path::PathBuf::from("."),
                    std::env::temp_dir().join("what-is-this"),
                ),
                config: Config::default(),
                session_paths: Vec::new(),
                pending_view: None,
                chat: None,
                session: None,
            }),
        }
    }

    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Inner>, String> {
        self.inner
            .lock()
            .map_err(|_| "backend state is unavailable".to_string())
    }
}

/// Render an error for the webview: message only, never secrets.
///
/// [`WitError`]'s Display impls are already sanitized (validation rejects
/// userinfo/query/fragments and never echoes raw URLs or key material), so
/// the message can pass through; [`SecretString`] has no `Display` at all.
#[must_use]
pub fn sanitize_error(err: &WitError) -> String {
    err.to_string()
}

/// Map a provider config to its secret-free DTO.
///
/// `local` follows the shared [`wit_core::providers::is_local_provider`]
/// policy; `has_key` comes from the caller-side key-presence map.
#[must_use]
pub fn provider_dto(id: &str, cfg: &wit_core::ProviderConfig, has_key: bool) -> ProviderDto {
    ProviderDto {
        id: id.to_string(),
        label: cfg.label.clone(),
        kind: provider_kind_name(cfg),
        base_url: cfg.base_url.clone(),
        model: cfg.model.clone(),
        has_key,
        local: wit_core::providers::is_local_provider(cfg),
    }
}

fn provider_kind_name(cfg: &wit_core::ProviderConfig) -> String {
    match cfg.kind {
        wit_core::ProviderKind::OpenAiCompat => "openai_compat".to_string(),
        wit_core::ProviderKind::Anthropic => "anthropic".to_string(),
        wit_core::ProviderKind::Gemini => "gemini".to_string(),
    }
}

/// Load the user layer only: parse `paths.config_file()`, fall back to
/// [`Config::default`] when the file is missing. The project overlay is
/// never read here so a write can never promote it.
pub fn load_user_config(paths: &AppPaths) -> wit_core::Result<Config> {
    match std::fs::read_to_string(paths.config_file()) {
        Ok(raw) => toml::from_str::<Config>(&raw).map_err(|e| {
            WitError::Config(format!(
                "failed to parse {}: {e}",
                paths.config_file().display()
            ))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(e) => Err(WitError::Config(format!(
            "cannot read {}: {e}",
            paths.config_file().display()
        ))),
    }
}

/// Validate `config`, save it atomically to the user file, reload the
/// merged config, refresh the menu cache and return the merged config.
pub fn persist_user_config(paths: &AppPaths, config: &Config) -> wit_core::Result<Config> {
    config.validate()?;
    config.save(&paths.config_file())?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| paths.config_dir.clone());
    let loaded = Config::load(paths, &cwd)?;
    loaded.config.validate()?;
    // Shared key-presence policy; the seam flag keeps CI/test runs off the
    // real keychain exactly like the CLI.
    let presence = wit_core::menu::key_presence(&loaded.config, keyring_disabled());
    wit_core::write_menu_cache(paths, &loaded.config, &presence)?;
    Ok(loaded.config)
}

/// Build the secret-free [`AppStateDto`] snapshot. Takes (consumes) any
/// pending settings/setup navigation exactly once.
pub fn snapshot(state: &AppState) -> Result<AppStateDto, String> {
    let mut inner = state.lock()?;
    let presence = wit_core::menu::key_presence(&inner.config, keyring_disabled());
    let mut providers: Vec<ProviderDto> = inner
        .config
        .providers
        .iter()
        .map(|(id, cfg)| provider_dto(id, cfg, presence.get(id).copied().unwrap_or(false)))
        .collect();
    providers.sort_by(|a, b| a.id.cmp(&b.id));
    let locale = wit_core::resolve_locale(&inner.config.ui.locale).to_string();
    let system_locale = wit_core::system_locale().to_string();
    let shell_status = wit_shell::status();
    let pending_view = inner.pending_view.take();
    let session_paths = inner.session_paths.clone();
    let file_count = session_paths.len();
    Ok(AppStateDto {
        providers,
        default_provider: inner.config.default_provider.clone(),
        locale,
        system_locale,
        menu_status: MenuStatusDto {
            installed: shell_status.installed,
            top_level: shell_status.top_level,
            fallback: shell_status.fallback,
            cache_present: shell_status.cache_present,
            gui_path: shell_status.gui_path,
            package_name: shell_status.package_name,
            version: shell_status.version,
        },
        gui_path: std::env::current_exe().ok(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        window_title: "What is this?".to_string(),
        context_summary: ContextSummaryDto {
            file_count,
            total_bytes: 0,
            estimated_tokens: 0,
        },
        session_paths,
        pending_view,
    })
}

/// Replace the stored session paths, abort any in-flight chat and clear the
/// stored session. New requests replace the current session.
pub fn replace_session(state: &AppState, paths: Vec<PathBuf>) -> Result<(), String> {
    let mut inner = state.lock()?;
    if let Some(handle) = inner.chat.take() {
        handle.abort();
    }
    inner.session = None;
    inner.session_paths = paths;
    Ok(())
}

/// Queue a settings/setup navigation consumed once by the next `get_state`.
pub fn set_pending_view(state: &AppState, view: PendingView) -> Result<(), String> {
    state.lock()?.pending_view = Some(view);
    Ok(())
}

/// Take and abort the in-flight chat handle, if any.
pub fn take_chat(state: &AppState) -> Result<Option<tauri::async_runtime::JoinHandle<()>>, String> {
    Ok(state.lock()?.chat.take())
}

/// Store the in-flight chat handle, aborting the previous one.
pub fn store_chat(
    state: &AppState,
    handle: tauri::async_runtime::JoinHandle<()>,
) -> Result<(), String> {
    let mut inner = state.lock()?;
    if let Some(previous) = inner.chat.replace(handle) {
        previous.abort();
    }
    Ok(())
}

/// Snapshot the config, user paths and session paths for a chat turn.
pub fn chat_snapshot(state: &AppState) -> Result<(Config, AppPaths, Vec<PathBuf>), String> {
    let inner = state.lock()?;
    Ok((
        inner.config.clone(),
        inner.paths.clone(),
        inner.session_paths.clone(),
    ))
}

/// Store the assembled [`ChatSession`] for later turns.
pub fn store_session(state: &AppState, session: ChatSession) -> Result<(), String> {
    state.lock()?.session = Some(session);
    Ok(())
}

/// Apply a mutation to the user layer only and refresh state from the
/// merged reload. `mutate` edits a user-layer [`Config`]; the merged
/// reload (user + overlay) becomes the new in-memory config.
pub fn mutate_user_config(
    state: &AppState,
    mutate: impl FnOnce(&mut Config) -> wit_core::Result<()>,
) -> Result<(), String> {
    let paths = state.lock()?.paths.clone();
    let mut user = load_user_config(&paths).map_err(|e| sanitize_error(&e))?;
    mutate(&mut user).map_err(|e| sanitize_error(&e))?;
    let merged = persist_user_config(&paths, &user).map_err(|e| sanitize_error(&e))?;
    state.lock()?.config = merged;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn provider(base_url: &str, api_key: wit_core::ApiKeySource) -> wit_core::ProviderConfig {
        wit_core::ProviderConfig {
            kind: wit_core::ProviderKind::OpenAiCompat,
            label: "Test".to_string(),
            base_url: base_url.to_string(),
            model: "model".to_string(),
            api_key,
            context_window: None,
            max_output_tokens: 8,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    #[test]
    fn keyring_seam_env_name_matches_the_cli() {
        // The backend and the CLI must read the same variable; a typo here
        // would silently disable the CI seam. (`std::env::set_var` is
        // unavailable in this crate, so only the name is pinned.)
        assert_eq!(KEYRING_DISABLED_ENV, "WIT_KEYRING_DISABLED");
    }

    #[test]
    fn local_badge_follows_the_shared_loopback_policy() {
        assert!(
            provider_dto(
                "local",
                &provider("http://127.0.0.1:11434/v1", wit_core::ApiKeySource::None),
                true
            )
            .local
        );
        assert!(
            !provider_dto(
                "cloud",
                &provider("https://api.example.com/v1", wit_core::ApiKeySource::None),
                false
            )
            .local
        );
    }

    #[test]
    fn provider_dto_is_secret_free() {
        let cfg = provider(
            "https://api.example.com/v1",
            wit_core::ApiKeySource::Env("WIT_TEST_KEY".to_string()),
        );
        let dto = provider_dto("openai", &cfg, true);
        assert_eq!(dto.id, "openai");
        assert_eq!(dto.kind, "openai_compat");
        assert!(dto.has_key);
        assert!(!dto.local);
        let raw = serde_json::to_string(&dto).unwrap();
        assert!(!raw.contains("WIT_TEST_KEY"));
    }

    #[test]
    fn menu_presence_uses_core_policy_with_seam() {
        // Core policy, pinned at the call site: cloud `none` is absent,
        // local keyless is present, missing env is absent — and with the
        // seam flag a keyring source never touches the OS keychain.
        let mut cfg = Config::default();
        cfg.providers.insert(
            "cloud-none".to_string(),
            provider("https://api.example.com/v1", wit_core::ApiKeySource::None),
        );
        cfg.providers.insert(
            "local-none".to_string(),
            provider("http://127.0.0.1:11434/v1", wit_core::ApiKeySource::None),
        );
        cfg.providers.insert(
            "env-missing".to_string(),
            provider(
                "https://api.example.com/v1",
                wit_core::ApiKeySource::Env("WIT_TEST_MISSING_KEY_XYZ".to_string()),
            ),
        );
        cfg.providers.insert(
            "keyring".to_string(),
            provider(
                "https://api.example.com/v1",
                wit_core::ApiKeySource::Keyring,
            ),
        );
        let presence = wit_core::menu::key_presence(&cfg, true);
        assert_eq!(presence.get("cloud-none"), Some(&false));
        assert_eq!(presence.get("local-none"), Some(&true));
        assert_eq!(presence.get("env-missing"), Some(&false));
        assert_eq!(presence.get("keyring"), Some(&false));
    }

    #[test]
    fn user_layer_save_round_trips_and_rejects_invalid() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("cfg");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, cache_dir);
        // Missing file means defaults.
        assert_eq!(load_user_config(&paths).unwrap(), Config::default());
        // A valid user layer saves and reloads merged.
        let mut user = Config::default();
        user.providers.insert(
            "a".to_string(),
            provider("http://127.0.0.1:11434/v1", wit_core::ApiKeySource::None),
        );
        let merged = persist_user_config(&paths, &user).unwrap();
        assert!(merged.providers.contains_key("a"));
        let raw = std::fs::read_to_string(paths.config_file()).unwrap();
        let back: Config = toml::from_str(&raw).unwrap();
        assert!(back.providers.contains_key("a"));
        // Invalid configs never reach the disk.
        let mut bad = Config::default();
        bad.ui.locale = "de".to_string();
        assert!(persist_user_config(&paths, &bad).is_err());
    }
}
