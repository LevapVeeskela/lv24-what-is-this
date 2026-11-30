//! Independent contract tests for Task 15: secret-free shell-menu cache.
//!
//! Written from `task-15-brief.md` and `task-15-b-contract.md`, not from the
//! implementation (package A owns `src/`). The exact interface under test
//! is: `wit_core::menu::{MenuCache, MenuTitles, MenuProvider}` with
//! `MenuCache { version: u32, locale: String, titles: MenuTitles,
//! providers: Vec<MenuProvider> }`,
//! `MenuTitles { en: String, ru: String, #[serde(rename = "zh-CN")] zh_cn: String }`,
//! `MenuProvider { id: String, label: String, model: String }`, and
//! `wit_core::menu::write_menu_cache(paths: &AppPaths, cfg: &Config)
//! -> Result<()>` writing `menu-cache.json` atomically.
//!
//! Assumptions (also recorded in `task-15-b-report.md`):
//! - `version` is 1 and `locale` echoes `cfg.ui.locale`.
//! - Titles carry the app title in each locale (`en: "What is this?"`,
//!   `ru: "Что это?"`, `zh-CN: "这是什么？"`); assertions use `contains`
//!   so extra settings/setup titles in the same strings do not break them.
//! - No URLs, key sources, secret values, absolute paths or history leak
//!   into the JSON; the write is atomic (no temp leftovers, byte-stable).

use std::collections::BTreeMap;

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

#[test]
fn menu_cache_contains_titles_and_provider_labels_but_no_urls_or_keys() {
    let dir = tempfile::tempdir().expect("temp dir works");
    let paths = temp_paths(&dir);
    let cfg = two_provider_config();

    write_menu_cache(&paths, &cfg).expect("menu cache writes");

    let raw = std::fs::read_to_string(paths.menu_cache_file()).expect("menu cache was written");
    // Titles in every locale (serialized key must be "zh-CN", not "zh_cn").
    assert!(
        raw.contains("What is this?"),
        "en title must be present, got:\n{raw}"
    );
    assert!(
        raw.contains("Что это?"),
        "ru title must be present, got:\n{raw}"
    );
    assert!(
        raw.contains("这是什么？"),
        "zh-CN title must be present, got:\n{raw}"
    );
    assert!(
        raw.contains("zh-CN"),
        "locale key must serialize as zh-CN, got:\n{raw}"
    );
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
    assert!(
        cache.titles.en.contains("What is this?"),
        "en title, got: {}",
        cache.titles.en
    );
    assert!(
        cache.titles.ru.contains("Что это?"),
        "ru title, got: {}",
        cache.titles.ru
    );
    assert!(
        cache.titles.zh_cn.contains("这是什么？"),
        "zh-CN title, got: {}",
        cache.titles.zh_cn
    );
    // The rename is on the wire, not just in Rust field names.
    let titles_json = serde_json::to_value(&cache.titles).expect("titles serialize");
    assert!(
        titles_json.get("zh-CN").is_some(),
        "titles must serialize the zh-CN key, got: {titles_json}"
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
