#![forbid(unsafe_code)]

//! The `doctor` command: configuration, key and reachability checks.
//!
//! Prints `ok:`/`warn:`/`fail:` lines to stdout. Exit 0 when the config
//! and keys are usable, 3 on invalid config or failed checks, 4 when
//! `--network` finds an unreachable provider. A broken keychain is a
//! warning (with an env-key hint), never a failure. The active project
//! overlay (if any) and, on Windows, the shell-menu state are reported
//! informationally; neither changes the exit code.

use wit_core::{
    ApiKeySource, KEYRING_SERVICE, KeyringStore, ProviderClient, SecretStore, WitError,
};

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

    // (b) Project overlay disclosure: merged values may come from a
    // `.what-is-this.toml`; name it so a changed provider/context setting
    // has a visible cause.
    match &loaded.project_path {
        Some(path) => println!(
            "ok: project overlay active: {}",
            common::path_on_one_line(path)
        ),
        None => println!("ok: no project overlay"),
    }

    // (c) At least one provider.
    if loaded.config.providers.is_empty() {
        println!("fail: no providers configured");
        failures += 1;
    } else {
        println!(
            "ok: {} provider(s) configured",
            loaded.config.providers.len()
        );
    }

    // (d) The default provider resolves.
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

    // (e) Each provider's key resolves (cloud without a key fails, local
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
        } else if let ApiKeySource::Env(name) = &cfg.api_key {
            println!(
                "fail: provider {id:?}: env var {name} not visible to this process (use keyring or export it)"
            );
            failures += 1;
        } else {
            println!("fail: provider {id:?}: no API key; store one with `what-is-this setup`");
            failures += 1;
        }
    }

    // (f) Keychain reachability: read an account that is never stored.
    // Under the test seam the probe is skipped entirely: the keychain
    // counts as unavailable without touching the OS.
    if common::keyring_disabled() {
        println!(
            "warn: keychain disabled via WIT_KEYRING_DISABLED (test seam); use env:NAME keys instead"
        );
    } else {
        match KeyringStore::new(KEYRING_SERVICE).get("__wit_doctor_probe__") {
            Ok(_) => println!("ok: keychain reachable"),
            Err(err) => println!("warn: keychain unavailable ({err}); use env:NAME keys instead"),
        }
    }

    // (g) Shell-menu integration state (Windows only): report it, never
    // fail the whole doctor when the menu is absent. `wit_shell::status_for`
    // never fails and reuses the exact `menu status` readings.
    #[cfg(windows)]
    {
        let menu = wit_shell::status_for(&paths);
        match menu.top_level_probe {
            wit_shell::PackageProbeState::Unknown => println!(
                "warn: shell menu top-level state unknown: package probe failed: {}",
                menu.top_level_probe_error.as_deref().unwrap_or("no detail")
            ),
            wit_shell::PackageProbeState::Present => match menu.external_location_valid {
                Some(false) => println!(
                    "warn: shell menu top-level registered but broken: {}",
                    menu.external_location_detail
                        .as_deref()
                        .unwrap_or("menu payload could not be validated")
                ),
                _ => println!("ok: shell menu top-level installed"),
            },
            wit_shell::PackageProbeState::Absent => {}
        }
        if let Some(detail) = &menu.fallback_broken {
            println!("warn: fallback registered but broken: {detail}");
        } else if menu.fallback && !menu.fallback_background {
            println!(
                "warn: fallback has no Directory\\Background entry (run `what-is-this menu install`)"
            );
        }
        if let Some(detail) = &menu.fallback_background_broken {
            println!("warn: fallback background registered but broken: {detail}");
        }
        if menu.installed {
            let top_level = match menu.top_level_probe {
                wit_shell::PackageProbeState::Present
                    if menu.external_location_valid == Some(false) =>
                {
                    "broken"
                }
                wit_shell::PackageProbeState::Present => "yes",
                wit_shell::PackageProbeState::Absent => "no",
                wit_shell::PackageProbeState::Unknown => "unknown",
            };
            let fallback = if menu.fallback_broken.is_some() {
                "broken"
            } else {
                yes_no(menu.fallback)
            };
            println!("ok: shell menu installed (top-level: {top_level}, fallback: {fallback})");
        } else if menu.top_level_probe == wit_shell::PackageProbeState::Unknown {
            println!(
                "warn: shell menu state unknown (package probe failed; not treated as absent)"
            );
        } else {
            println!("warn: shell menu not installed (run `what-is-this menu install`)");
        }
        if menu.cache_present {
            println!("ok: menu cache present");
        } else {
            println!("warn: menu cache missing (run `what-is-this setup` or `config set`)");
        }
    }
    #[cfg(not(windows))]
    {
        println!("ok: shell menu not applicable on this platform");
    }

    // (h) With --network, every provider's model list must fetch in time.
    let mut network_failures = 0u32;
    if network {
        for (id, cfg) in &loaded.config.providers {
            // A cloud provider known to have no key — or whose key cannot
            // be verified (broken/disabled keychain) — must not hit the
            // network: the key state is already reported in (e) (warn for
            // an unreachable keychain, fail for a missing key); fetching
            // would only mislabel a 401 as "unreachable" (and flip the
            // pinned exit 3 to 4). The skip itself follows the (e) level:
            // `warn:` when the keychain is unavailable (exit stays 0),
            // `fail:` when the key is missing (already counted in (e),
            // exit 3). Local providers still attempt the fetch: they never
            // need a key.
            let state = common::key_state(cfg, id);
            let known_keyless = matches!(
                state,
                common::KeyState::Missing
                    | common::KeyState::NoneSource
                    | common::KeyState::StoreUnavailable
            ) && !common::is_local_provider(cfg);
            if known_keyless {
                if state == common::KeyState::StoreUnavailable {
                    println!("warn: provider {id:?}: keychain unavailable, skipping network check");
                } else {
                    println!("fail: provider {id:?}: no API key, skipping network check");
                }
                continue;
            }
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

    // Exit pin: check failures (no providers, no default, missing keys)
    // are Config errors (exit 3); only --network fetch failures are
    // Provider errors (exit 4). A missing cloud key therefore exits 3 even
    // with --network: its fetch is skipped above, never mislabelled.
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

/// `yes`/`no` for the human-oriented menu-status line (Windows only).
#[cfg(windows)]
fn yes_no(value: bool) -> &'static str {
    if value { "yes" } else { "no" }
}
