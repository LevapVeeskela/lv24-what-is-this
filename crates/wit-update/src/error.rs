//! Errors produced by the updater.
//!
//! The variants carry enough structure for the CLI to map them onto the
//! existing process exit codes without string matching (see
//! `crates/wit-cli/src/commands/update.rs`): configuration, trust and
//! manifest-contract failures are "config" errors (exit 3), transport
//! failures are "provider" errors (exit 4), and local I/O/verification
//! failures are "other" errors (exit 1).

use std::path::PathBuf;

/// All errors produced by `wit-update`.
#[derive(Debug, thiserror::Error)]
pub enum UpdateError {
    /// Invalid updater configuration or command input.
    #[error("update: {0}")]
    Config(String),
    /// This build embeds no release public key.
    #[error("update: this build has no trusted release keys; reinstall from a signed release")]
    NoTrustedKeys,
    /// The release has no `release.json.sig` asset.
    #[error("update: release manifest is not signed ({0} missing)")]
    Unsigned(String),
    /// The signature does not verify against any trusted key.
    #[error("update: release manifest signature is invalid")]
    BadSignature,
    /// The signed manifest is structurally invalid.
    #[error("update: invalid release manifest: {0}")]
    Manifest(String),
    /// The release tag and the signed manifest disagree.
    #[error("update: release tag {tag:?} does not match manifest version {version:?}")]
    VersionMismatch {
        /// GitHub release tag.
        tag: String,
        /// Version declared by the signed manifest.
        version: String,
    },
    /// The manifest channel and the GitHub prerelease flag disagree.
    #[error("update: manifest channel {manifest:?} does not match release channel {release:?}")]
    ChannelMismatch {
        /// Channel declared by the signed manifest.
        manifest: String,
        /// Channel implied by the GitHub prerelease flag.
        release: String,
    },
    /// No asset in the manifest matches the requested kind and platform.
    #[error("update: release {version} has no {kind} asset for {os}/{arch}")]
    NoAsset {
        /// Manifest version.
        version: String,
        /// Asset kind (`cli`, `gui` or `msix`).
        kind: String,
        /// Target OS.
        os: String,
        /// Target architecture.
        arch: String,
    },
    /// Transport-level failure (DNS, TLS, timeout, body read).
    #[error("update: network error: {0}")]
    Network(String),
    /// Non-success HTTP status.
    #[error("update: HTTP {status} from {url}")]
    Http {
        /// Status code.
        status: u16,
        /// Requested URL.
        url: String,
    },
    /// A response exceeded its size cap.
    #[error("update: response from {url} exceeds the {limit} byte cap")]
    TooLarge {
        /// Requested URL.
        url: String,
        /// Cap in bytes.
        limit: u64,
    },
    /// A plain-HTTP URL that is not loopback.
    #[error("update: refusing insecure URL {0} (only https is allowed)")]
    InsecureUrl(String),
    /// A downloaded artifact does not hash to the signed manifest value.
    #[error("update: sha256 mismatch for {path}: expected {expected}, got {actual}")]
    Checksum {
        /// Artifact path or URL.
        path: String,
        /// Expected digest.
        expected: String,
        /// Actual digest.
        actual: String,
    },
    /// Rollback found no `.previous` files.
    #[error("update: no previous files to roll back to in {0}")]
    NoPrevious(String),
    /// Another process holds the single-flight apply lock.
    #[error("update: another update is already being applied in {0}")]
    ApplyInProgress(String),
    /// Underlying I/O failure.
    #[error("update: I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Underlying JSON failure.
    #[error("update: JSON error: {0}")]
    Json(#[from] serde_json::Error),
    /// A release archive could not be read or contains unsafe entries.
    #[error("update: invalid release archive: {0}")]
    Archive(String),
    /// The staged artifact is missing or empty.
    #[error("update: staged artifact {0} is missing or empty")]
    BadArtifact(PathBuf),
}

/// Convenience alias used across `wit-update`.
pub type Result<T> = std::result::Result<T, UpdateError>;
