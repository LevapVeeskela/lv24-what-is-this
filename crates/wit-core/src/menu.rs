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

use crate::config::Config;
use crate::error::{Result, WitError};
use crate::locale::resolve_locale;
use crate::paths::AppPaths;

/// Maximum serialized size of `menu-cache.json`: 64 KiB.
///
/// The shell menu reads the cache on its UI path, so it must stay small.
pub const MAX_MENU_CACHE_BYTES: usize = 64 * 1024;

/// Build the cache value from a (merged) config: version, resolved concrete
/// locale, menu flags, titles and one secret-free entry per provider, sorted
/// by id.
///
/// `key_present` maps provider id to key availability (see
/// `wit-cli` `common::key_presence`); ids missing from the map count as
/// keyless (`has_key: false`).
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
}
