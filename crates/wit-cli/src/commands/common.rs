#![forbid(unsafe_code)]

//! Shared loading, key-state and streaming helpers for CLI commands.
//!
//! [`load_config`] loads but never validates: each command decides whether
//! the merged config must validate (`set` and `validate`, providers,
//! doctor, ask validate; `path`/`edit`/`show`/`get` do not, so
//! `config path` works on a broken config). Keyring failures never
//! hard-fail the read-only commands: [`key_state`] reports them as
//! [`KeyState::StoreUnavailable`] and callers degrade gracefully.

use std::env;
use std::future::Future;

use tokio::sync::mpsc;
use wit_core::resolve_api_key as core_resolve_api_key;
use wit_core::{
    ApiKeySource, AppPaths, ChatEvent, ChatRequest, Config, KEYRING_SERVICE, KeyringStore,
    LoadedConfig, ProviderClient, ProviderConfig, SecretStore, SecretString, Usage, WitError,
};

use crate::cli::Cli;

/// Resolve paths: `--config <FILE>` wins, otherwise `WIT_CONFIG_DIR`/platform discovery.
pub fn paths_for(cli: &Cli) -> wit_core::Result<AppPaths> {
    match &cli.config {
        Some(path) => Ok(AppPaths::from_config_file(path)),
        None => AppPaths::discover(),
    }
}

/// Load paths and the layered (user + project overlay) config.
pub fn load_config(cli: &Cli) -> wit_core::Result<(AppPaths, LoadedConfig)> {
    let paths = paths_for(cli)?;
    let cwd = env::current_dir()
        .map_err(|e| WitError::Config(format!("cannot determine working directory: {e}")))?;
    let loaded = Config::load(&paths, &cwd)?;
    Ok((paths, loaded))
}

/// Pick the active provider: `default_provider`, else the single configured one.
///
/// Errors with [`WitError::NoProvider`] when nothing is configured and with
/// [`WitError::Config`] when the choice is ambiguous or dangling.
pub fn resolve_provider(loaded: &LoadedConfig) -> wit_core::Result<(String, ProviderConfig)> {
    let config = &loaded.config;
    if let Some(default) = &config.default_provider {
        return config
            .providers
            .get(default)
            .cloned()
            .map(|provider| (default.clone(), provider))
            .ok_or_else(|| WitError::Config(format!("unknown default_provider {default:?}")));
    }
    if config.providers.len() == 1 {
        let (id, provider) = config
            .providers
            .iter()
            .next()
            .expect("single provider present");
        return Ok((id.clone(), provider.clone()));
    }
    if config.providers.is_empty() {
        return Err(WitError::NoProvider);
    }
    Err(WitError::Config(
        "multiple providers configured but no default_provider is set".to_string(),
    ))
}

/// Look up a provider by explicit id (`--provider`).
pub fn lookup_provider(
    loaded: &LoadedConfig,
    id: &str,
) -> wit_core::Result<(String, ProviderConfig)> {
    loaded
        .config
        .providers
        .get(id)
        .cloned()
        .map(|provider| (id.to_string(), provider))
        .ok_or_else(|| WitError::Config(format!("unknown provider {id:?}")))
}

/// Resolve a provider API key from its configured source (keychain or env).
///
/// A keychain failure is a [`WitError::Secret`]; read-only commands
/// (`providers`, `doctor`) degrade to "no key" instead of failing.
pub fn resolve_api_key(
    cfg: &ProviderConfig,
    provider_id: &str,
) -> wit_core::Result<Option<SecretString>> {
    let store = KeyringStore::new(KEYRING_SERVICE);
    core_resolve_api_key(cfg, provider_id, &store, &|name| env::var(name).ok())
}

/// Error for a cloud provider with no key: names `what-is-this setup`.
///
/// A missing key is a secret-availability problem ([`WitError::Secret`],
/// exit 4), symmetric with a keychain failure.
pub fn missing_key_error(provider_id: &str) -> WitError {
    WitError::Secret(format!(
        "no API key for provider {provider_id:?}; store one with `what-is-this setup`"
    ))
}

/// Presence of a provider's key, without ever exposing a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    /// `api_key = "none"`.
    NoneSource,
    /// Keychain holds an entry.
    Keyring,
    /// The named env var is set and non-blank.
    Env(String),
    /// No key where one was expected.
    Missing,
    /// The keychain itself failed; presence is unknown.
    StoreUnavailable,
}

/// Determine key presence; a keychain failure becomes
/// [`KeyState::StoreUnavailable`], never an error.
pub fn key_state(cfg: &ProviderConfig, provider_id: &str) -> KeyState {
    match &cfg.api_key {
        ApiKeySource::None => KeyState::NoneSource,
        ApiKeySource::Keyring => {
            let store = KeyringStore::new(KEYRING_SERVICE);
            match store.get(provider_id) {
                Ok(Some(_)) => KeyState::Keyring,
                Ok(None) => KeyState::Missing,
                Err(_) => KeyState::StoreUnavailable,
            }
        }
        ApiKeySource::Env(name) => match env::var(name).map(|value| value.trim().to_string()) {
            Ok(value) if !value.is_empty() => KeyState::Env(name.clone()),
            _ => KeyState::Missing,
        },
    }
}

/// Display label for a [`KeyState`]: source names only, never values.
pub fn key_state_label(state: &KeyState) -> String {
    match state {
        KeyState::NoneSource => "none".to_string(),
        KeyState::Keyring => "keyring".to_string(),
        KeyState::Env(name) => format!("env:{name}"),
        KeyState::Missing => "missing".to_string(),
        KeyState::StoreUnavailable => "keyring (unavailable)".to_string(),
    }
}

/// True for self-hosted providers: a loopback base-url host.
///
/// Config validation only allows plain HTTP for loopback hosts, so any
/// loopback base URL is a local server that needs no API key.
pub fn is_local_provider(cfg: &ProviderConfig) -> bool {
    let url = cfg.base_url.trim().to_ascii_lowercase();
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.split('@').next_back().unwrap_or("");
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// Run a network future with a 15 s timeout.
pub async fn with_timeout<T>(
    label: &str,
    task: impl Future<Output = wit_core::Result<T>>,
) -> wit_core::Result<T> {
    match tokio::time::timeout(std::time::Duration::from_secs(15), task).await {
        Ok(result) => result,
        Err(_) => Err(WitError::Provider(format!("{label} timed out after 15 s"))),
    }
}

/// Stream a chat completion, collecting the full text and final usage.
///
/// When `echo` is true each delta is printed to stdout and flushed
/// immediately (plain `ask` mode); otherwise nothing is printed and the
/// caller renders the collected result (`--json`, `providers test --chat`).
/// Stream errors surface after any partial output; callers send them to
/// stderr and keep the mapped exit code.
pub async fn collect_stream(
    client: ProviderClient,
    req: ChatRequest,
    echo: bool,
) -> wit_core::Result<(String, Option<Usage>)> {
    let (tx, mut rx) = mpsc::channel::<wit_core::Result<ChatEvent>>(32);
    let task = tokio::spawn(async move { client.stream_chat(req, tx).await });
    let mut text = String::new();
    let mut usage = None;
    while let Some(event) = rx.recv().await {
        match event? {
            ChatEvent::Delta(piece) => {
                if echo {
                    use std::io::Write as _;
                    print!("{piece}");
                    std::io::stdout().flush()?;
                }
                text.push_str(&piece);
            }
            ChatEvent::Done { usage: done_usage } => {
                usage = done_usage;
            }
        }
    }
    task.await
        .map_err(|err| WitError::Provider(format!("chat task failed: {err}")))??;
    Ok((text, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_with(base_url: &str) -> ProviderConfig {
        ProviderConfig {
            kind: wit_core::ProviderKind::OpenAiCompat,
            label: "test".to_string(),
            base_url: base_url.to_string(),
            model: "m".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 8,
            headers: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn loopback_hosts_are_local() {
        for url in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:11434/v1",
            "http://[::1]:11434/v1",
            "https://localhost:8443/v1",
            "http://user@localhost:11434/v1",
        ] {
            assert!(is_local_provider(&provider_with(url)), "{url}");
        }
        for url in [
            "https://api.openai.com/v1",
            "https://api.example.com/v1",
            "http://example.com/v1",
            "not a url",
        ] {
            assert!(!is_local_provider(&provider_with(url)), "{url}");
        }
    }

    #[test]
    fn key_state_reports_source_without_values() {
        let none = ProviderConfig {
            api_key: ApiKeySource::None,
            ..provider_with("https://api.example.com/v1")
        };
        assert_eq!(key_state(&none, "x"), KeyState::NoneSource);
        assert_eq!(key_state_label(&KeyState::NoneSource), "none");

        let missing_env = ProviderConfig {
            api_key: ApiKeySource::Env("WIT_TEST_MISSING_KEY_XYZ".to_string()),
            ..provider_with("https://api.example.com/v1")
        };
        assert_eq!(key_state(&missing_env, "x"), KeyState::Missing);

        let present_env = ProviderConfig {
            api_key: ApiKeySource::Env("PATH".to_string()),
            ..provider_with("https://api.example.com/v1")
        };
        // PATH is always set and non-empty where tests run; this exercises
        // the present-env branch without mutating process state (`unsafe`
        // is forbidden in this crate, so no set_var in tests).
        assert_eq!(
            key_state(&present_env, "x"),
            KeyState::Env("PATH".to_string())
        );
        assert_eq!(key_state_label(&key_state(&present_env, "x")), "env:PATH");
    }

    #[test]
    fn missing_key_error_names_setup() {
        let err = missing_key_error("openai");
        assert!(err.to_string().contains("what-is-this setup"), "{err}");
    }
}
