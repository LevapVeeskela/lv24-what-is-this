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

/// Summary of the prepared session bundle. File contents never leave the
/// backend; only these totals cross into the webview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionInfo {
    pub provider: String,
    pub model: String,
    pub files: usize,
    pub total_bytes: usize,
    pub estimated_tokens: usize,
    pub truncated: bool,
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
    pub session_provider: Option<String>,
    pub session_model: Option<String>,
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
    /// Selected `(provider, model)` for the current session. Explicit
    /// `chat_start`/`prepare_session` arguments override it; otherwise it
    /// survives across turns until a new request replaces the session.
    session_selection: Option<(String, String)>,
    /// Assembled prompt bundle plus the paths it was built from. File
    /// contents stay in memory here; the frontend only sees [`SessionInfo`].
    session_bundle: Option<(Vec<PathBuf>, wit_core::ContextBundle)>,
    /// Totals mirror of the stored bundle for cheap snapshots.
    session_summary: Option<SessionInfo>,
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
                session_selection: None,
                session_bundle: None,
                session_summary: None,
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
                session_selection: None,
                session_bundle: None,
                session_summary: None,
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
    let (session_provider, session_model) = match &inner.session_selection {
        Some((provider, model)) => (Some(provider.clone()), Some(model.clone())),
        None => (None, None),
    };
    let context_summary = inner.session_summary.clone().map_or(
        ContextSummaryDto {
            file_count: session_paths.len(),
            total_bytes: 0,
            estimated_tokens: 0,
        },
        |summary| ContextSummaryDto {
            file_count: summary.files,
            total_bytes: summary.total_bytes,
            estimated_tokens: summary.estimated_tokens,
        },
    );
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
        context_summary,
        session_paths,
        session_provider,
        session_model,
        pending_view,
    })
}

/// Replace the stored session paths, abort any in-flight chat and clear the
/// stored session, bundle and selection. New requests replace the current
/// session.
pub fn replace_session(state: &AppState, paths: Vec<PathBuf>) -> Result<(), String> {
    let mut inner = state.lock()?;
    if let Some(handle) = inner.chat.take() {
        handle.abort();
    }
    inner.session = None;
    inner.session_selection = None;
    inner.session_bundle = None;
    inner.session_summary = None;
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

/// Resolve the session provider/model with explicit > session > default
/// precedence.
///
/// - `explicit_provider`/`explicit_model` come from the caller (`chat_start`
///   arguments, the provider switcher or `app://request`).
/// - `stored` is the current session selection, if any.
/// - Otherwise the default provider wins, else the single configured
///   provider; zero providers or several without a default are errors.
///
/// The model is the explicit one, else the stored model when the provider is
/// unchanged, else the provider's configured model. Unknown explicit
/// providers are errors; a stored selection pointing at a removed provider
/// falls back to the default logic. No network, no secrets.
pub fn resolve_session_selection(
    config: &Config,
    explicit_provider: Option<&str>,
    explicit_model: Option<&str>,
    stored: Option<(&str, &str)>,
) -> Result<(String, String), String> {
    let provider_id = if let Some(id) = explicit_provider {
        if !config.providers.contains_key(id) {
            return Err(format!("unknown provider {id:?}"));
        }
        id.to_string()
    } else if let Some((stored_provider, _)) = stored {
        if config.providers.contains_key(stored_provider) {
            stored_provider.to_string()
        } else {
            default_or_singleton(config)?
        }
    } else {
        default_or_singleton(config)?
    };
    let cfg = config
        .providers
        .get(&provider_id)
        .expect("provider validated above");
    let stored_model = match stored {
        Some((stored_provider, stored_model)) if stored_provider == provider_id => {
            Some(stored_model)
        }
        _ => None,
    };
    let model = explicit_model
        .map(str::to_string)
        .or_else(|| stored_model.map(str::to_string))
        .unwrap_or_else(|| cfg.model.clone());
    Ok((provider_id, model))
}

fn default_or_singleton(config: &Config) -> Result<String, String> {
    if let Some(default) = &config.default_provider {
        return config
            .providers
            .contains_key(default)
            .then(|| default.clone())
            .ok_or_else(|| format!("unknown default_provider {default:?}"));
    }
    if config.providers.len() == 1 {
        let (id, _) = config.providers.iter().next().expect("single provider");
        return Ok(id.clone());
    }
    if config.providers.is_empty() {
        return Err("no provider configured; open setup to add one".to_string());
    }
    Err("multiple providers configured but no default_provider is set".to_string())
}

/// Walk and assemble `paths` for `provider_id`, returning the summary. The
/// bundle text stays in memory; only [`SessionInfo`] crosses to the webview.
fn assemble_for(
    config: &Config,
    paths: &[PathBuf],
    provider_id: &str,
    model: &str,
) -> Result<(wit_core::ContextBundle, SessionInfo), String> {
    let provider_cfg = config
        .providers
        .get(provider_id)
        .ok_or_else(|| format!("unknown provider {provider_id:?}"))?;
    let walked = wit_core::walk(paths, &config.context).map_err(|e| sanitize_error(&e))?;
    let bundle = wit_core::assemble(
        &walked,
        &config.context,
        provider_cfg.context_window,
        provider_cfg.max_output_tokens,
    )
    .map_err(|e| sanitize_error(&e))?;
    let info = SessionInfo {
        provider: provider_id.to_string(),
        model: model.to_string(),
        files: bundle.files.len(),
        total_bytes: bundle.total_bytes,
        estimated_tokens: bundle.estimated_tokens,
        truncated: bundle.truncated,
    };
    Ok((bundle, info))
}

/// Walk/assemble `paths` once, store the bundle, selection and summary, and
/// return the summary (never the bundle text). No network.
pub fn prepare_session(
    state: &AppState,
    paths: Vec<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<SessionInfo, String> {
    let (config, stored) = {
        let inner = state.lock()?;
        let stored = inner
            .session_selection
            .as_ref()
            .map(|(p, m)| (p.clone(), m.clone()));
        (inner.config.clone(), stored)
    };
    let stored_ref = stored.as_ref().map(|(p, m)| (p.as_str(), m.as_str()));
    let (provider_id, model_id) =
        resolve_session_selection(&config, provider.as_deref(), model.as_deref(), stored_ref)?;
    let (bundle, info) = assemble_for(&config, &paths, &provider_id, &model_id)?;
    {
        let mut inner = state.lock()?;
        // Config may have changed (settings save) between the snapshot and
        // the store; re-resolve is cheap but the assembled bundle already
        // matches the snapshotted config, so just store atomically.
        inner.session_paths = paths.clone();
        inner.session_selection = Some((provider_id, model_id));
        inner.session = None;
        inner.session_bundle = Some((paths, bundle));
        inner.session_summary = Some(info.clone());
    }
    Ok(info)
}

/// Switch the session provider/model and rebuild the bundle over the current
/// session paths (replace semantics). No network.
pub fn set_session_provider(
    state: &AppState,
    provider: Option<String>,
    model: Option<String>,
) -> Result<SessionInfo, String> {
    let (config, session_paths, stored) = {
        let inner = state.lock()?;
        let stored = inner
            .session_selection
            .as_ref()
            .map(|(p, m)| (p.clone(), m.clone()));
        (inner.config.clone(), inner.session_paths.clone(), stored)
    };
    let stored_ref = stored.as_ref().map(|(p, m)| (p.as_str(), m.as_str()));
    let (provider_id, model_id) =
        resolve_session_selection(&config, provider.as_deref(), model.as_deref(), stored_ref)?;
    if session_paths.is_empty() {
        let info = SessionInfo {
            provider: provider_id.clone(),
            model: model_id.clone(),
            files: 0,
            total_bytes: 0,
            estimated_tokens: 0,
            truncated: false,
        };
        let mut inner = state.lock()?;
        inner.session_selection = Some((provider_id, model_id));
        inner.session = None;
        inner.session_bundle = None;
        inner.session_summary = Some(info.clone());
        return Ok(info);
    }
    let (bundle, info) = assemble_for(&config, &session_paths, &provider_id, &model_id)?;
    {
        let mut inner = state.lock()?;
        inner.session_selection = Some((provider_id, model_id));
        inner.session = None;
        inner.session_bundle = Some((session_paths, bundle));
        inner.session_summary = Some(info.clone());
    }
    Ok(info)
}

/// Ensure a usable bundle for a chat turn: reuse the stored bundle when it
/// was built from the current session paths with a matching selection,
/// otherwise (re)build it. Returns the config, bundle text owner, provider
/// id and model.
pub fn ensure_session_bundle(
    state: &AppState,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<(Config, wit_core::ContextBundle, String, String), String> {
    let (config, session_paths, stored, reuse) = {
        let inner = state.lock()?;
        let stored = inner
            .session_selection
            .as_ref()
            .map(|(p, m)| (p.clone(), m.clone()));
        let reuse = match (&inner.session_bundle, &stored) {
            (Some((bundle_paths, _)), _) if *bundle_paths != inner.session_paths => None,
            (Some(_), Some((stored_provider, stored_model))) => {
                let provider_ok = provider.is_none_or(|p| p == stored_provider);
                let model_ok = model.is_none_or(|m| m == stored_model);
                if provider_ok && model_ok {
                    inner.session_bundle.as_ref().map(|(_, b)| b.clone())
                } else {
                    None
                }
            }
            (Some(_), None) if provider.is_none() && model.is_none() => {
                inner.session_bundle.as_ref().map(|(_, b)| b.clone())
            }
            _ => None,
        };
        (
            inner.config.clone(),
            inner.session_paths.clone(),
            stored,
            reuse,
        )
    };
    let stored_ref = stored.as_ref().map(|(p, m)| (p.as_str(), m.as_str()));
    let (provider_id, model_id) = resolve_session_selection(&config, provider, model, stored_ref)?;
    if let Some(bundle) = reuse {
        return Ok((config, bundle, provider_id, model_id));
    }
    let (bundle, info) = assemble_for(&config, &session_paths, &provider_id, &model_id)?;
    {
        let mut inner = state.lock()?;
        inner.session_selection = Some((provider_id.clone(), model_id.clone()));
        inner.session_bundle = Some((session_paths, bundle.clone()));
        inner.session_summary = Some(info);
    }
    Ok((config, bundle, provider_id, model_id))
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

    fn named_provider(model: &str) -> wit_core::ProviderConfig {
        let mut cfg = provider("http://127.0.0.1:11434/v1", wit_core::ApiKeySource::None);
        cfg.model = model.to_string();
        cfg
    }

    fn two_provider_config() -> Config {
        let mut cfg = Config::default();
        cfg.providers
            .insert("a".to_string(), named_provider("model-a"));
        cfg.providers
            .insert("b".to_string(), named_provider("model-b"));
        cfg.default_provider = Some("a".to_string());
        cfg
    }

    fn test_state(config: Config) -> (AppState, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        let state = AppState {
            inner: Mutex::new(Inner {
                paths,
                config,
                session_paths: Vec::new(),
                pending_view: None,
                chat: None,
                session: None,
                session_selection: None,
                session_bundle: None,
                session_summary: None,
            }),
        };
        (state, dir)
    }

    fn write_sample(root: &std::path::Path) -> PathBuf {
        let file = root.join("a.txt");
        std::fs::write(&file, "hello world from sample").unwrap();
        file
    }

    #[test]
    fn selection_prefers_explicit_then_session_then_default() {
        let cfg = two_provider_config();
        // Explicit wins over everything.
        assert_eq!(
            resolve_session_selection(&cfg, Some("b"), None, Some(("a", "model-a"))).unwrap(),
            ("b".to_string(), "model-b".to_string())
        );
        // Explicit model overrides the provider default.
        assert_eq!(
            resolve_session_selection(&cfg, Some("b"), Some("custom"), Some(("a", "model-a")))
                .unwrap(),
            ("b".to_string(), "custom".to_string())
        );
        // Stored session wins over the default when nothing is explicit.
        assert_eq!(
            resolve_session_selection(&cfg, None, None, Some(("b", "model-b"))).unwrap(),
            ("b".to_string(), "model-b".to_string())
        );
        // Stored model survives when the provider is unchanged ...
        assert_eq!(
            resolve_session_selection(&cfg, None, None, Some(("b", "switched-model"))).unwrap(),
            ("b".to_string(), "switched-model".to_string())
        );
        // ... but a provider change falls back to that provider's model.
        assert_eq!(
            resolve_session_selection(&cfg, Some("b"), None, Some(("a", "switched-model")))
                .unwrap(),
            ("b".to_string(), "model-b".to_string())
        );
        // Default wins with no explicit or stored selection.
        assert_eq!(
            resolve_session_selection(&cfg, None, None, None).unwrap(),
            ("a".to_string(), "model-a".to_string())
        );
        // Unknown explicit providers are errors.
        assert!(resolve_session_selection(&cfg, Some("ghost"), None, None).is_err());
        // A stored selection pointing at a removed provider falls back.
        assert_eq!(
            resolve_session_selection(&cfg, None, None, Some(("ghost", "m"))).unwrap(),
            ("a".to_string(), "model-a".to_string())
        );
    }

    #[test]
    fn selection_errors_cover_empty_multi_and_dangling_default() {
        let empty = Config::default();
        assert!(resolve_session_selection(&empty, None, None, None).is_err());

        let mut multi = Config::default();
        multi
            .providers
            .insert("a".to_string(), named_provider("model-a"));
        multi
            .providers
            .insert("b".to_string(), named_provider("model-b"));
        assert!(resolve_session_selection(&multi, None, None, None).is_err());
        // Explicit still works without a default.
        assert_eq!(
            resolve_session_selection(&multi, Some("b"), None, None).unwrap(),
            ("b".to_string(), "model-b".to_string())
        );

        let mut dangling = two_provider_config();
        dangling.default_provider = Some("ghost".to_string());
        assert!(resolve_session_selection(&dangling, None, None, None).is_err());
    }

    #[test]
    fn single_provider_needs_no_default() {
        let mut cfg = Config::default();
        cfg.providers
            .insert("only".to_string(), named_provider("model-only"));
        assert_eq!(
            resolve_session_selection(&cfg, None, None, None).unwrap(),
            ("only".to_string(), "model-only".to_string())
        );
    }

    #[test]
    fn prepare_session_returns_a_secret_free_summary_shape() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        let info = prepare_session(&state, vec![file], None, None).unwrap();
        assert_eq!(info.provider, "a");
        assert_eq!(info.model, "model-a");
        assert_eq!(info.files, 1);
        assert!(info.total_bytes > 0);
        assert!(info.estimated_tokens > 0);
        assert!(!info.truncated);
        // The summary serializes without any file contents.
        let raw = serde_json::to_string(&info).unwrap();
        assert!(raw.contains("\"provider\":\"a\""));
        assert!(raw.contains("\"model\":\"model-a\""));
        assert!(!raw.contains("hello world from sample"));
        // Snapshot mirrors the stored summary and selection.
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.context_summary.file_count, 1);
        assert_eq!(dto.context_summary.total_bytes, info.total_bytes);
        assert_eq!(dto.context_summary.estimated_tokens, info.estimated_tokens);
        assert_eq!(dto.session_provider.as_deref(), Some("a"));
        assert_eq!(dto.session_model.as_deref(), Some("model-a"));
        assert_eq!(dto.session_paths.len(), 1);
    }

    #[test]
    fn prepare_session_honors_the_request_provider() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        // `app://request {provider: "b"}` resolves to b/model-b.
        let info = prepare_session(&state, vec![file], Some("b".to_string()), None).unwrap();
        assert_eq!(info.provider, "b");
        assert_eq!(info.model, "model-b");
    }

    #[test]
    fn set_session_provider_rebuilds_without_network() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_session(&state, vec![file], None, None).unwrap();
        let info = set_session_provider(&state, Some("b".to_string()), None).unwrap();
        assert_eq!(info.provider, "b");
        assert_eq!(info.model, "model-b");
        assert_eq!(info.files, 1);
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_provider.as_deref(), Some("b"));
        assert_eq!(dto.session_model.as_deref(), Some("model-b"));
    }

    #[test]
    fn set_session_provider_with_empty_paths_stores_selection() {
        let (state, _dir) = test_state(two_provider_config());
        let info = set_session_provider(&state, Some("b".to_string()), None).unwrap();
        assert_eq!(info.provider, "b");
        assert_eq!(info.model, "model-b");
        assert_eq!(info.files, 0);
        assert_eq!(info.total_bytes, 0);
    }

    #[test]
    fn ensure_bundle_reuses_matching_bundle_and_rebuilds_on_switch() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_session(&state, vec![file], None, None).unwrap();
        let (_, first, provider, model) = ensure_session_bundle(&state, None, None).unwrap();
        assert_eq!((provider.as_str(), model.as_str()), ("a", "model-a"));
        let (_, second, _, _) = ensure_session_bundle(&state, None, None).unwrap();
        assert_eq!(first.text, second.text);
        // Switching provider rebuilds under the new window/selection.
        let (_, _, provider, model) = ensure_session_bundle(&state, Some("b"), None).unwrap();
        assert_eq!((provider.as_str(), model.as_str()), ("b", "model-b"));
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_provider.as_deref(), Some("b"));
    }
}
