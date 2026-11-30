//! System-locale resolution for UI and menu-cache localization.
//!
//! [`SUPPORTED_LOCALES`] is the closed set of concrete locales the app can
//! render (`en`, `ru`, `zh-CN`). `[ui].locale` accepts those plus `system`;
//! `system` (and anything unrecognized) resolves through the OS UI language,
//! falling back to `en` when the OS language is unsupported.

/// Concrete locales the app can render.
pub const SUPPORTED_LOCALES: [&str; 3] = ["en", "ru", "zh-CN"];

/// Map a raw locale tag (`ru-RU`, `zh-Hans-CN`, `en-US`, ...) to a
/// supported concrete locale; anything unrecognized falls back to `en`.
fn map_locale(raw: &str) -> &'static str {
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("ru") {
        "ru"
    } else if lower.starts_with("zh") {
        "zh-CN"
    } else {
        // `en*` and anything unrecognized fall back to `en`.
        "en"
    }
}

/// Current OS UI language mapped to a supported concrete locale.
///
/// Never panics and never returns anything outside [`SUPPORTED_LOCALES`];
/// an undetectable or unsupported OS language yields `en`.
#[must_use]
pub fn system_locale() -> &'static str {
    map_locale(&sys_locale::get_locale().unwrap_or_default())
}

/// Resolve a configured `[ui].locale` value to a concrete locale.
///
/// `"system"` in any case (and a blank value) resolves through the OS UI
/// language; anything else is mapped directly, with unsupported tags falling
/// back to `en`.
#[must_use]
pub fn resolve_locale(raw: &str) -> &'static str {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("system") {
        system_locale()
    } else {
        map_locale(trimmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_locale_covers_regions_and_scripts() {
        for raw in ["ru", "ru-RU", "RU-ru", "ru-RU-x"] {
            assert_eq!(map_locale(raw), "ru", "{raw:?}");
        }
        for raw in ["zh", "zh-CN", "zh-Hans-CN", "zh-Hant-TW", "ZH"] {
            assert_eq!(map_locale(raw), "zh-CN", "{raw:?}");
        }
        for raw in ["en", "en-US", "en-GB", "EN"] {
            assert_eq!(map_locale(raw), "en", "{raw:?}");
        }
        for raw in ["de-DE", "fr", "ja-JP", "", "xx", "C"] {
            assert_eq!(map_locale(raw), "en", "{raw:?}");
        }
    }

    #[test]
    fn resolve_locale_maps_explicit_tags() {
        assert_eq!(resolve_locale("ru"), "ru");
        assert_eq!(resolve_locale("ru-RU"), "ru");
        assert_eq!(resolve_locale("zh-Hans-CN"), "zh-CN");
        assert_eq!(resolve_locale("zh-CN"), "zh-CN");
        assert_eq!(resolve_locale("en-US"), "en");
        assert_eq!(resolve_locale("en"), "en");
        assert_eq!(resolve_locale("de-DE"), "en");
    }

    #[test]
    fn resolve_locale_system_matches_the_os() {
        // `system_locale` reads the real OS: only membership is asserted,
        // never a specific language.
        assert!(SUPPORTED_LOCALES.contains(&system_locale()));
        assert_eq!(resolve_locale("system"), system_locale());
        assert_eq!(resolve_locale("  system  "), system_locale());
        assert_eq!(resolve_locale("SYSTEM"), system_locale());
        assert_eq!(resolve_locale("System"), system_locale());
        assert_eq!(resolve_locale(""), system_locale());
    }
}
