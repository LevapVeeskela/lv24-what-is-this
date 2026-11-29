//! Error type for `wit-core`.

/// All errors produced by `wit-core`.
#[derive(Debug, thiserror::Error)]
pub enum WitError {
    /// Configuration or validation failure.
    #[error("config error: {0}")]
    Config(String),
    /// Secret-store (keychain / env) failure.
    #[error("secret error: {0}")]
    Secret(String),
    /// Provider (network / protocol / model) failure.
    #[error("provider error: {0}")]
    Provider(String),
    /// Context-building failure.
    #[error("context error: {0}")]
    Context(String),
    /// No provider is configured.
    #[error("no provider configured")]
    NoProvider,
    /// No usable context could be built.
    #[error("no usable context")]
    NoUsableContext,
    /// Underlying I/O failure.
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    /// Underlying JSON failure.
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

/// Convenience alias used across `wit-core`.
pub type Result<T> = std::result::Result<T, WitError>;
