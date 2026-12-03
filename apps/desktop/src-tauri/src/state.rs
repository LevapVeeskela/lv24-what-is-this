//! Shared backend state for the desktop app.
//!
//! [`AppState`] owns the resolved paths, the merged [`Config`], the
//! user-layer [`Config`] the Settings/provider editors are built from, the
//! current selection paths, an optional in-flight chat task and a pending
//! settings/setup navigation request. All config writes go through
//! [`persist_user_config`]: user layer only (the overlay is never promoted),
//! validated, saved atomically (capped) and reloaded merged, with the menu
//! cache refreshed from a locally computed key-presence map. An invalid
//! project overlay is reported as [`AppStateDto::project_overlay_error`] and
//! the app keeps running on the user layer instead of degrading to
//! read-only.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use serde::{Deserialize, Serialize};
#[cfg(test)]
use wit_core::ChatMessage;
use wit_core::{AppPaths, ChatRole, ChatSession, Config, ContextBundle, WitError};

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
    /// Identifies the assembled bundle, independent of chat-turn epochs.
    #[serde(default)]
    pub context_revision: Option<String>,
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
    #[serde(default)]
    pub truncated: bool,
    #[serde(default)]
    pub context_revision: Option<String>,
}

/// One bounded page of secret-free per-file accounting.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContextFilesPage {
    pub offset: usize,
    pub total: usize,
    pub files: Vec<wit_core::ContextFile>,
}

const CONTEXT_PAGE_SIZE: usize = 100;

/// Read the immutable accounting of the exact prepared bundle. A stale
/// WebView request must not read the newly selected bundle's metadata.
pub fn context_files_page(
    state: &AppState,
    revision: &str,
    offset: usize,
) -> Result<ContextFilesPage, String> {
    let inner = state.lock()?;
    if inner
        .session_summary
        .as_ref()
        .and_then(|info| info.context_revision.as_deref())
        != Some(revision)
    {
        return Err("context selection changed; reload file details".to_string());
    }
    let (_, bundle) = inner
        .session_bundle
        .as_ref()
        .ok_or_else(|| "no prepared context".to_string())?;
    let total = bundle.files.len();
    let offset = offset.min(total);
    let end = offset.saturating_add(CONTEXT_PAGE_SIZE).min(total);
    Ok(ContextFilesPage {
        offset,
        total,
        files: bundle.files[offset..end].to_vec(),
    })
}

/// Secret-free menu status for the webview.
///
/// Beyond "is anything installed", this carries the health of the menu wiring
/// so Settings can warn about a registered-but-broken top-level package or a
/// failed package probe instead of showing a plain "installed".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuStatusDto {
    pub installed: bool,
    pub top_level: bool,
    /// False when the package probe itself failed: `top_level` is then
    /// "unknown", not "absent" (a failed `Get-AppxPackage` is not proof that
    /// no package is registered).
    pub top_level_known: bool,
    /// Sanitized, capped probe failure; `None` when the probe answered.
    pub probe_error: Option<String>,
    pub fallback: bool,
    /// Why the core fallback verbs are registered but unusable (missing
    /// command target). Capped/sanitized like `probeError`.
    pub fallback_broken: Option<String>,
    /// The additive `Directory\Background` fallback verb is present.
    pub background: bool,
    /// Why the background verb is registered but unusable.
    pub fallback_background_broken: Option<String>,
    /// Health of the registered top-level payload: the menu DLL exists and
    /// matches the expected architecture/version (`None` = no package).
    pub external_location_valid: Option<bool>,
    /// Why a registered top-level menu is unusable, when
    /// [`Self::external_location_valid`] is `Some(false)`.
    pub external_location_detail: Option<String>,
    pub cache_present: bool,
    pub package_name: String,
    pub version: Option<String>,
}

/// Secret-free user-layer config for the Settings draft.
///
/// Mirrors the layered part of [`AppStateDto`] as stored in the user file:
/// the project overlay is never merged in, so saving a form built from this
/// value can never promote overlay overrides (review M2). Field names match
/// [`AppStateDto`] except the raw locale, which is `locale` here because
/// there is no resolved counterpart in the user layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UserConfigDto {
    /// User-layer providers: the provider editor must start from these, not
    /// from the merged list, or it would persist overlay model/budget
    /// overrides on save.
    pub providers: Vec<ProviderDto>,
    pub default_provider: Option<String>,
    /// Raw `[ui].locale` setting (`system` or a concrete locale).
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
    /// Set when a project overlay existed but was refused: the app runs on
    /// the user layer only and stays writable. Secret-free (no TOML
    /// snippet), so it can be shown verbatim.
    pub project_overlay_error: Option<String>,
    /// User-layer values the Settings/provider editors must start from.
    pub user_config: UserConfigDto,
    /// Config load failure that is **not** an overlay problem, if the
    /// backend is running degraded. Saves are refused while this is set.
    pub load_error: Option<String>,
    /// False while `load_error` is set (saves refused).
    pub config_writable: bool,
    pub pending_view: Option<PendingView>,
}

/// Mutable backend state behind [`AppState`].
#[derive(Debug)]
struct Inner {
    paths: AppPaths,
    /// Directory the project overlay was discovered from at startup. Reloads
    /// (saves) reuse it so a changed process cwd cannot silently drop (or
    /// resurrect) an overlay.
    cwd: PathBuf,
    /// Merged config (user file + project overlay) actually in effect.
    config: Config,
    /// User-layer config only: the base Settings and provider edits are
    /// built from, so a save can never promote an overlay value.
    user_config: Config,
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
    /// Refused project overlay (parse/merge failure). The app runs on the
    /// user layer; `load_error` stays reserved for user-config failures.
    project_overlay_error: Option<String>,
    /// Monotonic session-replacement counter. Every launch replacement and
    /// every `prepare_session` reserves the next value; a prepare only
    /// stores its bundle when its epoch is still current (review MF-2).
    prepare_epoch: u64,
    /// Epochs handed out with `app://request` replacements (oldest first).
    /// A prepare that echoes one of these but not the newest is stale; ids
    /// this backend never issued are ignored instead of guessed.
    launch_epochs: Vec<u64>,
    /// Config load failure: the backend runs degraded (defaults) and every
    /// save is refused until the underlying problem is fixed. Never set for
    /// an overlay-only failure (that is `project_overlay_error`).
    load_error: Option<String>,
}

/// Cached shell-menu status: `wit_shell` shells out to PowerShell/registry
/// reads, so it must never run under the state mutex or on every snapshot.
/// Refreshed at most every [`MENU_CACHE_TTL_SECS`].
const MENU_CACHE_TTL_SECS: u64 = 10;

/// Cap for a one-line, secret-free diagnostic (probe/overlay errors).
fn capped_line(raw: &str) -> String {
    const MAX_CHARS: usize = 300;
    let first = raw.lines().next().unwrap_or_default().trim();
    let mut detail: String = first.chars().take(MAX_CHARS).collect();
    if first.chars().count() > MAX_CHARS {
        detail.push('…');
    }
    detail
}

/// Sanitize a core error into a one-line, capped detail.
fn capped_detail(err: &WitError) -> String {
    capped_line(&sanitize_error(err))
}

/// Probe the menu health and build the secret-free DTO.
///
/// The probe is tri-state in `wit-shell`: `top_level_probe == Unknown` (a
/// failed/timed-out PowerShell) must not read as "no package registered", so
/// it is carried as `topLevelKnown: false` plus the probe detail.
fn menu_status_dto(paths: &AppPaths) -> MenuStatusDto {
    let status = wit_shell::status_for(paths);
    let top_level_known = status.top_level_probe != wit_shell::PackageProbeState::Unknown;
    MenuStatusDto {
        installed: status.installed,
        top_level: status.top_level,
        top_level_known,
        probe_error: status
            .top_level_probe_error
            .map(|error| capped_line(&error)),
        fallback: status.fallback,
        fallback_broken: status.fallback_broken.map(|error| capped_line(&error)),
        background: status.fallback_background,
        fallback_background_broken: status
            .fallback_background_broken
            .map(|error| capped_line(&error)),
        external_location_valid: status.external_location_valid,
        external_location_detail: status.external_location_detail,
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
    /// Serializes user-config read-modify-write cycles: a second save must
    /// load the file written by the first, not a stale snapshot (review F4).
    config_write: Arc<Mutex<()>>,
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
        match load_layers(&paths, &cwd) {
            Ok(loaded) => Ok(Self::with_config(
                paths,
                cwd,
                loaded.user_config,
                loaded.config,
                loaded.project_overlay,
                loaded.project_overlay_error,
                None,
            )),
            Err(e) => Err((paths, sanitize_error(&e))),
        }
    }

    fn with_config(
        paths: AppPaths,
        cwd: PathBuf,
        user_config: Config,
        config: Config,
        project_overlay: Option<PathBuf>,
        project_overlay_error: Option<String>,
        load_error: Option<String>,
    ) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Inner {
                paths,
                cwd,
                config,
                user_config,
                session_paths: Vec::new(),
                pending_view: None,
                chat: None,
                session: None,
                active_request_id: None,
                session_selection: None,
                session_bundle: None,
                session_summary: None,
                project_overlay,
                project_overlay_error,
                prepare_epoch: 0,
                launch_epochs: Vec::new(),
                load_error,
            })),
            menu_status: Arc::new(Mutex::new(None)),
            config_write: Arc::new(Mutex::new(())),
        }
    }

    fn degraded(paths: AppPaths, message: String) -> Self {
        Self::with_config(
            paths.clone(),
            paths.config_dir,
            Config::default(),
            Config::default(),
            None,
            None,
            Some(message),
        )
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

/// Map a provider map to sorted, secret-free DTOs using one key-presence
/// map. The user and merged layers share provider ids (an overlay cannot
/// define providers), so the same presence map serves both.
fn providers_dto(
    config: &Config,
    presence: &std::collections::BTreeMap<String, bool>,
) -> Vec<ProviderDto> {
    let mut providers: Vec<ProviderDto> = config
        .providers
        .iter()
        .map(|(id, cfg)| provider_dto(id, cfg, presence.get(id).copied().unwrap_or(false)))
        .collect();
    providers.sort_by(|a, b| a.id.cmp(&b.id));
    providers
}

/// Load the user layer only: the capped, API-key-redacting parser from
/// `wit-core` (`Config::load_user`), never the project overlay. A missing
/// file means [`Config::default`]. Errors never quote a raw key.
pub fn load_user_config(paths: &AppPaths) -> wit_core::Result<Config> {
    Config::load_user(paths)
}

/// Result of loading both config layers.
#[derive(Debug)]
pub struct LoadedLayers {
    /// User file only: the base for Settings/provider edits.
    pub user_config: Config,
    /// Merged config actually in effect (user + project overlay, when the
    /// overlay is usable; otherwise the user layer).
    pub config: Config,
    /// Merged overlay path, when one was applied.
    pub project_overlay: Option<PathBuf>,
    /// Refused overlay (parse, merge or validation error), reduced to a
    /// secret-free line.
    pub project_overlay_error: Option<String>,
}

/// Load the user layer and merge the project overlay, degrading to the user
/// layer when **only** the overlay is broken.
///
/// [`Config::load`] = user file + overlay, so a merged failure after a
/// successful [`Config::load_user`] can only come from the overlay. The same
/// holds for a merged config that loads but fails [`Config::validate`] (bad
/// glob, zero limit, dangling default): when the user layer alone validates,
/// the app runs on the user layer and the failure is surfaced as a
/// secret-free [`LoadedLayers::project_overlay_error`]. A user-file failure
/// is returned as-is: it must degrade the app, not be hidden behind the
/// overlay label.
fn load_layers(paths: &AppPaths, cwd: &std::path::Path) -> wit_core::Result<LoadedLayers> {
    match Config::load(paths, cwd) {
        Ok(loaded) => {
            // Only classify when an overlay was actually applied; without
            // one the merged config is the user layer and startup keeps its
            // historical "load, do not validate" behavior.
            if loaded.project_path.is_some()
                && let Err(merged_error) = loaded.config.validate()
            {
                let user_config = Config::load_user(paths)?;
                if user_config.validate().is_ok() {
                    return Ok(LoadedLayers {
                        config: user_config.clone(),
                        user_config,
                        project_overlay: None,
                        // Raw secret-free detail: the UI adds the localized
                        // "project overlay ignored" prefix once.
                        project_overlay_error: Some(capped_detail(&merged_error)),
                    });
                }
                return Err(merged_error);
            }
            Ok(LoadedLayers {
                user_config: Config::load_user(paths)?,
                config: loaded.config,
                project_overlay: loaded.project_path,
                project_overlay_error: None,
            })
        }
        Err(merged_error) => match Config::load_user(paths) {
            Ok(user_config) => Ok(LoadedLayers {
                config: user_config.clone(),
                user_config,
                project_overlay: None,
                project_overlay_error: Some(capped_detail(&merged_error)),
            }),
            Err(_) => Err(merged_error),
        },
    }
}

/// Classification of the candidate user layer merged with the real project
/// overlay, done **before** the real write.
enum MergedCandidate {
    /// The merged config loads and validates.
    Valid,
    /// The overlay was refused (parse/merge/validation error). The saved
    /// user layer stays valid; the next load runs on it and reports the
    /// detail as `project_overlay_error`.
    OverlayRefused(String),
}

/// Decide what a save would produce once the overlay is merged: a valid
/// merged config, or a refused overlay that falls back to the user layer.
///
/// The candidate is written into a scratch config home and loaded from the
/// same `cwd`, so the overlay is discovered and applied exactly as after the
/// real save. A semantic overlay error (zero limit, invalid glob, dangling
/// `default_provider`) is classified here, before the real file is touched
/// (review F3). A refused overlay never fails the save: it is reported
/// through [`LoadedLayers::project_overlay_error`] while the user layer is
/// persisted.
fn classify_merged_candidate(cwd: &Path, config: &Config) -> wit_core::Result<MergedCandidate> {
    let scratch = tempfile::tempdir()
        .map_err(|e| WitError::Config(format!("cannot create a scratch config directory: {e}")))?;
    let scratch_paths =
        AppPaths::with_roots(scratch.path().to_path_buf(), scratch.path().to_path_buf());
    let raw = toml::to_string_pretty(config).map_err(|e| {
        WitError::Config(format!(
            "failed to serialize the config for validation: {e}"
        ))
    })?;
    std::fs::write(scratch_paths.config_file(), raw)
        .map_err(|e| WitError::Config(format!("cannot write the validation config: {e}")))?;
    // These are our own bytes from a validated config: a parse failure here
    // is not an overlay problem.
    Config::load_user(&scratch_paths)?;
    match Config::load(&scratch_paths, cwd) {
        Ok(loaded) => match loaded.config.validate() {
            Ok(()) => Ok(MergedCandidate::Valid),
            Err(err) => Ok(MergedCandidate::OverlayRefused(capped_detail(&err))),
        },
        Err(err) => Ok(MergedCandidate::OverlayRefused(capped_detail(&err))),
    }
}

/// Validate `config`, dry-run the menu-cache size, classify the merged
/// candidate, save atomically to the user file ([`Config::save`] refuses
/// anything over `MAX_CONFIG_BYTES` before a temp file is created) and
/// refresh the menu cache from the effective config. The project overlay is
/// never promoted: only the user layer is written.
///
/// A refused overlay does **not** fail the save: the effective config is the
/// validated user layer and the overlay detail is reported in
/// [`LoadedLayers::project_overlay_error`]. The refused overlay is not
/// re-parsed after the write, so an invalid repo file can never turn a user
/// save into a hard failure (review F3).
///
/// The menu-cache write is best-effort: a failure is logged as a warning and
/// the save still succeeds.
pub fn persist_user_config(
    paths: &AppPaths,
    cwd: &Path,
    config: &Config,
) -> wit_core::Result<LoadedLayers> {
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
    // Classify the merged result before the real write. A refused overlay is
    // a repo problem: the save continues on the user layer below.
    let candidate = classify_merged_candidate(cwd, config)?;
    // Atomic and capped: nothing is written when the serialized file would
    // exceed the loader's read cap.
    config.save(&paths.config_file())?;
    let loaded = match candidate {
        MergedCandidate::Valid => match load_layers(paths, cwd) {
            Ok(loaded) => match loaded.config.validate() {
                Ok(()) => loaded,
                // The overlay changed between the dry run and the write:
                // treat it as refused instead of failing after the write.
                Err(err) => LoadedLayers {
                    user_config: config.clone(),
                    config: config.clone(),
                    project_overlay: None,
                    project_overlay_error: Some(capped_detail(&err)),
                },
            },
            Err(err) => return Err(err),
        },
        MergedCandidate::OverlayRefused(detail) => LoadedLayers {
            user_config: config.clone(),
            config: config.clone(),
            project_overlay: None,
            project_overlay_error: Some(detail),
        },
    };
    // Shared key-presence policy; the seam flag keeps CI/test runs off the
    // real keychain exactly like the CLI.
    let merged_presence = wit_core::menu::key_presence(&loaded.config, keyring_disabled());
    if let Err(e) = wit_core::write_menu_cache(paths, &loaded.config, &merged_presence) {
        eprintln!("warning: menu cache refresh failed: {}", sanitize_error(&e));
    }
    Ok(loaded)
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
        paths: AppPaths,
        config: Config,
        user_config: Config,
        session_paths: Vec<PathBuf>,
        session_selection: Option<(String, String)>,
        session_summary: Option<SessionInfo>,
        project_overlay: Option<PathBuf>,
        project_overlay_error: Option<String>,
        load_error: Option<String>,
        pending_view: Option<PendingView>,
    }
    let data = {
        let mut inner = state.lock()?;
        SnapData {
            paths: inner.paths.clone(),
            config: inner.config.clone(),
            user_config: inner.user_config.clone(),
            session_paths: inner.session_paths.clone(),
            session_selection: inner.session_selection.clone(),
            session_summary: inner.session_summary.clone(),
            project_overlay: inner.project_overlay.clone(),
            project_overlay_error: inner.project_overlay_error.clone(),
            load_error: inner.load_error.clone(),
            pending_view: inner.pending_view.take(),
        }
    };
    let presence = wit_core::menu::key_presence(&data.config, keyring_disabled());
    let menu_status = cached_menu_status(state, &data.paths);
    let providers = providers_dto(&data.config, &presence);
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
            truncated: false,
            context_revision: None,
        },
        |summary| ContextSummaryDto {
            file_count: summary.files,
            total_bytes: summary.total_bytes,
            estimated_tokens: summary.estimated_tokens,
            truncated: summary.truncated,
            context_revision: summary.context_revision,
        },
    );
    let user_config = UserConfigDto {
        providers: providers_dto(&data.user_config, &presence),
        default_provider: data.user_config.default_provider.clone(),
        locale: data.user_config.ui.locale.clone(),
        theme: data.user_config.ui.theme.clone(),
        max_files: data.user_config.context.max_files,
        max_file_bytes: data.user_config.context.max_file_bytes,
        max_total_bytes: data.user_config.context.max_total_bytes,
        max_context_tokens: data.user_config.context.max_context_tokens,
        use_gitignore: data.user_config.context.use_gitignore,
        skip_secret_files: data.user_config.context.skip_secret_files,
        extra_ignore: data.user_config.context.extra_ignore.clone(),
        menu_enabled: data.user_config.menu.enabled,
        menu_show_settings_item: data.user_config.menu.show_settings_item,
    };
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
        project_overlay_error: data.project_overlay_error,
        user_config,
        load_error: data.load_error.clone(),
        config_writable: data.load_error.is_none(),
        pending_view: data.pending_view,
    })
}

/// Shell-menu status with a short TTL so snapshots never shell out to
/// PowerShell/registry on every call.
fn cached_menu_status(state: &AppState, paths: &AppPaths) -> MenuStatusDto {
    {
        let guard = state.menu_status.lock();
        if let Ok(cached) = guard
            && let Some((status, at)) = cached.as_ref()
            && at.elapsed().as_secs() < MENU_CACHE_TTL_SECS
        {
            return status.clone();
        }
    }
    let status = menu_status_dto(paths);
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
///
/// Reserves a new session epoch and returns it (decimal string): every
/// `prepare_session` that started for an earlier replacement becomes stale
/// and can no longer store its bundle (review MF-2). The epoch is also the
/// `requestId` carried by `app://request`.
pub fn replace_session(state: &AppState, paths: Vec<PathBuf>) -> Result<String, String> {
    let mut inner = state.lock()?;
    abort_chat_locked(&mut inner);
    let epoch = next_epoch(&mut inner);
    inner.launch_epochs.push(epoch);
    inner.session = None;
    inner.session_selection = None;
    inner.session_bundle = None;
    inner.session_summary = None;
    inner.session_paths = paths;
    Ok(epoch.to_string())
}

/// Advance the session-replacement counter and return the new epoch.
fn next_epoch(inner: &mut Inner) -> u64 {
    inner.prepare_epoch = inner.prepare_epoch.wrapping_add(1);
    inner.prepare_epoch
}

/// Store a launch request's paths plus its requested provider without any
/// file IO: the selection (provider + that provider's configured model) is
/// resolved and kept, so a cold-start `get_state` already exposes it and the
/// frontend can prepare the bundle for it. An unknown provider leaves the
/// selection empty (the frontend falls back to the default and surfaces the
/// prepare error). Returns the replacement epoch (the `app://request`
/// `requestId`) as a decimal string.
pub fn apply_launch_selection(
    state: &AppState,
    paths: Vec<PathBuf>,
    provider: Option<String>,
) -> Result<String, String> {
    let epoch = replace_session(state, paths)?;
    if let Some(id) = provider {
        let config = state.lock()?.config.clone();
        if let Ok((provider_id, model_id)) =
            resolve_session_selection(&config, Some(&id), None, None)
        {
            state.lock()?.session_selection = Some((provider_id, model_id));
        }
    }
    Ok(epoch)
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

/// Cancel only the named active request, including agent preparation.
pub fn cancel_chat_request(state: &AppState, request_id: &str) -> Result<(), String> {
    let mut inner = state.lock()?;
    if inner.active_request_id.as_deref() == Some(request_id) {
        next_epoch(&mut inner);
        abort_chat_locked(&mut inner);
    }
    Ok(())
}

/// Install a gated agent task before any discovery or provider request.
pub fn install_agent_chat(
    state: &AppState,
    epoch: u64,
    request_id: &str,
    handle: tauri::async_runtime::JoinHandle<()>,
) -> Result<(), String> {
    let mut inner = state.lock()?;
    if inner.prepare_epoch != epoch {
        handle.abort();
        return Err(STALE_SELECTION_MESSAGE.into());
    }
    abort_chat_locked(&mut inner);
    inner.active_request_id = Some(request_id.into());
    inner.chat = Some(handle);
    Ok(())
}

pub fn is_active_request(state: &AppState, request_id: &str) -> bool {
    state
        .lock()
        .is_ok_and(|inner| inner.active_request_id.as_deref() == Some(request_id))
}

/// Start a turn over `bundle` for the epoch reserved by `chat_start`.
///
/// The epoch and the active request id are set under the same lock: a
/// replacement or provider switch that landed during the walk/assemble fails
/// the turn with [`STALE_SELECTION_MESSAGE`] before any message is built or
/// sent. On success the stored multi-turn session is reused when it targets
/// the same provider/model and was built from identical bundle text;
/// otherwise a new session is started (the opening messages carry the context
/// exactly once). The prompt is appended; the returned messages are what the
/// provider call sends.
#[cfg(test)]
pub fn begin_turn(
    state: &AppState,
    epoch: u64,
    request_id: &str,
    bundle: &ContextBundle,
    prompt: &str,
    provider_id: &str,
    model_id: &str,
) -> Result<Vec<ChatMessage>, String> {
    begin_turn_projected(
        state,
        epoch,
        request_id,
        bundle,
        prompt,
        provider_id,
        model_id,
    )
    .map(|projected| projected.messages)
}

pub fn begin_turn_projected(
    state: &AppState,
    epoch: u64,
    request_id: &str,
    bundle: &ContextBundle,
    prompt: &str,
    provider_id: &str,
    model_id: &str,
) -> Result<wit_core::ChatProjection, String> {
    let mut inner = state.lock()?;
    if inner.prepare_epoch != epoch {
        return Err(STALE_SELECTION_MESSAGE.to_string());
    }
    let (window, output) = inner
        .config
        .providers
        .get(provider_id)
        .map_or((None, 0), |cfg| (cfg.context_window, cfg.max_output_tokens));
    let reuse = match (&inner.session, &inner.session_bundle) {
        (Some(session), Some((_, stored))) => {
            session.provider_id == provider_id
                && session.model == model_id
                && stored.text == bundle.text
        }
        _ => false,
    };
    let projected = if reuse {
        let session = inner.session.as_mut().expect("session checked above");
        let projected = wit_core::project_chat_turn(session.messages(), prompt, window, output)
            .map_err(|e| sanitize_error(&e))?;
        session.push_user(prompt);
        projected
    } else {
        let messages = wit_core::build_messages(bundle, prompt);
        let projected =
            wit_core::project_chat_turn(&messages[..messages.len() - 1], prompt, window, output)
                .map_err(|e| sanitize_error(&e))?;
        inner.session = Some(ChatSession::new(provider_id, model_id, messages));
        projected
    };
    inner.active_request_id = Some(request_id.to_string());
    Ok(projected)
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
#[cfg(test)]
fn assemble_for(
    config: &Config,
    paths: &[PathBuf],
    provider_id: &str,
    model: &str,
) -> Result<(wit_core::ContextBundle, SessionInfo), String> {
    assemble_for_cancellable(config, paths, provider_id, model, &|| false)
}

fn assemble_for_cancellable(
    config: &Config,
    paths: &[PathBuf],
    provider_id: &str,
    model: &str,
    cancelled: &dyn Fn() -> bool,
) -> Result<(wit_core::ContextBundle, SessionInfo), String> {
    let provider_cfg = config
        .providers
        .get(provider_id)
        .ok_or_else(|| format!("unknown provider {provider_id:?}"))?;
    let map_error = |e: WitError| {
        if cancelled() {
            STALE_SELECTION_MESSAGE.to_string()
        } else {
            sanitize_error(&e)
        }
    };
    let walked =
        wit_core::walk_cancellable(paths, &config.context, cancelled).map_err(map_error)?;
    let bundle = wit_core::assemble_cancellable(
        &walked,
        &config.context,
        provider_cfg.context_window,
        provider_cfg.max_output_tokens,
        cancelled,
    )
    .map_err(map_error)?;
    let info = SessionInfo {
        provider: provider_id.to_string(),
        model: model.to_string(),
        files: bundle.files.len(),
        total_bytes: bundle.total_bytes,
        estimated_tokens: bundle.estimated_tokens,
        truncated: bundle.truncated,
        context_revision: None,
    };
    Ok((bundle, info))
}

/// Failure returned when a prepare is already obsolete at request time or
/// its result was dropped because a newer selection took over.
const STALE_PREPARE_MESSAGE: &str =
    "selection was replaced by a newer request; ignoring a stale prepare";

/// Failure returned when a turn cannot start over the selection it was
/// prepared for (a replacement or provider switch happened meanwhile).
const STALE_SELECTION_MESSAGE: &str =
    "selection was replaced while preparing the answer; send the message again";

/// Summary of the current session selection plus the session epoch it was
/// built for (`prepare_session` and `set_session_provider` responses).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedSession {
    /// Monotonic session-replacement epoch (a decimal string on the wire).
    pub request_id: String,
    pub info: SessionInfo,
}

/// Parse an epoch echoed by the frontend (`app://request` `requestId`).
/// Anything non-numeric is ignored: it cannot be one of our epochs.
fn parse_request_epoch(raw: Option<&str>) -> Option<u64> {
    raw?.trim().parse().ok()
}

/// Reserve the next session epoch (caller-visible on the wire).
pub fn reserve_session_epoch(state: &AppState) -> Result<u64, String> {
    let mut inner = state.lock()?;
    Ok(next_epoch(&mut inner))
}

/// Lock the state and return the guard only while `epoch` is still the
/// current session epoch **and** the session paths are the ones the caller
/// built for. Any replacement, prepare, turn start or provider switch bumps
/// the epoch, so a stale walk can never store or consume its bundle.
fn lock_current_session<'a>(
    state: &'a AppState,
    epoch: u64,
    expected_paths: &[PathBuf],
) -> Result<Option<std::sync::MutexGuard<'a, Inner>>, String> {
    let inner = state.lock()?;
    if inner.prepare_epoch != epoch || inner.session_paths != expected_paths {
        return Ok(None);
    }
    Ok(Some(inner))
}

/// Store a built bundle only when `epoch` is still the newest replacement.
/// Returns whether it was stored.
fn store_prepared_session(
    state: &AppState,
    epoch: u64,
    paths: Vec<PathBuf>,
    provider_id: String,
    model_id: String,
    bundle: ContextBundle,
    info: SessionInfo,
) -> Result<bool, String> {
    // A newer replacement (launch request, prepare, turn or provider switch)
    // was requested while this walk/assemble ran: keep the newest session
    // instead of reverting to this one (review MF-2).
    let Some(mut inner) = lock_current_session(state, epoch, &paths)? else {
        return Ok(false);
    };
    inner.session_paths = paths.clone();
    inner.session_selection = Some((provider_id, model_id));
    inner.session = None;
    inner.session_bundle = Some((paths, bundle));
    inner.session_summary = Some(info);
    Ok(true)
}

/// Walk/assemble `paths` once, store the bundle, selection and summary, and
/// return the summary (never the bundle text). Aborts any in-flight chat
/// first: a new request replaces the current session. No network.
///
/// This prepares the **current** session selection: `paths` must still equal
/// the stored `session_paths` (or a newer replacement wins and the call fails
/// with [`STALE_PREPARE_MESSAGE`]). `client_request_id` is the epoch the
/// frontend received with the launch request it is preparing: an epoch this
/// backend issued for an older launch fails fast without any file IO, while
/// unknown or non-numeric ids are ignored for compatibility. A call that
/// cannot store its result (a newer replacement/prepare/turn took over) also
/// returns the stale error instead of a misleading success.
pub fn prepare_session(
    state: &AppState,
    paths: Vec<PathBuf>,
    provider: Option<String>,
    model: Option<String>,
    client_request_id: Option<&str>,
) -> Result<PreparedSession, String> {
    if paths.len() > wit_contract::request::MAX_REQUEST_PATHS {
        return Err(format!(
            "too many paths ({}), maximum is {}",
            paths.len(),
            wit_contract::request::MAX_REQUEST_PATHS
        ));
    }
    if paths
        .iter()
        .any(|path| path.as_os_str().as_encoded_bytes().len() > wit_contract::request::MAX_PATH_LEN)
    {
        return Err(format!(
            "a selected path exceeds {} bytes",
            wit_contract::request::MAX_PATH_LEN
        ));
    }
    let epoch = {
        let mut inner = state.lock()?;
        if let Some(client) = parse_request_epoch(client_request_id) {
            if let Some(latest) = inner.launch_epochs.last()
                && client < *latest
                && inner.launch_epochs.contains(&client)
            {
                return Err(STALE_PREPARE_MESSAGE.to_string());
            }
        } else if paths != inner.session_paths {
            // No backend epoch to order by (e.g. `reduceContext`): only the
            // exact current selection may be (re)prepared. A stale async
            // caller must not take over a newer session.
            return Err(STALE_PREPARE_MESSAGE.to_string());
        }
        abort_chat_locked(&mut inner);
        next_epoch(&mut inner)
    };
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
    let (bundle, mut info) =
        assemble_for_cancellable(&config, &paths, &provider_id, &model_id, &|| {
            state
                .lock()
                .map_or(true, |inner| inner.prepare_epoch != epoch)
        })?;
    info.context_revision = Some(epoch.to_string());
    if !store_prepared_session(
        state,
        epoch,
        paths,
        provider_id,
        model_id,
        bundle,
        info.clone(),
    )? {
        return Err(STALE_PREPARE_MESSAGE.to_string());
    }
    Ok(PreparedSession {
        request_id: epoch.to_string(),
        info,
    })
}

/// Transactional edit/refresh of the selected roots. The old bundle and
/// history remain intact until the new selection has been fully prepared.
pub fn edit_context(
    state: &AppState,
    expected_paths: &[PathBuf],
    expected_revision: Option<&str>,
    paths: Vec<PathBuf>,
) -> Result<PreparedSession, String> {
    use wit_contract::request::{MAX_PATH_LEN, MAX_REQUEST_BYTES, MAX_REQUEST_PATHS};
    if paths.len() > MAX_REQUEST_PATHS || expected_paths.len() > MAX_REQUEST_PATHS {
        return Err(format!(
            "too many selected paths; maximum is {MAX_REQUEST_PATHS}"
        ));
    }
    for selection in [expected_paths, paths.as_slice()] {
        if selection.iter().any(|path| {
            !path.is_absolute()
                || path.as_os_str().as_encoded_bytes().len() > MAX_PATH_LEN
                || path.as_os_str().as_encoded_bytes().contains(&0)
        }) {
            return Err("selected paths must be absolute and within the path length limit".into());
        }
        if serde_json::to_vec(selection)
            .map_err(|_| "invalid selection")?
            .len() as u64
            > MAX_REQUEST_BYTES
        {
            return Err("selected paths exceed the request byte limit".into());
        }
    }
    let mut seen = std::collections::HashSet::new();
    let paths: Vec<_> = paths
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .collect();
    let (epoch, config, stored) = {
        let mut inner = state.lock()?;
        let revision = inner
            .session_summary
            .as_ref()
            .and_then(|info| info.context_revision.as_deref());
        if inner.session_paths != expected_paths || revision != expected_revision {
            return Err(STALE_PREPARE_MESSAGE.to_string());
        }
        if inner.active_request_id.is_some() {
            return Err("stop the active chat before editing context".into());
        }
        let epoch = next_epoch(&mut inner);
        (epoch, inner.config.clone(), inner.session_selection.clone())
    };
    let stored_ref = stored.as_ref().map(|(p, m)| (p.as_str(), m.as_str()));
    let (provider_id, model_id) = resolve_session_selection(&config, None, None, stored_ref)?;
    let cancelled = || {
        state
            .lock()
            .map_or(true, |inner| inner.prepare_epoch != epoch)
    };
    for path in &paths {
        if cancelled() {
            return Err(STALE_PREPARE_MESSAGE.to_string());
        }
        let meta = std::fs::symlink_metadata(path)
            .map_err(|_| "a selected path is no longer accessible")?;
        if !(meta.is_file() || meta.is_dir() || meta.file_type().is_symlink()) {
            return Err("selection must contain only files, directories or symbolic links".into());
        }
    }
    let (bundle, mut info) = if paths.is_empty() {
        (
            None,
            SessionInfo {
                provider: provider_id.clone(),
                model: model_id.clone(),
                files: 0,
                total_bytes: 0,
                estimated_tokens: 0,
                truncated: false,
                context_revision: None,
            },
        )
    } else {
        let (bundle, info) =
            assemble_for_cancellable(&config, &paths, &provider_id, &model_id, &cancelled)?;
        (Some(bundle), info)
    };
    let Some(mut inner) = lock_current_session(state, epoch, expected_paths)? else {
        return Err(STALE_PREPARE_MESSAGE.to_string());
    };
    if inner.config.context != config.context
        || inner.config.providers != config.providers
        || inner.config.default_provider != config.default_provider
    {
        return Err(STALE_PREPARE_MESSAGE.to_string());
    }
    info.context_revision = bundle.as_ref().map(|_| epoch.to_string());
    inner.session_paths = paths.clone();
    inner.session_selection = Some((provider_id, model_id));
    inner.session = None;
    inner.session_bundle = bundle.map(|bundle| (paths, bundle));
    inner.session_summary = Some(info.clone());
    Ok(PreparedSession {
        request_id: epoch.to_string(),
        info,
    })
}

/// Switch the session provider/model and rebuild the bundle over the current
/// session paths (replace semantics). Aborts any in-flight chat first. No
/// network.
///
/// Reserves a session epoch and stores only while it is still current: a
/// replacement or prepare landing during the walk wins and this call returns
/// [`STALE_SELECTION_MESSAGE`] instead of resurrecting the old selection
/// (review F1).
pub fn set_session_provider(
    state: &AppState,
    provider: Option<String>,
    model: Option<String>,
) -> Result<PreparedSession, String> {
    let epoch = {
        let mut inner = state.lock()?;
        abort_chat_locked(&mut inner);
        next_epoch(&mut inner)
    };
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
            context_revision: None,
        };
        let Some(mut inner) = lock_current_session(state, epoch, &session_paths)? else {
            return Err(STALE_SELECTION_MESSAGE.to_string());
        };
        inner.session_selection = Some((provider_id, model_id));
        inner.session = None;
        inner.session_bundle = None;
        inner.session_summary = Some(info.clone());
        return Ok(PreparedSession {
            request_id: epoch.to_string(),
            info,
        });
    }
    let (bundle, mut info) =
        assemble_for_cancellable(&config, &session_paths, &provider_id, &model_id, &|| {
            state
                .lock()
                .map_or(true, |inner| inner.prepare_epoch != epoch)
        })?;
    info.context_revision = Some(epoch.to_string());
    let Some(mut inner) = lock_current_session(state, epoch, &session_paths)? else {
        return Err(STALE_SELECTION_MESSAGE.to_string());
    };
    inner.session_selection = Some((provider_id, model_id));
    inner.session = None;
    inner.session_bundle = Some((session_paths, bundle));
    inner.session_summary = Some(info.clone());
    Ok(PreparedSession {
        request_id: epoch.to_string(),
        info,
    })
}

/// Ensure a usable bundle for a chat turn: reuse the stored bundle when it
/// was built from the current session paths with a matching selection,
/// otherwise (re)build it. Returns the config, bundle text owner, provider
/// id and model.
///
/// `epoch` is the turn's reserved session epoch. A rebuild is stored only
/// while that epoch and the session paths are unchanged; otherwise the turn
/// fails with [`STALE_SELECTION_MESSAGE`] and the provider is never called
/// over the previous selection (review F1).
pub fn ensure_session_bundle(
    state: &AppState,
    epoch: u64,
    provider: Option<&str>,
    model: Option<&str>,
) -> Result<(Config, wit_core::ContextBundle, String, String), String> {
    let (config, session_paths, stored, reuse) = {
        let inner = state.lock()?;
        if inner.prepare_epoch != epoch {
            return Err(STALE_SELECTION_MESSAGE.to_string());
        }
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
    let (bundle, mut info) =
        assemble_for_cancellable(&config, &session_paths, &provider_id, &model_id, &|| {
            state
                .lock()
                .map_or(true, |inner| inner.prepare_epoch != epoch)
        })?;
    info.context_revision = Some(epoch.to_string());
    let Some(mut inner) = lock_current_session(state, epoch, &session_paths)? else {
        return Err(STALE_SELECTION_MESSAGE.to_string());
    };
    inner.session_selection = Some((provider_id.clone(), model_id.clone()));
    inner.session_bundle = Some((session_paths, bundle.clone()));
    inner.session_summary = Some(info);
    Ok((config, bundle, provider_id, model_id))
}

/// Apply a mutation to the user layer only and refresh state from the
/// merged reload. `mutate` edits a user-layer [`Config`]; the merged
/// reload (user + overlay) becomes the new in-memory config.
///
/// Refused while the backend runs degraded (`load_error` is set): writing
/// then could target a fallback root instead of the real config file.
///
/// The whole load→mutate→save cycle is serialized by [`AppState`]'s config
/// writer, so two concurrent saves can never load the same stale file and
/// lose one change (review F4).
pub fn mutate_user_config(
    state: &AppState,
    mutate: impl FnOnce(&mut Config) -> wit_core::Result<()>,
) -> Result<(), String> {
    let _writer = state
        .config_write
        .lock()
        .map_err(|_| "configuration writer is unavailable".to_string())?;
    let (paths, cwd, degraded) = {
        let inner = state.lock()?;
        (
            inner.paths.clone(),
            inner.cwd.clone(),
            inner.load_error.clone(),
        )
    };
    if let Some(message) = degraded {
        return Err(format!("configuration is not writable: {message}"));
    }
    let mut user = load_user_config(&paths).map_err(|e| sanitize_error(&e))?;
    mutate(&mut user).map_err(|e| sanitize_error(&e))?;
    let loaded = persist_user_config(&paths, &cwd, &user).map_err(|e| sanitize_error(&e))?;
    let mut inner = state.lock()?;
    if inner.config.context != loaded.config.context
        || inner.config.providers != loaded.config.providers
        || inner.config.default_provider != loaded.config.default_provider
    {
        // A snapshot may contain bytes or provider budgets forbidden by the
        // new configuration. Never reuse it, including for a pending turn.
        abort_chat_locked(&mut inner);
        next_epoch(&mut inner);
        inner.session_bundle = None;
        inner.session_summary = None;
        inner.session = None;
        if inner
            .session_selection
            .as_ref()
            .is_some_and(|(id, _)| !loaded.config.providers.contains_key(id))
        {
            inner.session_selection = None;
        }
    }
    inner.user_config = loaded.user_config;
    inner.config = loaded.config;
    inner.project_overlay = loaded.project_overlay;
    inner.project_overlay_error = loaded.project_overlay_error;
    Ok(())
}

/// Test-only constructor: a state over explicit paths, cwd and layers.
#[cfg(test)]
pub(crate) fn test_state_with_layers(paths: AppPaths, cwd: PathBuf, user: Config) -> AppState {
    AppState::with_config(paths, cwd, user.clone(), user, None, None, None)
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
        let loaded = persist_user_config(&paths, dir.path(), &user).unwrap();
        assert!(loaded.config.providers.contains_key("a"));
        assert_eq!(loaded.config, loaded.user_config);
        assert!(loaded.project_overlay_error.is_none());
        let raw = std::fs::read_to_string(paths.config_file()).unwrap();
        let back: Config = toml::from_str(&raw).unwrap();
        assert!(back.providers.contains_key("a"));
        // Invalid configs never reach the disk.
        let mut bad = Config::default();
        bad.ui.locale = "de".to_string();
        assert!(persist_user_config(&paths, dir.path(), &bad).is_err());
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
        let state = AppState::with_config(
            paths,
            dir.path().to_path_buf(),
            config.clone(),
            config,
            None,
            None,
            None,
        );
        (state, dir)
    }

    fn write_sample(root: &std::path::Path) -> PathBuf {
        let file = root.join("a.txt");
        std::fs::write(&file, "hello world from sample").unwrap();
        file
    }

    /// The normal launch + prepare sequence: store `paths` as the session
    /// replacement, then prepare it (no launch epoch, path-guarded).
    fn prepare_paths(
        state: &AppState,
        paths: Vec<PathBuf>,
        provider: Option<String>,
        model: Option<String>,
    ) -> Result<PreparedSession, String> {
        replace_session(state, paths.clone())?;
        prepare_session(state, paths, provider, model, None)
    }

    /// The chat_start sequence: reserve a turn epoch and start the turn.
    fn start_turn(
        state: &AppState,
        request_id: &str,
        bundle: &ContextBundle,
        prompt: &str,
        provider_id: &str,
        model_id: &str,
    ) -> Result<Vec<ChatMessage>, String> {
        let epoch = reserve_session_epoch(state)?;
        begin_turn(
            state,
            epoch,
            request_id,
            bundle,
            prompt,
            provider_id,
            model_id,
        )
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
        let prepared = prepare_paths(&state, vec![file], None, None).unwrap();
        // The launch replacement reserved 1; this prepare reserved 2.
        assert_eq!(prepared.request_id, "2");
        let info = prepared.info;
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
    fn context_details_are_bounded_secret_free_and_revision_scoped() {
        let (state, _dir) = test_state(two_provider_config());
        let work = tempfile::tempdir().unwrap();
        for index in 0..105 {
            std::fs::write(work.path().join(format!("f{index:03}.txt")), "FIXTURE_BODY").unwrap();
        }
        std::fs::write(work.path().join(".env"), "PRIVATE_FIXTURE_BODY").unwrap();
        let prepared = prepare_paths(&state, vec![work.path().to_path_buf()], None, None).unwrap();
        let revision = prepared.info.context_revision.unwrap();
        let first = context_files_page(&state, &revision, 0).unwrap();
        let second = context_files_page(&state, &revision, 100).unwrap();
        assert_eq!(first.total, 106);
        assert_eq!(first.files.len(), 100);
        assert_eq!(second.files.len(), 6);
        assert_eq!(
            first.files[0].status,
            wit_core::ContextFileStatus::Skipped(wit_core::SkipReason::Secret)
        );
        let serialized = serde_json::to_string(&first).unwrap();
        assert!(!serialized.contains("FIXTURE_BODY"));
        assert!(!serialized.contains(&work.path().to_string_lossy().replace('\\', "\\\\")));
        // Starting a turn over the same bundle does not invalidate the page.
        let epoch = reserve_session_epoch(&state).unwrap();
        ensure_session_bundle(&state, epoch, None, None).unwrap();
        assert_eq!(context_files_page(&state, &revision, 0).unwrap(), first);
        // Replacing the selection invalidates the previous page immediately.
        replace_session(&state, vec![]).unwrap();
        assert!(context_files_page(&state, &revision, 0).is_err());
    }

    #[test]
    fn prepare_session_honors_the_request_provider() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        // `app://request {provider: "b"}` resolves to b/model-b.
        let info = prepare_paths(&state, vec![file], Some("b".to_string()), None)
            .unwrap()
            .info;
        assert_eq!(info.provider, "b");
        assert_eq!(info.model, "model-b");
    }

    #[test]
    fn set_session_provider_rebuilds_without_network() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_paths(&state, vec![file], None, None).unwrap();
        let switched = set_session_provider(&state, Some("b".to_string()), None).unwrap();
        assert!(switched.request_id.parse::<u64>().unwrap() > 0);
        let info = switched.info;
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
        let switched = set_session_provider(&state, Some("b".to_string()), None).unwrap();
        let info = switched.info;
        assert_eq!(info.provider, "b");
        assert_eq!(info.model, "model-b");
        assert_eq!(info.files, 0);
        assert_eq!(info.total_bytes, 0);
    }

    #[test]
    fn ensure_bundle_reuses_matching_bundle_and_rebuilds_on_switch() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_paths(&state, vec![file], None, None).unwrap();
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, first, provider, model) = ensure_session_bundle(&state, epoch, None, None).unwrap();
        assert_eq!((provider.as_str(), model.as_str()), ("a", "model-a"));
        let (_, second, _, _) = ensure_session_bundle(&state, epoch, None, None).unwrap();
        assert_eq!(first.text, second.text);
        // Switching provider rebuilds under the new window/selection.
        let (_, _, provider, model) =
            ensure_session_bundle(&state, epoch, Some("b"), None).unwrap();
        assert_eq!((provider.as_str(), model.as_str()), ("b", "model-b"));
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_provider.as_deref(), Some("b"));
    }

    #[test]
    fn multi_turn_reuses_the_session_and_keeps_one_context_copy() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_paths(&state, vec![file.clone()], None, None).unwrap();
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, provider_id, model_id) =
            ensure_session_bundle(&state, epoch, None, None).unwrap();
        // Turn 1: opening messages (system, system+context, user).
        let first = start_turn(
            &state,
            "r1",
            &bundle,
            "first question",
            &provider_id,
            &model_id,
        )
        .unwrap();
        assert_eq!(first.len(), 3);
        complete_turn(&state, "r1", "first answer".to_string());
        // Turn 2: the context is not repeated, history is retained.
        let second = start_turn(
            &state,
            "r2",
            &bundle,
            "second question",
            &provider_id,
            &model_id,
        )
        .unwrap();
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
        prepare_paths(&state, vec![file], None, None).unwrap();
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, fresh_bundle, _, _) = ensure_session_bundle(&state, epoch, None, None).unwrap();
        let third = start_turn(&state, "r3", &fresh_bundle, "new session", "a", "model-a").unwrap();
        assert_eq!(third.len(), 3);
    }

    #[test]
    fn context_edit_is_transactional_refreshes_bytes_and_clears_history_on_commit() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        let paths = vec![file.clone()];
        let prepared = prepare_paths(&state, paths.clone(), None, None).unwrap();
        let revision = prepared.info.context_revision.as_deref();
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, provider_id, model_id) =
            ensure_session_bundle(&state, epoch, None, None).unwrap();
        start_turn(&state, "edit", &bundle, "question", &provider_id, &model_id).unwrap();
        assert!(edit_context(&state, &paths, revision, paths.clone()).is_err());
        complete_turn(&state, "edit", "answer".into());
        let missing = dir.path().join("missing.txt");
        assert!(edit_context(&state, &paths, revision, vec![missing]).is_err());
        {
            let inner = state.lock().unwrap();
            assert_eq!(inner.session_paths, paths);
            assert_eq!(inner.session.as_ref().unwrap().messages().len(), 4);
            assert_eq!(inner.session_bundle.as_ref().unwrap().1, bundle);
        }
        std::fs::write(&file, "updated content").unwrap();
        let updated = edit_context(&state, &paths, revision, vec![file.clone(), file]).unwrap();
        assert_ne!(updated.info.context_revision.as_deref(), revision);
        assert!(edit_context(&state, &paths, revision, vec![]).is_err());
        {
            let inner = state.lock().unwrap();
            assert!(inner.session.is_none());
            assert_eq!(inner.session_paths, paths);
            assert!(
                inner
                    .session_bundle
                    .as_ref()
                    .unwrap()
                    .1
                    .text
                    .contains("updated content")
            );
        }
        let cleared = edit_context(
            &state,
            &paths,
            updated.info.context_revision.as_deref(),
            vec![],
        )
        .unwrap();
        assert_eq!(cleared.info.files, 0);
        let inner = state.lock().unwrap();
        assert!(inner.session_bundle.is_none());
        assert!(inner.session_paths.is_empty());
    }

    #[test]
    fn settings_change_invalidates_prepared_snapshot_but_locale_does_not() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_paths(&state, vec![file], None, None).unwrap();
        // Persist the test configuration before mutating it, so a locale-only
        // edit really is locale-only.
        {
            let inner = state.lock().unwrap();
            persist_user_config(&inner.paths, &inner.cwd, &inner.config).unwrap();
        }
        mutate_user_config(&state, |cfg| {
            cfg.ui.locale = "ru".into();
            Ok(())
        })
        .unwrap();
        assert!(state.lock().unwrap().session_bundle.is_some());
        let prior = reserve_session_epoch(&state).unwrap();
        mutate_user_config(&state, |cfg| {
            cfg.context.extra_ignore.push("a.txt".into());
            Ok(())
        })
        .unwrap();
        assert!(state.lock().unwrap().session_bundle.is_none());
        assert!(ensure_session_bundle(&state, prior, None, None).is_err());
        let epoch = reserve_session_epoch(&state).unwrap();
        let err = ensure_session_bundle(&state, epoch, None, None).unwrap_err();
        assert!(err.contains("no usable context"), "{err}");
        assert!(state.lock().unwrap().session_bundle.is_none());
    }

    #[test]
    fn clear_conversation_keeps_the_bundle_but_drops_history() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_paths(&state, vec![file], None, None).unwrap();
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, provider_id, model_id) =
            ensure_session_bundle(&state, epoch, None, None).unwrap();
        start_turn(&state, "r1", &bundle, "q", &provider_id, &model_id).unwrap();
        complete_turn(&state, "r1", "a".to_string());
        clear_conversation(&state).unwrap();
        // History is gone but paths/bundle/summary survive for the next chat.
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_paths.len(), 1);
        assert_eq!(dto.session_provider.as_deref(), Some("a"));
        assert_eq!(dto.context_summary.file_count, 1);
        let next = start_turn(&state, "r2", &bundle, "fresh", &provider_id, &model_id).unwrap();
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
        persist_user_config(&paths, dir.path(), &user).unwrap();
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
        // discloses the overlay path, the merged budget and the user-layer
        // values the Settings draft must be built from.
        let user_layer = Config::load_user(&paths).unwrap();
        let state = AppState::with_config(
            paths.clone(),
            work.path().to_path_buf(),
            user_layer,
            loaded.config,
            loaded.project_path,
            None,
            None,
        );
        let before = snapshot(&state).unwrap();
        assert_eq!(
            before.project_overlay.as_deref(),
            Some(expected_overlay.as_path()),
        );
        assert!(before.project_overlay_error.is_none());
        assert_eq!(before.max_file_bytes, 99);
        // The merged/effective values are overlay-tuned ...
        assert_eq!(before.providers[0].model, "model-overlay");
        assert_eq!(before.providers[0].context_window, Some(64_000));
        // ... while the editable user layer keeps the user values.
        assert_eq!(before.user_config.max_file_bytes, 111);
        assert_eq!(before.user_config.providers[0].model, "model");
        assert_eq!(before.user_config.providers[0].context_window, None);
        // Saving the Settings draft built from `user_config` (what
        // `settingsFromDto` does) must persist the user values, not the
        // overlay ones (review M2).
        mutate_user_config(&state, |cfg| {
            cfg.default_provider
                .clone_from(&before.user_config.default_provider);
            cfg.ui.locale.clone_from(&before.user_config.locale);
            cfg.ui.theme = "dark".to_string();
            cfg.context.max_files = before.user_config.max_files;
            cfg.context.max_file_bytes = before.user_config.max_file_bytes;
            cfg.context.max_total_bytes = before.user_config.max_total_bytes;
            cfg.context.max_context_tokens = before.user_config.max_context_tokens;
            cfg.context.use_gitignore = before.user_config.use_gitignore;
            cfg.context.skip_secret_files = before.user_config.skip_secret_files;
            cfg.context
                .extra_ignore
                .clone_from(&before.user_config.extra_ignore);
            cfg.menu.enabled = before.user_config.menu_enabled;
            cfg.menu.show_settings_item = before.user_config.menu_show_settings_item;
            Ok(())
        })
        .unwrap();
        let raw = std::fs::read_to_string(paths.config_file()).unwrap();
        let back: Config = toml::from_str(&raw).unwrap();
        assert_eq!(back.context.max_file_bytes, 111);
        assert_eq!(back.providers["a"].model, "model");
        assert_eq!(back.providers["a"].context_window, None);
        assert_eq!(back.ui.theme, "dark");
        // The in-memory merged config still honors the overlay after the save.
        let after = snapshot(&state).unwrap();
        assert_eq!(after.max_file_bytes, 99);
        assert_eq!(after.providers[0].model, "model-overlay");
        assert_eq!(after.user_config.max_file_bytes, 111);
        assert_eq!(after.user_config.providers[0].model, "model");
        // ... while the theme change landed in the user layer (asserted
        // above) and the pre-save merged config honored the overlay
        // (max_file_bytes 99 asserted above).
    }

    #[test]
    fn saves_are_refused_while_degraded() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        let state = AppState::with_config(
            paths,
            dir.path().to_path_buf(),
            Config::default(),
            Config::default(),
            None,
            None,
            Some("boom".to_string()),
        );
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
        assert!(persist_user_config(&paths, dir.path(), &cfg).is_err());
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
        prepare_paths(&state, vec![file], None, None).unwrap();
        // No session yet: a pop is a no-op.
        assert!(!pop_last_turn(&state, false).unwrap());
        assert!(!pop_last_turn(&state, true).unwrap());
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, provider_id, model_id) =
            ensure_session_bundle(&state, epoch, None, None).unwrap();
        // Completed turn 1: [sys, ctx, user, assistant].
        start_turn(&state, "r1", &bundle, "q1", &provider_id, &model_id).unwrap();
        complete_turn(&state, "r1", "a1".to_string());
        // Retry never touches a completed exchange (tail is the assistant).
        assert!(!pop_last_turn(&state, false).unwrap());
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 4);
        // A failed turn leaves the orphan user prompt behind (no assistant).
        start_turn(&state, "r2", &bundle, "q2", &provider_id, &model_id).unwrap();
        // Regenerate on the orphan drops only the user prompt.
        assert!(pop_last_turn(&state, true).unwrap());
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 4);
        assert_eq!(stored.messages().last().unwrap().content, "a1");
        // Retry drops exactly that orphan user prompt.
        start_turn(&state, "r3", &bundle, "q2 again", &provider_id, &model_id).unwrap();
        assert!(pop_last_turn(&state, false).unwrap());
        // Regenerate removes the completed reply plus its prompt.
        start_turn(&state, "r4", &bundle, "q2 final", &provider_id, &model_id).unwrap();
        complete_turn(&state, "r4", "a2".to_string());
        assert!(pop_last_turn(&state, true).unwrap());
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 4);
        assert_eq!(stored.messages().last().unwrap().content, "a1");
    }

    #[test]
    fn user_config_loader_redacts_raw_keys_and_caps_the_read() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        std::fs::create_dir_all(paths.config_dir.clone()).unwrap();
        // A raw key pasted into the user file (the audit #2 input) must be
        // rejected without echoing the value, through the shared core loader.
        std::fs::write(
            paths.config_file(),
            "[providers.a]\nkind = \"openai_compat\"\nlabel = \"A\"\n\
             base_url = \"https://a.example.com/v1\"\nmodel = \"m\"\n\
             api_key = \"sk-live-SENTINEL-user\"\n",
        )
        .unwrap();
        let err = load_user_config(&paths).unwrap_err().to_string();
        assert!(!err.contains("SENTINEL"), "{err}");
        assert!(err.contains("api_key"), "{err}");
        // A near-cap file is refused by the capped reader (no unbounded
        // read) and the error never dumps the file content.
        let padding = "#".repeat(wit_core::config::MAX_CONFIG_BYTES);
        std::fs::write(paths.config_file(), format!("# padding\n{padding}")).unwrap();
        let err = load_user_config(&paths).unwrap_err().to_string();
        assert!(err.contains("too large"), "{err}");
        assert!(err.len() < 400, "{err}");
        assert!(!err.contains("padding"));
    }

    #[test]
    fn oversized_user_config_is_refused_before_any_write() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        std::fs::create_dir_all(paths.config_dir.clone()).unwrap();
        let mut good = Config::default();
        good.ui.theme = "dark".to_string();
        persist_user_config(&paths, dir.path(), &good).unwrap();
        let before = std::fs::read_to_string(paths.config_file()).unwrap();
        // Valid but over the 1 MiB cap: ignore patterns avoid the 64 KiB
        // menu-cache dry run (providers/labels would trip that first).
        let mut huge = Config::default();
        huge.context.extra_ignore = (0..40)
            .map(|i| format!("{i:02}-{}", "a".repeat(40_000)))
            .collect();
        let err = persist_user_config(&paths, dir.path(), &huge)
            .unwrap_err()
            .to_string();
        assert!(err.contains("too large"), "{err}");
        assert!(err.len() < 400, "{err}");
        // The write cap is enforced before the temp file: the previous good
        // config is untouched and still loadable (no partial file).
        assert_eq!(
            std::fs::read_to_string(paths.config_file()).unwrap(),
            before
        );
        assert_eq!(Config::load_user(&paths).unwrap().ui.theme, "dark");
    }

    #[test]
    fn invalid_project_overlay_keeps_the_user_layer_and_stays_writable() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        std::fs::create_dir_all(paths.config_dir.clone()).unwrap();
        let mut user = Config::default();
        user.providers.insert(
            "a".to_string(),
            provider("http://127.0.0.1:11434/v1", wit_core::ApiKeySource::None),
        );
        user.context.max_file_bytes = 111;
        persist_user_config(&paths, dir.path(), &user).unwrap();
        let work = tempfile::tempdir().unwrap();
        // Unknown key: the TOML error quotes the line, and the value is a
        // sentinel that must never reach the webview.
        std::fs::write(
            work.path().join(".what-is-this.toml"),
            "[context]\nmax_file_bytes = 99\nbogus = \"sk-live-SENTINEL-overlay\"\n",
        )
        .unwrap();
        let loaded = load_layers(&paths, work.path()).expect("user layer is valid");
        // The refused overlay is not applied ...
        assert_eq!(loaded.config.context.max_file_bytes, 111);
        assert_eq!(loaded.config.providers["a"].model, "model");
        assert!(loaded.project_overlay.is_none());
        // ... but it is reported, secret-free and bounded.
        let message = loaded
            .project_overlay_error
            .as_ref()
            .expect("overlay error")
            .clone();
        assert!(!message.contains("SENTINEL"), "{message}");
        // Raw secret-free detail; the UI adds the localized prefix.
        assert!(message.contains("failed to parse"), "{message}");
        assert!(message.chars().count() < 400, "{message}");
        // The app keeps running on the user layer and stays writable.
        let state = AppState::with_config(
            paths.clone(),
            work.path().to_path_buf(),
            loaded.user_config,
            loaded.config,
            loaded.project_overlay,
            loaded.project_overlay_error,
            None,
        );
        let dto = snapshot(&state).unwrap();
        assert!(
            dto.config_writable,
            "a broken overlay must not lock the app"
        );
        assert!(dto.load_error.is_none());
        assert!(dto.project_overlay_error.is_some());
        // A save continues on the user layer: the refused overlay is never
        // re-parsed as a hard save failure (review F3).
        mutate_user_config(&state, |cfg| {
            cfg.ui.theme = "dark".to_string();
            Ok(())
        })
        .unwrap();
        // Both the saved user value and the overlay warning survive.
        let after = snapshot(&state).unwrap();
        assert_eq!(after.theme, "dark");
        assert_eq!(after.max_file_bytes, 111);
        assert!(after.config_writable);
        assert!(after.load_error.is_none());
        assert!(after.project_overlay_error.is_some());
        // The user file got the change; the overlay values were not promoted.
        let back = Config::load_user(&paths).unwrap();
        assert_eq!(back.ui.theme, "dark");
        assert_eq!(back.context.max_file_bytes, 111);
        assert_eq!(back.providers["a"].model, "model");
        // A reload in the same directory still degrades to the user layer
        // and keeps reporting the overlay instead of failing the app.
        let reloaded = load_layers(&paths, work.path()).unwrap();
        assert_eq!(reloaded.config.ui.theme, "dark");
        assert_eq!(reloaded.config.context.max_file_bytes, 111);
        assert!(reloaded.project_overlay_error.is_some());
    }

    #[test]
    fn user_config_failure_is_not_reported_as_an_overlay_problem() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        std::fs::create_dir_all(paths.config_dir.clone()).unwrap();
        // The user layer itself is unparseable: this must degrade the app,
        // never masquerade as an ignored project overlay.
        std::fs::write(paths.config_file(), "ui = 5\n").unwrap();
        let work = tempfile::tempdir().unwrap();
        std::fs::write(
            work.path().join(".what-is-this.toml"),
            "[context]\nmax_file_bytes = 99\n",
        )
        .unwrap();
        let err = load_layers(&paths, work.path()).unwrap_err().to_string();
        assert!(err.contains("failed to parse"), "{err}");
        assert!(!err.contains("project overlay ignored"), "{err}");
    }

    #[test]
    fn app_state_dto_serializes_the_user_layer_and_overlay_error_fields() {
        let (state, _dir) = test_state(two_provider_config());
        let value = serde_json::to_value(snapshot(&state).unwrap()).unwrap();
        // Package 2B contract: camelCase names, userConfig mirrors the
        // layered settings, projectOverlayError is null when the overlay is
        // usable.
        assert!(value["userConfig"].is_object(), "{value}");
        assert_eq!(value["userConfig"]["maxFiles"], value["maxFiles"]);
        assert_eq!(value["userConfig"]["locale"], "system");
        assert_eq!(value["userConfig"]["defaultProvider"], "a");
        assert_eq!(value["userConfig"]["providers"][0]["id"], "a");
        assert_eq!(value["userConfig"]["providers"][0]["model"], "model-a");
        assert_eq!(value["projectOverlayError"], serde_json::Value::Null);
        assert!(value.get("user_config").is_none(), "{value}");
        assert!(value.get("project_overlay_error").is_none(), "{value}");
    }

    #[test]
    fn overlapping_prepares_store_only_the_latest_result() {
        let (state, _dir) = test_state(two_provider_config());
        // Two selections with distinguishable content.
        let work_a = tempfile::tempdir().unwrap();
        let file_a = work_a.path().join("a.txt");
        std::fs::write(&file_a, "AAAA content").unwrap();
        let work_b = tempfile::tempdir().unwrap();
        let file_b = work_b.path().join("b.txt");
        std::fs::write(&file_b, "BBBB content").unwrap();
        // Launch B is the live session; A and B are two prepares racing over
        // it (A reserved its epoch first).
        apply_launch_selection(&state, vec![file_b.clone()], None).unwrap();
        let epoch_a = reserve_session_epoch(&state).unwrap();
        let epoch_b = reserve_session_epoch(&state).unwrap();
        let config = state.lock().unwrap().config.clone();
        let (bundle_b, info_b) =
            assemble_for(&config, std::slice::from_ref(&file_b), "a", "model-a").unwrap();
        let (bundle_a, info_a) =
            assemble_for(&config, std::slice::from_ref(&file_a), "a", "model-a").unwrap();
        // B finishes first and stores.
        assert!(
            store_prepared_session(
                &state,
                epoch_b,
                vec![file_b.clone()],
                "a".to_string(),
                "model-a".to_string(),
                bundle_b,
                info_b,
            )
            .unwrap()
        );
        // A finishes last; its epoch and paths are stale and it must not
        // revert the session.
        assert!(
            !store_prepared_session(
                &state,
                epoch_a,
                vec![file_a.clone()],
                "a".to_string(),
                "model-a".to_string(),
                bundle_a,
                info_a,
            )
            .unwrap()
        );
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_paths, vec![file_b.clone()]);
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, _, _) = ensure_session_bundle(&state, epoch, None, None).unwrap();
        assert!(bundle.text.contains("BBBB content"));
        assert!(!bundle.text.contains("AAAA content"));
    }

    #[test]
    fn concurrent_prepares_finish_with_the_last_requested_selection() {
        let (state, _dir) = test_state(two_provider_config());
        // A slow first selection (many files) and a fast second one.
        let slow = tempfile::tempdir().unwrap();
        for i in 0..200 {
            std::fs::write(
                slow.path().join(format!("file-{i:03}.txt")),
                "x".repeat(8 * 1024),
            )
            .unwrap();
        }
        let slow_paths = vec![slow.path().to_path_buf()];
        let fast = tempfile::tempdir().unwrap();
        let fast_file = fast.path().join("fast.txt");
        std::fs::write(&fast_file, "fast content").unwrap();
        let fast_paths = vec![fast_file.clone()];

        // Thread A is the first replacement; signal after its paths are
        // stored so B is always the later request.
        let (started_tx, started_rx) = std::sync::mpsc::channel::<()>();
        let state_a = state.clone();
        let slow_for_thread = slow_paths.clone();
        let worker = std::thread::spawn(move || {
            let launch = apply_launch_selection(&state_a, slow_for_thread.clone(), None);
            let _ = started_tx.send(());
            if launch.is_err() {
                return;
            }
            let _ = prepare_session(&state_a, slow_for_thread, None, None, None);
        });
        started_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();

        // B replaces the session while A is walking (or before it starts:
        // the no-epoch path guard also rejects it).
        let launch_b = apply_launch_selection(&state, fast_paths.clone(), None).unwrap();
        prepare_session(&state, fast_paths.clone(), None, None, Some(&launch_b)).unwrap();
        worker.join().unwrap();

        // Whatever finished last, the session is B's and its bundle is B's.
        let dto = snapshot(&state).unwrap();
        assert_eq!(dto.session_paths, fast_paths);
        let epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, _, _) = ensure_session_bundle(&state, epoch, None, None).unwrap();
        assert!(bundle.text.contains("fast content"));
    }

    #[test]
    fn prepare_finishing_after_a_turn_started_keeps_the_conversation() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        prepare_paths(&state, vec![file.clone()], None, None).unwrap();
        // A prepare is in flight (it reserved an epoch) ...
        let stale_epoch = reserve_session_epoch(&state).unwrap();
        let config = state.lock().unwrap().config.clone();
        let (late_bundle, late_info) =
            assemble_for(&config, std::slice::from_ref(&file), "a", "model-a").unwrap();
        // ... while chat_start reserves the turn epoch, ensures the bundle
        // and begins the turn.
        let turn_epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, provider_id, model_id) =
            ensure_session_bundle(&state, turn_epoch, None, None).unwrap();
        begin_turn(
            &state,
            turn_epoch,
            "r1",
            &bundle,
            "q",
            &provider_id,
            &model_id,
        )
        .unwrap();
        complete_turn(&state, "r1", "answer".to_string());
        // The late prepare result must not clear the transcript the turn
        // already wrote.
        assert!(
            !store_prepared_session(
                &state,
                stale_epoch,
                vec![file],
                "a".to_string(),
                "model-a".to_string(),
                late_bundle,
                late_info,
            )
            .unwrap()
        );
        let stored = state.lock().unwrap().session.clone().unwrap();
        assert_eq!(stored.messages().len(), 4);
    }

    #[test]
    fn prepare_rejects_an_older_launch_epoch_and_allows_the_current_one() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        let launch_a = apply_launch_selection(&state, vec![file.clone()], None).unwrap();
        let launch_b = apply_launch_selection(&state, vec![file.clone()], None).unwrap();
        assert_ne!(launch_a, launch_b);
        // Preparing the superseded launch fails fast instead of walking.
        let err =
            prepare_session(&state, vec![file.clone()], None, None, Some(&launch_a)).unwrap_err();
        assert!(err.contains("replaced"), "{err}");
        // The current launch epoch prepares normally ...
        let prepared =
            prepare_session(&state, vec![file.clone()], None, None, Some(&launch_b)).unwrap();
        assert_eq!(prepared.info.files, 1);
        // ... and repeating with the same launch id is not treated as stale.
        prepare_session(&state, vec![file.clone()], None, None, Some(&launch_b)).unwrap();
        // Ids this backend never issued (older frontend, local counter) are
        // ignored instead of guessed as stale.
        prepare_session(&state, vec![file.clone()], None, None, Some("0")).unwrap();
        prepare_session(&state, vec![file], None, None, Some("not-an-epoch")).unwrap();
    }

    #[test]
    fn prepare_without_a_launch_epoch_requires_the_current_paths() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        let other = dir.path().join("other.txt");
        std::fs::write(&other, "other content").unwrap();
        prepare_paths(&state, vec![file.clone()], None, None).unwrap();
        // `reduceContext` re-prepares the UI's paths without a launch epoch:
        // a stale call for a different selection must not take over.
        let err = prepare_session(&state, vec![other], None, None, None).unwrap_err();
        assert!(err.contains("replaced"), "{err}");
        assert_eq!(state.lock().unwrap().session_paths, vec![file]);
    }

    #[test]
    fn turn_start_fails_when_the_selection_is_replaced_during_the_walk() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        let other = dir.path().join("other.txt");
        std::fs::write(&other, "other content").unwrap();
        prepare_paths(&state, vec![file], None, None).unwrap();
        // chat_start reserves the turn epoch and gets a bundle ...
        let turn_epoch = reserve_session_epoch(&state).unwrap();
        let (_, bundle, provider_id, model_id) =
            ensure_session_bundle(&state, turn_epoch, None, None).unwrap();
        // ... then a new request replaces the selection before begin_turn.
        replace_session(&state, vec![other]).unwrap();
        let err = begin_turn(
            &state,
            turn_epoch,
            "r1",
            &bundle,
            "q",
            &provider_id,
            &model_id,
        )
        .unwrap_err();
        assert!(err.contains("replaced"), "{err}");
        assert!(state.lock().unwrap().active_request_id.is_none());
    }

    #[test]
    fn session_store_guard_rejects_a_stale_epoch_or_paths() {
        let (state, dir) = test_state(two_provider_config());
        let file = write_sample(dir.path());
        let other = dir.path().join("other.txt");
        std::fs::write(&other, "other content").unwrap();
        prepare_paths(&state, vec![file.clone()], None, None).unwrap();
        // A provider switch/prepare reserved this epoch ...
        let stale_epoch = reserve_session_epoch(&state).unwrap();
        // ... and a replacement landed first: the store guard refuses it.
        replace_session(&state, vec![other.clone()]).unwrap();
        assert!(
            lock_current_session(&state, stale_epoch, std::slice::from_ref(&other))
                .unwrap()
                .is_none()
        );
        // Even a current epoch cannot store a bundle over other paths.
        let current = reserve_session_epoch(&state).unwrap();
        assert!(
            lock_current_session(&state, current, std::slice::from_ref(&file))
                .unwrap()
                .is_none()
        );
        assert!(
            lock_current_session(&state, current, std::slice::from_ref(&other))
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn semantic_overlay_error_falls_back_to_the_user_layer() {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::with_roots(dir.path().join("cfg"), dir.path().join("cache"));
        std::fs::create_dir_all(paths.config_dir.clone()).unwrap();
        let user = Config::default();
        persist_user_config(&paths, dir.path(), &user).unwrap();
        // A semantic overlay error: the tighten-only merge accepts
        // `max_files = 0`, validation rejects it (review F3).
        let work = tempfile::tempdir().unwrap();
        std::fs::write(
            work.path().join(".what-is-this.toml"),
            "[context]\nmax_files = 0\n",
        )
        .unwrap();
        let state = test_state_with_layers(paths.clone(), work.path().to_path_buf(), user);
        // The save is not a hard failure: the candidate merged config is
        // classified before the write, the user layer is persisted and the
        // overlay detail is reported.
        mutate_user_config(&state, |cfg| {
            cfg.ui.theme = "dark".to_string();
            Ok(())
        })
        .unwrap();
        let after = snapshot(&state).unwrap();
        assert_eq!(after.theme, "dark");
        // The overlay is not applied (its `max_files = 0` would be invalid).
        assert_eq!(after.max_files, Config::default().context.max_files);
        assert!(after.project_overlay_error.is_some());
        assert!(after.load_error.is_none());
        assert!(after.config_writable);
        // The user file got the change; the invalid overlay was not promoted.
        let back = Config::load_user(&paths).unwrap();
        assert_eq!(back.ui.theme, "dark");
        assert_eq!(back.context.max_files, Config::default().context.max_files);
        // The menu cache was refreshed from the effective (user) config.
        assert!(paths.menu_cache_file().is_file());
    }

    #[test]
    fn concurrent_saves_are_serialized() {
        let (state, _dir) = test_state(two_provider_config());
        let paths = state.lock().unwrap().paths.clone();
        // Seed a valid user file.
        mutate_user_config(&state, |cfg| {
            cfg.ui.theme = "dark".to_string();
            Ok(())
        })
        .unwrap();
        let workers: Vec<_> = (0..8)
            .map(|i| {
                let state = state.clone();
                std::thread::spawn(move || {
                    mutate_user_config(&state, |cfg| {
                        cfg.context.extra_ignore.push(format!("pattern-{i}"));
                        Ok(())
                    })
                    .unwrap();
                })
            })
            .collect();
        for worker in workers {
            worker.join().unwrap();
        }
        let back = Config::load_user(&paths).unwrap();
        for i in 0..8 {
            assert!(
                back.context.extra_ignore.contains(&format!("pattern-{i}")),
                "lost update for pattern-{i}: {:?}",
                back.context.extra_ignore
            );
        }
    }

    #[test]
    fn menu_status_dto_exposes_the_health_fields() {
        let (state, _dir) = test_state(two_provider_config());
        let value = serde_json::to_value(snapshot(&state).unwrap()).unwrap();
        let menu = &value["menuStatus"];
        for field in [
            "installed",
            "topLevel",
            "topLevelKnown",
            "probeError",
            "fallback",
            "fallbackBroken",
            "background",
            "fallbackBackgroundBroken",
            "externalLocationValid",
            "externalLocationDetail",
            "cachePresent",
            "packageName",
            "version",
        ] {
            assert!(menu.get(field).is_some(), "missing {field}: {menu}");
        }
        assert_eq!(
            menu["topLevelKnown"].as_bool(),
            Some(menu["probeError"].is_null())
        );
        assert!(
            menu["fallbackBroken"].is_null() || menu["fallbackBroken"].is_string(),
            "{menu}"
        );
        assert!(
            menu["fallbackBackgroundBroken"].is_null()
                || menu["fallbackBackgroundBroken"].is_string(),
            "{menu}"
        );
        assert!(menu.get("fallbackBackground").is_none(), "{menu}");
        assert!(menu.get("top_level_known").is_none(), "{menu}");
    }

    #[test]
    fn prepare_rejects_too_many_paths_and_overlong_paths() {
        let (state, dir) = test_state(two_provider_config());
        let too_many: Vec<PathBuf> = (0..=wit_contract::request::MAX_REQUEST_PATHS)
            .map(|i| dir.path().join(format!("file-{i}")))
            .collect();
        let err = prepare_session(&state, too_many, None, None, None).unwrap_err();
        assert!(err.contains("too many paths"), "{err}");
        let too_long = dir
            .path()
            .join("a".repeat(wit_contract::request::MAX_PATH_LEN));
        let err = prepare_session(&state, vec![too_long], None, None, None).unwrap_err();
        assert!(err.contains("exceeds"), "{err}");
    }
}
