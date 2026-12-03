//! Update check, status and apply commands for the desktop app (spec §10/§12).
//!
//! The GUI never applies a release in-process: [`update_apply`] re-verifies the
//! signed release, stages the `gui` archive with the SHA-256 from the signed
//! manifest and spawns the detached `wit-update-helper.exe`. The app exits; the
//! helper takes the per-install `apply.lock`, retries the replacement for up to
//! 120 s while a long-lived MCP server or the Explorer surrogate still holds a
//! file, re-registers the menu and relaunches the GUI. That helper is the only
//! writer of the install directory.
//!
//! Safety properties:
//!
//! - Only signed manifests with a key embedded in this build are trusted; the
//!   GitHub token comes from `WIT_GITHUB_TOKEN` only and is never sent to asset
//!   downloads (the updater enforces both).
//! - The check is bounded (10 s) and runs off the UI thread. The launch check
//!   is skipped when `[update] check = false` or `WIT_NO_UPDATE` is truthy, and
//!   shares the CLI's 24 h interval, 30 min failure backoff and single-flight
//!   lock, so the GUI never spams GitHub.
//! - Errors are secret-free one-liners: they are rendered in the banner and
//!   Settings, never logged with a token.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};
use wit_update::{
    AssetKind, Channel, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS, ReleaseInfo, STALE_LOCK_SECS,
    SkipReason, TrustedKeys, UpdateError, Updater, UpdaterOptions, parse_version, read_state,
    skip_reason, try_lock, updates_disabled_from_env,
};

use crate::state::AppState;

/// Environment variable holding the GitHub API token (GUI reads only this one;
/// the CLI keeps its `GITHUB_TOKEN`/`GH_TOKEN`/keychain fallbacks).
pub const ENV_GITHUB_TOKEN: &str = "WIT_GITHUB_TOKEN";
/// Event carrying a completed check (`UpdateCheckDto`).
pub const EVENT_UPDATE_AVAILABLE: &str = "update://available";
/// Event emitted once the helper has been spawned and the app is about to exit.
pub const EVENT_UPDATE_APPLYING: &str = "update://applying";
/// Detached apply helper bundled next to the GUI executable.
pub const HELPER_EXE: &str = wit_update::HELPER_BIN;
/// GUI executable relaunched by the helper.
pub const GUI_EXE: &str = "WhatIsThis.exe";
/// CLI executable the helper uses to refresh the Explorer menu.
pub const MENU_CLI_EXE: &str = "what-is-this.exe";
/// Helper log file name, written next to the installed binaries: the helper's
/// `--log` path is `install_dir/update.log` (never the staging directory).
pub const HELPER_LOG: &str = "update.log";
/// Upper bound for one release lookup (UI and launch checks).
pub const CHECK_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound for downloading and staging the GUI archive.
pub const STAGE_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Per-request HTTP timeout while downloading the archive: a 256 MiB asset on
/// a slow link must not hit the 10 s check bound.
pub const STAGE_HTTP_TIMEOUT: Duration = Duration::from_secs(120);
/// Delay between the `update_apply` response and the app exit, so the webview
/// can render "restarting" and the helper can start waiting on our PID.
pub const EXIT_DELAY: Duration = Duration::from_millis(600);

/// Delay between the window existing and the launch check, so the webview can
/// mount, register the update listener and show the persisted status first.
pub const LAUNCH_CHECK_DELAY: Duration = Duration::from_secs(1);

/// A newer signed release.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateAvailableDto {
    /// Release version (manifest version, no leading `v`).
    pub version: String,
    /// `stable` or `beta`.
    pub channel: String,
}

/// Result of one explicit or background check. Never carries a secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateCheckDto {
    /// Running build version (`wit_core::VERSION`).
    pub current: String,
    /// Newer signed release, when one is available.
    pub available: Option<UpdateAvailableDto>,
    /// Secret-free failure of this check (`None` on success, including
    /// "up to date").
    pub error: Option<String>,
}

/// Snapshot for the Settings/status UI: persisted state plus this process's
/// last check result. No network.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateStatusDto {
    /// Running build version.
    pub current: String,
    /// Configured channel (`stable` or `beta`).
    pub channel: String,
    /// Known newer release, from this process or the shared check state.
    pub available: Option<UpdateAvailableDto>,
    /// Last check failure in this process, if any.
    pub error: Option<String>,
    /// A check is in flight.
    pub checking: bool,
    /// Background checks are disabled by config or `WIT_NO_UPDATE`.
    pub disabled: bool,
    /// Unix seconds of the last successful shared check.
    pub last_checked_at: Option<u64>,
}

/// Successful `update_apply`: the helper owns the rest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdateApplyDto {
    /// Always true on success: the helper was spawned.
    pub started: bool,
    /// Version the helper is installing.
    pub version: String,
}

/// In-process update state shared by the commands and the launch check.
#[derive(Debug, Default)]
pub struct UpdateRuntime {
    inner: Mutex<UpdateRuntimeInner>,
}

#[derive(Debug, Default)]
struct UpdateRuntimeInner {
    available: Option<UpdateAvailableDto>,
    error: Option<String>,
    checking: bool,
    applying: bool,
}

impl UpdateRuntime {
    fn lock(&self) -> std::sync::MutexGuard<'_, UpdateRuntimeInner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn set_checking(&self, checking: bool) {
        self.lock().checking = checking;
    }

    fn set_result(&self, available: Option<UpdateAvailableDto>, error: Option<String>) {
        let mut inner = self.lock();
        inner.checking = false;
        inner.available = available;
        inner.error = error;
    }

    fn snapshot(&self) -> (Option<UpdateAvailableDto>, Option<String>, bool, bool) {
        let inner = self.lock();
        (
            inner.available.clone(),
            inner.error.clone(),
            inner.checking,
            inner.applying,
        )
    }
}

/// Everything one check needs, built from the merged config and the process
/// environment. Split out so tests can point it at a mock GitHub API and
/// inject trusted keys without touching the real environment.
#[derive(Clone)]
pub(crate) struct CheckConfig {
    pub channel: Channel,
    pub current_version: String,
    pub update_dir: PathBuf,
    pub install_dir: PathBuf,
    pub token: Option<String>,
    pub api_base: Option<String>,
    pub repo: Option<String>,
    pub keys: Option<TrustedKeys>,
    pub timeout: Duration,
}

impl std::fmt::Debug for CheckConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CheckConfig")
            .field("channel", &self.channel)
            .field("current_version", &self.current_version)
            .field("update_dir", &self.update_dir)
            .field("install_dir", &self.install_dir)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("api_base", &self.api_base)
            .field("repo", &self.repo)
            .field("keys", &self.keys)
            .field("timeout", &self.timeout)
            .finish()
    }
}

/// One check result, with the verified release kept for staging.
pub(crate) struct CheckOutcome {
    pub dto: UpdateCheckDto,
    pub info: Option<ReleaseInfo>,
}

/// Build the GUI updater: the `gui` asset is what the desktop install needs
/// (GUI, menu DLL and CLI binaries), never the CLI-only archive.
fn build_updater(cfg: &CheckConfig) -> Result<Updater, UpdateError> {
    Updater::with_asset_kind(
        UpdaterOptions {
            repo: cfg.repo.clone(),
            api_base: cfg.api_base.clone(),
            channel: cfg.channel,
            current_version: cfg.current_version.clone(),
            os: None,
            arch: None,
            keys: cfg.keys.clone(),
            token: cfg.token.clone(),
            update_dir: cfg.update_dir.clone(),
            install_dir: cfg.install_dir.clone(),
            timeout: Some(cfg.timeout),
        },
        AssetKind::Gui,
    )
}

/// Run one bounded check and map it onto the wire DTO. A timeout, transport
/// error or rejected release is reported in `error` (never as a command
/// failure) so the UI can show it inline and keep working.
pub(crate) async fn run_check(cfg: &CheckConfig) -> CheckOutcome {
    let current = cfg.current_version.clone();
    let result = tokio::time::timeout(cfg.timeout, async {
        let updater = build_updater(cfg)?;
        updater.check().await
    })
    .await;
    match result {
        Ok(Ok(Some(info))) => CheckOutcome {
            dto: UpdateCheckDto {
                current,
                available: Some(UpdateAvailableDto {
                    version: info.version.to_string(),
                    channel: info.channel.to_string(),
                }),
                error: None,
            },
            info: Some(info),
        },
        Ok(Ok(None)) => CheckOutcome {
            dto: UpdateCheckDto {
                current,
                available: None,
                error: None,
            },
            info: None,
        },
        Ok(Err(err)) => CheckOutcome {
            dto: UpdateCheckDto {
                current,
                available: None,
                error: Some(capped_line(&err.to_string())),
            },
            info: None,
        },
        Err(_) => CheckOutcome {
            dto: UpdateCheckDto {
                current,
                available: None,
                error: Some(format!(
                    "update: check timed out after {} s",
                    cfg.timeout.as_secs()
                )),
            },
            info: None,
        },
    }
}

/// Secret-free, capped one-line error for the UI.
fn capped_line(raw: &str) -> String {
    const MAX_CHARS: usize = 300;
    let first = raw.lines().next().unwrap_or_default().trim();
    let mut detail: String = first.chars().take(MAX_CHARS).collect();
    if first.chars().count() > MAX_CHARS {
        detail.push('…');
    }
    detail
}

/// Resolve the channel from the merged config, defaulting to `stable` on an
/// invalid value (config validation normally rejects it earlier).
fn channel_from_config(raw: &str) -> Channel {
    Channel::parse(raw).unwrap_or_default()
}

/// Build a check config from the merged app state.
fn check_config(state: &AppState, timeout: Duration) -> Result<CheckConfig, String> {
    let (config, paths, _) = crate::state::chat_snapshot(state)?;
    let install_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .ok_or_else(|| "cannot determine the executable directory".to_string())?;
    Ok(CheckConfig {
        channel: channel_from_config(&config.update.channel),
        current_version: wit_core::VERSION.to_string(),
        update_dir: paths.update_dir(),
        install_dir,
        token: github_token_from_env(),
        api_base: None,
        repo: None,
        keys: None,
        timeout,
    })
}

/// The GUI reads the token from `WIT_GITHUB_TOKEN` only (spec §12); an empty
/// value means anonymous requests.
fn github_token_from_env() -> Option<String> {
    std::env::var(ENV_GITHUB_TOKEN)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// `update_check`: explicit check from the UI. Always resolves; failures are
/// carried in `error`. Updates the shared runtime and records the shared
/// check state (success or 30 min backoff).
#[tauri::command(async)]
pub async fn update_check(
    state: State<'_, AppState>,
    runtime: State<'_, UpdateRuntime>,
) -> Result<UpdateCheckDto, String> {
    let cfg = match check_config(&state, CHECK_TIMEOUT) {
        Ok(cfg) => cfg,
        Err(error) => {
            let dto = UpdateCheckDto {
                current: wit_core::VERSION.to_string(),
                available: None,
                error: Some(capped_line(&error)),
            };
            runtime.set_result(dto.available.clone(), dto.error.clone());
            return Ok(dto);
        }
    };
    runtime.set_checking(true);
    let outcome = run_check(&cfg).await;
    record_outcome(&cfg, &outcome);
    runtime.set_result(outcome.dto.available.clone(), outcome.dto.error.clone());
    Ok(outcome.dto)
}

/// `update_status`: current version, configured channel, the last known
/// result and the shared check timestamps. Never touches the network.
#[tauri::command(async)]
pub async fn update_status(
    state: State<'_, AppState>,
    runtime: State<'_, UpdateRuntime>,
) -> Result<UpdateStatusDto, String> {
    let (config, paths, _) = crate::state::chat_snapshot(&state)?;
    let update_dir = paths.update_dir();
    let persisted = read_state(&update_dir);
    let (runtime_available, error, checking, _) = runtime.snapshot();
    let channel = channel_from_config(&config.update.channel);
    let available =
        runtime_available.or_else(|| available_from_state(&persisted, wit_core::VERSION, channel));
    Ok(UpdateStatusDto {
        current: wit_core::VERSION.to_string(),
        channel: channel.as_str().to_string(),
        available,
        error,
        checking,
        disabled: !config.update.check || updates_disabled_from_env(),
        last_checked_at: persisted.last_checked_at,
    })
}

/// A newer version recorded by a previous (CLI or GUI) check, without any
/// network call. Only a well-formed version strictly newer than `current`
/// counts, and only on a channel the configured subscription accepts (a beta
/// result recorded by the CLI must not banner on a stable install). The shared
/// state never turns into a false banner.
fn available_from_state(
    state: &wit_update::CheckState,
    current: &str,
    channel: Channel,
) -> Option<UpdateAvailableDto> {
    let seen = state.last_version.as_deref()?;
    let seen = parse_version(seen).ok()?;
    let current = parse_version(current).ok()?;
    let seen_channel = state
        .last_channel
        .as_deref()
        .and_then(|raw| Channel::parse(raw).ok())
        .unwrap_or(Channel::Stable);
    if !channel.accepts(seen_channel) {
        return None;
    }
    (seen > current).then(|| UpdateAvailableDto {
        version: seen.to_string(),
        channel: seen_channel.as_str().to_string(),
    })
}

/// Persist the shared daily-check state so the GUI and CLI share the 24 h
/// interval and the 30 min failure backoff.
fn record_outcome(cfg: &CheckConfig, outcome: &CheckOutcome) {
    let updater = match build_updater(cfg) {
        Ok(updater) => updater,
        Err(_) => return,
    };
    let _ = if outcome.dto.error.is_some() {
        updater.record_failure()
    } else {
        updater.record_success(outcome.info.as_ref())
    };
}

/// The archive staged by `update_apply`, ready for the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StagedGui {
    pub version: String,
    pub channel: String,
    pub archive: PathBuf,
    pub sha256: String,
}

/// Re-check, then download and verify the GUI archive. Nothing is applied
/// here: the helper replaces files only after this process exits.
pub(crate) async fn stage_gui_archive(cfg: &CheckConfig) -> Result<StagedGui, String> {
    let outcome = run_check(cfg).await;
    if let Some(error) = outcome.dto.error {
        return Err(error);
    }
    let info = outcome
        .info
        .ok_or_else(|| "update: this build is already up to date".to_string())?;
    // The check keeps its short bound; the archive download gets a longer
    // per-request timeout (still capped by STAGE_TIMEOUT overall).
    let stage_cfg = CheckConfig {
        timeout: STAGE_HTTP_TIMEOUT,
        ..cfg.clone()
    };
    let updater = build_updater(&stage_cfg).map_err(|err| capped_line(&err.to_string()))?;
    let archive = tokio::time::timeout(STAGE_TIMEOUT, updater.stage(&info))
        .await
        .map_err(|_| {
            format!(
                "update: download timed out after {} s",
                STAGE_TIMEOUT.as_secs()
            )
        })?
        .map_err(|err| capped_line(&err.to_string()))?;
    Ok(StagedGui {
        version: info.version.to_string(),
        channel: info.channel.to_string(),
        archive,
        sha256: info.asset.sha256.clone(),
    })
}

/// Detached helper invocation. `relaunch`, `menu_cli` and `log` are absolute
/// paths next to the installed binaries; the helper takes the per-install
/// `apply.lock` itself and retries for up to 120 s while this process (or a
/// long-lived MCP server) still holds a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HelperSpec {
    pub helper: PathBuf,
    pub archive: PathBuf,
    pub sha256: String,
    pub install_dir: PathBuf,
    pub relaunch: PathBuf,
    pub menu_cli: PathBuf,
    pub log: PathBuf,
}

impl HelperSpec {
    /// Build the spec for the running install.
    pub fn for_staged(install_dir: &Path, staged: &StagedGui) -> Self {
        Self {
            helper: install_dir.join(HELPER_EXE),
            archive: staged.archive.clone(),
            sha256: staged.sha256.clone(),
            install_dir: install_dir.to_path_buf(),
            relaunch: install_dir.join(GUI_EXE),
            menu_cli: install_dir.join(MENU_CLI_EXE),
            log: install_dir.join(HELPER_LOG),
        }
    }

    /// Exact argument vector (no shell, no interpolation). `--wait-pid` is not
    /// part of the helper contract: it retries the apply while this process
    /// exits, then relaunches the GUI.
    pub fn args(&self) -> Vec<String> {
        vec![
            "--archive".to_string(),
            self.archive.display().to_string(),
            "--sha256".to_string(),
            self.sha256.clone(),
            "--install-dir".to_string(),
            self.install_dir.display().to_string(),
            "--relaunch".to_string(),
            self.relaunch.display().to_string(),
            "--menu-cli".to_string(),
            self.menu_cli.display().to_string(),
            "--log".to_string(),
            self.log.display().to_string(),
        ]
    }
}

/// Fail early with a clear message when the packaged helper is missing.
fn require_helper(path: &Path) -> Result<(), String> {
    if path.is_file() {
        Ok(())
    } else {
        Err(format!(
            "update: {HELPER_EXE} is missing next to the app ({}); reinstall from a signed release",
            path.display()
        ))
    }
}

/// Spawn the detached helper. The helper outlives this process (the GUI exits
/// right after), so stdio is detached and no console window is created.
fn spawn_helper(spec: &HelperSpec) -> Result<(), String> {
    require_helper(&spec.helper)?;
    let mut command = std::process::Command::new(&spec.helper);
    command
        .args(spec.args())
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP: the helper outlives the
        // exiting GUI and never attaches to a console.
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        command.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    command.spawn().map(|_child| ()).map_err(|err| {
        format!(
            "update: cannot start {HELPER_EXE} ({}): {err}",
            spec.helper.display()
        )
    })
}

/// `update_apply`: stage the GUI archive and hand off to the helper. The
/// command returns after the helper is running; the app exits shortly after
/// so the helper can replace the locked GUI image and relaunch it.
#[tauri::command(async)]
pub async fn update_apply(
    app: AppHandle,
    state: State<'_, AppState>,
    runtime: State<'_, UpdateRuntime>,
) -> Result<UpdateApplyDto, String> {
    {
        let inner = runtime.lock();
        if inner.applying {
            return Err("update: an update is already being applied".to_string());
        }
    }
    let cfg = check_config(&state, CHECK_TIMEOUT)?;
    require_helper(&cfg.install_dir.join(HELPER_EXE))?;
    {
        runtime.lock().applying = true;
    }
    let staged = match stage_gui_archive(&cfg).await {
        Ok(staged) => staged,
        Err(error) => {
            let mut inner = runtime.lock();
            inner.applying = false;
            inner.error = Some(error.clone());
            return Err(error);
        }
    };
    let spec = HelperSpec::for_staged(&cfg.install_dir, &staged);
    if let Err(error) = spawn_helper(&spec) {
        let mut inner = runtime.lock();
        inner.applying = false;
        inner.error = Some(error.clone());
        return Err(error);
    }
    {
        let mut inner = runtime.lock();
        inner.available = Some(UpdateAvailableDto {
            version: staged.version.clone(),
            channel: staged.channel.clone(),
        });
        inner.error = None;
    }
    let _ = app.emit(
        EVENT_UPDATE_APPLYING,
        UpdateAvailableDto {
            version: staged.version.clone(),
            channel: staged.channel.clone(),
        },
    );
    let handle = app.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(EXIT_DELAY).await;
        handle.exit(0);
    });
    Ok(UpdateApplyDto {
        started: true,
        version: staged.version,
    })
}

/// True when the launch check may run: config opt-in and no `WIT_NO_UPDATE`.
/// Injected env getter so the policy is testable without mutating the process.
pub(crate) fn launch_check_allowed(
    check_enabled: bool,
    getenv: impl Fn(&str) -> Option<String>,
) -> bool {
    check_enabled && !wit_update::updates_disabled(getenv)
}

/// Run the notify-only check once after the window loads (spec §12): no
/// network when disabled, no network inside the 24 h interval or the 30 min
/// failure backoff, one check under the shared single-flight lock. Emits
/// `update://available` only when a newer release is found.
pub fn spawn_launch_check(app: AppHandle) {
    let Some(state) = app.try_state::<AppState>() else {
        return;
    };
    let Ok((config, paths, _)) = crate::state::chat_snapshot(&state) else {
        return;
    };
    if !launch_check_allowed(config.update.check, |name| std::env::var(name).ok()) {
        return;
    }
    let Some(runtime) = app.try_state::<UpdateRuntime>() else {
        return;
    };
    let update_dir = paths.update_dir();
    let persisted = read_state(&update_dir);
    let now = wit_update::now_unix();
    let channel = channel_from_config(&config.update.channel);
    if let Some(reason) = skip_reason(&persisted, now, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS) {
        // A recent check already answered: reuse its result without network.
        if reason == SkipReason::Fresh
            && let Some(available) = available_from_state(&persisted, wit_core::VERSION, channel)
        {
            runtime.set_result(Some(available.clone()), None);
            let _ = app.emit(
                EVENT_UPDATE_AVAILABLE,
                UpdateCheckDto {
                    current: wit_core::VERSION.to_string(),
                    available: Some(available),
                    error: None,
                },
            );
        }
        return;
    }
    let install_dir = match std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
    {
        Some(dir) => dir,
        None => return,
    };
    let cfg = CheckConfig {
        channel,
        current_version: wit_core::VERSION.to_string(),
        update_dir,
        install_dir,
        token: github_token_from_env(),
        api_base: None,
        repo: None,
        keys: None,
        timeout: CHECK_TIMEOUT,
    };
    runtime.set_checking(true);
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(LAUNCH_CHECK_DELAY).await;
        let runtime = app.state::<UpdateRuntime>();
        // Build before taking the lock: a build with no trusted key must not
        // create a staging directory or a lock file (same rule as the CLI).
        if let Err(err) = build_updater(&cfg) {
            runtime.set_result(None, Some(capped_line(&err.to_string())));
            return;
        }
        let lock = match try_lock(&cfg.update_dir, now, STALE_LOCK_SECS) {
            Ok(Some(lock)) => lock,
            _ => {
                runtime.set_checking(false);
                return;
            }
        };
        let outcome = run_check(&cfg).await;
        drop(lock);
        record_outcome(&cfg, &outcome);
        runtime.set_result(outcome.dto.available.clone(), outcome.dto.error.clone());
        if outcome.dto.available.is_some() {
            let _ = app.emit(EVENT_UPDATE_AVAILABLE, outcome.dto);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine as _;
    use ed25519_dalek::SigningKey;
    use serde_json::json;
    use wiremock::matchers::{method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};

    const CURRENT: &str = "0.1.1";
    const GUI_NAME: &str = "what-is-this-gui-windows-x86_64.zip";
    const CLI_NAME: &str = "what-is-this-windows-x86_64.zip";

    fn signing_key() -> SigningKey {
        SigningKey::from_bytes(&[7u8; 32])
    }

    fn trusted(key: &SigningKey) -> TrustedKeys {
        let public =
            base64::engine::general_purpose::STANDARD.encode(key.verifying_key().to_bytes());
        TrustedKeys::from_base64([public]).unwrap()
    }

    fn manifest_bytes(version: &str, base: &str, assets: &[(&str, &str, &str)]) -> Vec<u8> {
        let assets: Vec<serde_json::Value> = assets
            .iter()
            .map(|(kind, name, sha)| {
                json!({
                    "kind": kind,
                    "os": "windows",
                    "arch": "x86_64",
                    "name": name,
                    "url": format!("{base}/download/{name}"),
                    "sha256": sha,
                })
            })
            .collect();
        serde_json::to_vec_pretty(&json!({
            "version": version,
            "channel": "stable",
            "min_config_version": 1,
            "published_at": "2026-12-03T10:00:00Z",
            "assets": assets,
        }))
        .unwrap()
    }

    struct Fixture {
        server: MockServer,
        key: SigningKey,
    }

    impl Fixture {
        async fn new() -> Self {
            Self {
                server: MockServer::start().await,
                key: signing_key(),
            }
        }

        async fn serve(&self, at: &str, body: Vec<u8>) {
            Mock::given(method("GET"))
                .and(path(at))
                .respond_with(ResponseTemplate::new(200).set_body_bytes(body))
                .mount(&self.server)
                .await;
        }

        /// Serve one stable release with the given assets and a valid
        /// signature. `assets` are `(kind, name, body)`; the archive bodies are
        /// served at `/download/<name>`.
        async fn serve_release(&self, tag: &str, assets: &[(&str, &str, &[u8])]) {
            let mut rows: Vec<(&str, String, String)> = Vec::new();
            for (kind, name, body) in assets {
                let sha = wit_update::sha256_hex(body);
                self.serve(&format!("/download/{name}"), body.to_vec())
                    .await;
                rows.push((*kind, (*name).to_string(), sha));
            }
            let rows: Vec<(&str, &str, &str)> = rows
                .iter()
                .map(|(kind, name, sha)| (*kind, name.as_str(), sha.as_str()))
                .collect();
            let manifest = manifest_bytes(tag.trim_start_matches('v'), &self.server.uri(), &rows);
            let signature = wit_update::sign_manifest(&manifest, &self.key);
            self.serve(&format!("/releases/{tag}/release.json"), manifest)
                .await;
            self.serve(
                &format!("/releases/{tag}/release.json.sig"),
                signature.into_bytes(),
            )
            .await;
        }

        async fn serve_listing(&self, tags: &[(&str, bool)]) {
            let base = self.server.uri();
            let releases: Vec<serde_json::Value> = tags
                .iter()
                .map(|(tag, prerelease)| {
                    json!({
                        "tag_name": tag,
                        "draft": false,
                        "prerelease": prerelease,
                        "assets": [
                            {"name": "release.json", "browser_download_url": format!("{base}/releases/{tag}/release.json")},
                            {"name": "release.json.sig", "browser_download_url": format!("{base}/releases/{tag}/release.json.sig")},
                        ],
                    })
                })
                .collect();
            Mock::given(method("GET"))
                .and(path("/repos/owner/repo/releases"))
                .respond_with(ResponseTemplate::new(200).set_body_json(releases))
                .mount(&self.server)
                .await;
        }

        fn config(&self, update_dir: &Path) -> CheckConfig {
            CheckConfig {
                channel: Channel::Stable,
                current_version: CURRENT.to_string(),
                update_dir: update_dir.to_path_buf(),
                install_dir: update_dir.join("install"),
                token: None,
                api_base: Some(self.server.uri()),
                repo: Some("owner/repo".to_string()),
                keys: Some(trusted(&self.key)),
                timeout: Duration::from_secs(5),
            }
        }
    }

    #[tokio::test]
    async fn check_selects_the_gui_asset_and_reports_the_new_version() {
        let fixture = Fixture::new().await;
        fixture
            .serve_release(
                "v0.2.0",
                &[
                    ("cli", CLI_NAME, b"cli-bytes"),
                    ("gui", GUI_NAME, b"gui-bytes"),
                ],
            )
            .await;
        fixture.serve_listing(&[("v0.2.0", false)]).await;
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_check(&fixture.config(dir.path())).await;
        assert_eq!(outcome.dto.current, CURRENT);
        assert_eq!(
            outcome.dto.available,
            Some(UpdateAvailableDto {
                version: "0.2.0".to_string(),
                channel: "stable".to_string(),
            })
        );
        assert!(outcome.dto.error.is_none());
        let info = outcome.info.expect("verified release");
        assert_eq!(info.asset.kind, AssetKind::Gui);
        assert_eq!(info.asset.name, GUI_NAME);
    }

    #[tokio::test]
    async fn check_reports_up_to_date_without_an_error() {
        let fixture = Fixture::new().await;
        fixture
            .serve_release("v0.1.1", &[("gui", GUI_NAME, b"gui-bytes")])
            .await;
        fixture.serve_listing(&[("v0.1.1", false)]).await;
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_check(&fixture.config(dir.path())).await;
        assert_eq!(
            outcome.dto,
            UpdateCheckDto {
                current: CURRENT.to_string(),
                available: None,
                error: None,
            }
        );
        assert!(outcome.info.is_none());
    }

    #[tokio::test]
    async fn a_release_without_a_gui_asset_is_an_error_not_up_to_date() {
        let fixture = Fixture::new().await;
        fixture
            .serve_release("v0.2.0", &[("cli", CLI_NAME, b"cli-bytes")])
            .await;
        fixture.serve_listing(&[("v0.2.0", false)]).await;
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_check(&fixture.config(dir.path())).await;
        assert!(outcome.dto.available.is_none());
        let error = outcome.dto.error.expect("gui asset error");
        assert!(error.contains("gui"), "{error}");
    }

    #[tokio::test]
    async fn transport_failure_is_reported_in_the_dto() {
        let fixture = Fixture::new().await;
        // No listing mounted: wiremock answers 404.
        let dir = tempfile::tempdir().unwrap();
        let outcome = run_check(&fixture.config(dir.path())).await;
        assert!(outcome.dto.available.is_none());
        let error = outcome.dto.error.expect("http error");
        assert!(error.contains("HTTP 404"), "{error}");
    }

    #[tokio::test]
    async fn staging_downloads_the_gui_archive_and_keeps_its_signed_digest() {
        let fixture = Fixture::new().await;
        fixture
            .serve_release(
                "v0.2.0",
                &[
                    ("cli", CLI_NAME, b"cli-bytes"),
                    ("gui", GUI_NAME, b"gui-bytes"),
                ],
            )
            .await;
        fixture.serve_listing(&[("v0.2.0", false)]).await;
        let dir = tempfile::tempdir().unwrap();
        let staged = stage_gui_archive(&fixture.config(dir.path()))
            .await
            .expect("staged");
        assert_eq!(staged.version, "0.2.0");
        assert_eq!(staged.channel, "stable");
        assert_eq!(staged.archive.file_name().unwrap(), GUI_NAME);
        assert_eq!(
            std::fs::read(&staged.archive).unwrap(),
            b"gui-bytes",
            "the gui archive is staged, never the cli one"
        );
        assert_eq!(staged.sha256, wit_update::sha256_hex(b"gui-bytes"));
    }

    #[test]
    fn helper_arguments_are_exact_and_shell_free() {
        let spec = HelperSpec {
            helper: PathBuf::from(r"C:\app\wit-update-helper.exe"),
            archive: PathBuf::from(r"C:\cache\updates\0.2.0\gui.zip"),
            sha256: "a".repeat(64),
            install_dir: PathBuf::from(r"C:\app"),
            relaunch: PathBuf::from(r"C:\app\WhatIsThis.exe"),
            menu_cli: PathBuf::from(r"C:\app\what-is-this.exe"),
            log: PathBuf::from(r"C:\app\update.log"),
        };
        assert_eq!(
            spec.args(),
            vec![
                "--archive",
                r"C:\cache\updates\0.2.0\gui.zip",
                "--sha256",
                &"a".repeat(64),
                "--install-dir",
                r"C:\app",
                "--relaunch",
                r"C:\app\WhatIsThis.exe",
                "--menu-cli",
                r"C:\app\what-is-this.exe",
                "--log",
                r"C:\app\update.log",
            ]
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>()
        );
        assert!(
            !spec.args().iter().any(|arg| arg == "--wait-pid"),
            "the helper contract has no --wait-pid"
        );
    }

    #[test]
    fn for_staged_uses_absolute_paths_next_to_the_binaries() {
        let staged = StagedGui {
            version: "0.2.0".to_string(),
            channel: "stable".to_string(),
            archive: PathBuf::from(r"C:\cache\updates\0.2.0\gui.zip"),
            sha256: "b".repeat(64),
        };
        let spec = HelperSpec::for_staged(Path::new(r"C:\app"), &staged);
        assert_eq!(spec.helper, PathBuf::from(r"C:\app\wit-update-helper.exe"));
        assert_eq!(spec.relaunch, PathBuf::from(r"C:\app\WhatIsThis.exe"));
        assert_eq!(spec.menu_cli, PathBuf::from(r"C:\app\what-is-this.exe"));
        assert_eq!(spec.log, PathBuf::from(r"C:\app\update.log"));
        assert_eq!(spec.archive, staged.archive);
        assert_eq!(spec.sha256, staged.sha256);
    }

    #[test]
    fn a_missing_helper_is_a_clear_error_and_never_spawns() {
        let dir = tempfile::tempdir().unwrap();
        let spec = HelperSpec {
            helper: dir.path().join(HELPER_EXE),
            archive: dir.path().join("gui.zip"),
            sha256: "a".repeat(64),
            install_dir: dir.path().to_path_buf(),
            relaunch: dir.path().join(GUI_EXE),
            menu_cli: dir.path().join(MENU_CLI_EXE),
            log: dir.path().join(HELPER_LOG),
        };
        let error = spawn_helper(&spec).unwrap_err();
        assert!(error.contains(HELPER_EXE), "{error}");
        assert!(error.contains("reinstall"), "{error}");
    }

    #[test]
    fn launch_check_honours_the_config_and_the_env_opt_out() {
        assert!(launch_check_allowed(true, |_| None));
        assert!(!launch_check_allowed(false, |_| None));
        for value in ["1", "true", "YES", " on "] {
            assert!(!launch_check_allowed(true, |name| {
                (name == wit_update::ENV_NO_UPDATE).then(|| value.to_string())
            }));
        }
        assert!(launch_check_allowed(true, |name| {
            (name == wit_update::ENV_NO_UPDATE).then(|| "0".to_string())
        }));
    }

    #[test]
    fn a_persisted_newer_version_becomes_available_without_network() {
        let state = wit_update::CheckState {
            last_checked_at: Some(10),
            last_version: Some("0.2.0".to_string()),
            last_channel: Some("stable".to_string()),
            ..wit_update::CheckState::default()
        };
        assert_eq!(
            available_from_state(&state, CURRENT, Channel::Stable),
            Some(UpdateAvailableDto {
                version: "0.2.0".to_string(),
                channel: "stable".to_string(),
            })
        );
        let same = wit_update::CheckState {
            last_version: Some(CURRENT.to_string()),
            ..wit_update::CheckState::default()
        };
        assert_eq!(available_from_state(&same, CURRENT, Channel::Stable), None);
        let broken = wit_update::CheckState {
            last_version: Some("not-a-version".to_string()),
            ..wit_update::CheckState::default()
        };
        assert_eq!(
            available_from_state(&broken, CURRENT, Channel::Stable),
            None
        );
    }

    #[test]
    fn a_beta_result_never_banners_on_a_stable_install() {
        let state = wit_update::CheckState {
            last_version: Some("0.3.0-beta.1".to_string()),
            last_channel: Some("beta".to_string()),
            ..wit_update::CheckState::default()
        };
        assert_eq!(available_from_state(&state, CURRENT, Channel::Stable), None);
        assert_eq!(
            available_from_state(&state, CURRENT, Channel::Beta),
            Some(UpdateAvailableDto {
                version: "0.3.0-beta.1".to_string(),
                channel: "beta".to_string(),
            })
        );
    }

    #[test]
    fn config_channel_falls_back_to_stable() {
        assert_eq!(channel_from_config("beta"), Channel::Beta);
        assert_eq!(channel_from_config("stable"), Channel::Stable);
        assert_eq!(channel_from_config("nightly"), Channel::Stable);
    }
}
