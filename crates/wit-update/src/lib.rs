#![forbid(unsafe_code)]

//! Self-updater for What Is This?.
//!
//! Mirrors `lv24-brain`'s updater: a signed `release.json` published on GitHub
//! Releases, SHA-256-pinned artifacts, a staging directory, atomic replacement
//! with `.previous` backups, rollback and a notify-only daily check (spec
//! §12). Shared by the CLI and (later) the desktop app.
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
//! Known gaps (tracked for the release milestone): the Windows "detached retry
//! helper" for binaries locked by long-lived processes is not implemented (a
//! locked file makes apply fail; the install directory is restored to its
//! pre-apply state, and any file that cannot be restored is named in the
//! error), and MSIX re-registration after an update is not wired yet.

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
    ApplyReport, MAX_ARCHIVE_ENTRIES, MAX_UNPACKED_BYTES, RollbackReport, apply_payload,
    default_update_dir, payload_file_names, prune_versions, rollback, sha256_file, unpack_zip,
    verify_file, version_dir,
};
pub use state::{
    APPLY_LOCK_FILE, CheckLock, CheckState, DAILY_INTERVAL_SECS, ENV_NO_UPDATE, LAST_CHECK_FILE,
    LOCK_FILE, RETRY_BACKOFF_SECS, STALE_APPLY_LOCK_SECS, STALE_LOCK_SECS, SkipReason, is_fresh,
    is_truthy, mark_notified, now_unix, read_state, record_failure, record_success, skip_reason,
    try_lock, try_lock_file, updates_disabled, updates_disabled_from_env, write_state,
};
pub use updater::{DEFAULT_REPO, ENV_API_BASE, ENV_REPO, ReleaseInfo, Updater, UpdaterOptions};

/// Directory holding the running executable (the apply target).
pub fn default_install_dir() -> Result<PathBuf> {
    let exe = std::env::current_exe()?;
    exe.parent()
        .map(std::path::Path::to_path_buf)
        .ok_or_else(|| UpdateError::Config("cannot determine the executable directory".to_string()))
}
