//! The `setup` command: interactive provider wizard and non-interactive mode.
//!
//! Contract (Task 15):
//!
//! - Interactive (no flags): `dialoguer::Select` over `presets()` (label +
//!   local badge), `Input` for the provider id and the base URL (both
//!   prefilled), `Password` for the key when the preset is non-local and no
//!   env key is configured, then `list_models_cached(force = true)` plus a
//!   `Select` for the model.
//! - Non-interactive (any flag passed): requires `--preset` and
//!   `--provider`; preset values are used unless overridden by `--model`
//!   and `--base-url` (`--model` is always required: without
//!   `--skip-verify` the model list is fetched to verify it, with
//!   `--skip-verify` the network call is skipped). `--key-env VAR`
//!   records `api_key = "env:VAR"` without touching the keychain;
//!   `--api-key-stdin` reads one line from stdin into the keychain (the
//!   two conflict at the clap level, exit 2); under the
//!   `WIT_KEYRING_DISABLED` test/CI seam the stdin path is refused before
//!   reading or writing (exit 3). `--no-menu` skips the menu
//!   cache.
//! - `default_provider` is set only when the user layer leaves it empty; the
//!   user layer alone is validated and saved (a project overlay is never
//!   promoted into the user file), then the merged config is reloaded
//!   (`Config::load`) before the menu cache is written, so project overlays
//!   are reflected. With a project overlay in effect the merged result is
//!   validated and the user file is rolled back on failure. A menu-cache
//!   failure warns on stderr instead of failing after the config was saved.
//! - Keychain failures are warnings with an env-key hint on stderr, never
//!   silent success and never a hard failure.
//! - Stdout is exactly two lines: what was saved (with the config path) and
//!   a one-line next step. Nothing is ever logged to stdout.

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead as _, ErrorKind};
use std::time::{SystemTime, UNIX_EPOCH};

use dialoguer::{Input, Password, Select};
use wit_core::{
    ApiKeySource, Config, KEYRING_SERVICE, KeyringStore, ProviderConfig, ProviderPreset,
    SecretStore, SecretString, WitError, list_models_cached, preset, presets,
};

use super::common;
use crate::cli::{Cli, SetupArgs};

/// Run the `setup` wizard, interactive or non-interactive.
pub async fn run(args: &SetupArgs, cli: &Cli) -> wit_core::Result<()> {
    if is_non_interactive(args) {
        run_non_interactive(args, cli).await
    } else {
        run_interactive(args, cli).await
    }
}

/// Map a `dialoguer` prompt failure (including user abort) to a config
/// error (exit 3) with a human-readable message.
fn prompt_err(err: dialoguer::Error) -> WitError {
    WitError::Config(format!("setup prompt failed: {err}"))
}

/// Any flag switches from the interactive wizard to non-interactive mode.
fn is_non_interactive(args: &SetupArgs) -> bool {
    args.preset.is_some()
        || args.provider.is_some()
        || args.model.is_some()
        || args.base_url.is_some()
        || args.key_env.is_some()
        || args.api_key_stdin
        || args.skip_verify
        || args.no_menu
        || args.allow_insecure_http
}

/// Non-interactive mode: `--preset` + `--provider` with overrides.
async fn run_non_interactive(args: &SetupArgs, cli: &Cli) -> wit_core::Result<()> {
    let paths = common::paths_for(cli)?;
    let preset_id = args.preset.as_deref().ok_or_else(|| {
        WitError::Config("non-interactive setup requires --preset and --provider".to_string())
    })?;
    let provider_id = args.provider.as_deref().ok_or_else(|| {
        WitError::Config("non-interactive setup requires --preset and --provider".to_string())
    })?;
    let spec = preset(preset_id)
        .ok_or_else(|| WitError::Config(format!("unknown preset {preset_id:?}")))?;

    let base_url = args
        .base_url
        .clone()
        .unwrap_or_else(|| spec.base_url.to_string());
    if base_url.trim().is_empty() {
        return Err(WitError::Config(
            "setup needs a base URL: pass --base-url <URL> (required for the `custom` preset)"
                .to_string(),
        ));
    }
    // The preset carries no default model: non-interactive setup always
    // needs `--model` (with `--skip-verify` clap enforces this, exit 2;
    // without it the list is fetched to verify the model below).
    let model = args.model.clone().ok_or_else(|| {
        WitError::Config("non-interactive setup requires --model <MODEL>".to_string())
    })?;
    if model.trim().is_empty() {
        return Err(WitError::Config(
            "setup model must not be empty".to_string(),
        ));
    }

    let store = KeyringStore::new(KEYRING_SERVICE);
    let (api_key, verify_key) = if let Some(var) = &args.key_env {
        // Env sources never touch the keychain.
        (ApiKeySource::Env(var.clone()), None)
    } else if args.api_key_stdin {
        // The seam covers writes too: never read stdin nor touch the OS
        // keychain when it is active. `--key-env` and local presets stay
        // available (they never touch the keychain).
        if common::keyring_disabled() {
            return Err(WitError::Config(
                "keyring access is disabled by WIT_KEYRING_DISABLED (test/CI seam); use --key-env or unset the variable"
                    .to_string(),
            ));
        }
        let secret = read_stdin_line()?;
        if secret.is_empty() {
            return Err(WitError::Config(
                "no API key was provided on stdin".to_string(),
            ));
        }
        if let Err(err) = store.set(provider_id, &secret) {
            keyring_warning(&err, spec.key_env);
        }
        (ApiKeySource::Keyring, Some(SecretString::new(secret)))
    } else if spec.local {
        (ApiKeySource::None, None)
    } else if let Some(var) = spec.key_env {
        match std::env::var(var).map(|value| value.trim().to_string()) {
            Ok(value) if !value.is_empty() => (
                ApiKeySource::Env(var.to_string()),
                Some(SecretString::new(value)),
            ),
            _ => (ApiKeySource::Keyring, None),
        }
    } else {
        (ApiKeySource::Keyring, None)
    };

    let provider_cfg = ProviderConfig {
        kind: spec.kind.clone(),
        label: spec.label.to_string(),
        base_url,
        model,
        api_key,
        context_window: Some(spec.context_window),
        max_output_tokens: spec.max_output_tokens,
        allow_insecure_http: args.allow_insecure_http,
        headers: BTreeMap::new(),
    };
    // Seam-aware: a key already stored in the keychain counts, so only warn
    // when neither the in-memory key nor `resolve_api_key` (which respects
    // `WIT_KEYRING_DISABLED`) yields one.
    if matches!(provider_cfg.api_key, ApiKeySource::Keyring)
        && !spec.local
        && verify_key.is_none()
        && common::resolve_api_key(&provider_cfg, provider_id)
            .unwrap_or(None)
            .is_none()
    {
        eprintln!(
            "warn: no API key configured for non-local preset {preset_id:?}; continuing without a stored key (use --key-env VAR or --api-key-stdin)"
        );
    }

    if !args.skip_verify {
        verify_model(&provider_cfg, provider_id, verify_key, &paths).await?;
    }
    save_and_finish(&paths, provider_id, provider_cfg, args.no_menu)
}

/// Interactive mode: prompt for everything, then verify and save.
async fn run_interactive(args: &SetupArgs, cli: &Cli) -> wit_core::Result<()> {
    let paths = common::paths_for(cli)?;

    let all = presets();
    let items: Vec<String> = all
        .iter()
        .map(|item| {
            if item.local {
                format!("{} (local)", item.label)
            } else {
                item.label.to_string()
            }
        })
        .collect();
    let index = Select::new()
        .with_prompt("Choose a provider preset")
        .items(&items)
        .default(0)
        .interact()
        .map_err(prompt_err)?;
    let spec = &all[index];

    let raw_id: String = Input::new()
        .with_prompt("Provider id")
        .with_initial_text(spec.id)
        .interact_text()
        .map_err(prompt_err)?;
    let provider_id = raw_id.trim().to_string();
    if provider_id.is_empty() {
        return Err(WitError::Config(
            "provider id must not be empty".to_string(),
        ));
    }

    let raw_url: String = Input::new()
        .with_prompt("Base URL")
        .with_initial_text(spec.base_url)
        .interact_text()
        .map_err(prompt_err)?;
    let base_url = raw_url.trim().to_string();
    if base_url.is_empty() {
        return Err(WitError::Config(
            "setup needs a base URL (pass one for the `custom` preset)".to_string(),
        ));
    }

    let (api_key, verify_key) = interactive_key(spec, &provider_id)?;

    let mut provider_cfg = ProviderConfig {
        kind: spec.kind.clone(),
        label: spec.label.to_string(),
        base_url,
        model: String::new(),
        api_key,
        context_window: Some(spec.context_window),
        max_output_tokens: spec.max_output_tokens,
        allow_insecure_http: false,
        headers: BTreeMap::new(),
    };

    // Skipped API-key prompt for a hosted provider: there is no key to
    // authenticate the model-list fetch, so skip the network picker and
    // take the model id as free text instead of failing with
    // `missing_key_error`. Local providers and the key-present path keep
    // using the network picker below.
    let key_available = verify_key.is_some()
        || common::resolve_api_key(&provider_cfg, &provider_id)
            .unwrap_or(None)
            .is_some();
    if !key_available && !common::is_local_provider(&provider_cfg) {
        let raw_model: String = Input::new()
            .with_prompt("Model id")
            .interact_text()
            .map_err(prompt_err)?;
        let model = raw_model.trim().to_string();
        if model.is_empty() {
            return Err(WitError::Config("model id must not be empty".to_string()));
        }
        provider_cfg.model = model;
    } else {
        provider_cfg.model = pick_model(&provider_cfg, &provider_id, verify_key, &paths).await?;
    }
    save_and_finish(&paths, &provider_id, provider_cfg, args.no_menu)
}

/// Prompt for the key: local presets need none, a configured env var wins,
/// otherwise a `Password` prompt stores into the keychain.
fn interactive_key(
    spec: &ProviderPreset,
    provider_id: &str,
) -> wit_core::Result<(ApiKeySource, Option<SecretString>)> {
    if spec.local {
        return Ok((ApiKeySource::None, None));
    }
    if let Some(var) = spec.key_env
        && let Ok(value) = std::env::var(var).map(|value| value.trim().to_string())
        && !value.is_empty()
    {
        return Ok((
            ApiKeySource::Env(var.to_string()),
            Some(SecretString::new(value)),
        ));
    }
    let secret: String = Password::new()
        .with_prompt(format!("API key for {} (leave empty to skip)", spec.label))
        .allow_empty_password(true)
        .interact()
        .map_err(prompt_err)?;
    let secret = secret.trim().to_string();
    if secret.is_empty() {
        eprintln!("warn: no API key stored; add one later with `what-is-this setup`");
        return Ok((ApiKeySource::Keyring, None));
    }
    let store = KeyringStore::new(KEYRING_SERVICE);
    if let Err(err) = store.set(provider_id, &secret) {
        keyring_warning(&err, spec.key_env);
    }
    Ok((ApiKeySource::Keyring, Some(SecretString::new(secret))))
}

/// Fetch the model list (fresh) and let the user pick one.
async fn pick_model(
    cfg: &ProviderConfig,
    provider_id: &str,
    key: Option<SecretString>,
    paths: &wit_core::AppPaths,
) -> wit_core::Result<String> {
    let key = match key {
        Some(key) => Some(key),
        None => common::resolve_api_key(cfg, provider_id).unwrap_or(None),
    };
    if key.is_none() && !common::is_local_provider(cfg) {
        return Err(common::missing_key_error(provider_id));
    }
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let (models, _) = common::with_timeout(
        &format!("provider {provider_id:?} model list"),
        list_models_cached(
            cfg,
            provider_id,
            key,
            &paths.models_cache_file(),
            now_unix,
            true,
        ),
    )
    .await?;
    if models.is_empty() {
        return Err(WitError::Provider(format!(
            "provider {provider_id:?} returned no models"
        )));
    }
    let items: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    let index = Select::new()
        .with_prompt("Choose a model")
        .items(&items)
        .default(0)
        .interact()
        .map_err(prompt_err)?;
    Ok(models[index].id.clone())
}

/// Verify a non-interactive model against the provider's fresh model list.
///
/// A fetch failure is a hard error; a model missing from the list keeps the
/// configured value with a warning (registries and proxies may filter it).
async fn verify_model(
    cfg: &ProviderConfig,
    provider_id: &str,
    key: Option<SecretString>,
    paths: &wit_core::AppPaths,
) -> wit_core::Result<()> {
    let key = match key {
        Some(key) => Some(key),
        None => common::resolve_api_key(cfg, provider_id).unwrap_or(None),
    };
    if key.is_none() && !common::is_local_provider(cfg) {
        return Err(common::missing_key_error(provider_id));
    }
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let (models, _) = common::with_timeout(
        &format!("provider {provider_id:?} model list"),
        list_models_cached(
            cfg,
            provider_id,
            key,
            &paths.models_cache_file(),
            now_unix,
            true,
        ),
    )
    .await?;
    if !models.iter().any(|model| model.id == cfg.model) {
        eprintln!(
            "warn: model {:?} was not in the provider's model list; keeping it anyway",
            cfg.model
        );
    }
    Ok(())
}

/// Insert the provider into the user layer only, set `default_provider` only
/// when the user layer leaves it empty, validate, save, then reload the
/// merged config and refresh the menu cache. With a project overlay in
/// effect the merged result is validated and the user file is rolled back
/// on failure (including a failed merged reload: the save is transactional,
/// so any post-save surprise restores the previous user file).
fn save_and_finish(
    paths: &wit_core::AppPaths,
    provider_id: &str,
    provider_cfg: ProviderConfig,
    no_menu: bool,
) -> wit_core::Result<()> {
    let model = provider_cfg.model.clone();
    let cwd = std::env::current_dir()
        .map_err(|e| WitError::Config(format!("cannot determine working directory: {e}")))?;
    let user_path = paths.config_file();
    let existed = user_path.is_file();
    let previous: Option<Vec<u8>> =
        if existed {
            Some(fs::read(&user_path).map_err(|e| {
                WitError::Config(format!("cannot read {}: {e}", user_path.display()))
            })?)
        } else {
            None
        };
    // User layer only: a missing file means defaults. A project overlay is
    // never promoted into the user file.
    let mut config: Config = match fs::read_to_string(&user_path) {
        Ok(raw) => toml::from_str(&raw).map_err(|e| {
            WitError::Config(format!("failed to parse {}: {e}", user_path.display()))
        })?,
        Err(e) if e.kind() == ErrorKind::NotFound => Config::default(),
        Err(e) => {
            return Err(WitError::Config(format!(
                "cannot read {}: {e}",
                user_path.display()
            )));
        }
    };
    config
        .providers
        .insert(provider_id.to_string(), provider_cfg);
    if config
        .default_provider
        .as_ref()
        .is_none_or(|current| current.is_empty())
    {
        config.default_provider = Some(provider_id.to_string());
    }
    config.validate()?;
    config.save(&user_path)?;
    // Reload the merged config so overlays and current values — not just
    // the saved user file — are reflected in the menu cache. The save is
    // transactional: a failed merged reload (e.g. a malformed project
    // overlay) or a merged validation failure rolls the user file back.
    let merged = match Config::load(paths, &cwd) {
        Ok(merged) => merged,
        Err(err) => {
            rollback_user_file(&user_path, previous);
            return Err(err);
        }
    };
    if merged.project_path.is_some()
        && let Err(err) = merged.config.validate()
    {
        rollback_user_file(&user_path, previous);
        return Err(err);
    }
    if !no_menu
        && let Err(err) = wit_core::menu::write_menu_cache(
            paths,
            &merged.config,
            &common::key_presence(&merged.config),
        )
    {
        eprintln!("warn: could not refresh the menu cache: {err}");
    }
    println!(
        "Saved provider {provider_id:?} (model {model:?}) to {}",
        paths.config_file().display()
    );
    println!("Next: run `what-is-this doctor` to verify the setup");
    Ok(())
}

/// Restore the user file after a failed post-save merged check: previous
/// bytes return via the same atomic write `config set` uses (a crash
/// mid-rollback cannot truncate the config), or the new file is removed
/// when there was none.
fn rollback_user_file(user_path: &std::path::Path, previous: Option<Vec<u8>>) {
    match previous {
        Some(bytes) => {
            let _ = super::config::atomic_write(user_path, &bytes);
        }
        None => {
            let _ = fs::remove_file(user_path);
        }
    }
}

/// Read one line from stdin (for `--api-key-stdin`); the value is trimmed
/// and never printed.
fn read_stdin_line() -> wit_core::Result<String> {
    let stdin = std::io::stdin();
    let mut line = String::new();
    stdin.lock().read_line(&mut line)?;
    Ok(line.trim().to_string())
}

/// A keychain failure is a warning with an env-key hint, never silent and
/// never fatal: the config still records the keyring source.
fn keyring_warning(err: &WitError, key_env: Option<&str>) {
    eprintln!("warn: could not store the API key in the keychain: {err}");
    match key_env {
        Some(var) => {
            eprintln!("hint: export {var} with your key and re-run setup with `--key-env {var}`")
        }
        None => {
            eprintln!("hint: set an env var with your key and re-run setup with `--key-env VAR`")
        }
    }
}
