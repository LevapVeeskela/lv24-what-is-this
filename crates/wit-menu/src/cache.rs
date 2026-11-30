//! mtime-aware in-memory reader for `menu-cache.json`.
//!
//! The DLL serves titles on Explorer's UI thread, where disk reads are a
//! bug: the cache file is read once and memoized, then re-read only when
//! its modification time changes ([`load_tree`]). A missing or corrupt file
//! never propagates an error — it yields [`MenuTree::setup_fallback`], a
//! live "Set up…" root, so the menu stays visible and repairable.
//!
//! Locale selection: the cache locale wins when it names a supported locale;
//! otherwise the OS UI language is used ([`os_ui_locale`]); English is the
//! final fallback. [`clear_cache`] drops the memoized tree for the explicit
//! refresh path (cache rewrite plus an Explorer restart picks up the new
//! language without waiting on the surrogate).

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use wit_contract::menu::MenuCache;

use crate::tree::MenuTree;

/// Default cache location: `%LOCALAPPDATA%\LV24\WhatIsThis\menu-cache.json`.
#[must_use]
pub fn default_cache_path() -> Option<PathBuf> {
    std::env::var_os("LOCALAPPDATA")
        .filter(|value| !value.is_empty())
        .map(|base| {
            Path::new(&base)
                .join("LV24")
                .join("WhatIsThis")
                .join("menu-cache.json")
        })
}

/// Map a locale tag to a supported menu locale: `ru*` → `"ru"`,
/// `zh*` → `"zh-CN"`, `en*` → `"en"`, anything else → [`None`].
#[must_use]
pub fn supported_locale_name(raw: &str) -> Option<&'static str> {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("ru") {
        Some("ru")
    } else if lower.starts_with("zh") {
        Some("zh-CN")
    } else if lower.starts_with("en") {
        Some("en")
    } else {
        None
    }
}

/// OS UI language mapped to a supported menu locale.
///
/// Windows: `GetUserDefaultUILanguage` primary language id
/// (`0x19` Russian, `0x04` Chinese, `0x09` English). Elsewhere: English.
#[cfg(windows)]
#[allow(unsafe_code)]
// SAFETY: `GetUserDefaultUILanguage` is a pure kernel32 getter: no buffers,
// no callbacks, no thread-affinity. The call cannot violate memory safety.
pub fn os_ui_locale() -> &'static str {
    let lang_id = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    match lang_id & 0x3FF {
        0x19 => "ru",
        0x04 => "zh-CN",
        0x09 => "en",
        _ => "en",
    }
}

/// OS UI language mapped to a supported menu locale (non-Windows: English;
///
/// the COM server never runs there; this keeps the workspace building on
/// Linux).
#[cfg(not(windows))]
pub fn os_ui_locale() -> &'static str {
    "en"
}

/// Effective title locale for a parsed cache: the cache locale when it names
/// a supported locale, otherwise the OS UI language, otherwise English.
#[must_use]
pub fn effective_locale(cache: &MenuCache) -> String {
    match supported_locale_name(cache.locale.as_str()) {
        Some(name) => name.to_string(),
        None => os_ui_locale().to_string(),
    }
}

struct CachedTree {
    path: PathBuf,
    mtime: Option<SystemTime>,
    tree: MenuTree,
}

static MEMOIZED: OnceLock<Mutex<Option<CachedTree>>> = OnceLock::new();

fn slot() -> &'static Mutex<Option<CachedTree>> {
    MEMOIZED.get_or_init(|| Mutex::new(None))
}

/// Drop the memoized tree.
///
/// The next [`load_tree`] re-reads the file. Used by the explicit refresh
/// path (installer / first-run wizard) after rewriting the cache.
pub fn clear_cache() {
    *slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

/// Load the tree for `path`, re-reading only when the file's mtime changed.
///
/// Missing or corrupt files yield a live setup-fallback tree, never an
/// error: the menu must stay visible so the user can repair it.
#[must_use]
pub fn load_tree(path: &Path) -> MenuTree {
    let mtime = fs::metadata(path).and_then(|meta| meta.modified()).ok();
    {
        let guard = slot()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(cached) = guard.as_ref()
            && cached.path == path
            && cached.mtime == mtime
        {
            return cached.tree.clone();
        }
    }
    let tree = read_tree(path);
    *slot()
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(CachedTree {
        path: path.to_path_buf(),
        mtime,
        tree: tree.clone(),
    });
    tree
}

/// Load the tree from the default cache location, or the setup fallback when
/// `%LOCALAPPDATA%` is unavailable.
#[must_use]
pub fn load() -> MenuTree {
    match default_cache_path() {
        Some(path) => load_tree(&path),
        None => MenuTree::setup_fallback(os_ui_locale()),
    }
}

fn read_tree(path: &Path) -> MenuTree {
    match fs::read(path) {
        Ok(bytes) => match serde_json::from_slice::<MenuCache>(&bytes) {
            Ok(cache) => {
                let locale = effective_locale(&cache);
                MenuTree::from_cache_with_locale(&cache, &locale)
            }
            Err(_) => MenuTree::setup_fallback(os_ui_locale()),
        },
        Err(_) => MenuTree::setup_fallback(os_ui_locale()),
    }
}

impl MenuTree {
    /// Load (or re-load on mtime change) the tree for `cache_path`.
    ///
    /// This is the plan's `MenuTree::load` entry point; the I/O and
    /// memoization live here in `cache.rs`, the pure builder in `tree.rs`.
    #[must_use]
    pub fn load(cache_path: &Path) -> MenuTree {
        load_tree(cache_path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn supported_locale_names_map_language_tags() {
        assert_eq!(supported_locale_name("ru"), Some("ru"));
        assert_eq!(supported_locale_name("ru-RU"), Some("ru"));
        assert_eq!(supported_locale_name("zh-CN"), Some("zh-CN"));
        assert_eq!(supported_locale_name("zh-Hans-CN"), Some("zh-CN"));
        assert_eq!(supported_locale_name("en"), Some("en"));
        assert_eq!(supported_locale_name("en-US"), Some("en"));
        assert_eq!(supported_locale_name("system"), None);
        assert_eq!(supported_locale_name("de-DE"), None);
        assert_eq!(supported_locale_name(""), None);
    }

    #[test]
    fn effective_locale_prefers_cache_then_os() {
        let mut cache = MenuCache {
            version: wit_contract::menu::MENU_CACHE_VERSION,
            locale: "ru".to_string(),
            enabled: true,
            show_settings_item: true,
            titles: wit_contract::menu::default_titles(),
            providers: Vec::new(),
        };
        assert_eq!(effective_locale(&cache), "ru");
        cache.locale = "xx-unknown".to_string();
        assert_eq!(effective_locale(&cache), os_ui_locale());
    }

    #[test]
    #[allow(unsafe_code)]
    // SAFETY: the test sets and restores `LOCALAPPDATA` synchronously within
    // itself, and no other test in this process reads that variable, so no
    // concurrent observation of the transient value is possible.
    fn default_cache_path_ends_with_menu_cache_json() {
        let previous = std::env::var_os("LOCALAPPDATA");
        unsafe {
            std::env::set_var("LOCALAPPDATA", r"C:\Users\test\AppData\Local");
        }
        let path = default_cache_path().expect("LOCALAPPDATA is set");
        assert!(path.ends_with(Path::new(r"LV24\WhatIsThis\menu-cache.json")));
        unsafe {
            match previous {
                Some(value) => std::env::set_var("LOCALAPPDATA", value),
                None => std::env::remove_var("LOCALAPPDATA"),
            }
        }
    }
}
