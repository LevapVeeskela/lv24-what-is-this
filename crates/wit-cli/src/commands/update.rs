#![forbid(unsafe_code)]

//! The `update` command and the daily notify-only check.
//!
//! Contract (spec §12):
//!
//! - Plain `update` and `update --check` report only and never download;
//!   `--yes` downloads, verifies the signed SHA-256 and applies;
//!   `--rollback` restores the `.previous` files. `--channel` overrides
//!   `[update] channel`.
//! - stdout carries the report (`current:`, `update available:`,
//!   `downloaded:`, `applied:`, `update applied:`, `up to date:`,
//!   `rolled back:`) and nothing else. The background notification goes to
//!   stderr so `ask`/`--json` output stays clean.
//! - Exit codes reuse the CLI mapping: trust, manifest, checksum and rollback
//!   precondition failures are configuration errors (3); GitHub transport
//!   failures are provider errors (4); local I/O failures are 1. A successful
//!   check that finds an update exits 0; the daily check never changes the
//!   exit code.
//! - The background check runs at most once per 24 h under a single-flight
//!   lock shared with the GUI, backs off 30 min after a failure, and is
//!   suppressed by `WIT_NO_UPDATE` or `[update] check = false`. It never runs
//!   for `mcp`, `update`, `menu` or `open` (menu/Explorer paths must not do
//!   network I/O; the GUI runs its own check under the same lock).

use std::env;
use std::time::Duration;

use wit_core::{KeyringStore, SecretStore, WitError};
use wit_update::{
    Channel, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS, ReleaseInfo, STALE_LOCK_SECS, TrustedKeys,
    UpdateError, Updater, UpdaterOptions, default_install_dir, default_update_dir, mark_notified,
    now_unix, read_state, skip_reason, try_lock,
};

use super::common;
use crate::cli::{Cli, Command, UpdateArgs};

/// Environment variable holding a GitHub API token (checked first).
pub const ENV_GITHUB_TOKEN: &str = "WIT_GITHUB_TOKEN";
/// Fallback token variable shared with `gh` and CI.
pub const ENV_GITHUB_TOKEN_FALLBACK: &str = "GITHUB_TOKEN";
/// Fallback token variable shared with the GitHub CLI.
pub const ENV_GH_TOKEN: &str = "GH_TOKEN";
/// Keychain account holding a GitHub token.
pub const KEYRING_GITHUB_TOKEN_ACCOUNT: &str = "github/token";
/// Upper bound for one background release lookup.
pub const DAILY_CHECK_TIMEOUT: Duration = Duration::from_secs(3);

/// Run `what-is-this update`.
pub async fn run(args: &UpdateArgs, cli: &Cli) -> wit_core::Result<()> {
    let (_, loaded) = common::load_config(cli)?;
    let channel = resolve_channel(args.channel.as_deref(), &loaded.config)?;

    // Rollback is a local operation on `.previous` files and must keep working
    // even in a build that embeds no release key (e.g. after a key rotation).
    if args.rollback {
        let updater = build_updater(channel, false)?;
        return print_rollback(&updater);
    }

    let updater = build_updater(channel, true)?;

    println!(
        "current: {version} ({os}/{arch})",
        version = updater.current_version(),
        os = std::env::consts::OS,
        arch = std::env::consts::ARCH
    );
    println!("channel: {channel}");

    let info = updater.check().await.map_err(map_update_error)?;
    let Some(info) = info else {
        println!(
            "up to date: {version} ({channel})",
            version = updater.current_version()
        );
        return Ok(());
    };
    println!(
        "update available: {version} ({channel})",
        version = info.version,
        channel = info.channel
    );
    if info.requires_newer_config() {
        println!(
            "note: release {} expects config version {}; this build supports {}",
            info.version,
            info.manifest.min_config_version,
            wit_update::SUPPORTED_CONFIG_VERSION
        );
    }

    if !args.yes {
        println!("run `what-is-this update --yes` to install");
        return Ok(());
    }

    let report = updater.install(&info).await.map_err(map_update_error)?;
    println!("downloaded: {} (sha256 verified)", info.asset.name);
    for name in &report.applied {
        println!("applied: {name}");
    }
    println!(
        "update applied: {} (restart running instances to use it)",
        info.version
    );
    Ok(())
}

fn print_rollback(updater: &Updater) -> wit_core::Result<()> {
    let report = updater.rollback().map_err(map_update_error)?;
    for name in &report.restored {
        println!("rolled back: {name}");
    }
    println!(
        "rolled back {} file(s) in {}",
        report.restored.len(),
        report.target_dir.display()
    );
    Ok(())
}

/// Resolve the channel: `--channel` wins over `[update] channel`.
fn resolve_channel(flag: Option<&str>, config: &wit_core::Config) -> wit_core::Result<Channel> {
    let value = flag.unwrap_or(&config.update.channel);
    Channel::parse(value).map_err(map_update_error)
}

/// True when the daily notify-only check should run before this command.
///
/// Excluded: `mcp` (stdout is protocol-only, and a server start must not
/// wait), `update` (does its own explicit check), `menu` (Explorer/registry
/// paths never do network I/O) and `open` (the GUI runs its own check under
/// the same lock). `help`/`version` never reach this code: clap handles them.
pub fn should_run_daily_check(command: &Command) -> bool {
    !matches!(
        command,
        Command::Mcp { .. }
            | Command::Update(_)
            | Command::Menu { .. }
            | Command::Open { .. }
            | Command::Context { .. }
            | Command::Chat { .. }
            | Command::Completions { .. }
            | Command::Providers {
                action: crate::cli::ProvidersAction::Discover
            }
            | Command::Ask { ndjson: true, .. }
            | Command::Ask {
                local_tokenizer: true,
                ..
            }
            | Command::Ask {
                embedding_provider: Some(_),
                ..
            }
    )
}

/// Run the daily notify-only check; never fails and never changes the exit
/// code. Prints at most one line to stderr per new version.
pub async fn maybe_notify(cli: &Cli) {
    if wit_update::updates_disabled_from_env() {
        return;
    }
    let Ok((_, loaded)) = common::load_config(cli) else {
        return;
    };
    if !loaded.config.update.check {
        return;
    }
    let Ok(channel) = Channel::parse(&loaded.config.update.channel) else {
        return;
    };
    let Ok(update_dir) = default_update_dir() else {
        return;
    };
    let now = now_unix();
    let state = read_state(&update_dir);
    if skip_reason(&state, now, DAILY_INTERVAL_SECS, RETRY_BACKOFF_SECS).is_some() {
        return;
    }
    // Build the updater before taking the lock: a build without trusted keys
    // must refuse without creating the staging directory or a lock file.
    let Ok(updater) = build_updater(channel, true) else {
        return;
    };
    let Ok(Some(_lock)) = try_lock(&update_dir, now, STALE_LOCK_SECS) else {
        return;
    };
    match tokio::time::timeout(DAILY_CHECK_TIMEOUT, updater.check()).await {
        Ok(Ok(info)) => {
            let _ = updater.record_success(info.as_ref());
            if let Some(info) = info {
                notify_once(&update_dir, &info);
            }
        }
        // Timeouts, network errors and rejected releases back off for 30 min.
        _ => {
            let _ = updater.record_failure();
        }
    }
}

fn notify_once(update_dir: &std::path::Path, info: &ReleaseInfo) {
    let state = read_state(update_dir);
    let version = info.version.to_string();
    if mark_notified(update_dir, &state, &version).unwrap_or(false) {
        eprintln!("note: update {version} available; run `what-is-this update --yes`");
    }
}

/// Build the updater for this build and channel.
///
/// `require_keys` is true for check/apply flows (a build with no embedded key
/// refuses to update) and false for rollback, which only touches local
/// `.previous` files.
fn build_updater(channel: Channel, require_keys: bool) -> wit_core::Result<Updater> {
    let keys = TrustedKeys::embedded().map_err(map_update_error)?;
    if require_keys && keys.is_empty() {
        return Err(WitError::Config(
            "this build has no trusted release keys; reinstall from a signed release".to_string(),
        ));
    }
    Updater::new(UpdaterOptions {
        repo: None,
        api_base: None,
        channel,
        current_version: wit_core::VERSION.to_string(),
        os: None,
        arch: None,
        keys: Some(keys),
        token: github_token(),
        update_dir: default_update_dir().map_err(map_update_error)?,
        install_dir: default_install_dir().map_err(map_update_error)?,
        timeout: None,
    })
    .map_err(map_update_error)
}

/// Resolve a GitHub API token: env vars first, then the keychain.
///
/// Never logged. A keychain failure is ignored (anonymous requests still work
/// within the shared rate limit).
pub fn github_token() -> Option<String> {
    for name in [ENV_GITHUB_TOKEN, ENV_GITHUB_TOKEN_FALLBACK, ENV_GH_TOKEN] {
        if let Ok(value) = env::var(name) {
            let value = value.trim();
            if !value.is_empty() {
                return Some(value.to_string());
            }
        }
    }
    let store = KeyringStore::new(wit_core::KEYRING_SERVICE);
    store
        .get(KEYRING_GITHUB_TOKEN_ACCOUNT)
        .ok()
        .flatten()
        .map(|secret| secret.expose().to_string())
}

/// Map updater failures onto the CLI exit-code contract.
///
/// Trust, manifest, checksum and rollback-precondition failures are
/// configuration errors (exit 3); GitHub transport failures are provider
/// errors (exit 4); local I/O stays the generic exit 1.
pub fn map_update_error(err: UpdateError) -> WitError {
    match err {
        UpdateError::Io(err) => WitError::Io(err),
        UpdateError::Json(err) => WitError::Json(err),
        err @ (UpdateError::Network(_)
        | UpdateError::Http { .. }
        | UpdateError::TooLarge { .. }) => WitError::Provider(err.to_string()),
        err => WitError::Config(err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn daily_check_targets() {
        assert!(!should_run_daily_check(&Command::Mcp { modern: false }));
        assert!(!should_run_daily_check(&Command::Mcp { modern: true }));
        assert!(!should_run_daily_check(&Command::Providers {
            action: crate::cli::ProvidersAction::Discover
        }));
        assert!(!should_run_daily_check(&Command::Context {
            action: crate::cli::ContextAction::Preview {
                provider: None,
                question: None,
                content_relevant: false,
                paths: vec!["a.txt".into()],
            }
        }));
        assert!(!should_run_daily_check(&Command::Ask {
            question: "q".into(),
            provider: None,
            model: None,
            json: false,
            ndjson: true,
            relevant: false,
            content_relevant: false,
            embedding_provider: None,
            local_tokenizer: false,
            paths: vec!["a.txt".into()],
        }));
        assert!(!should_run_daily_check(&Command::Menu {
            action: crate::cli::MenuAction::Status
        }));
        assert!(should_run_daily_check(&Command::Doctor { network: false }));
        assert!(should_run_daily_check(&Command::Config {
            action: crate::cli::ConfigAction::Path
        }));
    }

    #[test]
    fn channel_flag_overrides_config() {
        let config = wit_core::Config::default();
        assert_eq!(
            resolve_channel(Some("beta"), &config).unwrap(),
            Channel::Beta
        );
        assert_eq!(resolve_channel(None, &config).unwrap(), Channel::Stable);
        assert!(resolve_channel(Some("nightly"), &config).is_err());
    }

    #[test]
    fn errors_map_to_the_documented_exit_codes() {
        assert!(matches!(
            map_update_error(UpdateError::NoTrustedKeys),
            WitError::Config(_)
        ));
        assert!(matches!(
            map_update_error(UpdateError::BadSignature),
            WitError::Config(_)
        ));
        assert!(matches!(
            map_update_error(UpdateError::Checksum {
                path: "x".to_string(),
                expected: "a".to_string(),
                actual: "b".to_string()
            }),
            WitError::Config(_)
        ));
        assert!(matches!(
            map_update_error(UpdateError::Network("offline".to_string())),
            WitError::Provider(_)
        ));
        assert!(matches!(
            map_update_error(UpdateError::Io(std::io::Error::other("disk"))),
            WitError::Io(_)
        ));
    }
}
