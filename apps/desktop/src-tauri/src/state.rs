//! Shared backend state for the desktop app.
//!
//! [`AppState`] owns the resolved paths, the merged [`Config`], the current
//! selection paths, an optional in-flight chat task and a pending
//! settings/setup navigation request. All config writes go through
//! [`persist_user_config`]: user layer only (the overlay is never promoted),
//! validated, saved atomically and reloaded merged, with the menu cache
//! refreshed from a locally computed key-presence map.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
use wit_core::{AppPaths, ChatMessage, ChatRole, ChatSession, Config, ContextBundle, WitError};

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
    /// Key source (`none`, `keyring` or `env:NAME`): never the key itself.
    pub api_key_source: String,
    pub context_window: Option<u32>,
    pub max_output_tokens: u32,
    /// Plain-`http` opt-in for trusted private hosts. Round-tripped so
    /// editing a corporate provider never silently drops (and then fails
    /// validation on) it.
    pub allow_insecure_http: bool,
    /// Custom request headers. Round-tripped for lossless editing;
    /// reserved/secret headers stay rejected by validation.
    pub headers: std::collections::BTreeMap<String, String>,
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
    pub package_name: String,
    pub version: Option<String>,
}

/// Full UI state returned by `get_state`. Never carries secrets.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppStateDto {
    pub providers: Vec<ProviderDto>,
    pub default_provider: Option<String>,
    /// Resolved concrete locale (`en`/`ru`/`zh-CN`).
    pub locale: String,
    /// Raw `[ui].locale` setting (`system` or a concrete locale).
    pub locale_setting: String,
    pub system_locale: String,
    pub theme: String,
    pub menu_status: MenuStatusDto,
    pub version: String,
    pub window_title: String,
    pub context_summary: ContextSummaryDto,
    pub session_paths: Vec<PathBuf>,
    pub session_provider: Option<String>,
    pub session_model: Option<String>,
    /// Context budgets and filters (mirrors `[context]`).
    pub max_files: usize,
    pub max_file_bytes: usize,
    pub max_total_bytes: usize,
    /// Per-request token cap on top of the provider window (`None` =
    /// provider-derived budget only).
    pub max_context_tokens: Option<u32>,
    pub use_gitignore: bool,
    pub skip_secret_files: bool,
    pub extra_ignore: Vec<String>,
    /// Shell-menu visibility flags (mirrors `[menu]`).
    pub menu_enabled: bool,
    pub menu_show_settings_item: bool,
    /// Nearest `.what-is-this.toml` merged into the config, if any. The
    /// overlay is read-only: saves never promote it to the user layer.
    pub project_overlay: Option<PathBuf>,
    /// Config load failure, if the backend is running degraded. Saves are
    /// refused while this is set.
    pub load_error: Option<String>,
    /// False while `load_error` is set (saves refused).
    pub config_writable: bool,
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
    /// Request id of the in-flight turn, if any. Terminal stream events for
    /// any other id are stale and must not touch the session.
    active_request_id: Option<String>,
    /// Selected `(provider, model)` for the current session. Explicit
    /// `chat_start`/`prepare_session` arguments override it; otherwise it
    /// survives across turns until a new request replaces the session.
    session_selection: Option<(String, String)>,
    /// Assembled prompt bundle plus the paths it was built from. File
    /// contents stay in memory here; the frontend only sees [`SessionInfo`].
    session_bundle: Option<(Vec<PathBuf>, ContextBundle)>,
    /// Totals mirror of the stored bundle for cheap snapshots.
    session_summary: Option<SessionInfo>,
    /// Nearest `.what-is-this.toml` merged into the in-memory config.
    project_overlay: Option<PathBuf>,
    /// Config load failure: the backend runs degraded (defaults) and every
    /// save is refused until the underlying problem is fixed.
    load_error: Option<String>,
}

/// Cached shell-menu status: `wit_shell::status()` shells out to
/// PowerShell/registry reads, so it must never run under the state mutex or
/// on every snapshot. Refreshed at most every [`MENU_CACHE_TTL_SECS`].
const MENU_CACHE_TTL_SECS: u64 = 10;

fn menu_status_dto() -> MenuStatusDto {
    let status = wit_shell::status();
    MenuStatusDto {
        installed: status.installed,
        top_level: status.top_level,
        fallback: status.fallback,
        cache_present: status.cache_present,
        package_name: status.package_name,
        version: status.version,
    }
}

/// Shared backend state: paths, merged config, session and chat task.
///
/// Clonable so Tauri async commands can move it into `spawn_blocking` and
/// background stream tasks without holding the mutex across threads.
#[derive(Debug, Clone)]
pub struct AppState {
    inner: Arc<Mutex<Inner>>,
    menu_status: Arc<Mutex<Option<(MenuStatusDto, Instant)>>>,
}

impl AppState {
    /// Clone the shared handle for `spawn_blocking`/background tasks.
    #[must_use]
    pub fn clone_handle(&self) -> Self {
        self.clone()
    }

    /// Discover paths and load the merged config (missing file means
    /// defaults). Never fails: a discovery or load error is captured in
    /// `load_error` with the discovered (or tempdir-based) paths kept, so a
    /// degraded backend can never write `.\config.toml` and every save is
    /// refused until the problem is fixed.
    #[must_use]
    pub fn load() -> Self {
        match Self::try_load() {
            Ok(state) => state,
            Err((paths, message)) => Self::degraded(paths, message),
        }
    }

    fn try_load() -> Result<Self, (AppPaths, String)> {
        let paths = AppPaths::discover().map_err(|e| {
            let fallback = AppPaths::with_roots(
                std::env::temp_dir().join("what-is-this"),
                std::env::temp_dir().join("what-is-this-cache"),
            );
            (fallback, sanitize_error(&e))
        })?;
        let cwd = std::env::current_dir().unwrap_or_else(|_| paths.config_dir.clone());
        match Config::load(&paths, &cwd) {
            Ok(loaded) => Ok(Self::with_config(
                paths,
                loaded.config,
                loaded.project_path,
                None,
            )),
            Err(e) => Err((paths, sanitize_error(&e))),
        }
    }

    fn with_config(
        paths: AppPaths,
        config: Config,
        project_overlay: Option<PathBuf>,
        load_error: Option<String>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                paths,
                config,
                session_paths: Vec::new(),
                pending_view: None,
                chat: None,
                session: None,
                active_request_id: None,
                session_selection: None,
                session_bundle: None,
                session_summary: None,
                project_overlay,
                load_error,
            })),
            menu_status: Arc::new(Mutex::new(None)),
        }
    }

    fn degraded(paths: AppPaths, message: String) -> Self {
        Self::with_config(paths, Config::default(), None, Some(message))
    }

    /// Fallback state with default config when path discovery fails.
    ///
    /// Roots live under the OS temp dir (never `"."`), so even a degraded
    /// backend cannot create `.\config.toml`; saves are refused anyway.
    #[must_use]
    pub fn load_fallback() -> Self {
        Self::degraded(
            AppPaths::with_roots(
                std::env::temp_dir().join("what-is-this"),
                std::env::temp_dir().join("what-is-this-cache"),
            ),
            "path discovery failed; running with defaults".to_string(),
        )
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

/// Never the key itself.
fn api_key_source_name(source: &wit_core::ApiKeySource) -> String {
    use wit_core::ApiKeySource;
    match source {
        ApiKeySource::None => "none".to_string(),
        ApiKeySource::Keyring => "keyring".to_string(),
        ApiKeySource::Env(name) => format!("env:{name}"),
    }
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
        api_key_source: api_key_source_name(&cfg.api_key),
        context_window: cfg.context_window,
        max_output_tokens: cfg.max_output_tokens,
        allow_insecure_http: cfg.allow_insecure_http,
        headers: cfg.headers.clone(),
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

/// Validate `config`, dry-run the menu-cache size, save atomically to the
/// user file, reload the merged config and refresh the menu cache. The
/// project overlay is never promoted: only the user layer is written.
///
/// The menu-cache write is best-effort: a failure is logged as a warning and
/// the save still succeeds.
pub fn persist_user_config(paths: &AppPaths, config: &Config) -> wit_core::Result<Config> {
    config.validate()?;
    // Dry run the menu cache before touching the disk: an oversized cache
    // fails the save instead of half-applying it.
    let presence = wit_core::menu::key_presence(config, keyring_disabled());
    let cache = wit_core::menu::build_menu_cache(config, &presence);
    let raw = serde_json::to_string_pretty(&cache)?;
    if raw.len() > wit_core::menu::MAX_MENU_CACHE_BYTES {
        return Err(WitError::Config(format!(
            "menu cache would exceed 64 KiB ({} bytes); remove providers",
            raw.len()
        )));
    }
    config.save(&paths.config_file())?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| paths.config_dir.clone());
    let loaded = Config::load(paths, &cwd)?;
    loaded.config.validate()?;
    // Shared key-presence policy; the seam flag keeps CI/test runs off the
    // real keychain exactly like the CLI.
    let merged_presence = wit_core::menu::key_presence(&loaded.config, keyring_disabled());
    if let Err(e) = wit_core::write_menu_cache(paths, &loaded.config, &merged_presence) {
        eprintln!("warning: menu cache refresh failed: {}", sanitize_error(&e));
    }
    Ok(loaded.config)
}

/// Localized window title for a configured locale (`system` resolves first).
#[must_use]
pub fn window_title_for(locale: &str) -> String {
    match wit_core::resolve_locale(locale) {
        "ru" => "Что это?",
        "zh-CN" => "这是什么？",
        _ => "What is this?",
    }
    .to_string()
}

/// Build the secret-free [`AppStateDto`] snapshot. Takes (consumes) any
/// pending settings/setup navigation exactly once.
///
/// Only a short lock is held to clone the config and session fields; the
/// keychain-backed key presence and the shell-menu probe run after the lock
/// is released, so a slow OS keychain or PowerShell can never stall other
/// commands waiting on the mutex. Menu status is cached for
/// [`MENU_CACHE_TTL_SECS`].
pub fn snapshot(state: &AppState) -> Result<AppStateDto, String> {
    struct SnapData {
        config: Config,
        session_paths: Vec<PathBuf>,
        session_selection: Option<(String, String)>,
        session_summary: Option<SessionInfo>,
        project_overlay: Option<PathBuf>,
        load_error: Option<String>,
        pending_view: Option<PendingView>,
    }
    let data = {
        let mut inner = state.lock()?;
        SnapData {
            config: inner.config.clone(),
            session_paths: inner.session_paths.clone(),
            session_selection: inner.session_selection.clone(),
            session_summary: inner.session_summary.clone(),
            project_overlay: inner.project_overlay.clone(),
            load_error: inner.load_error.clone(),
            pending_view: inner.pending_view.take(),
        }
    };
    let presence = wit_core::menu::key_presence(&data.config, keyring_disabled());
    let menu_status = cached_menu_status(state);
    let mut providers: Vec<ProviderDto> = data
        .config
        .providers
        .iter()
        .map(|(id, cfg)| provider_dto(id, cfg, presence.get(id).copied().unwrap_or(false)))
        .collect();
    providers.sort_by(|a, b| a.id.cmp(&b.id));
    let locale = wit_core::resolve_locale(&data.config.ui.locale).to_string();
    let system_locale = wit_core::system_locale().to_string();
    let (session_provider, session_model) = match &data.session_selection {
        Some((provider, model)) => (Some(provider.clone()), Some(model.clone())),
        None => (None, None),
    };
    let context_summary = data.session_summary.clone().map_or(
        ContextSummaryDto {
            file_count: data.session_paths.len(),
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
        default_provider: data.config.default_provider.clone(),
        locale: locale.clone(),
        locale_setting: data.config.ui.locale.clone(),
        system_locale,
        theme: data.config.ui.theme.clone(),
        menu_status,
        version: env!("CARGO_PKG_VERSION").to_string(),
        window_title: window_title_for(&locale),
        context_summary,
        session_paths: data.session_paths,
        session_provider,
        session_model,
        max_files: data.config.context.max_files,
        max_file_bytes: data.config.context.max_file_bytes,
        max_total_bytes: data.config.context.max_total_bytes,
        max_context_tokens: data.config.context.max_context_tokens,
        use_gitignore: data.config.context.use_gitignore,
        skip_secret_files: data.config.context.skip_secret_files,
        extra_ignore: data.config.context.extra_ignore.clone(),
        menu_enabled: data.config.menu.enabled,
        menu_show_settings_item: data.config.menu.show_settings_item,
        project_overlay: data.project_overlay,
        load_error: data.load_error.clone(),
        config_writable: data.load_error.is_none(),
        pending_view: data.pending_view,
    })
}

/// Shell-menu status with a short TTL so snapshots never shell out to
/// PowerShell/registry on every call.
fn cached_menu_status(state: &AppState) -> MenuStatusDto {
    {
        let guard = state.menu_status.lock();
        if let Ok(cached) = guard
            && let Some((status, at)) = cached.as_ref()
            && at.elapsed().as_secs() < MENU_CACHE_TTL_SECS
        {
            return status.clone();
        }
    }
    let status = menu_status_dto();
    if let Ok(mut guard) = state.menu_status.lock() {
        *guard = Some((status.clone(), Instant::now()));
    }
    status
}

/// Forget the cached menu status so the next snapshot re-probes.
pub fn invalidate_menu_status(state: &AppState) {
    if let Ok(mut guard) = state.menu_status.lock() {
        *guard = None;
    }
}

/// Best-effort menu-cache refresh from the current merged config. Never
/// fails: errors are logged as warnings.
///
/// The config and paths are cloned under a short lock; the keychain-backed
/// key presence and the cache write run after the lock is released, so a
/// slow OS keychain can never stall other commands waiting on the mutex.
pub fn refresh_menu_cache(state: &AppState) {
    let (paths, config) = match state.lock() {
        Ok(inner) => (inner.paths.clone(), inner.config.clone()),
        Err(e) => {
            eprintln!("warning: menu cache refresh skipped: {e}");
            return;
        }
    };
    let presence = wit_core::menu::key_presence(&config, keyring_disabled());
    if let Err(e) = wit_core::write_menu_cache(&paths, &config, &presence) {
        eprintln!("warning: menu cache refresh failed: {}", sanitize_error(&e));
    }
    // Keep the classic-menu fallback label in sync with the cache locale.
    let _ = wit_shell::refresh_fallback_title(&paths);
}

/// Resolved concrete UI locale without touching the keychain or the shell:
/// a short lock plus process-OS lookup only. Use for the native window
/// title instead of a full [`snapshot`].
#[must_use]
pub fn current_locale(state: &AppState) -> String {
    let raw = state
        .lock()
        .map(|inner| inner.config.ui.locale.clone())
        .unwrap_or_else(|_| "system".to_string());
    wit_core::resolve_locale(&raw).to_string()
}

/// Replace the stored session paths, abort any in-flight chat and clear the
/// stored session, bundle and selection. New requests replace the current
/// session.
pub fn replace_session(state: &AppState, paths: Vec<PathBuf>) -> Result<(), String> {
    let mut inner = state.lock()?;
    abort_chat_locked(&mut inner);
    inner.session = None;
    inner.session_selection = None;
    inner.session_bundle = None;
    inner.session_summary = None;
    inner.session_paths = paths;
    Ok(())
}

/// Store a launch request's paths plus its requested provider without any
/// file IO: the selection (provider + that provider's configured model) is
/// resolved and kept, so a cold-start `get_state` already exposes it and the
/// frontend can prepare the bundle for it. An unknown provider leaves the
/// selection empty (the frontend falls back to the default and surfaces the
/// prepare error).
pub fn apply_launch_selection(
    state: &AppState,
    paths: Vec<PathBuf>,
    provider: Option<String>,
) -> Result<(), String> {
    replace_session(state, paths)?;
    if let Some(id) = provider {
        let config = state.lock()?.config.clone();
        if let Ok((provider_id, model_id)) =
            resolve_session_selection(&config, Some(&id), None, None)
        {
            state.lock()?.session_selection = Some((provider_id, model_id));
        }
    }
    Ok(())
}

/// Clear the conversation (stored multi-turn session) but keep the context
/// bundle, selection and paths, so a new chat starts fresh over the same
/// files.
pub fn clear_conversation(state: &AppState) -> Result<(), String> {
    let mut inner = state.lock()?;
    abort_chat_locked(&mut inner);
    inner.session = None;
    Ok(())
}

/// Drop the tail of the stored multi-turn session so the same prompt can be
/// re-asked (Retry/Regenerate). With `include_reply` the completed assistant
/// reply and its user prompt are removed; without it only a trailing user
/// prompt that never received a reply (failed/abandoned turn) is removed, so
/// a completed exchange is never touched. Returns `true` when anything was
/// dropped; a no-op when no session is stored or nothing matches.
pub fn pop_last_turn(state: &AppState, include_reply: bool) -> Result<bool, String> {
    let mut inner = state.lock()?;
    let Some(session) = inner.session.as_mut() else {
        return Ok(false);
    };
    let mut dropped = false;
    if include_reply
        && session
            .messages
            .last()
            .is_some_and(|m| m.role == ChatRole::Assistant)
    {
        session.messages.pop();
        dropped = true;
    }
    if session
        .messages
        .last()
        .is_some_and(|m| m.role == ChatRole::User)
    {
        session.messages.pop();
        dropped = true;
    }
    Ok(dropped)
}

fn abort_chat_locked(inner: &mut Inner) {
    if let Some(handle) = inner.chat.take() {
        handle.abort();
    }
    inner.active_request_id = None;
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

/// Mark `request_id` as the in-flight turn.
pub fn set_active_request(state: &AppState, request_id: String) -> Result<(), String> {
    state.lock()?.active_request_id = Some(request_id);
    Ok(())
}

/// Start a turn over `bundle`: reuse the stored multi-turn session when it
/// targets the same provider/model and was built from identical bundle text,
/// otherwise start a new session (the opening messages carry the context
/// exactly once). The user prompt is appended; the returned messages are
/// what the provider call sends. The caller must have set the active
/// request id first.
pub fn begin_turn(
    state: &AppState,
    bundle: &ContextBundle,
    prompt: &str,
    provider_id: &str,
    model_id: &str,
) -> Result<Vec<ChatMessage>, String> {
    let mut inner = state.lock()?;
    let reuse = match (&inner.session, &inner.session_bundle) {
        (Some(session), Some((_, stored))) => {
            session.provider_id == provider_id
                && session.model == model_id
                && stored.text == bundle.text
        }
        _ => false,
    };
    if reuse {
        let session = inner.session.as_mut().expect("session checked above");
        session.push_user(prompt);
        Ok(session.messages().to_vec())
    } else {
        let messages = wit_core::build_messages(bundle, prompt);
        inner.session = Some(ChatSession::new(provider_id, model_id, messages.clone()));
        Ok(messages)
    }
}

/// Finish a turn: append the full assistant text when `request_id` is still
/// the active turn. Stale completions (a newer turn replaced this one) leave
/// the session untouched.
pub fn complete_turn(state: &AppState, request_id: &str, text: String) {
    if let Ok(mut inner) = state.inner.lock()
        && inner.active_request_id.as_deref() == Some(request_id)
    {
        if let Some(session) = inner.session.as_mut() {
            session.push_assistant(text);
        }
        inner.active_request_id = None;
    }
}

/// Fail a turn: clear the active marker without touching the transcript.
pub fn fail_turn(state: &AppState, request_id: &str) {
    if let Ok(mut inner) = state.inner.lock()
        && inner.active_request_id.as_deref() == Some(request_id)
    {
        inner.active_request_id = None;
    }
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
/// return the summary (never the bundle text). Aborts any in-flight chat
/// first: a new request replaces the current session. No network.
pub fn prepare_session(
    state: &AppState,
    paths: Vec<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
) -> Result<SessionInfo, String> {
    {
        let mut inner = state.lock()?;
        abort_chat_locked(&mut inner);
    }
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
/// session paths (replace semantics). Aborts any in-flight chat first. No
/// network.
pub fn set_session_provider(
    state: &AppState,
    provider: Option<String>,
    model: Option<String>,
) -> Result<SessionInfo, String> {
    {
        let mut inner = state.lock()?;
        abort_chat_locked(&mut inner);
    }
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
///
/// Refused while the backend runs degraded (`load_error` is set): writing
/// then could target a fallback root instead of the real config file.
pub fn mutate_user_config(
    state: &AppState,
    mutate: impl FnOnce(&mut Config) -> wit_core::Result<()>,
) -> Result<(), String> {
    let (paths, degraded) = {
        let inner = state.lock()?;
        (inner.paths.clone(), inner.load_error.clone())
    };
    if let Some(message) = degraded {
        return Err(format!("configuration is not writable: {message}"));
    }
    let mut user = load_user_config(&paths).map_err(|e| sanitize_error(&e))?;
    mutate(&mut user).map_err(|e| sanitize_error(&e))?;
    let merged = persist_user_config(&paths, &user).map_err(|e| sanitize_error(&e))?;
    let mut inner = state.lock()?;
    let cwd = std::env::current_dir().unwrap_or_else(|_| inner.paths.config_dir.clone());
    inner.project_overlay = Config::load(&inner.paths, &cwd)
        .map(|loaded| loaded.project_path)
        .unwrap_or(None);
    inner.config = merged;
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
        assert_eq!(dto.api_key_source, "env:WIT_TEST_KEY");
        let raw = serde_json::to_string(&dto).unwrap();
        // The source name is config, not a secret; no secret field or
        // value ever crosses into the webview.
        assert!(raw.contains("env:WIT_TEST_KEY"));
        assert!(!raw.contains("secret"));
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
        let state = AppState::with_config(paths, config, None, None);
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

    #[test]
    fn multi_turn_reuses_the_session_and_keeps_one_context_copy() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_session(&state, vec![file.clone()], None, None).unwrap();
        let (_, bundle, provider_id, model_id) = ensure_session_bundle(&state, None, None).unwrap();
        // Turn 1: opening messages (system, system+context, user).
        set_active_request(&state, "r1".to_string()).unwrap();
        let first = begin_turn(&state, &bundle, "first question", &provider_id, &model_id).unwrap();
        assert_eq!(first.len(), 3);
        complete_turn(&state, "r1", "first answer".to_string());
        // Turn 2: the context is not repeated, history is retained.
        set_active_request(&state, "r2".to_string()).unwrap();
        let second =
            begin_turn(&state, &bundle, "second question", &provider_id, &model_id).unwrap();
        assert_eq!(second.len(), 5);
        assert_eq!(second[3].content, "first answer");
        assert_eq!(second[4].content, "second question");
        let context_hits = second
            .iter()
            .filter(|m| m.content.contains("hello world from sample"))
            .count();
        assert_eq!(context_hits, 1);
        complete_turn(&state, "r2", "second answer".to_string());
        // A stale completion for an older request leaves the session alone.
        complete_turn(&state, "r1", "stale text".to_string());
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 6);
        // A new request clears the conversation: the next turn starts fresh.
        replace_session(&state, vec![file]).unwrap();
        let next_paths = state.lock().unwrap().session_paths.clone();
        prepare_session(&state, next_paths, None, None).unwrap();
        let (_, fresh_bundle, _, _) = ensure_session_bundle(&state, None, None).unwrap();
        set_active_request(&state, "r3".to_string()).unwrap();
        let third = begin_turn(&state, &fresh_bundle, "new session", "a", "model-a").unwrap();
        assert_eq!(third.len(), 3);
    }

    #[test]
    fn clear_conversation_keeps_the_bundle_but_drops_history() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_session(&state, vec![file], None, None).unwrap();
        let (_, bundle, provider_id, model_id) = ensure_session_bundle(&state, None, None).unwrap();
        set_active_request(&state, "r1".to_string()).unwrap();
        begin_turn(&state, &bundle, "q", &provider_id, &model_id).unwrap();
        complete_turn(&state, "r1", "a".to_string());
        clear_conversation(&state).unwrap();
        // History is gone but paths/bundle/summary survive for the next chat.
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_paths.len(), 1);
        assert_eq!(dto.session_provider.as_deref(), Some("a"));
        assert_eq!(dto.context_summary.file_count, 1);
        set_active_request(&state, "r2".to_string()).unwrap();
        let next = begin_turn(&state, &bundle, "fresh", &provider_id, &model_id).unwrap();
        assert_eq!(next.len(), 3);
    }

    #[test]
    fn overlay_is_merged_but_never_promoted_to_the_user_layer() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("cfg");
        let cache_dir = dir.path().join("cache");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, cache_dir);
        // User layer: provider "a" with 111-byte file budget.
        let mut user = Config::default();
        user.providers.insert(
            "a".to_string(),
            provider("http://127.0.0.1:11434/v1", wit_core::ApiKeySource::None),
        );
        user.context.max_file_bytes = 111;
        persist_user_config(&paths, &user).unwrap();
        // Project overlay tightens the budget and tunes the existing
        // provider "a" (model/budgets only: endpoints and keys are
        // user-level, and a project may not define new providers).
        let work = tempfile::tempdir().unwrap();
        std::fs::write(
            work.path().join(".what-is-this.toml"),
            "[context]\nmax_file_bytes = 99\n[providers.a]\nmodel = \"model-overlay\"\ncontext_window = 64000\n",
        )
        .unwrap();
        let loaded = Config::load(&paths, work.path()).unwrap();
        assert_eq!(loaded.config.context.max_file_bytes, 99);
        let a = &loaded.config.providers["a"];
        assert_eq!(a.model, "model-overlay");
        assert_eq!(a.context_window, Some(64_000));
        // The endpoint and key stay user-level.
        assert_eq!(a.base_url, "http://127.0.0.1:11434/v1");
        assert_eq!(a.api_key, wit_core::ApiKeySource::None);
        let expected_overlay = work.path().join(".what-is-this.toml");
        assert_eq!(
            loaded.project_path.as_deref(),
            Some(expected_overlay.as_path()),
        );
        // A settings-size mutation reloads merged but writes the user layer
        // only: the overlay values never land in config.toml. The DTO
        // discloses the overlay path and the merged budget.
        let state = AppState::with_config(paths.clone(), loaded.config, loaded.project_path, None);
        let before = snapshot(&state).unwrap();
        assert_eq!(
            before.project_overlay.as_deref(),
            Some(expected_overlay.as_path()),
        );
        assert_eq!(before.max_file_bytes, 99);
        mutate_user_config(&state, |cfg| {
            cfg.ui.theme = "dark".to_string();
            Ok(())
        })
        .unwrap();
        let raw = std::fs::read_to_string(paths.config_file()).unwrap();
        let back: Config = toml::from_str(&raw).unwrap();
        assert_eq!(back.context.max_file_bytes, 111);
        assert_eq!(back.providers["a"].model, "model");
        assert_eq!(back.providers["a"].context_window, None);
        assert_eq!(back.ui.theme, "dark");
        // ... while the theme change landed in the user layer (asserted
        // above) and the pre-save merged config honored the overlay
        // (max_file_bytes 99 asserted above).
    }

    #[test]
    fn saves_are_refused_while_degraded() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        let state = AppState::with_config(paths, Config::default(), None, Some("boom".to_string()));
        let dto = snapshot(&state).unwrap();
        assert!(!dto.config_writable);
        assert_eq!(dto.load_error.as_deref(), Some("boom"));
        assert!(mutate_user_config(&state, |_| Ok(())).is_err());
        // Degraded roots never point at ".".
        assert_ne!(
            state.lock().unwrap().paths.config_file(),
            PathBuf::from(".").join("config.toml"),
        );
    }

    #[test]
    fn fallback_roots_never_point_at_the_cwd() {
        let state = AppState::load_fallback();
        let file = state.lock().unwrap().paths.config_file();
        assert!(file.is_absolute());
        assert!(!file.starts_with(PathBuf::from(".")));
        assert!(snapshot(&state).unwrap().load_error.is_some());
    }

    #[test]
    fn window_title_is_localized_per_concrete_locale() {
        assert_eq!(window_title_for("en"), "What is this?");
        assert_eq!(window_title_for("ru"), "Что это?");
        assert_eq!(window_title_for("zh-CN"), "这是什么？");
        assert_eq!(
            window_title_for("system"),
            window_title_for(wit_core::system_locale())
        );
    }

    #[test]
    fn oversized_menu_cache_fails_before_any_write() {
        let dir = tempfile::tempdir().unwrap();
        let config_dir = dir.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, dir.path().join("cache"));
        // Enough providers to overflow the 64 KiB menu cache.
        let mut cfg = Config::default();
        for i in 0..1500 {
            let mut p = provider("http://127.0.0.1:11434/v1", wit_core::ApiKeySource::None);
            p.label = format!("provider number {i} with a fairly long label");
            p.model = format!("model-{i}-with-a-long-name");
            cfg.providers.insert(format!("p{i:04}"), p);
        }
        assert!(persist_user_config(&paths, &cfg).is_err());
        assert!(!paths.config_file().exists());
    }

    #[test]
    fn launch_selection_persists_the_requested_provider() {
        // Menu → app cold start: the request provider (and its configured
        // model) is stored synchronously, so `get_state` exposes it before
        // any bundle is prepared.
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        apply_launch_selection(&state, vec![file], Some("b".to_string())).unwrap();
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_paths.len(), 1);
        assert_eq!(dto.session_provider.as_deref(), Some("b"));
        assert_eq!(dto.session_model.as_deref(), Some("model-b"));
        // No summary yet: the frontend prepares the bundle on mount.
        assert_eq!(dto.context_summary.file_count, 1);
        assert_eq!(dto.context_summary.total_bytes, 0);
        // Unknown providers leave the selection empty instead of failing:
        // the frontend falls back to the default.
        apply_launch_selection(&state, Vec::new(), Some("ghost".to_string())).unwrap();
        let dto = snapshot(&state).unwrap();
        assert!(dto.session_provider.is_none());
        assert!(dto.session_paths.is_empty());
        // And no provider at all keeps the default path working.
        apply_launch_selection(&state, Vec::new(), None).unwrap();
        let dto = snapshot(&state).unwrap();
        assert!(dto.session_provider.is_none());
    }

    #[test]
    fn current_locale_needs_no_keychain_or_shell() {
        let (state, _dir) = test_state(two_provider_config());
        // Default config is `system`: resolves through the OS locale.
        assert!(["en", "ru", "zh-CN"].contains(&current_locale(&state).as_str()));
    }

    #[test]
    fn provider_dto_round_trips_insecure_flag_and_headers() {
        let mut cfg = provider(
            "http://gateway.corp.example/v1",
            wit_core::ApiKeySource::Env("CORP_KEY".to_string()),
        );
        cfg.allow_insecure_http = true;
        cfg.headers
            .insert("X-Tenant".to_string(), "acme".to_string());
        let dto = provider_dto("corp", &cfg, true);
        assert!(dto.allow_insecure_http);
        assert_eq!(
            dto.headers.get("X-Tenant").map(String::as_str),
            Some("acme")
        );
        let raw = serde_json::to_string(&dto).unwrap();
        assert!(raw.contains("allowInsecureHttp"));
        assert!(!raw.contains("secret"));
    }

    #[test]
    fn snapshot_exposes_the_context_token_cap() {
        let mut cfg = two_provider_config();
        cfg.context.max_context_tokens = Some(8192);
        let (state, _dir) = test_state(cfg);
        assert_eq!(snapshot(&state).unwrap().max_context_tokens, Some(8192));
    }

    #[test]
    fn pop_last_turn_supports_retry_and_regenerate() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_session(&state, vec![file], None, None).unwrap();
        // No session yet: a pop is a no-op.
        assert!(!pop_last_turn(&state, false).unwrap());
        assert!(!pop_last_turn(&state, true).unwrap());
        let (_, bundle, provider_id, model_id) = ensure_session_bundle(&state, None, None).unwrap();
        // Completed turn 1: [sys, ctx, user, assistant].
        set_active_request(&state, "r1".to_string()).unwrap();
        begin_turn(&state, &bundle, "q1", &provider_id, &model_id).unwrap();
        complete_turn(&state, "r1", "a1".to_string());
        // Retry never touches a completed exchange (tail is the assistant).
        assert!(!pop_last_turn(&state, false).unwrap());
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 4);
        // A failed turn leaves the orphan user prompt behind (no assistant).
        set_active_request(&state, "r2".to_string()).unwrap();
        begin_turn(&state, &bundle, "q2", &provider_id, &model_id).unwrap();
        // Regenerate on the orphan drops only the user prompt.
        assert!(pop_last_turn(&state, true).unwrap());
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 4);
        assert_eq!(stored.messages().last().unwrap().content, "a1");
        // Retry drops exactly that orphan user prompt.
        set_active_request(&state, "r3".to_string()).unwrap();
        begin_turn(&state, &bundle, "q2 again", &provider_id, &model_id).unwrap();
        assert!(pop_last_turn(&state, false).unwrap());
        // Regenerate removes the completed reply plus its prompt.
        set_active_request(&state, "r4".to_string()).unwrap();
        begin_turn(&state, &bundle, "q2 final", &provider_id, &model_id).unwrap();
        complete_turn(&state, "r4", "a2".to_string());
        assert!(pop_last_turn(&state, true).unwrap());
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 4);
        assert_eq!(stored.messages().last().unwrap().content, "a1");
    }
}
