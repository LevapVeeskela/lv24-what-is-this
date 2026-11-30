//! Independent contract tests for Task 15: secret-free shell-menu cache.
//!
//! Written from `task-15-brief.md` plus the Task 15 review's Important fix
//! to the title schema (package A owns `src/`). The exact interface under
//! test is: `wit_core::menu::{MenuCache, MenuTitles, MenuProvider}` with
//! `MenuCache { version: u32, locale: String, titles: MenuTitles,
//! providers: Vec<MenuProvider> }`,
//! `MenuTitles { en: LocaleTitles, ru: LocaleTitles,
//! #[serde(rename = "zh-CN")] zh_cn: LocaleTitles }` where each locale is
//! `{ root, settings, setup }`, `MenuProvider { id: String, label: String,
//! model: String }`, and `wit_core::menu::write_menu_cache(paths:
//! &AppPaths, cfg: &Config) -> Result<()>` writing `menu-cache.json`
//! atomically.
//!
//! Title pinning is done at the JSON wire level (`titles["en"]["root"]`
//! etc.) rather than through struct field access, so these tests compile
//! both before and after package A lands the new `MenuTitles` shape and
//! discriminate at runtime: the old joined `"a · b · c"` strings fail the
//! exact per-field assertions. `version`/`locale`/`providers` are still
//! asserted through the public `MenuCache` struct (that part is stable).
//!
//! Assumptions (also recorded in `task-15-b-report.md`):
//! - `version` is 1 and `locale` echoes `cfg.ui.locale`.
//! - Exact titles per locale (no `contains`):
//!   en `root "What is this?"`, `settings "Settings…"`,
//!   `setup "What is this? — Set up…"`;
//!   ru `root "Что это?"`, `settings "Настройки…"`,
//!   `setup "Что это? — Настроить…"`;
//!   zh-CN `root "这是什么？"`, `settings "设置…"`,
//!   `setup "这是什么？— 设置…"`. Serialized locale key is `"zh-CN"`.
//! - No URLs, key sources, secret values, absolute paths or history leak
//!   into the JSON; the write is atomic (no temp leftovers, byte-stable).

use std::collections::BTreeMap;

use serde_json::Value as Json;
use wit_core::menu::{MenuCache, write_menu_cache};
use wit_core::{ApiKeySource, AppPaths, Config, ProviderConfig, ProviderKind};

/// Config with two providers: a local keyless one and a hosted one whose
/// key comes from a distinctive env var.
fn two_provider_config() -> Config {
    let mut cfg = Config {
        default_provider: Some("local".to_string()),
        ..Config::default()
    };
    cfg.providers.insert(
        "local".to_string(),
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "Local Node".to_string(),
            base_url: "http://127.0.0.1:11434/v1".to_string(),
            model: "qwen-test".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        },
    );
    cfg.providers.insert(
        "cloud".to_string(),
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "Cloud Host".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            model: "super-model".to_string(),
            api_key: ApiKeySource::Env("WIT_MENU_TEST_KEY".to_string()),
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        },
    );
    cfg
}

/// Paths rooted at a fresh temp dir: config in `<dir>`, cache in
/// `<dir>/cache` (the `WIT_CONFIG_DIR` layout).
fn temp_paths(dir: &tempfile::TempDir) -> AppPaths {
    AppPaths::with_roots(dir.path().to_path_buf(), dir.path().join("cache"))
}

/// Parse the raw cache as untyped JSON.
fn parse_json(raw: &str) -> Json {
    serde_json::from_str(raw).expect("menu cache must be valid JSON")
}

/// Fetch `titles.<locale>` from a parsed cache, panicking with the full
/// document on failure.
fn locale_titles<'a>(doc: &'a Json, locale: &str) -> &'a Json {
    doc.get("titles")
        .and_then(|titles| titles.get(locale))
        .unwrap_or_else(|| panic!("menu cache must carry titles.{locale}, got: {doc}"))
}

/// Assert one locale's exact `{root, settings, setup}` object.
fn assert_locale(doc: &Json, locale: &str, root: &str, settings: &str, setup: &str) {
    let entry = locale_titles(doc, locale);
    let obj = entry
        .as_object()
        .unwrap_or_else(|| panic!("titles.{locale} must be an object, got: {entry}"));
    assert_eq!(
        obj.len(),
        3,
        "titles.{locale} must hold exactly root/settings/setup, got: {entry}"
    );
    for (key, want) in [("root", root), ("settings", settings), ("setup", setup)] {
        assert_eq!(
            entry.get(key).and_then(Json::as_str),
            Some(want),
            "titles.{locale}.{key} must be exactly {want:?}, got: {entry}"
        );
        assert!(
            !want.contains('·'),
            "contract bug: expected titles.{locale}.{key} must not use a joined string"
        );
    }
}

/// Assert all three locales' exact titles (the review's new schema).
fn assert_exact_titles(doc: &Json) {
    assert_locale(
        doc,
        "en",
        "What is this?",
        "Settings…",
        "What is this? — Set up…",
    );
    assert_locale(doc, "ru", "Что это?", "Настройки…", "Что это? — Настроить…");
    assert_locale(doc, "zh-CN", "这是什么？", "设置…", "这是什么？— 设置…");
    // The wire key is "zh-CN", never the Rust field name.
    assert!(
        doc["titles"].get("zh-CN").is_some(),
        "titles must serialize the zh-CN key, got: {}",
        doc["titles"]
    );
    assert!(
        doc["titles"].get("zh_cn").is_none(),
        "titles must not leak the Rust field name, got: {}",
        doc["titles"]
    );
    // Exactly the three locales, nothing else.
    let locales: Vec<&String> = doc["titles"]
        .as_object()
        .expect("titles must be an object")
        .keys()
        .collect();
    assert_eq!(
        locales,
        vec!["en", "ru", "zh-CN"],
        "titles must hold exactly en/ru/zh-CN, got: {locales:?}"
    );
}

#[test]
fn menu_cache_titles_are_exact_structured_objects_per_locale() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);

    write_menu_cache(&paths, &two_provider_config()).expect("menu cache writes");

    let raw = std::fs::read_to_string(paths.menu_cache_file()).expect("menu cache was written");
    let doc = parse_json(&raw);
    assert_exact_titles(&doc);
    // The old joined `"a · b · c"` shape must be gone from the titles.
    for locale in ["en", "ru", "zh-CN"] {
        let entry = locale_titles(&doc, locale).to_string();
        assert!(
            !entry.contains('·'),
            "titles.{locale} must not join strings with '·', got: {entry}"
        );
    }
}

#[test]
fn menu_cache_title_struct_fields_are_exact() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);

    write_menu_cache(&paths, &two_provider_config()).expect("menu cache writes");

    let raw = std::fs::read_to_string(paths.menu_cache_file()).expect("menu cache was written");
    let cache: MenuCache = serde_json::from_str(&raw).expect("menu cache parses via MenuCache");
    assert_eq!(cache.titles.en.root, "What is this?");
    assert_eq!(cache.titles.en.settings, "Settings…");
    assert_eq!(cache.titles.en.setup, "What is this? — Set up…");
    assert_eq!(cache.titles.ru.root, "Что это?");
    assert_eq!(cache.titles.ru.settings, "Настройки…");
    assert_eq!(cache.titles.ru.setup, "Что это? — Настроить…");
    assert_eq!(cache.titles.zh_cn.root, "这是什么？");
    assert_eq!(cache.titles.zh_cn.settings, "设置…");
    assert_eq!(cache.titles.zh_cn.setup, "这是什么？— 设置…");
}

#[test]
fn menu_cache_contains_titles_and_provider_labels_but_no_urls_or_keys() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);
    let cfg = two_provider_config();

    write_menu_cache(&paths, &cfg).expect("menu cache writes");

    let raw = std::fs::read_to_string(paths.menu_cache_file()).expect("menu cache was written");
    let doc = parse_json(&raw);
    // Exact structured titles (not `contains`).
    assert_exact_titles(&doc);
    // Provider ids, labels and models are present ...
    for needle in [
        "local",
        "Local Node",
        "qwen-test",
        "cloud",
        "Cloud Host",
        "super-model",
    ] {
        assert!(
            raw.contains(needle),
            "provider detail {needle:?} must be present, got:\n{raw}"
        );
    }
    // ... but no URLs, key sources, key material or field names leak.
    for needle in [
        "base_url",
        "api_key",
        "keyring",
        "WIT_MENU_TEST_KEY",
        "http",
        "127.0.0.1",
        "api.example.com",
    ] {
        assert!(
            !raw.contains(needle),
            "secret-free cache must not contain {needle:?}, got:\n{raw}"
        );
    }
}

#[test]
fn menu_cache_schema_version_locale_and_structured_providers() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);
    let mut cfg = two_provider_config();
    cfg.ui.locale = "ru".to_string();

    write_menu_cache(&paths, &cfg).expect("menu cache writes");

    // The file parses through the public structs (pins the shape).
    let raw = std::fs::read_to_string(paths.menu_cache_file()).expect("menu cache was written");
    let cache: MenuCache = serde_json::from_str(&raw).expect("menu cache parses via MenuCache");
    assert_eq!(cache.version, 1, "menu cache schema version must be 1");
    assert_eq!(cache.locale, "ru", "locale must echo cfg.ui.locale");

    // Titles via the wire format (exact, per-locale objects).
    let doc = parse_json(&raw);
    assert_exact_titles(&doc);
    // The rename is on the wire, not just in Rust field names: "zh-CN"
    // holds an object, and "zh_cn" never appears.
    let titles_json = doc.get("titles").expect("titles must be present");
    assert!(
        titles_json.get("zh-CN").is_some_and(|v| v.is_object()),
        "titles must serialize the zh-CN object, got: {titles_json}"
    );
    assert!(
        titles_json.get("zh_cn").is_none(),
        "titles must not leak the Rust field name, got: {titles_json}"
    );

    let mut seen: Vec<(&str, &str, &str)> = cache
        .providers
        .iter()
        .map(|p| (p.id.as_str(), p.label.as_str(), p.model.as_str()))
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        vec![
            ("cloud", "Cloud Host", "super-model"),
            ("local", "Local Node", "qwen-test"),
        ],
        "providers must carry id/label/model"
    );
}

#[test]
fn menu_cache_defaults_to_english_locale() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);

    write_menu_cache(&paths, &two_provider_config()).expect("menu cache writes");

    let raw = std::fs::read_to_string(paths.menu_cache_file()).expect("menu cache was written");
    let cache: MenuCache = serde_json::from_str(&raw).expect("menu cache parses");
    assert_eq!(cache.locale, "en", "default locale must be en");
    assert_exact_titles(&parse_json(&raw));
}

#[test]
fn menu_cache_write_is_atomic_and_leaves_no_temp_files() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);
    let cfg = two_provider_config();
    assert!(
        !paths.menu_cache_file().exists(),
        "precondition: no cache file yet"
    );

    write_menu_cache(&paths, &cfg).expect("first write works");
    let first = std::fs::read(paths.menu_cache_file()).expect("cache file was written");
    write_menu_cache(&paths, &cfg).expect("second write works");
    let second = std::fs::read(paths.menu_cache_file()).expect("cache file still there");
    assert_eq!(
        first, second,
        "repeated writes of the same config must be byte-stable"
    );

    // Atomic write: the cache dir holds exactly the finished file.
    let entries: Vec<_> = std::fs::read_dir(paths.menu_cache_file().parent().expect("cache dir"))
        .expect("cache dir reads")
        .filter_map(Result::ok)
        .collect();
    assert_eq!(
        entries.len(),
        1,
        "no temp leftovers may remain, found: {entries:?}"
    );
    assert_eq!(
        entries[0].path(),
        paths.menu_cache_file(),
        "the only file must be menu-cache.json"
    );
}

#[test]
fn menu_cache_contains_no_absolute_paths() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);

    write_menu_cache(&paths, &two_provider_config()).expect("menu cache writes");

    let raw = std::fs::read_to_string(paths.menu_cache_file()).expect("menu cache was written");
    // The trailing temp-dir component has no separators, so it would appear
    // verbatim (not backslash-escaped) if any absolute path leaked.
    let leaf = dir
        .path()
        .file_name()
        .expect("temp dir has a name")
        .to_string_lossy();
    assert!(
        !raw.contains(leaf.as_ref()),
        "cache must not embed the temp dir path, got:\n{raw}"
    );
}
