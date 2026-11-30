//! Independent contract tests for Task 3: secrets.
//!
//! Written from `task-3-brief.md`, not from the implementation. The exact
//! interfaces under test are: `SecretString` (`expose`, redacting `Debug`,
//! no `Serialize`), `SecretStore::{get, set, delete}`, `KeyringStore::new`,
//! `MemoryStore::default`, and `resolve_api_key`.
//!
//! Assumptions (also recorded in `task-3-b-report.md`):
//! - `SecretString::new(impl Into<String>)`, `expose(&self) -> &str`.
//! - `Debug` renders exactly `SecretString(***)`.
//! - `SecretStore: Send + Sync` with
//!   `get(&self, account: &str) -> Result<Option<SecretString>>`,
//!   `set(&self, account: &str, secret: &str) -> Result<()>`,
//!   `delete(&self, account: &str) -> Result<()>`.
//! - `KeyringStore::new(service: impl Into<String>) -> Self`.
//! - `resolve_api_key(cfg: &ProviderConfig, provider_id: &str,
//!   store: &dyn SecretStore, env: &dyn Fn(&str) -> Option<String>)`
//!   returns `Result<Option<SecretString>>`.
//! - Keyring account = the `provider_id` argument, not the config label.
//! - Empty env values (`Some("")`) resolve to `None`, not an empty secret.

use std::collections::BTreeMap;

use wit_core::{
    ApiKeySource, KEYRING_SERVICE, KeyringStore, MemoryStore, ProviderConfig, ProviderKind,
    SecretStore, SecretString, resolve_api_key,
};

/// A valid provider config carrying the requested [`ApiKeySource`].
fn provider_with_source(source: ApiKeySource) -> ProviderConfig {
    ProviderConfig {
        kind: ProviderKind::OpenAiCompat,
        label: "Test provider".to_string(),
        base_url: "https://api.example.com/v1".to_string(),
        model: "model-1".to_string(),
        api_key: source,
        context_window: None,
        max_output_tokens: 4096,
        allow_insecure_http: false,
        headers: BTreeMap::new(),
    }
}

/// Env closure returning [`Some`] for exactly one variable name.
fn single_env(name: &str, value: Option<&str>) -> impl Fn(&str) -> Option<String> {
    let name = name.to_string();
    let value = value.map(str::to_string);
    move |key: &str| {
        if key == name { value.clone() } else { None }
    }
}

#[test]
fn secret_string_exposes_value_but_debug_redacts() {
    let secret = "sk-very-secret";
    let s = SecretString::new(secret);
    assert_eq!(s.expose(), secret);

    let rendered = format!("{s:?}");
    assert!(
        !rendered.contains(secret),
        "Debug must never print the secret, got: {rendered}"
    );
    assert_eq!(rendered, "SecretString(***)");
}

#[test]
fn memory_store_default_is_empty() {
    let store = MemoryStore::default();
    let got = store.get("openai").unwrap();
    assert!(got.is_none(), "fresh MemoryStore must return None");
}

#[test]
fn memory_store_set_then_get_returns_value() {
    let store = MemoryStore::default();
    store.set("openai", "sk-test").unwrap();
    let got = store
        .get("openai")
        .unwrap()
        .expect("value just set must be present");
    assert_eq!(got.expose(), "sk-test");
}

#[test]
fn memory_store_delete_makes_entry_missing_again() {
    let store = MemoryStore::default();
    store.set("openai", "sk-test").unwrap();
    store.delete("openai").unwrap();
    assert!(store.get("openai").unwrap().is_none());
}

#[test]
fn memory_store_delete_missing_is_ok() {
    let store = MemoryStore::default();
    store.delete("openai").unwrap();
    assert!(store.get("openai").unwrap().is_none());
}

#[test]
fn memory_store_debug_redacts_stored_secrets() {
    let store = MemoryStore::default();
    store.set("openai", "sk-secret").unwrap();
    let rendered = format!("{store:?}");
    assert!(
        !rendered.contains("sk-secret"),
        "MemoryStore Debug must never print stored secrets, got: {rendered}"
    );
}

#[test]
fn memory_store_overwrite_replaces_previous_value() {
    let store = MemoryStore::default();
    store.set("openai", "first").unwrap();
    store.set("openai", "second").unwrap();
    let got = store.get("openai").unwrap().expect("must be present");
    assert_eq!(got.expose(), "second");
}

#[test]
fn source_none_returns_none_despite_store_and_env() {
    let cfg = provider_with_source(ApiKeySource::None);
    let store = MemoryStore::default();
    store.set("openai", "sk-from-store").unwrap();
    let env = single_env("OPENAI_API_KEY", Some("sk-from-env"));

    let got = resolve_api_key(&cfg, "openai", &store, &env).unwrap();
    assert!(got.is_none());
}

#[test]
fn env_source_reads_the_named_variable() {
    let cfg = provider_with_source(ApiKeySource::Env("OPENAI_API_KEY".to_string()));
    let store = MemoryStore::default();
    let env = single_env("OPENAI_API_KEY", Some("k"));

    let got = resolve_api_key(&cfg, "openai", &store, &env)
        .unwrap()
        .expect("env value must resolve");
    assert_eq!(got.expose(), "k");
}

#[test]
fn env_source_rejects_empty_value() {
    let cfg = provider_with_source(ApiKeySource::Env("OPENAI_API_KEY".to_string()));
    let store = MemoryStore::default();
    let env = single_env("OPENAI_API_KEY", Some(""));

    let got = resolve_api_key(&cfg, "openai", &store, &env).unwrap();
    assert!(got.is_none(), "empty env value must resolve to None");
}

#[test]
fn env_source_rejects_whitespace_only_value() {
    let cfg = provider_with_source(ApiKeySource::Env("OPENAI_API_KEY".to_string()));
    let store = MemoryStore::default();
    let env = single_env("OPENAI_API_KEY", Some("   "));

    let got = resolve_api_key(&cfg, "openai", &store, &env).unwrap();
    assert!(
        got.is_none(),
        "whitespace-only env value must resolve to None"
    );
}

#[test]
fn env_source_ignores_populated_store() {
    let cfg = provider_with_source(ApiKeySource::Env("OPENAI_API_KEY".to_string()));
    let store = MemoryStore::default();
    store.set("openai", "sk-from-store").unwrap();
    let env = single_env("OPENAI_API_KEY", Some("sk-from-env"));

    let got = resolve_api_key(&cfg, "openai", &store, &env)
        .unwrap()
        .expect("env value must resolve");
    assert_eq!(got.expose(), "sk-from-env");
}

#[test]
fn env_source_missing_variable_is_none() {
    let cfg = provider_with_source(ApiKeySource::Env("OPENAI_API_KEY".to_string()));
    let store = MemoryStore::default();
    let env = single_env("OPENAI_API_KEY", None);

    let got = resolve_api_key(&cfg, "openai", &store, &env).unwrap();
    assert!(got.is_none());
}

#[test]
fn keyring_source_reads_the_store() {
    let cfg = provider_with_source(ApiKeySource::Keyring);
    let store = MemoryStore::default();
    store.set("openai", "sk-keyring").unwrap();

    let got = resolve_api_key(&cfg, "openai", &store, &|_| None)
        .unwrap()
        .expect("stored keyring entry must resolve");
    assert_eq!(got.expose(), "sk-keyring");
}

#[test]
fn keyring_source_missing_entry_is_none() {
    let cfg = provider_with_source(ApiKeySource::Keyring);
    let store = MemoryStore::default();

    let got = resolve_api_key(&cfg, "openai", &store, &|_| None).unwrap();
    assert!(got.is_none());
}

#[test]
fn keyring_source_never_falls_back_to_env() {
    let cfg = provider_with_source(ApiKeySource::Keyring);
    let store = MemoryStore::default();
    let env = single_env("OPENAI_API_KEY", Some("sk-from-env"));

    let got = resolve_api_key(&cfg, "openai", &store, &env).unwrap();
    assert!(
        got.is_none(),
        "keyring miss must stay None even when env has a value"
    );
}

#[test]
fn keyring_store_constructs_and_coerces_to_trait_object() {
    // Construction must stay lazy: no OS keychain is touched here, so never
    // call get/set/delete on this instance in tests.
    let store = KeyringStore::new(KEYRING_SERVICE);
    let _: &dyn SecretStore = &store;
}

#[test]
fn keyring_service_constant_is_the_documented_one() {
    assert_eq!(KEYRING_SERVICE, "by.lv24.what-is-this");
}

#[test]
fn two_provider_accounts_are_independent() {
    let store = MemoryStore::default();
    store.set("openai", "sk-openai").unwrap();
    store.set("anthropic", "sk-anthropic").unwrap();

    let openai_cfg = provider_with_source(ApiKeySource::Keyring);
    let anthropic_cfg = provider_with_source(ApiKeySource::Keyring);

    let openai_key = resolve_api_key(&openai_cfg, "openai", &store, &|_| None)
        .unwrap()
        .expect("openai entry must resolve");
    let anthropic_key = resolve_api_key(&anthropic_cfg, "anthropic", &store, &|_| None)
        .unwrap()
        .expect("anthropic entry must resolve");

    assert_eq!(openai_key.expose(), "sk-openai");
    assert_eq!(anthropic_key.expose(), "sk-anthropic");
}
