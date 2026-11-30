//! Secret-free shell-menu cache (`menu-cache.json`, schema version 1).
//!
//! The cache carries only what the shell menu needs: the schema version,
//! the resolved UI locale, menu visibility flags, localized titles and one
//! `{id, label, model, has_key}` entry per configured provider. No base
//! URLs, key sources, secrets, paths or history ever enter the file. Writes
//! are atomic (a temp file in the target directory renamed over the
//! destination), so readers never observe a half-written cache and repeated
//! writes are byte-stable.
//!
//! The schema types live in [`wit_contract::menu`] and are re-exported here
//! so existing `wit_core::menu` import paths keep working.

pub use wit_contract::menu::{
    MENU_CACHE_VERSION, MenuCache, MenuProvider, MenuTitleSet, MenuTitles, default_titles,
};

use std::collections::BTreeMap;
use std::io::Write;
use std::path::Path;

use crate::config::{ApiKeySource, Config, ProviderConfig};
use crate::error::{Result, WitError};
use crate::locale::resolve_locale;
use crate::paths::AppPaths;
use crate::providers::is_local_provider;
use crate::secrets::{KEYRING_SERVICE, KeyringStore, SecretStore};

/// Maximum serialized size of `menu-cache.json`: 64 KiB.
///
/// The shell menu reads the cache on its UI path, so it must stay small.
pub const MAX_MENU_CACHE_BYTES: usize = 64 * 1024;

/// Per-provider key presence for the secret-free menu cache.
///
/// Maps every configured provider id to whether the shell menu may invoke
/// it: a keyring entry or a set non-blank env var counts as present, as
/// does `api_key = "none"` on a local (loopback) provider that needs no
/// key; a cloud provider with `none` counts as absent. When
/// `keyring_disabled` is set, keyring-backed lookups never touch the OS
/// keychain and count as absent (test/CI seam; the desktop backend passes
/// `false` in production). Never exposes a value.
#[must_use]
pub fn key_presence(cfg: &Config, keyring_disabled: bool) -> BTreeMap<String, bool> {
    cfg.providers
        .iter()
        .map(|(id, provider)| (id.clone(), provider_has_key(provider, id, keyring_disabled)))
        .collect()
}

/// Single-provider half of [`key_presence`].
fn provider_has_key(provider: &ProviderConfig, id: &str, keyring_disabled: bool) -> bool {
    match &provider.api_key {
        ApiKeySource::None => is_local_provider(provider),
        ApiKeySource::Keyring if keyring_disabled => false,
        ApiKeySource::Keyring => {
            let store = KeyringStore::new(KEYRING_SERVICE);
            store.get(id).ok().flatten().is_some()
        }
        ApiKeySource::Env(name) => std::env::var(name)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false),
    }
}

/// Build the cache value from a (merged) config: version, resolved concrete
/// locale, menu flags, titles and one secret-free entry per provider, sorted
/// by id.
///
/// `key_present` maps provider id to key availability (see
/// [`key_presence`]); ids missing from the map count as keyless
/// (`has_key: false`).
#[must_use]
pub fn build_menu_cache(cfg: &Config, key_present: &BTreeMap<String, bool>) -> MenuCache {
    let mut providers: Vec<MenuProvider> = cfg
        .providers
        .iter()
        .map(|(id, provider)| MenuProvider {
            id: id.clone(),
            label: provider.label.clone(),
            model: provider.model.clone(),
            has_key: key_present.get(id).copied().unwrap_or(false),
        })
        .collect();
    providers.sort_by(|a, b| a.id.cmp(&b.id));
    MenuCache {
        version: MENU_CACHE_VERSION,
        locale: resolve_locale(&cfg.ui.locale).to_string(),
        enabled: cfg.menu.enabled,
        show_settings_item: cfg.menu.show_settings_item,
        titles: default_titles(),
        providers,
    }
}

/// Write `menu-cache.json` atomically: serialize, reject an oversized
/// payload, then move a temp file in the cache directory over the
/// destination. Creates the parent directory as needed.
pub fn write_menu_cache(
    paths: &AppPaths,
    cfg: &Config,
    key_present: &BTreeMap<String, bool>,
) -> Result<()> {
    let cache = build_menu_cache(cfg, key_present);
    let raw = serde_json::to_string_pretty(&cache)?;
    if raw.len() > MAX_MENU_CACHE_BYTES {
        return Err(WitError::Config(format!(
            "menu cache exceeds 64 KiB ({} bytes)",
            raw.len()
        )));
    }
    let path = paths.menu_cache_file();
    let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
    if let Some(dir) = parent {
        std::fs::create_dir_all(dir)?;
    }
    let dir: &Path = parent.unwrap_or_else(|| Path::new("."));
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(raw.as_bytes())?;
    tmp.persist(&path)
        .map(|_| ())
        .map_err(|error| error.error)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::{ApiKeySource, ProviderKind};

    fn provider(label: &str, model: &str) -> crate::config::ProviderConfig {
        crate::config::ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: label.to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            model: model.to_string(),
            api_key: ApiKeySource::Env("WIT_TEST_KEY".to_string()),
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    fn key_map(cfg: &Config) -> BTreeMap<String, bool> {
        cfg.providers.keys().map(|id| (id.clone(), true)).collect()
    }

    #[test]
    fn cache_holds_titles_and_sorted_providers_without_secrets() {
        let mut cfg = Config::default();
        cfg.providers.insert("b".to_string(), provider("B", "m2"));
        cfg.providers.insert("a".to_string(), provider("A", "m1"));

        let cache = build_menu_cache(&cfg, &key_map(&cfg));
        assert_eq!(cache.version, 1);
        assert_eq!(cache.locale, system_locale_for_test(&cfg));
        assert_eq!(cache.titles.en.root, "What is this?");
        assert_eq!(cache.titles.en.settings, "Settings…");
        assert_eq!(cache.titles.en.setup, "What is this? — Set up…");
        assert_eq!(cache.titles.ru.root, "Что это?");
        assert_eq!(cache.titles.ru.settings, "Настройки…");
        assert_eq!(cache.titles.ru.setup, "Что это? — Настроить…");
        assert_eq!(cache.titles.zh_cn.root, "这是什么？");
        assert_eq!(cache.titles.zh_cn.settings, "设置…");
        assert_eq!(cache.titles.zh_cn.setup, "这是什么？— 设置…");
        assert_eq!(
            cache
                .providers
                .iter()
                .map(|p| p.id.as_str())
                .collect::<Vec<_>>(),
            ["a", "b"]
        );

        let raw = serde_json::to_string_pretty(&cache).unwrap();
        assert!(!raw.contains("base_url"));
        assert!(!raw.contains("api_key"));
        assert!(!raw.contains("http"));
        assert!(!raw.contains("WIT_TEST_KEY"));
    }

    /// The default config uses `system`, so the cache locale must be the
    /// resolved OS locale rather than the literal word `system`.
    fn system_locale_for_test(cfg: &Config) -> &'static str {
        resolve_locale(&cfg.ui.locale)
    }

    #[test]
    fn explicit_locale_stays_concrete() {
        let mut cfg = Config::default();
        cfg.ui.locale = "ru".to_string();
        let cache = build_menu_cache(&cfg, &BTreeMap::new());
        assert_eq!(cache.locale, "ru");
    }

    #[test]
    fn menu_flags_are_copied_from_config() {
        let mut cfg = Config::default();
        cfg.menu.enabled = false;
        cfg.menu.show_settings_item = false;
        let cache = build_menu_cache(&cfg, &BTreeMap::new());
        assert!(!cache.enabled);
        assert!(!cache.show_settings_item);
    }

    #[test]
    fn has_key_comes_from_the_map_with_missing_ids_keyless() {
        let mut cfg = Config::default();
        cfg.providers.insert("a".to_string(), provider("A", "m1"));
        cfg.providers.insert("b".to_string(), provider("B", "m2"));
        let mut present = BTreeMap::new();
        present.insert("a".to_string(), true);
        let cache = build_menu_cache(&cfg, &present);
        let by_id: BTreeMap<&str, bool> = cache
            .providers
            .iter()
            .map(|p| (p.id.as_str(), p.has_key))
            .collect();
        assert_eq!(by_id.get("a"), Some(&true));
        // `b` is absent from the map: keyless.
        assert_eq!(by_id.get("b"), Some(&false));
    }

    fn presence_provider(base_url: &str, api_key: ApiKeySource) -> crate::config::ProviderConfig {
        crate::config::ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "test".to_string(),
            base_url: base_url.to_string(),
            model: "m".to_string(),
            api_key,
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    #[test]
    fn key_presence_none_is_usable_only_on_loopback() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "local".to_string(),
            presence_provider("http://127.0.0.1:11434/v1", ApiKeySource::None),
        );
        cfg.providers.insert(
            "cloud".to_string(),
            presence_provider("https://api.example.com/v1", ApiKeySource::None),
        );
        let presence = key_presence(&cfg, false);
        assert_eq!(presence.get("local"), Some(&true));
        assert_eq!(presence.get("cloud"), Some(&false));
    }

    #[test]
    fn key_presence_reads_env_without_exposing_values() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "missing".to_string(),
            presence_provider(
                "https://api.example.com/v1",
                ApiKeySource::Env("WIT_TEST_MISSING_KEY_XYZ".to_string()),
            ),
        );
        cfg.providers.insert(
            "set".to_string(),
            presence_provider(
                "https://api.example.com/v1",
                ApiKeySource::Env("PATH".to_string()),
            ),
        );
        // PATH is always set and non-empty where tests run; this exercises
        // the present-env branch without mutating process state.
        let presence = key_presence(&cfg, false);
        assert_eq!(presence.get("missing"), Some(&false));
        assert_eq!(presence.get("set"), Some(&true));
    }

    #[test]
    fn key_presence_keyring_disabled_seam_never_touches_the_keychain() {
        let mut cfg = Config::default();
        cfg.providers.insert(
            "keyring".to_string(),
            presence_provider("https://api.example.com/v1", ApiKeySource::Keyring),
        );
        cfg.providers.insert(
            "local".to_string(),
            presence_provider("http://localhost:11434/v1", ApiKeySource::None),
        );
        // Disabled: a keyring source counts as absent without touching the
        // OS keychain, while the loopback rule still applies to `none`.
        let presence = key_presence(&cfg, true);
        assert_eq!(presence.get("keyring"), Some(&false));
        assert_eq!(presence.get("local"), Some(&true));
    }
}
