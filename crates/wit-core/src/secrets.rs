//! Secret storage and API-key resolution.
//!
//! [`SecretString`] is a redacted wrapper: its [`std::fmt::Debug`] impl
//! never prints the value and it deliberately has no `serde::Serialize`
//! impl, so secrets cannot leak through logs or config dumps.
//! [`KeyringStore`] talks to the OS keychain; [`MemoryStore`] is an
//! in-process map for tests and ephemeral use. [`resolve_api_key`]
//! selects exactly one source from [`ApiKeySource`](crate::config::ApiKeySource).

use std::collections::HashMap;
use std::fmt;
use std::sync::Mutex;

use crate::config::{ApiKeySource, ProviderConfig};
use crate::error::{Result, WitError};

/// Keychain service name for production use.
///
/// Pass this to [`KeyringStore::new`] unless a test or caller has an
/// explicit reason to use a different service namespace.
pub const KEYRING_SERVICE: &str = "by.lv24.what-is-this";

/// A secret value with a redacted [`fmt::Debug`] impl.
///
/// Never derives `serde::Serialize`: secrets must not be serializable.
#[derive(Clone)]
pub struct SecretString(String);

impl SecretString {
    /// Wrap a secret value.
    #[must_use]
    pub fn new(secret: impl Into<String>) -> Self {
        Self(secret.into())
    }

    /// Borrow the secret value. Callers must not log or persist it.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretString(***)")
    }
}

/// Secret backing store: OS keychain or in-memory map.
pub trait SecretStore: Send + Sync {
    /// Return the secret for `account`, or `None` when absent.
    fn get(&self, account: &str) -> Result<Option<SecretString>>;
    /// Store `secret` under `account`.
    fn set(&self, account: &str, secret: &str) -> Result<()>;
    /// Delete the entry for `account`. Missing entries are `Ok(())`.
    fn delete(&self, account: &str) -> Result<()>;
}

/// OS-keychain-backed [`SecretStore`].
///
/// Missing entries (`keyring::Error::NoEntry`) on `get` map to `Ok(None)`
/// and on `delete` to `Ok(())`. Every other keyring failure becomes
/// [`WitError::Secret`] naming the account only — never a secret value
/// and never the platform error text.
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    /// Create a store bound to `service`. Production callers should pass
    /// [`KEYRING_SERVICE`].
    #[must_use]
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, account: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, account).map_err(|_| Self::secret_error(account))
    }

    fn secret_error(account: &str) -> WitError {
        WitError::Secret(format!("keyring error for account '{account}'"))
    }
}

impl SecretStore for KeyringStore {
    fn get(&self, account: &str) -> Result<Option<SecretString>> {
        let entry = self.entry(account)?;
        match entry.get_password() {
            Ok(password) => Ok(Some(SecretString::new(password))),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(_) => Err(Self::secret_error(account)),
        }
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        let entry = self.entry(account)?;
        entry
            .set_password(secret)
            .map_err(|_| Self::secret_error(account))
    }

    fn delete(&self, account: &str) -> Result<()> {
        let entry = self.entry(account)?;
        match entry.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(_) => Err(Self::secret_error(account)),
        }
    }
}

/// In-process [`SecretStore`] backed by `Mutex<HashMap<String, String>>`.
///
/// Missing entries are `Ok(None)`; `delete` of a missing entry is `Ok(())`.
/// Like [`SecretString`], its [`fmt::Debug`] impl is redacted so stored
/// secrets never leak through logs.
#[derive(Default)]
pub struct MemoryStore {
    inner: Mutex<HashMap<String, String>>,
}

impl fmt::Debug for MemoryStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MemoryStore(***)")
    }
}

impl SecretStore for MemoryStore {
    fn get(&self, account: &str) -> Result<Option<SecretString>> {
        let map = self
            .inner
            .lock()
            .map_err(|_| WitError::Secret(format!("memory store poisoned for '{account}'")))?;
        Ok(map.get(account).map(|s| SecretString::new(s.clone())))
    }

    fn set(&self, account: &str, secret: &str) -> Result<()> {
        let mut map = self
            .inner
            .lock()
            .map_err(|_| WitError::Secret(format!("memory store poisoned for '{account}'")))?;
        map.insert(account.to_string(), secret.to_string());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<()> {
        let mut map = self
            .inner
            .lock()
            .map_err(|_| WitError::Secret(format!("memory store poisoned for '{account}'")))?;
        map.remove(account);
        Ok(())
    }
}

/// Resolve a provider API key from exactly the configured source.
///
/// - [`ApiKeySource::None`](crate::config::ApiKeySource::None) → `Ok(None)`.
/// - `Keyring` → `store.get(provider_id)`; never falls back to env.
/// - `Env(name)` → `env(name)` trimmed; missing, empty or whitespace-only
///   values are `Ok(None)`.
pub fn resolve_api_key(
    cfg: &ProviderConfig,
    provider_id: &str,
    store: &dyn SecretStore,
    env: &dyn Fn(&str) -> Option<String>,
) -> Result<Option<SecretString>> {
    match &cfg.api_key {
        ApiKeySource::None => Ok(None),
        ApiKeySource::Keyring => store.get(provider_id),
        ApiKeySource::Env(name) => match env(name) {
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    Ok(None)
                } else {
                    Ok(Some(SecretString::new(trimmed)))
                }
            }
            None => Ok(None),
        },
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::ProviderKind;

    fn provider(source: ApiKeySource) -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "test".to_string(),
            base_url: "http://localhost:1".to_string(),
            model: "test-model".to_string(),
            api_key: source,
            context_window: None,
            max_output_tokens: 16,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    #[test]
    fn source_none_returns_none() {
        let cfg = provider(ApiKeySource::None);
        let store = MemoryStore::default();
        let out =
            resolve_api_key(&cfg, "openai", &store, &|_| None).expect("none source never errors");
        assert!(out.is_none());
    }

    #[test]
    fn env_source_reads_the_named_variable_and_rejects_empty() {
        let cfg = provider(ApiKeySource::Env("OPENAI_API_KEY".to_string()));
        let store = MemoryStore::default();
        let out = resolve_api_key(&cfg, "openai", &store, &|_| Some("k".to_string()))
            .expect("env source never errors");
        assert_eq!(out.map(|s| s.expose().to_string()).as_deref(), Some("k"));
        let empty = resolve_api_key(&cfg, "openai", &store, &|_| Some(String::new()))
            .expect("empty env never errors");
        assert!(empty.is_none());
    }

    #[test]
    fn keyring_source_reads_the_store_and_missing_entry_is_none() {
        let cfg = provider(ApiKeySource::Keyring);
        let store = MemoryStore::default();
        store.set("openai", "sk-test").expect("memory set works");
        let out =
            resolve_api_key(&cfg, "openai", &store, &|_| None).expect("keyring hit never errors");
        assert_eq!(
            out.map(|s| s.expose().to_string()).as_deref(),
            Some("sk-test")
        );
        let empty = MemoryStore::default();
        let missing =
            resolve_api_key(&cfg, "openai", &empty, &|_| None).expect("missing entry never errors");
        assert!(missing.is_none());
    }

    #[test]
    fn debug_never_prints_the_secret() {
        let s = SecretString::new("sk-very-secret");
        assert!(!format!("{s:?}").contains("sk-very-secret"));
    }

    #[test]
    fn memory_store_debug_never_prints_secrets() {
        let store = MemoryStore::default();
        store
            .set("openai", "sk-very-secret")
            .expect("memory set works");
        let rendered = format!("{store:?}");
        assert!(
            !rendered.contains("sk-very-secret"),
            "debug leaked: {rendered}"
        );
        assert_eq!(rendered, "MemoryStore(***)");
    }

    #[test]
    fn env_source_rejects_whitespace_only_values() {
        let cfg = provider(ApiKeySource::Env("OPENAI_API_KEY".to_string()));
        let store = MemoryStore::default();
        let out = resolve_api_key(&cfg, "openai", &store, &|_| Some("   ".to_string()))
            .expect("whitespace env never errors");
        assert!(out.is_none());
        let padded = resolve_api_key(&cfg, "openai", &store, &|_| Some("  k  ".to_string()))
            .expect("padded env never errors");
        assert_eq!(padded.map(|s| s.expose().to_string()).as_deref(), Some("k"));
    }
}
