//! Layered config loading: user file + nearest project overlay.
//!
//! Loading and validation stay separate: [`Config::load`] never calls
//! [`Config::validate`]; the CLI validates after load.

use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::model::{ApiKeySource, Config, ProviderConfig, ProviderKind, default_max_output_tokens};
use crate::error::{Result, WitError};
use crate::paths::AppPaths;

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
/// rejected.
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
/// There is deliberately no `api_key` field: project files must never carry
/// keys. Unknown keys (including `api_key`, `ui`, `menu`) are rejected.
#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderOverride {
    #[serde(default)]
    pub kind: Option<ProviderKind>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default)]
    pub max_output_tokens: Option<u32>,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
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

fn parse_toml<T>(raw: &str, path: &Path) -> Result<T>
where
    T: for<'de> Deserialize<'de>,
{
    // `toml::de::Error`'s Display already carries line/column when available.
    toml::from_str(raw)
        .map_err(|e| WitError::Config(format!("failed to parse {}: {e}", path.display())))
}

fn find_project_file(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors().find_map(|dir| {
        let candidate = dir.join(".what-is-this.toml");
        candidate.is_file().then_some(candidate)
    })
}

fn apply_context_override(target: &mut crate::config::ContextConfig, patch: ContextOverride) {
    if let Some(v) = patch.max_file_bytes {
        target.max_file_bytes = v;
    }
    if let Some(v) = patch.max_total_bytes {
        target.max_total_bytes = v;
    }
    if let Some(v) = patch.max_files {
        target.max_files = v;
    }
    if let Some(v) = patch.max_context_tokens {
        target.max_context_tokens = Some(v);
    }
    if let Some(v) = patch.use_gitignore {
        target.use_gitignore = v;
    }
    if let Some(v) = patch.follow_symlinks {
        target.follow_symlinks = v;
    }
    if let Some(v) = patch.skip_secret_files {
        target.skip_secret_files = v;
    }
    if let Some(v) = patch.extra_ignore {
        target.extra_ignore = v;
    }
}

fn apply_overlay(config: &mut Config, overlay: ProjectConfig, project_path: &Path) -> Result<()> {
    if let Some(default_provider) = overlay.default_provider {
        config.default_provider = Some(default_provider);
    }
    if let Some(patch) = overlay.context {
        apply_context_override(&mut config.context, patch);
    }
    if let Some(providers) = overlay.providers {
        for (id, item) in providers {
            if let Some(existing) = config.providers.get_mut(&id) {
                if let Some(v) = item.kind {
                    existing.kind = v;
                }
                if let Some(v) = item.label {
                    existing.label = v;
                }
                if let Some(v) = item.base_url {
                    existing.base_url = v;
                }
                if let Some(v) = item.model {
                    existing.model = v;
                }
                if let Some(v) = item.context_window {
                    existing.context_window = Some(v);
                }
                if let Some(v) = item.max_output_tokens {
                    existing.max_output_tokens = v;
                }
                // Header maps merge per key; project entries win.
                if let Some(headers) = item.headers {
                    existing.headers.extend(headers);
                }
            } else {
                let missing = |field: &str| {
                    WitError::Config(format!(
                        "project {} defines new provider {id:?} without {field}",
                        project_path.display()
                    ))
                };
                config.providers.insert(
                    id.clone(),
                    ProviderConfig {
                        kind: item.kind.ok_or_else(|| missing("kind"))?,
                        label: item.label.unwrap_or_else(|| id.clone()),
                        base_url: item.base_url.ok_or_else(|| missing("base_url"))?,
                        model: item.model.ok_or_else(|| missing("model"))?,
                        api_key: ApiKeySource::None,
                        context_window: item.context_window,
                        max_output_tokens: item
                            .max_output_tokens
                            .unwrap_or_else(default_max_output_tokens),
                        allow_insecure_http: false,
                        headers: item.headers.unwrap_or_default(),
                    },
                );
            }
        }
    }
    Ok(())
}

impl Config {
    /// Load the user file (missing file means defaults), then overlay the
    /// nearest `.what-is-this.toml` found from `cwd` upward.
    ///
    /// Does not validate; call [`Config::validate`] afterwards.
    pub fn load(paths: &AppPaths, cwd: &Path) -> Result<LoadedConfig> {
        let user_path = paths.config_file();
        let mut config = match fs::read_to_string(&user_path) {
            Ok(raw) => parse_toml::<Config>(&raw, &user_path)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(e) => {
                return Err(WitError::Config(format!(
                    "cannot read {}: {e}",
                    user_path.display()
                )));
            }
        };
        let project_path = find_project_file(cwd);
        if let Some(ref path) = project_path {
            let raw = fs::read_to_string(path)
                .map_err(|e| WitError::Config(format!("cannot read {}: {e}", path.display())))?;
            let overlay: ProjectConfig = parse_toml(&raw, path)?;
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
    pub fn save(&self, path: &Path) -> Result<()> {
        let raw = toml::to_string_pretty(self).map_err(|e| {
            WitError::Config(format!(
                "failed to serialize config for {}: {e}",
                path.display()
            ))
        })?;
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

    use crate::{AppPaths, Config, ProviderConfig, ProviderKind};

    fn user_config_with_provider_a(config_file: &std::path::Path) {
        let user_toml = r#"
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
"#;
        std::fs::write(config_file, user_toml).unwrap();
    }

    #[test]
    fn project_config_overrides_user_values() {
        let home = TempDir::new().unwrap();
        let config_dir = home.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, home.path().join("cache"));
        user_config_with_provider_a(&paths.config_file());

        let work = TempDir::new().unwrap();
        let project_toml = r#"
default_provider = "b"

[context]
max_files = 7

[providers.b]
kind = "openai_compat"
base_url = "https://b.example.com/v1"
model = "model-b"
"#;
        std::fs::write(work.path().join(".what-is-this.toml"), project_toml).unwrap();

        let loaded = Config::load(&paths, work.path()).unwrap();
        assert_eq!(loaded.config.default_provider.as_deref(), Some("b"));
        // The overlay merges fields: untouched user values survive.
        assert_eq!(loaded.config.context.max_files, 7);
        assert_eq!(loaded.config.context.max_file_bytes, 111);
        assert_eq!(loaded.config.context.extra_ignore, vec![".git".to_string()]);
        // Provider "a" survives; provider "b" is created with label = id.
        assert!(loaded.config.providers.contains_key("a"));
        assert_eq!(loaded.config.providers["b"].label, "b");
        assert_eq!(loaded.user_path, paths.config_file());
        assert!(loaded.project_path.is_some());
    }

    #[test]
    fn project_config_can_set_the_context_token_cap() {
        let home = TempDir::new().unwrap();
        let config_dir = home.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, home.path().join("cache"));
        user_config_with_provider_a(&paths.config_file());

        let work = TempDir::new().unwrap();
        let project_toml = r#"
[context]
max_context_tokens = 8192
"#;
        std::fs::write(work.path().join(".what-is-this.toml"), project_toml).unwrap();

        let loaded = Config::load(&paths, work.path()).unwrap();
        assert_eq!(loaded.config.context.max_context_tokens, Some(8192));
        // The overlay is partial: other user values survive.
        assert_eq!(loaded.config.context.max_file_bytes, 111);
        assert_eq!(loaded.config.context.max_files, 500);
        loaded.config.validate().unwrap();

        // Without the key the user value (here: none) is kept.
        let other = TempDir::new().unwrap();
        let plain = r#"
[context]
max_files = 9
"#;
        std::fs::write(other.path().join(".what-is-this.toml"), plain).unwrap();
        let loaded = Config::load(&paths, other.path()).unwrap();
        assert_eq!(loaded.config.context.max_context_tokens, None);
    }

    #[test]
    fn project_config_cannot_carry_keys_ui_or_menu() {
        let home = TempDir::new().unwrap();
        let config_dir = home.path().join("cfg");
        std::fs::create_dir_all(&config_dir).unwrap();
        let paths = AppPaths::with_roots(config_dir, home.path().join("cache"));
        user_config_with_provider_a(&paths.config_file());

        // 1. api_key inside a project provider must be rejected.
        let work_keys = TempDir::new().unwrap();
        let keys_toml = r#"
[providers.a]
api_key = "keyring"
"#;
        std::fs::write(work_keys.path().join(".what-is-this.toml"), keys_toml).unwrap();
        assert!(Config::load(&paths, work_keys.path()).is_err());

        // 2. [ui] is not part of ProjectConfig and must fail parsing.
        let work_ui = TempDir::new().unwrap();
        let ui_toml = r#"
[ui]
locale = "ru"
"#;
        std::fs::write(work_ui.path().join(".what-is-this.toml"), ui_toml).unwrap();
        assert!(Config::load(&paths, work_ui.path()).is_err());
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
}
