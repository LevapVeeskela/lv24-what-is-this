#![forbid(unsafe_code)]

//! Shared loading and provider/key helpers for CLI commands.
//!
//! [`load_config`] loads but never validates: each command decides whether
//! the merged config must validate (`show`/`get`/`set`/`validate` do,
//! `path`/`edit` do not, so `config path` works on a broken config).
//! [`resolve_provider`] and [`resolve_api_key`] are used by Tasks 13/14;
//! no `config` command touches the keyring (advisor ruling).

use std::env;

use wit_core::resolve_api_key as core_resolve_api_key;
use wit_core::{
    AppPaths, Config, KEYRING_SERVICE, KeyringStore, LoadedConfig, ProviderConfig, SecretString,
    WitError,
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
#[allow(dead_code, reason = "used by Tasks 13/14 (ask/providers/doctor)")]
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

/// Resolve a provider API key from its configured source (keyring or env).
#[allow(dead_code, reason = "used by Tasks 13/14 (ask/providers/doctor)")]
pub fn resolve_api_key(
    cfg: &ProviderConfig,
    provider_id: &str,
) -> wit_core::Result<Option<SecretString>> {
    let store = KeyringStore::new(KEYRING_SERVICE);
    core_resolve_api_key(cfg, provider_id, &store, &|name| env::var(name).ok())
}
