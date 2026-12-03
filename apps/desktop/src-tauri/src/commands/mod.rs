//! Tauri commands: shared key/timeout helpers plus the state, provider
//! and chat command modules.
//!
//! No command ever returns secret values: DTOs carry `has_key` booleans
//! and errors are sanitized messages.

pub mod agent;
pub mod chat;
pub mod mcp;
pub mod providers;
pub mod settings;
pub mod setup;
pub mod state;
pub mod turn;
pub mod update;
pub mod voice;

use wit_core::{KEYRING_SERVICE, KeyringStore, ProviderConfig, SecretString};

/// Resolve a provider key from its configured source (keychain or env).
///
/// Mirrors the CLI seam: when `WIT_KEYRING_DISABLED` is truthy a keyring
/// source resolves to "no key" without touching the OS keychain, and a
/// keychain failure degrades to "no key" for local (loopback) providers —
/// which never need one — but stays an error for cloud providers.
pub(crate) fn resolve_key(
    cfg: &ProviderConfig,
    provider_id: &str,
) -> wit_core::Result<Option<SecretString>> {
    use wit_core::ApiKeySource;
    if crate::state::keyring_disabled() && matches!(cfg.api_key, ApiKeySource::Keyring) {
        return Ok(None);
    }
    let store = KeyringStore::new(KEYRING_SERVICE);
    match wit_core::resolve_api_key(cfg, provider_id, &store, &|name| std::env::var(name).ok()) {
        Ok(key) => Ok(key),
        Err(_) if wit_core::providers::is_local_provider(cfg) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Resolve a key for a network call: local providers proceed keyless, cloud
/// providers without a key get the setup-pointing secret error.
pub(crate) fn require_key_for_network(
    cfg: &ProviderConfig,
    provider_id: &str,
) -> Result<Option<SecretString>, String> {
    match resolve_key(cfg, provider_id) {
        Ok(key) => {
            if key.is_none() && !wit_core::providers::is_local_provider(cfg) {
                return Err(crate::state::sanitize_error(&wit_core::WitError::Secret(
                    format!("no API key for provider {provider_id:?}; add one in Settings"),
                )));
            }
            Ok(key)
        }
        Err(err) => Err(crate::state::sanitize_error(&err)),
    }
}

/// Run a provider future with a 15 s timeout.
pub(crate) async fn with_timeout<T>(
    label: &str,
    task: impl std::future::Future<Output = wit_core::Result<T>>,
) -> wit_core::Result<T> {
    match tokio::time::timeout(std::time::Duration::from_secs(15), task).await {
        Ok(result) => result,
        Err(_) => Err(wit_core::WitError::Provider(format!(
            "{label} timed out after 15 s"
        ))),
    }
}
