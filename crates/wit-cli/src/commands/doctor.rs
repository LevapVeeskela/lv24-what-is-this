#![forbid(unsafe_code)]

//! The `doctor` command: configuration, key and reachability checks.
//!
//! Prints `ok:`/`warn:`/`fail:` lines to stdout. Exit 0 when the config
//! and keys are usable, 3 on invalid config or failed checks, 4 when
//! `--network` finds an unreachable provider. A broken keychain is a
//! warning (with an env-key hint), never a failure.

use wit_core::{KEYRING_SERVICE, KeyringStore, ProviderClient, SecretStore, WitError};

use super::common;
use crate::cli::Cli;

/// Run the `doctor` checks.
pub async fn run(cli: &Cli, network: bool) -> wit_core::Result<()> {
    let (paths, loaded) = common::load_config(cli)?;
    // Unparseable or invalid config: hard error, exit 3.
    loaded.config.validate()?;

    let mut failures = 0u32;

    // (a) Config file presence (parsing was proven by the load above).
    if paths.config_file().is_file() {
        println!("ok: config file {}", paths.config_file().display());
    } else {
        println!(
            "warn: config file not found: {} (using defaults)",
            paths.config_file().display()
        );
    }

    // (b) At least one provider.
    if loaded.config.providers.is_empty() {
        println!("fail: no providers configured");
        failures += 1;
    } else {
        println!(
            "ok: {} provider(s) configured",
            loaded.config.providers.len()
        );
    }

    // (c) The default provider resolves.
    match &loaded.config.default_provider {
        Some(default) => println!("ok: default provider {default:?}"),
        None if loaded.config.providers.len() == 1 => {
            let only = loaded
                .config
                .providers
                .keys()
                .next()
                .expect("single provider present");
            println!("ok: default provider {only:?} (only provider)");
        }
        None => {
            println!("fail: no default provider configured");
            failures += 1;
        }
    }

    // (d) Each provider's key resolves (cloud without a key fails, local
    // passes, an unreachable keychain warns).
    for (id, cfg) in &loaded.config.providers {
        let state = common::key_state(cfg, id);
        if state == common::KeyState::StoreUnavailable {
            println!("warn: provider {id:?}: keychain unavailable, key not verified");
        } else if state == common::KeyState::Keyring || matches!(state, common::KeyState::Env(_)) {
            println!(
                "ok: provider {id:?}: API key configured ({})",
                common::key_state_label(&state)
            );
        } else if common::is_local_provider(cfg) {
            println!("ok: provider {id:?}: local server, no key needed");
        } else {
            println!("fail: provider {id:?}: no API key; store one with `what-is-this setup`");
            failures += 1;
        }
    }

    // (e) Keychain reachability: read an account that is never stored.
    match KeyringStore::new(KEYRING_SERVICE).get("__wit_doctor_probe__") {
        Ok(_) => println!("ok: keychain reachable"),
        Err(err) => println!("warn: keychain unavailable ({err}); use env:NAME keys instead"),
    }

    // (f) With --network, every provider's model list must fetch in time.
    let mut network_failures = 0u32;
    if network {
        for (id, cfg) in &loaded.config.providers {
            let key = common::resolve_api_key(cfg, id).unwrap_or(None);
            let client = match ProviderClient::build(cfg, key) {
                Ok(client) => client,
                Err(err) => {
                    println!("fail: provider {id:?}: unreachable: {err}");
                    network_failures += 1;
                    continue;
                }
            };
            match common::with_timeout(&format!("provider {id:?} model list"), client.list_models())
                .await
            {
                Ok(models) => println!("ok: provider {id:?}: reachable ({} models)", models.len()),
                Err(err) => {
                    println!("fail: provider {id:?}: unreachable: {err}");
                    network_failures += 1;
                }
            }
        }
    }

    if network_failures > 0 {
        return Err(WitError::Provider(format!(
            "doctor: {network_failures} provider(s) unreachable"
        )));
    }
    if failures > 0 {
        return Err(WitError::Config(format!(
            "doctor: {failures} problem(s) found"
        )));
    }
    Ok(())
}
