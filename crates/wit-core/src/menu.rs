//! Secret-free shell-menu cache (`menu-cache.json`, schema version 1).
//!
//! The cache carries only what the shell menu needs: the schema version,
//! the UI locale, localized titles and one `{id, label, model}` entry per
//! configured provider. No base URLs, key sources, secrets, paths or
//! history ever enter the file. Writes are atomic (a temp file in the
//! target directory renamed over the destination), so readers never
//! observe a half-written cache and repeated writes are byte-stable.

use std::io::Write;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::config::Config;
use crate::error::Result;
use crate::paths::AppPaths;

/// Schema version written into every `menu-cache.json`.
pub const MENU_CACHE_VERSION: u32 = 1;

/// Localized menu titles: the app title plus the settings and setup entries.
///
/// Each locale carries a structured set (`root`, `settings`, `setup`) so the
/// shell menu can address each string separately.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuTitleSet {
    /// Main application title.
    pub root: String,
    /// Settings menu entry.
    pub settings: String,
    /// First-run setup menu entry.
    pub setup: String,
}

/// Per-locale menu titles.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuTitles {
    /// English titles.
    pub en: MenuTitleSet,
    /// Russian titles.
    pub ru: MenuTitleSet,
    /// Chinese (Simplified) titles.
    #[serde(rename = "zh-CN")]
    pub zh_cn: MenuTitleSet,
}

/// One provider entry in the menu cache: identity and display only.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuProvider {
    /// Provider id as configured.
    pub id: String,
    /// Human-readable provider label.
    pub label: String,
    /// Configured model id.
    pub model: String,
}

/// Secret-free snapshot of the configured providers for the shell menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuCache {
    /// Schema version (always [`MENU_CACHE_VERSION`]).
    pub version: u32,
    /// UI locale the titles were rendered for (`cfg.ui.locale`).
    pub locale: String,
    /// Localized titles.
    pub titles: MenuTitles,
    /// Configured providers, sorted by id.
    pub providers: Vec<MenuProvider>,
}

/// Build the localized titles: main, settings and setup strings per locale.
#[must_use]
pub fn default_titles() -> MenuTitles {
    MenuTitles {
        en: MenuTitleSet {
            root: "What is this?".to_string(),
            settings: "Settings…".to_string(),
            setup: "What is this? — Set up…".to_string(),
        },
        ru: MenuTitleSet {
            root: "Что это?".to_string(),
            settings: "Настройки…".to_string(),
            setup: "Что это? — Настроить…".to_string(),
        },
        zh_cn: MenuTitleSet {
            root: "这是什么？".to_string(),
            settings: "设置…".to_string(),
            setup: "这是什么？— 设置…".to_string(),
        },
    }
}

/// Build the cache value from a (merged) config: version, locale, titles
/// and one secret-free entry per provider, sorted by id.
#[must_use]
pub fn build_menu_cache(cfg: &Config) -> MenuCache {
    let mut providers: Vec<MenuProvider> = cfg
        .providers
        .iter()
        .map(|(id, provider)| MenuProvider {
            id: id.clone(),
            label: provider.label.clone(),
            model: provider.model.clone(),
        })
        .collect();
    providers.sort_by(|a, b| a.id.cmp(&b.id));
    MenuCache {
        version: MENU_CACHE_VERSION,
        locale: cfg.ui.locale.clone(),
        titles: default_titles(),
        providers,
    }
}

/// Write `menu-cache.json` atomically: a temp file in the cache directory
/// is renamed over the destination. Creates the parent directory as needed.
pub fn write_menu_cache(paths: &AppPaths, cfg: &Config) -> Result<()> {
    let raw = serde_json::to_string_pretty(&build_menu_cache(cfg))?;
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

    #[test]
    fn cache_holds_titles_and_sorted_providers_without_secrets() {
        let mut cfg = Config::default();
        cfg.providers.insert("b".to_string(), provider("B", "m2"));
        cfg.providers.insert("a".to_string(), provider("A", "m1"));

        let cache = build_menu_cache(&cfg);
        assert_eq!(cache.version, 1);
        assert_eq!(cache.locale, "en");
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
}
