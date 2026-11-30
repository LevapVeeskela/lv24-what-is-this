//! Secret-free shell-menu cache (`menu-cache.json`, schema version 1).
//!
//! The cache carries only what the shell menu needs: the schema version,
//! the UI locale, menu visibility flags, localized titles and one entry per
//! configured provider. No base URLs, key sources, secrets, paths or
//! history ever enter the file.

use serde::{Deserialize, Serialize};

/// Schema version written into every `menu-cache.json`.
pub const MENU_CACHE_VERSION: u32 = 1;

/// Serde default for flags that are always written but may be missing in
/// older caches: absent means the old behaviour (visible).
fn default_true() -> bool {
    true
}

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
    /// Whether the provider is invokable from the shell menu: an API key
    /// is available, or the provider is local (loopback base URL) and needs
    /// no key. A cloud provider configured with `api_key = "none"` counts
    /// as not invokable (`false`; the menu disables it).
    ///
    /// Missing in caches written before this field existed; defaults to
    /// `false` so old entries deserialize as disabled.
    #[serde(default)]
    pub has_key: bool,
}

/// Secret-free snapshot of the configured providers for the shell menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MenuCache {
    /// Schema version (always [`MENU_CACHE_VERSION`]).
    pub version: u32,
    /// UI locale the titles were rendered for (concrete: `en`, `ru`, `zh-CN`).
    pub locale: String,
    /// Master menu switch: `false` hides the shell menu root.
    ///
    /// Missing in caches written before this field existed; defaults to
    /// `true` so old caches stay visible.
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Whether the Settings entry is shown in the shell menu.
    ///
    /// Missing in caches written before this field existed; defaults to
    /// `true` so old caches keep the entry.
    #[serde(default = "default_true")]
    pub show_settings_item: bool,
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
