#![forbid(unsafe_code)]

//! Self-updater for What Is This?.
//!
//! Mirrors `lv24-brain`'s updater: a signed `release.json` published on GitHub
//! Releases, SHA-256-pinned artifacts, a staging directory, atomic replacement
//! with `.previous` backups, rollback and a notify-only daily check (spec
//! §12). Shared by the CLI and the desktop app.
//!
//! Security model:
//!
//! - The manifest is only trusted after its detached Ed25519 signature
//!   verifies over `b"lv24-what-is-this release manifest v1\n"` plus the exact
//!   downloaded bytes, using a key compiled into this build
//!   ([`manifest::TRUSTED_RELEASE_KEYS`]); an empty key list refuses updates.
//! - Artifacts are HTTPS-only (loopback HTTP is accepted so tests can use a
//!   local mock server), size-capped and verified against the signed SHA-256
//!   before they are staged or applied.
//! - The GitHub token authenticates API requests only and is never attached to
//!   asset downloads.
//! - Rollback copies are kept next to the binaries so a bad release can be
//!   undone with `what-is-this update --rollback`.
//!
//! Two apply entry points share the same per-install `apply.lock`, the same
//! digest re-check and the same rollback: [`Updater::install`] (stage,
//! unpack, apply, prune) and [`apply_archive`] (an already staged archive).
//! The CLI applies in-process with [`Updater::install`]; the desktop app
//! spawns the detached [`HELPER_BIN`] (`wit-update-helper`), which retries
//! [`apply_archive`] while a long-lived process still holds a file and then
//! restarts the GUI. [`GUI_ASSET_FILES`] lists what the Windows `gui` asset
//! must contain.
//!
//! Known gaps (tracked for the release milestone): `min_config_version` is
//! enforced by [`Updater::install`]/[`Updater::stage`] but cannot be checked by
//! [`apply_archive`] (an archive carries no manifest), and MSIX
//! re-registration after an update is not wired yet.

pub mod channel;
pub mod error;
pub mod github;
pub mod manifest;
pub mod staging;
pub mod state;
pub mod updater;

use std::path::PathBuf;

pub use channel::Channel;
pub use error::{Result, UpdateError};
pub use github::{
    DEFAULT_API_BASE, DEFAULT_TIMEOUT, GitHubAsset, GitHubRelease, Http, MAX_DOWNLOAD_BYTES,
    ReleaseSource, is_loopback, is_secure_url, validate_url,
};
pub use manifest::{
    AssetKind, MANIFEST_ASSET, MAX_MANIFEST_BYTES, MAX_SIGNATURE_BYTES, ReleaseAsset,
    ReleaseManifest, SIGNATURE_ASSET, SIGNATURE_CONTEXT, SUPPORTED_CONFIG_VERSION,
    TRUSTED_RELEASE_KEYS, TrustedKeys, is_valid_sha256, normalize_sha256, parse_version,
    sha256_hex, sign_manifest, signed_message, verify_signature,
};
pub use staging::{
    ApplyReport, GUI_ASSET_FILES, MAX_ARCHIVE_ENTRIES, MAX_UNPACKED_BYTES, RollbackReport,
    apply_archive, apply_payload, default_update_dir, payload_file_names, prune_versions, rollback,
    sha256_file, unpack_zip, verify_file, version_dir,
};
pub use state::{
    APPLY_LOCK_FILE, CheckLock, CheckState, DAILY_INTERVAL_SECS, ENV_NO_UPDATE, LAST_CHECK_FILE,
    LOCK_FILE, RETRY_BACKOFF_SECS, STALE_APPLY_LOCK_SECS, STALE_LOCK_SECS, SkipReason, is_fresh,
    is_truthy, mark_notified, now_unix, read_state, record_failure, record_success, skip_reason,
    try_lock, try_lock_file, updates_disabled, updates_disabled_from_env, write_state,
};
pub use updater::{DEFAULT_REPO, ENV_API_BASE, ENV_REPO, ReleaseInfo, Updater, UpdaterOptions};

/// File name of the detached apply helper shipped next to the binaries.
///
/// The helper takes `--archive`, `--sha256`, `--install-dir` and the optional
/// `--relaunch`, `--menu-cli` and `--log`; it retries [`apply_archive`] for up
/// to 120 s while a running GUI or MCP server holds the files, then starts the
/// GUI again. See `src/bin/wit-update-helper.rs` for the full contract.
pub const HELPER_BIN: &str = if cfg!(windows) {
    "wit-update-helper.exe"
} else {
    "wit-update-helper"
};

/// Directory holding the running executable (the apply target).
pub fn default_install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| UpdateError::Config("cannot determine the executable directory".to_string()))
}
