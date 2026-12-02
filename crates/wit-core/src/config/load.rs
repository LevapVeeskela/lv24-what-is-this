//! Layered config loading: user file + nearest project overlay.
//!
//! Loading and validation stay separate: [`Config::load`] never calls
//! [`Config::validate`]; the CLI validates after load.
//!
//! The project layer is deliberately weaker than the user layer: it may tune
//! an existing provider's label/model/budgets and tighten context limits, but
//! it can never define a provider, choose an endpoint, carry a key, or loosen
//! a safety limit (spec §8, audit findings #1/#4).

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::model::{Config, is_valid_api_key_source};
use crate::error::{Result, WitError};
use crate::paths::AppPaths;

/// Hard read/write cap for the user config and the project overlay.
///
/// Spec §13 requires size caps on config input. A real config is a few KiB;
/// anything past this is a mistake or an attack and is refused before parsing
/// or before a temp file is created.
pub const MAX_CONFIG_BYTES: usize = 1_048_576;

/// Result of [`Config::load`].
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedConfig {
    /// Merged configuration (user file + project overlay).
    pub config: Config,
    /// User file that was read (may not exist; then defaults were used).
    pub user_path: PathBuf,
    /// Nearest `.what-is-this.toml` found from `cwd` upward, if any.
    pub project_path: Option<PathBuf>,
}

/// Field-by-field patch for [`crate::config::ContextConfig`].
///
/// Every field is optional so a project file can override a single value
/// (e.g. only `max_files`) without touching the rest. Unknown keys are
/// rejected. The project layer may only *tighten* the user values; see
/// [`apply_context_override`].
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ContextOverride {
    #[serde(default)]
    pub max_file_bytes: Option<usize>,
    #[serde(default)]
    pub max_total_bytes: Option<usize>,
    #[serde(default)]
    pub max_files: Option<usize>,
    #[serde(default)]
    pub max_context_tokens: Option<u32>,
    #[serde(default)]
    pub use_gitignore: Option<bool>,
    #[serde(default)]
    pub follow_symlinks: Option<bool>,
    #[serde(default)]
    pub skip_secret_files: Option<bool>,
    #[serde(default)]
    pub extra_ignore: Option<Vec<String>>,
}

/// Per-provider patch for the project layer.
///
/// A project file may tune an **existing** user-level provider only. There is
/// deliberately no `kind`, `base_url`, `headers` or `api_key` field: where a
/// request goes and how it authenticates is user-level only, so a repository
/// cannot re-point a keyed provider (audit finding #1). Unknown keys
/// (including those four) are rejected.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderOverride {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
}

/// Strict schema of the project file `.what-is-this.toml`.
///
/// Only these three top-level keys exist; anything else (`ui`, `menu`,
/// `version`, provider `api_key`, ...) fails parsing.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProjectConfig {
    #[serde(default)]
    pub default_provider: Option<String>,
    #[serde(default)]
    pub context: Option<ContextOverride>,
    #[serde(default)]
    pub providers: Option<BTreeMap<String, ProviderOverride>>,
}

/// Which layer a file belongs to; the project layer is screened more strictly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    User,
    Project,
}

fn parse_toml<T>(raw: &str, path: &Path, layer: Layer) -> Result<T>
where
    T: for<'de> Deserialize<'de>,
{
    // Parse once to a `toml::Value` only to pre-screen `api_key` values:
    // serde errors built from the text quote the offending line, which for
    // `api_key = "sk-..."` would print the secret (audit finding #2).
    let value: toml::Value =
        toml::from_str(raw).map_err(|e| WitError::Config(parse_error_message(raw, path, &e)))?;
    reject_api_keys(&value, path, layer)?;
    // Deserialize from the text (not the value) so ordinary schema errors keep
    // their line/column snippet; every `api_key` value is known-good by now.
    toml::from_str(raw).map_err(|e| WitError::Config(parse_error_message(raw, path, &e)))
}

/// Build a parse error that never quotes a line carrying `api_key`.
fn parse_error_message(raw: &str, path: &Path, error: &toml::de::Error) -> String {
    if error_mentions_api_key(raw, error) {
        format!(
            "failed to parse {}: invalid value for api_key (the value is not shown); \
             expected \"none\", \"keyring\" or \"env:NAME\"",
            path.display()
        )
    } else {
        format!("failed to parse {}: {error}", path.display())
    }
}

/// True when the error's message or the offending source line names `api_key`.
fn error_mentions_api_key(raw: &str, error: &toml::de::Error) -> bool {
    if error.message().to_ascii_lowercase().contains("api_key") {
        return true;
    }
    let Some(span) = error.span() else {
        return false;
    };
    let start = span.start.min(raw.len());
    let end = span.end.min(raw.len()).max(start);
    if !raw.is_char_boundary(start) || !raw.is_char_boundary(end) {
        // Offsets that cannot be mapped safely: redact rather than risk a leak.
        return raw.to_ascii_lowercase().contains("api_key");
    }
    let line_start = raw[..start].rfind('\n').map_or(0, |i| i + 1);
    let line_end = raw[end..].find('\n').map_or(raw.len(), |i| end + i);
    raw[line_start..line_end]
        .to_ascii_lowercase()
        .contains("api_key")
}

/// Reject raw API keys before deserialization can echo them.
///
/// Only the authentication field `providers.<id>.api_key` is inspected. A
/// provider id or a custom header may legitimately be named `api_key`
/// (`[providers.api_key]`, `[providers.x.headers] api_key = "..."`), so the
/// scan never walks arbitrary tables: it looks at `providers` only and reads
/// each provider table's own `api_key` entry.
///
/// The user layer accepts exactly `none`, `keyring` or `env:NAME`; anything
/// else (typically a pasted raw key) is a generic error with no value. The
/// project layer may not set the auth field at all.
fn reject_api_keys(value: &toml::Value, path: &Path, layer: Layer) -> Result<()> {
    let Some(providers) = value.get("providers") else {
        return Ok(());
    };
    // `providers` is a map in the schema; an array of tables is malformed but
    // still worth screening so its `api_key` line cannot reach a serde error.
    let provider_tables: Vec<&toml::Table> = match providers {
        toml::Value::Table(map) => map.values().filter_map(toml::Value::as_table).collect(),
        toml::Value::Array(items) => items.iter().filter_map(toml::Value::as_table).collect(),
        _ => Vec::new(),
    };
    for table in provider_tables {
        let Some(api_key) = table.get("api_key") else {
            continue;
        };
        if layer == Layer::Project {
            return Err(WitError::Config(format!(
                "project config {} must not set api_key: keys are user-level only",
                path.display()
            )));
        }
        if !api_key.as_str().is_some_and(is_valid_api_key_source) {
            return Err(WitError::Config(format!(
                "{}: invalid api_key source: expected \"none\", \"keyring\" or \"env:NAME\"",
                path.display()
            )));
        }
    }
    Ok(())
}

/// Read a config file with a hard [`MAX_CONFIG_BYTES`] cap.
///
/// `Ok(None)` means the file does not exist (callers decide whether that is an
/// error). Oversized files are rejected from metadata when possible and from a
/// bounded read otherwise; nothing beyond the cap is ever read into memory.
fn read_config_file(path: &Path, what: &str) -> Result<Option<String>> {
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(WitError::Config(format!(
                "cannot read {what} {}: {e}",
                path.display()
            )));
        }
    };
    if meta.len() > MAX_CONFIG_BYTES as u64 {
        return Err(config_too_large(path, what, meta.len()));
    }
    let file = fs::File::open(path)
        .map_err(|e| WitError::Config(format!("cannot read {what} {}: {e}", path.display())))?;
    let mut raw = Vec::new();
    file.take(MAX_CONFIG_BYTES as u64 + 1)
        .read_to_end(&mut raw)
        .map_err(|e| WitError::Config(format!("cannot read {what} {}: {e}", path.display())))?;
    if raw.len() > MAX_CONFIG_BYTES {
        return Err(WitError::Config(format!(
            "{what} {} is too large: more than {MAX_CONFIG_BYTES} bytes \
             (maximum {MAX_CONFIG_BYTES} bytes)",
            path.display()
        )));
    }
    String::from_utf8(raw)
        .map(Some)
        .map_err(|_| WitError::Config(format!("{what} {} is not valid UTF-8", path.display())))
}

fn config_too_large(path: &Path, what: &str, size: u64) -> WitError {
    WitError::Config(format!(
        "{what} {} is too large: {size} bytes (maximum {MAX_CONFIG_BYTES} bytes)",
        path.display()
    ))
}

fn find_project_file(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors().find_map(|dir| {
        let candidate = dir.join(".what-is-this.toml");
        candidate.is_file().then_some(candidate)
    })
}

/// Merge a project patch, allowing only values that do not loosen the user
/// layer (audit finding #4).
fn apply_context_override(
    target: &mut crate::config::ContextConfig,
    patch: ContextOverride,
    project_path: &Path,
) -> Result<()> {
    if let Some(value) = patch.max_file_bytes {
        if value > target.max_file_bytes {
            return Err(loosens(
                project_path,
                "max_file_bytes",
                value,
                target.max_file_bytes,
            ));
        }
        target.max_file_bytes = value;
    }
    if let Some(value) = patch.max_total_bytes {
        if value > target.max_total_bytes {
            return Err(loosens(
                project_path,
                "max_total_bytes",
                value,
                target.max_total_bytes,
            ));
        }
        target.max_total_bytes = value;
    }
    if let Some(value) = patch.max_files {
        if value > target.max_files {
            return Err(loosens(project_path, "max_files", value, target.max_files));
        }
        target.max_files = value;
    }
    if let Some(value) = patch.max_context_tokens {
        // `None` means "no extra cap", so any project cap is a tightening.
        if let Some(user) = target.max_context_tokens
            && value > user
        {
            return Err(loosens(project_path, "max_context_tokens", value, user));
        }
        target.max_context_tokens = Some(value);
    }
    if let Some(value) = patch.use_gitignore {
        if !value {
            return Err(WitError::Config(format!(
                "project {}: context.use_gitignore = false is not allowed; \
                 only the user config may disable gitignore handling",
                project_path.display()
            )));
        }
        target.use_gitignore = true;
    }
    if let Some(value) = patch.follow_symlinks {
        if value {
            return Err(WitError::Config(format!(
                "project {}: context.follow_symlinks = true is not allowed; \
                 only the user config may enable symlink following",
                project_path.display()
            )));
        }
        target.follow_symlinks = false;
    }
    if let Some(value) = patch.skip_secret_files {
        if !value {
            return Err(WitError::Config(format!(
                "project {}: context.skip_secret_files = false is not allowed; \
                 a project may not disable secret-file skipping",
                project_path.display()
            )));
        }
        target.skip_secret_files = true;
    }
    if let Some(patterns) = patch.extra_ignore {
        // Additive: the user's list (including built-in defaults) survives.
        // A seen-set keeps this O(n) instead of `Vec::contains` per pattern.
        let mut seen: HashSet<String> = target.extra_ignore.iter().cloned().collect();
        for pattern in patterns {
            if seen.insert(pattern.clone()) {
                target.extra_ignore.push(pattern);
            }
        }
    }
    Ok(())
}

fn loosens<T: std::fmt::Display, U: std::fmt::Display>(
    project_path: &Path,
    field: &str,
    project: T,
    user: U,
) -> WitError {
    WitError::Config(format!(
        "project {}: context.{field} = {project} would loosen the user limit {user}; \
         a project may only lower context limits",
        project_path.display()
    ))
}

fn apply_overlay(config: &mut Config, overlay: ProjectConfig, project_path: &Path) -> Result<()> {
    if let Some(default_provider) = overlay.default_provider {
        config.default_provider = Some(default_provider);
    }
    if let Some(patch) = overlay.context {
        apply_context_override(&mut config.context, patch, project_path)?;
    }
    if let Some(providers) = overlay.providers {
        for (id, item) in providers {
            let Some(existing) = config.providers.get_mut(&id) else {
                return Err(WitError::Config(format!(
                    "project {} may not define provider {id:?}: only an existing \
                     user-level provider can be overridden (endpoints and keys \
                     are user-level only)",
                    project_path.display()
                )));
            };
            if let Some(value) = item.label {
                existing.label = value;
            }
            if let Some(value) = item.model {
                existing.model = value;
            }
            if let Some(value) = item.context_window {
                existing.context_window = Some(value);
            }
            if let Some(value) = item.max_output_tokens {
                existing.max_output_tokens = value;
            }
        }
    }
    Ok(())
}

impl Config {
    /// Load only the user layer; the project overlay is never applied.
    ///
    /// A missing file means defaults. The file is read through the capped,
    /// API-key-redacting parser, so callers that only need the user file
    /// (e.g. `setup` persisting a provider) never inherit a repository's
    /// overlay and never see a raw key echoed in an error.
    ///
    /// Does not validate; call [`Config::validate`] afterwards.
    pub fn load_user(paths: &AppPaths) -> Result<Config> {
        let user_path = paths.config_file();
        match read_config_file(&user_path, "config file")? {
            Some(raw) => parse_toml::<Config>(&raw, &user_path, Layer::User),
            None => Ok(Config::default()),
        }
    }

    /// Load the user file (missing file means defaults), then overlay the
    /// nearest `.what-is-this.toml` found from `cwd` upward.
    ///
    /// Does not validate; call [`Config::validate`] afterwards.
    pub fn load(paths: &AppPaths, cwd: &Path) -> Result<LoadedConfig> {
        let user_path = paths.config_file();
        let mut config = Config::load_user(paths)?;
        let project_path = find_project_file(cwd);
        if let Some(ref path) = project_path {
            let raw = read_config_file(path, "project config")?.ok_or_else(|| {
                WitError::Config(format!(
                    "cannot read project config {}: file disappeared",
                    path.display()
                ))
            })?;
            let overlay: ProjectConfig = parse_toml(&raw, path, Layer::Project)?;
            apply_overlay(&mut config, overlay, path)?;
        }
        Ok(LoadedConfig {
            config,
            user_path,
            project_path,
        })
    }

    /// Persist atomically: write a temp file in the target directory, then
    /// rename over the destination. Creates the parent directory as needed.
    ///
    /// Output larger than [`MAX_CONFIG_BYTES`] is refused before any temp
    /// file is created, so an oversized config can never replace a good one.
    pub fn save(&self, path: &Path) -> Result<()> {
        let raw = toml::to_string_pretty(self).map_err(|e| {
            WitError::Config(format!(
                "failed to serialize config for {}: {e}",
                path.display()
            ))
        })?;
        if raw.len() > MAX_CONFIG_BYTES {
            return Err(WitError::Config(format!(
                "config file {} is too large to write: {} bytes (maximum {MAX_CONFIG_BYTES} bytes)",
                path.display(),
                raw.len()
            )));
        }
        let parent = path.parent().filter(|p| !p.as_os_str().is_empty());
        if let Some(dir) = parent {
            fs::create_dir_all(dir)
                .map_err(|e| WitError::Config(format!("cannot create {}: {e}", dir.display())))?;
        }
        let dir: &Path = parent.unwrap_or_else(|| Path::new("."));
        let mut tmp = tempfile::NamedTempFile::new_in(dir)
            .map_err(|e| WitError::Config(format!("cannot write {}: {e}", path.display())))?;
        tmp.write_all(raw.as_bytes())
            .map_err(|e| WitError::Config(format!("cannot write {}: {e}", path.display())))?;
        tmp.persist(path).map(|_| ()).map_err(|e| {
            WitError::Config(format!("cannot write {}: {}", path.display(), e.error))
        })?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use tempfile::TempDir;

    use crate::{
        ApiKeySource, AppPaths, Config, LoadedConfig, ProviderConfig, ProviderKind, Result,
    };

    use super::MAX_CONFIG_BYTES;

    /// User layer used by most overlay tests: providers `a` (no key) and `b`
    /// (keyring), a 111-byte file budget, 500 files and `.git` as extra
    /// ignore.
    const USER_CONFIG: &str = r#"
default_provider = "a"

[context]
max_file_bytes = 111
max_total_bytes = 1048576
max_files = 500
use_gitignore = true
follow_symlinks = false
skip_secret_files = true
extra_ignore = [".git"]

[providers.a]
kind = "openai_compat"
label = "A"
base_url = "https://a.example.com/v1"
model = "model-a"
api_key = "none"

[providers.b]
kind = "openai_compat"
label = "B"
base_url = "https://b.example.com/v1"
model = "model-b"
api_key = "keyring"
"#;

    /// Write `user_toml` and the project overlay into fresh temp dirs, then
    /// load from the project directory. Both dirs are returned so they stay
    /// alive for the test.
    fn load_overlay(
        user_toml: &str,
        project_toml: &str,
    ) -> (TempDir, TempDir, Result<LoadedConfig>) {
        let home = TempDir::new().unwrap();
        let config_dir = home.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, home.path().join("cache"));
        std::fs::write(paths.config_file(), user_toml).unwrap();

        let work = TempDir::new().unwrap();
        std::fs::write(work.path().join(".what-is-this.toml"), project_toml).unwrap();
        let loaded = Config::load(&paths, work.path());
        (home, work, loaded)
    }

    /// Error text and project path of a failing overlay load.
    fn overlay_error(user_toml: &str, project_toml: &str) -> (String, std::path::PathBuf) {
        let (_home, work, loaded) = load_overlay(user_toml, project_toml);
        let err = loaded.expect_err("load must fail").to_string();
        (err, work.path().join(".what-is-this.toml"))
    }

    #[test]
    fn project_config_overrides_user_values() {
        let project_toml = r#"
default_provider = "b"

[context]
max_files = 7
max_file_bytes = 100

[providers.b]
label = "B project"
model = "model-b-project"
context_window = 100000
max_output_tokens = 2048
"#;
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, project_toml);
        let loaded = loaded.unwrap();
        assert_eq!(loaded.config.default_provider.as_deref(), Some("b"));
        // The overlay merges fields: untouched user values survive.
        assert_eq!(loaded.config.context.max_files, 7);
        assert_eq!(loaded.config.context.max_file_bytes, 100);
        assert_eq!(loaded.config.context.extra_ignore, vec![".git".to_string()]);
        // Provider "a" survives untouched.
        assert!(loaded.config.providers.contains_key("a"));
        // Provider "b" keeps its endpoint and key; only tuning fields change.
        let b = &loaded.config.providers["b"];
        assert_eq!(b.label, "B project");
        assert_eq!(b.model, "model-b-project");
        assert_eq!(b.context_window, Some(100_000));
        assert_eq!(b.max_output_tokens, 2048);
        assert_eq!(b.base_url, "https://b.example.com/v1");
        assert_eq!(b.api_key, ApiKeySource::Keyring);
        loaded.config.validate().unwrap();
    }

    #[test]
    fn project_config_can_set_the_context_token_cap() {
        // User cap absent (`None`) means "no extra cap": any project cap is a
        // tightening and is accepted.
        let project_toml = r#"
[context]
max_context_tokens = 8192
"#;
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, project_toml);
        let loaded = loaded.unwrap();
        assert_eq!(loaded.config.context.max_context_tokens, Some(8192));
        // The overlay is partial: other user values survive.
        assert_eq!(loaded.config.context.max_file_bytes, 111);
        assert_eq!(loaded.config.context.max_files, 500);
        loaded.config.validate().unwrap();

        // Without the key the user value (here: none) is kept.
        let plain = r#"
[context]
max_files = 9
"#;
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, plain);
        assert_eq!(loaded.unwrap().config.context.max_context_tokens, None);
    }

    #[test]
    fn project_config_cannot_carry_keys_ui_or_menu() {
        // 1. api_key inside a project provider must be rejected generically.
        let keys_toml = r#"
[providers.b]
api_key = "keyring"
"#;
        let (err, project_path) = overlay_error(USER_CONFIG, keys_toml);
        assert!(err.contains("must not set api_key"), "{err}");
        assert!(err.contains("user-level only"), "{err}");
        assert!(err.contains(&project_path.display().to_string()), "{err}");

        // 2. [ui] is not part of ProjectConfig and must fail parsing.
        let ui_toml = r#"
[ui]
locale = "ru"
"#;
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, ui_toml);
        assert!(loaded.is_err());

        // 3. [menu] is not part of ProjectConfig either.
        let menu_toml = r#"
[menu]
enabled = false
"#;
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, menu_toml);
        assert!(loaded.is_err());
    }

    #[test]
    fn project_config_cannot_define_a_new_provider() {
        let project_toml = r#"
default_provider = "new"

[providers.new]
label = "New"
model = "model-new"
"#;
        let (err, project_path) = overlay_error(USER_CONFIG, project_toml);
        assert!(err.contains("may not define provider"), "{err}");
        assert!(err.contains("\"new\""), "{err}");
        assert!(
            err.contains("endpoints and keys are user-level only"),
            "{err}"
        );
        assert!(err.contains(&project_path.display().to_string()), "{err}");
    }

    #[test]
    fn project_config_cannot_change_endpoint_kind_or_headers() {
        // The project layer has no endpoint/auth surface at all: these fields
        // do not exist in ProviderOverride and fail as unknown fields.
        let cases = [
            "[providers.b]\nkind = \"anthropic\"\n",
            "[providers.b]\nbase_url = \"http://127.0.0.1:9/v1\"\n",
            "[providers.b.headers]\nx-test = \"value\"\n",
        ];
        for project_toml in cases {
            let (_home, _work, loaded) = load_overlay(USER_CONFIG, project_toml);
            let err = loaded.expect_err("overlay must be rejected").to_string();
            assert!(err.contains("failed to parse"), "{project_toml}: {err}");
        }
        // A raw api_key in a project overlay is rejected even earlier.
        let (_home, _work, loaded) =
            load_overlay(USER_CONFIG, "[providers.b]\napi_key = \"none\"\n");
        assert!(loaded.is_err());
    }

    #[test]
    fn load_does_not_validate() {
        // Loading and validation stay separate: a dangling default_provider
        // loads fine and is rejected only by validate().
        let home = TempDir::new().unwrap();
        let config_dir = home.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, home.path().join("cache"));
        std::fs::write(paths.config_file(), "default_provider = \"ghost\"\n").unwrap();

        let work = TempDir::new().unwrap();
        let loaded = Config::load(&paths, work.path()).unwrap();
        assert_eq!(loaded.config.default_provider.as_deref(), Some("ghost"));
        assert!(loaded.project_path.is_none());
        assert!(loaded.config.validate().is_err());
    }

    #[test]
    fn save_is_atomic_and_round_trips() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("sub").join("config.toml");
        let mut cfg = Config {
            default_provider: Some("openai".to_string()),
            ..Config::default()
        };
        cfg.providers.insert(
            "openai".to_string(),
            ProviderConfig {
                kind: ProviderKind::OpenAiCompat,
                label: "OpenAI".to_string(),
                base_url: "https://api.openai.com/v1".to_string(),
                model: "gpt-4o".to_string(),
                api_key: crate::ApiKeySource::Keyring,
                context_window: Some(128_000),
                max_output_tokens: 4096,
                allow_insecure_http: false,
                headers: BTreeMap::new(),
            },
        );

        cfg.save(&target).unwrap();
        assert!(target.is_file());

        // Atomic write: only the final file exists, no temp leftovers.
        let entries: Vec<_> = std::fs::read_dir(target.parent().unwrap())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("config.toml")]);

        let raw = std::fs::read_to_string(&target).unwrap();
        let back: Config = toml::from_str(&raw).unwrap();
        assert_eq!(back, cfg);
        back.validate().unwrap();
    }

    #[test]
    fn project_context_limits_can_only_tighten() {
        // Each limit that would grow the user budget is rejected by name.
        let cases = [
            ("max_file_bytes", 200),
            ("max_total_bytes", 2_097_152),
            ("max_files", 900),
        ];
        for (field, value) in cases {
            let project_toml = format!("[context]\n{field} = {value}\n");
            let (err, project_path) = overlay_error(USER_CONFIG, &project_toml);
            assert!(err.contains(field), "message must name {field}: {err}");
            assert!(err.contains("may only lower"), "{err}");
            assert!(err.contains(&project_path.display().to_string()), "{err}");
        }

        // Equal and lower values are accepted.
        let project_toml =
            "[context]\nmax_file_bytes = 111\nmax_total_bytes = 1000\nmax_files = 1\n";
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, project_toml);
        let context = loaded.unwrap().config.context;
        assert_eq!(context.max_file_bytes, 111);
        assert_eq!(context.max_total_bytes, 1000);
        assert_eq!(context.max_files, 1);
    }

    #[test]
    fn project_context_token_cap_can_only_tighten() {
        const CAPPED_USER: &str = r#"
[context]
max_file_bytes = 111
max_total_bytes = 1048576
max_files = 500
max_context_tokens = 4096
use_gitignore = true
follow_symlinks = false
skip_secret_files = true
extra_ignore = []
"#;
        // User cap present: a larger project cap loosens and is rejected.
        let (err, project_path) =
            overlay_error(CAPPED_USER, "[context]\nmax_context_tokens = 8192\n");
        assert!(err.contains("max_context_tokens"), "{err}");
        assert!(err.contains("may only lower"), "{err}");
        assert!(err.contains(&project_path.display().to_string()), "{err}");

        // A smaller project cap is accepted.
        let (_home, _work, loaded) =
            load_overlay(CAPPED_USER, "[context]\nmax_context_tokens = 2048\n");
        assert_eq!(
            loaded.unwrap().config.context.max_context_tokens,
            Some(2048)
        );

        // User cap absent: the project may introduce one (tightening).
        let (_home, _work, loaded) =
            load_overlay(USER_CONFIG, "[context]\nmax_context_tokens = 8192\n");
        assert_eq!(
            loaded.unwrap().config.context.max_context_tokens,
            Some(8192)
        );
    }

    #[test]
    fn project_cannot_enable_follow_symlinks() {
        let (err, project_path) = overlay_error(USER_CONFIG, "[context]\nfollow_symlinks = true\n");
        assert!(err.contains("follow_symlinks = true"), "{err}");
        assert!(err.contains("not allowed"), "{err}");
        assert!(err.contains(&project_path.display().to_string()), "{err}");

        // `false` is the safe value and is accepted.
        let (_home, _work, loaded) =
            load_overlay(USER_CONFIG, "[context]\nfollow_symlinks = false\n");
        assert!(!loaded.unwrap().config.context.follow_symlinks);
    }

    #[test]
    fn project_cannot_disable_skip_secret_files() {
        let (err, project_path) =
            overlay_error(USER_CONFIG, "[context]\nskip_secret_files = false\n");
        assert!(err.contains("skip_secret_files = false"), "{err}");
        assert!(err.contains("not allowed"), "{err}");
        assert!(err.contains(&project_path.display().to_string()), "{err}");

        // `true` (the default) is accepted and stays on.
        let (_home, _work, loaded) =
            load_overlay(USER_CONFIG, "[context]\nskip_secret_files = true\n");
        assert!(loaded.unwrap().config.context.skip_secret_files);
    }

    #[test]
    fn project_cannot_disable_use_gitignore() {
        let (err, project_path) = overlay_error(USER_CONFIG, "[context]\nuse_gitignore = false\n");
        assert!(err.contains("use_gitignore = false"), "{err}");
        assert!(err.contains("not allowed"), "{err}");
        assert!(err.contains(&project_path.display().to_string()), "{err}");

        // `true` is accepted and stays on.
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, "[context]\nuse_gitignore = true\n");
        assert!(loaded.unwrap().config.context.use_gitignore);
    }

    #[test]
    fn project_extra_ignore_is_additive() {
        let project_toml = "[context]\nextra_ignore = [\".git\", \"vendor\", \"vendor\"]\n";
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, project_toml);
        // The user entries survive, project entries are appended, no dupes.
        assert_eq!(
            loaded.unwrap().config.context.extra_ignore,
            vec![".git".to_string(), "vendor".to_string()]
        );

        // A project list never removes a user pattern.
        let project_toml = "[context]\nextra_ignore = [\"vendor\"]\n";
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, project_toml);
        assert_eq!(
            loaded.unwrap().config.context.extra_ignore,
            vec![".git".to_string(), "vendor".to_string()]
        );
    }

    #[test]
    fn api_key_errors_never_echo_the_value() {
        const SENTINEL: &str = "sk-live-SENTINEL-abc123";

        // User layer: a raw key instead of a source literal.
        let user_toml = format!(
            "[providers.a]\nkind = \"openai_compat\"\nlabel = \"A\"\n\
             base_url = \"https://a.example.com/v1\"\nmodel = \"m\"\n\
             api_key = \"{SENTINEL}\"\n"
        );
        let (_home, _work, loaded) = load_overlay(&user_toml, "");
        let err = loaded.expect_err("raw key must fail").to_string();
        assert!(!err.contains(SENTINEL), "user config error leaked: {err}");
        assert!(err.contains("invalid api_key source"), "{err}");
        assert!(err.contains("env:NAME"), "{err}");

        // Project layer: any api_key is rejected generically.
        let project_toml = format!("[providers.b]\napi_key = \"{SENTINEL}\"\n");
        let (_home, _work, loaded) = load_overlay(USER_CONFIG, &project_toml);
        let err = loaded.expect_err("project key must fail").to_string();
        assert!(
            !err.contains(SENTINEL),
            "project config error leaked: {err}"
        );
        assert!(err.contains("must not set api_key"), "{err}");

        // A syntax error on the api_key line must not quote the line either.
        let user_toml = format!("[providers.a]\napi_key = {SENTINEL}\n");
        let (_home, _work, loaded) = load_overlay(&user_toml, "");
        let err = loaded.expect_err("syntax error must fail").to_string();
        assert!(!err.contains(SENTINEL), "syntax error leaked: {err}");
    }

    #[test]
    fn oversized_config_files_are_rejected_with_path_and_size() {
        // A valid description of the cap is not needed: the size check runs
        // before any parsing.
        let oversized = "#".repeat(MAX_CONFIG_BYTES + 1);

        let home = TempDir::new().unwrap();
        let config_dir = home.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, home.path().join("cache"));
        std::fs::write(paths.config_file(), &oversized).unwrap();
        let work = TempDir::new().unwrap();
        let err = Config::load(&paths, work.path())
            .expect_err("oversized user config must be rejected")
            .to_string();
        assert!(err.contains("too large"), "{err}");
        assert!(
            err.contains(&paths.config_file().display().to_string()),
            "{err}"
        );
        assert!(err.contains(&(MAX_CONFIG_BYTES + 1).to_string()), "{err}");

        // The project overlay has the same cap.
        let (_home, work, loaded) = load_overlay(USER_CONFIG, &oversized);
        let err = loaded
            .expect_err("oversized project config must be rejected")
            .to_string();
        assert!(err.contains("too large"), "{err}");
        assert!(
            err.contains(&work.path().join(".what-is-this.toml").display().to_string()),
            "{err}"
        );
        assert!(err.contains(&(MAX_CONFIG_BYTES + 1).to_string()), "{err}");
    }

    #[test]
    fn provider_id_named_api_key_is_not_the_auth_field() {
        // `api_key` is a legal provider id; only `providers.<id>.api_key` is
        // the authentication field.
        const USER: &str = r#"
[providers.api_key]
kind = "openai_compat"
label = "Provider named api_key"
base_url = "https://key.example.com/v1"
model = "model-a"
api_key = "none"
"#;
        let (_home, _work, loaded) = load_overlay(USER, "");
        let cfg = loaded
            .expect("a provider id named api_key must load")
            .config;
        assert_eq!(cfg.providers["api_key"].api_key, ApiKeySource::None);
        cfg.validate().unwrap();

        // A project may tune that existing provider; its id is not the field.
        let (_home, _work, loaded) =
            load_overlay(USER, "[providers.api_key]\nmodel = \"model-b\"\n");
        let cfg = loaded
            .expect("overriding the api_key-named provider must work")
            .config;
        assert_eq!(cfg.providers["api_key"].model, "model-b");
    }

    #[test]
    fn custom_header_named_api_key_is_not_the_auth_field() {
        // A custom header may be named `api_key`; it is not a key source.
        const USER: &str = r#"
[providers.a]
kind = "openai_compat"
label = "A"
base_url = "https://a.example.com/v1"
model = "m"
api_key = "none"

[providers.a.headers]
api_key = "header-value"
"#;
        let (_home, _work, loaded) = load_overlay(USER, "");
        let cfg = loaded.expect("a header named api_key must load").config;
        assert_eq!(cfg.providers["a"].headers["api_key"], "header-value");
        assert_eq!(cfg.providers["a"].api_key, ApiKeySource::None);
        cfg.validate().unwrap();
    }

    #[test]
    fn project_provider_auth_api_key_is_still_rejected() {
        // Every value, valid source or raw key, is refused in a project file.
        for value in ["keyring", "env:OPENAI_API_KEY", "sk-live-SENTINEL-abc123"] {
            let project_toml = format!("[providers.b]\napi_key = \"{value}\"\n");
            let (err, project_path) = overlay_error(USER_CONFIG, &project_toml);
            assert!(err.contains("must not set api_key"), "{value}: {err}");
            assert!(err.contains("user-level only"), "{value}: {err}");
            assert!(err.contains(&project_path.display().to_string()), "{err}");
            assert!(!err.contains("SENTINEL"), "{value}: {err}");
        }
    }

    #[test]
    fn load_user_never_applies_the_project_overlay_or_echoes_a_key() {
        const SENTINEL: &str = "sk-live-SENTINEL-abc123";
        let home = TempDir::new().unwrap();
        let config_dir = home.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, home.path().join("cache"));
        std::fs::write(paths.config_file(), USER_CONFIG).unwrap();

        // `load_user` has no cwd and never merges a project file.
        let user = Config::load_user(&paths).unwrap();
        assert_eq!(user.context.max_files, 500);
        assert_eq!(user.providers["a"].model, "model-a");

        // Missing file means defaults.
        let missing = AppPaths::with_roots(
            home.path().join("missing"),
            home.path().join("missing-cache"),
        );
        assert_eq!(Config::load_user(&missing).unwrap(), Config::default());

        // The capped, redacting parser is used for the user layer too.
        let user_toml = format!(
            "[providers.a]\nkind = \"openai_compat\"\nlabel = \"A\"\n\
             base_url = \"https://a.example.com/v1\"\nmodel = \"m\"\n\
             api_key = \"{SENTINEL}\"\n"
        );
        std::fs::write(paths.config_file(), user_toml).unwrap();
        let err = Config::load_user(&paths).unwrap_err().to_string();
        assert!(!err.contains(SENTINEL), "load_user leaked: {err}");
        assert!(err.contains("invalid api_key source"), "{err}");
    }

    #[test]
    fn save_rejects_oversized_output_and_keeps_the_destination() {
        let dir = TempDir::new().unwrap();
        let target = dir.path().join("config.toml");
        std::fs::write(&target, "original").unwrap();

        // A label near the cap pushes the serialized output just over it.
        let mut cfg = Config::default();
        cfg.providers.insert(
            "a".to_string(),
            ProviderConfig {
                kind: ProviderKind::OpenAiCompat,
                label: "x".repeat(MAX_CONFIG_BYTES),
                base_url: "https://a.example.com/v1".to_string(),
                model: "m".to_string(),
                api_key: ApiKeySource::None,
                context_window: None,
                max_output_tokens: 8,
                allow_insecure_http: false,
                headers: BTreeMap::new(),
            },
        );
        let expected_len = toml::to_string_pretty(&cfg).unwrap().len();
        assert!(expected_len > MAX_CONFIG_BYTES);

        let err = cfg.save(&target).unwrap_err().to_string();
        assert!(err.contains("too large"), "{err}");
        assert!(err.contains(&target.display().to_string()), "{err}");
        assert!(err.contains(&expected_len.to_string()), "{err}");
        assert!(err.contains(&MAX_CONFIG_BYTES.to_string()), "{err}");

        // The destination is untouched and no temp file was created.
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "original");
        let entries: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .filter_map(std::result::Result::ok)
            .map(|e| e.file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("config.toml")]);
    }
}
