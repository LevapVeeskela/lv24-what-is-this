//! Independent contract tests for Task 2: app paths, config model, layering,
//! validation, atomic save, and `ApiKeySource` serde.
//!
//! Written from `task-2-brief.md`, not from the implementation. The exact
//! interfaces under test are: `AppPaths::{with_roots, from_config_file,
//! config_file, menu_cache_file, models_cache_file, update_dir}`,
//! `Config::{load, save, validate}`, `LoadedConfig { config, user_path,
//! project_path }`, `ProviderConfig`, `ProviderKind`, `ApiKeySource`, and
//! `WitError::Config`.
//!
//! Assumptions (documented in `task-2-b-report.md`):
//! - `AppPaths::from_config_file(path: &Path) -> AppPaths`.
//! - Cache-file layout: `menu-cache.json` / `models-cache.json` under the
//!   cache dir, `updates/` under the cache dir.
//! - `Config::load` merges without running `validate()`.
//! - Project `[context]` may be partial; untouched fields keep prior values.
//! - Project-file parse failures surface as `WitError::Config`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use wit_core::{ApiKeySource, AppPaths, Config, ProviderConfig, ProviderKind, WitError};

/// Compare a path accessor against an expected path regardless of whether the
/// accessor returns `PathBuf`, `&PathBuf`, or `&Path`.
fn assert_same_path(actual: impl AsRef<Path>, expected: impl AsRef<Path>, what: &str) {
    assert_eq!(
        actual.as_ref(),
        expected.as_ref(),
        "{what} mismatch: got {}, want {}",
        actual.as_ref().display(),
        expected.as_ref().display()
    );
}

/// A valid config with a single `https` provider `id`, suitable for
/// mutation by the validation tests.
fn single_provider_config(id: &str) -> Config {
    let mut cfg = Config {
        default_provider: Some(id.to_string()),
        ..Config::default()
    };
    cfg.providers.insert(
        id.to_string(),
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "Test provider".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            model: "model-1".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        },
    );
    cfg
}

fn provider_mut<'a>(cfg: &'a mut Config, id: &str) -> &'a mut ProviderConfig {
    cfg.providers.get_mut(id).expect("provider must exist")
}

#[test]
fn defaults_match_the_spec() {
    let cfg = Config::default();
    assert_eq!(cfg.version, 1);
    assert!(cfg.providers.is_empty());
    assert_eq!(cfg.context.max_file_bytes, 131_072);
    assert_eq!(cfg.context.max_total_bytes, 1_048_576);
    assert_eq!(cfg.context.max_files, 500);
    assert_eq!(cfg.context.max_context_tokens, None);
    assert!(cfg.context.use_gitignore);
    assert!(!cfg.context.follow_symlinks);
    assert!(cfg.context.skip_secret_files);
    assert_eq!(
        cfg.context.extra_ignore,
        vec![".git", "node_modules", ".venv", "target", "dist", "build"]
    );
    assert_eq!(cfg.ui.locale, "system");
    assert_eq!(cfg.update.channel, "stable");
    cfg.validate().unwrap();
}

#[test]
fn validation_accepts_system_and_supported_locales() {
    for locale in ["system", "en", "ru", "zh-CN"] {
        let mut cfg = single_provider_config("a");
        cfg.ui.locale = locale.to_string();
        assert!(cfg.validate().is_ok(), "locale {locale:?} must validate");
    }
}

#[test]
fn validation_rejects_unknown_locale_with_a_clear_message() {
    let mut cfg = single_provider_config("a");
    cfg.ui.locale = "de".to_string();
    let err = cfg
        .validate()
        .expect_err("unknown locale must fail with WitError::Config");
    assert!(
        matches!(err, WitError::Config(_)),
        "unknown locale must fail with WitError::Config, got: {err}"
    );
    assert!(
        err.to_string()
            .contains("ui.locale must be system, en, ru or zh-CN"),
        "error must name the accepted locales, got: {err}"
    );
    assert!(
        err.to_string().contains("\"de\""),
        "error must echo the rejected value, got: {err}"
    );
}

#[test]
fn with_roots_derives_documented_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("user-config");
    let cache_dir = tmp.path().join("user-cache");
    let paths = AppPaths::with_roots(config_dir.clone(), cache_dir.clone());

    assert_same_path(
        paths.config_file(),
        config_dir.join("config.toml"),
        "config_file",
    );
    assert_same_path(
        paths.menu_cache_file(),
        cache_dir.join("menu-cache.json"),
        "menu_cache_file",
    );
    assert_same_path(
        paths.models_cache_file(),
        cache_dir.join("models-cache.json"),
        "models_cache_file",
    );
    assert_same_path(paths.update_dir(), cache_dir.join("updates"), "update_dir");
}

#[test]
fn from_config_file_derives_parent_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("custom").join("config.toml");
    let parent = file.parent().unwrap().to_path_buf();
    let paths = AppPaths::from_config_file(&file);

    assert_same_path(paths.config_file(), &file, "config_file");
    assert_same_path(
        paths.menu_cache_file(),
        parent.join("cache").join("menu-cache.json"),
        "menu_cache_file",
    );
    assert_same_path(
        paths.models_cache_file(),
        parent.join("cache").join("models-cache.json"),
        "models_cache_file",
    );
    assert_same_path(
        paths.update_dir(),
        parent.join("cache").join("updates"),
        "update_dir",
    );
}

const USER_CONFIG_A: &str = r#"
version = 1
default_provider = "a"

[providers.a]
kind = "openai_compat"
label = "Provider A"
base_url = "https://api.example.com/v1"
model = "model-a"
"#;

#[test]
fn project_config_overrides_user_values() {
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("user-config");
    let paths = AppPaths::with_roots(config_dir.clone(), tmp.path().join("user-cache"));
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.toml"), USER_CONFIG_A).unwrap();

    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(
        work.join(".what-is-this.toml"),
        "default_provider = \"b\"\n\n[context]\nmax_files = 7\n",
    )
    .unwrap();

    let loaded = Config::load(&paths, &work).unwrap();
    assert_eq!(loaded.config.default_provider, Some("b".to_string()));
    assert_eq!(loaded.config.context.max_files, 7);
    // Untouched context fields keep the user/default values (merge, not replace).
    assert_eq!(loaded.config.context.max_file_bytes, 131_072);
    assert_eq!(loaded.user_path, config_dir.join("config.toml"));
    assert_eq!(loaded.project_path, Some(work.join(".what-is-this.toml")));
}

#[test]
fn project_config_rejects_api_key() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_roots(tmp.path().join("user-config"), tmp.path().join("cache"));

    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(
        work.join(".what-is-this.toml"),
        "[providers.a]\n\
         kind = \"openai_compat\"\n\
         label = \"A\"\n\
         base_url = \"https://api.example.com/v1\"\n\
         model = \"m\"\n\
         api_key = \"keyring\"\n",
    )
    .unwrap();

    let result = Config::load(&paths, &work);
    assert!(
        result.is_err(),
        "project config carrying api_key must fail to load"
    );
}

#[test]
fn project_config_rejects_ui_section() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_roots(tmp.path().join("user-config"), tmp.path().join("cache"));

    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join(".what-is-this.toml"), "[ui]\nlocale = \"fr\"\n").unwrap();

    let result = Config::load(&paths, &work);
    assert!(
        result.is_err(),
        "project config with [ui] must fail to load"
    );
}

#[test]
fn validation_rejects_unknown_default_provider() {
    let mut cfg = single_provider_config("a");
    cfg.default_provider = Some("ghost".to_string());
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "unknown default_provider must fail with WitError::Config"
    );
}

#[test]
fn validation_rejects_empty_model() {
    let mut cfg = single_provider_config("a");
    provider_mut(&mut cfg, "a").model = String::new();
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "empty model must fail with WitError::Config"
    );
}

#[test]
fn validation_rejects_non_loopback_http() {
    let mut cfg = single_provider_config("a");
    provider_mut(&mut cfg, "a").base_url = "http://api.example.com/v1".to_string();
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "non-loopback http:// base_url must fail with WitError::Config"
    );
}

#[test]
fn validation_rejects_reserved_authorization_header() {
    let mut cfg = single_provider_config("a");
    provider_mut(&mut cfg, "a")
        .headers
        .insert("authorization".to_string(), "Bearer secret".to_string());
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "reserved header must fail with WitError::Config"
    );
}

#[test]
fn validation_rejects_context_window_not_above_max_output() {
    let mut cfg = single_provider_config("a");
    provider_mut(&mut cfg, "a").context_window = Some(4096);
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "context_window <= max_output_tokens must fail with WitError::Config"
    );
}

#[test]
fn validation_rejects_zero_max_context_tokens() {
    let mut cfg = single_provider_config("a");
    cfg.context.max_context_tokens = Some(0);
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "max_context_tokens = 0 must fail with WitError::Config"
    );
    cfg.context.max_context_tokens = Some(1);
    cfg.validate().unwrap();
    cfg.context.max_context_tokens = None;
    cfg.validate().unwrap();
}

#[test]
fn max_context_tokens_is_optional_and_round_trips() {
    // A config written before the field existed still parses (None).
    let raw = r#"
[context]
max_file_bytes = 1024
max_total_bytes = 2048
max_files = 3
use_gitignore = true
follow_symlinks = false
skip_secret_files = true
extra_ignore = []
"#;
    let cfg: Config = toml::from_str(raw).expect("legacy context table must parse");
    assert_eq!(cfg.context.max_context_tokens, None);
    assert!(
        !toml::to_string(&cfg)
            .unwrap()
            .contains("max_context_tokens"),
        "None must stay omitted on serialization"
    );

    // A set cap survives a TOML round trip.
    let mut cfg = single_provider_config("a");
    cfg.context.max_context_tokens = Some(12_345);
    let serialized = toml::to_string(&cfg).unwrap();
    assert!(
        serialized.contains("max_context_tokens = 12345"),
        "cap must serialize, got:\n{serialized}"
    );
    let back: Config = toml::from_str(&serialized).unwrap();
    assert_eq!(back.context.max_context_tokens, Some(12_345));
    assert_eq!(back, cfg);
    back.validate().unwrap();
}

#[test]
fn validation_rejects_empty_provider_id() {
    let mut cfg = single_provider_config("a");
    let provider = cfg.providers.get("a").unwrap().clone();
    cfg.providers.insert(String::new(), provider);
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "empty provider id must fail with WitError::Config"
    );
}

#[test]
fn validation_accepts_loopback_http_and_https() {
    single_provider_config("a").validate().unwrap();

    let mut loopback = single_provider_config("a");
    let provider = provider_mut(&mut loopback, "a");
    provider.base_url = "http://127.0.0.1:11434/v1".to_string();
    provider.context_window = Some(8192);
    loopback.validate().unwrap();
}

#[test]
fn save_round_trips_and_leaves_no_tmp_files() {
    let tmp = tempfile::tempdir().unwrap();
    // Deliberately nonexistent: save must create the parent directory.
    let config_dir = tmp.path().join("nested").join("cfg");
    let paths = AppPaths::with_roots(config_dir.clone(), tmp.path().join("cache"));
    assert!(!config_dir.exists());

    let cfg = single_provider_config("a");
    cfg.validate().unwrap();

    let target = config_dir.join("config.toml");
    assert_same_path(paths.config_file(), &target, "config_file");
    cfg.save(&target).unwrap();
    assert!(target.is_file());

    let mut names: Vec<String> = fs::read_dir(&config_dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        ["config.toml"],
        "atomic save must leave no temp files behind"
    );

    // Reload through Config::load from a cwd without a project file.
    let loaded = Config::load(&paths, tmp.path()).unwrap();
    assert_eq!(loaded.project_path, None);
    assert_eq!(loaded.config, cfg);
}

#[test]
fn api_key_source_string_serde_round_trip() {
    let cases = [
        (ApiKeySource::None, "\"none\""),
        (ApiKeySource::Keyring, "\"keyring\""),
        (
            ApiKeySource::Env("OPENAI_API_KEY".to_string()),
            "\"env:OPENAI_API_KEY\"",
        ),
    ];
    for (value, json) in cases {
        assert_eq!(serde_json::to_string(&value).unwrap(), json);
        let back: ApiKeySource = serde_json::from_str(json).unwrap();
        assert_eq!(back, value);
    }
    assert!(serde_json::from_str::<ApiKeySource>("\"vault\"").is_err());
}

#[test]
fn api_key_source_rejects_empty_env_name() {
    assert!(serde_json::from_str::<ApiKeySource>("\"env:\"").is_err());
    assert!(serde_json::from_str::<ApiKeySource>("\"env\"").is_err());
}

#[test]
fn from_config_file_preserves_custom_name() {
    let paths = AppPaths::from_config_file(Path::new("/cfg/custom.toml"));
    assert_same_path(paths.config_file(), "/cfg/custom.toml", "config_file");
    assert_same_path(paths.cache_dir, "/cfg/cache", "cache_dir");
}

#[test]
fn platform_layout_matches_spec() {
    let paths = AppPaths::discover().expect("discover must succeed");
    #[cfg(target_os = "windows")]
    let tail: PathBuf = ["LV24", "WhatIsThis", "config.toml"].iter().collect();
    #[cfg(target_os = "linux")]
    let tail: PathBuf = ["what-is-this", "config.toml"].iter().collect();
    #[cfg(target_os = "macos")]
    let tail: PathBuf = ["by.lv24.what-is-this", "config.toml"].iter().collect();
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let tail: PathBuf = ["config.toml"].iter().collect();
    assert!(
        paths.config_file().ends_with(&tail),
        "discovered config path {} does not end with {}",
        paths.config_file().display(),
        tail.display()
    );
}

const USER_CONFIG_KEYRING_A: &str = r#"
version = 1
default_provider = "a"

[providers.a]
kind = "openai_compat"
label = "Provider A"
base_url = "https://api.example.com/v1"
model = "model-a"
api_key = "keyring"
"#;

#[test]
fn project_overlay_preserves_user_api_key() {
    let tmp = tempfile::tempdir().unwrap();
    let config_dir = tmp.path().join("user-config");
    let paths = AppPaths::with_roots(config_dir.clone(), tmp.path().join("user-cache"));
    fs::create_dir_all(&config_dir).unwrap();
    fs::write(config_dir.join("config.toml"), USER_CONFIG_KEYRING_A).unwrap();

    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(
        work.join(".what-is-this.toml"),
        "[providers.a]\nmodel = \"model-b\"\n",
    )
    .unwrap();

    let loaded = Config::load(&paths, &work).unwrap();
    let provider = loaded
        .config
        .providers
        .get("a")
        .expect("provider a must survive the overlay");
    assert_eq!(provider.model, "model-b");
    assert_eq!(provider.api_key, ApiKeySource::Keyring);
    assert_eq!(provider.base_url, "https://api.example.com/v1");
}

#[test]
fn project_config_rejects_menu_section() {
    let tmp = tempfile::tempdir().unwrap();
    let paths = AppPaths::with_roots(tmp.path().join("user-config"), tmp.path().join("cache"));

    let work = tmp.path().join("work");
    fs::create_dir_all(&work).unwrap();
    fs::write(work.join(".what-is-this.toml"), "[menu]\nenabled = false\n").unwrap();

    let result = Config::load(&paths, &work);
    assert!(
        result.is_err(),
        "project config with [menu] must fail to load"
    );
}

#[test]
fn validation_rejects_version_2() {
    let mut cfg = single_provider_config("a");
    cfg.version = 2;
    assert!(
        matches!(cfg.validate(), Err(WitError::Config(_))),
        "version != 1 must fail with WitError::Config"
    );
}
