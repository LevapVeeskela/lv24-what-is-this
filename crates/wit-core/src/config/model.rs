//! Strict configuration model with spec defaults.
//!
//! All structs reject unknown fields. [`Config`] fills whole missing tables
//! with [`Default`]; individual fields inside a present table are required
//! (no per-field serde defaults), so a partial table never silently resets
//! unrelated values. Partial overrides are the job of the project-layer patch
//! types in [`super::load`].

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize, Serializer, de};

fn default_version() -> u32 {
    1
}

pub(crate) fn default_max_output_tokens() -> u32 {
    4096
}

fn default_max_file_bytes() -> usize {
    131_072
}

fn default_max_total_bytes() -> usize {
    1_048_576
}

fn default_max_files() -> usize {
    500
}

fn default_extra_ignore() -> Vec<String> {
    [".git", "node_modules", ".venv", "target", "dist", "build"]
        .iter()
        .map(ToString::to_string)
        .collect()
}

/// Env names are `[A-Za-z_][A-Za-z0-9_]*`.
pub(crate) fn is_valid_env_name(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_alphabetic() || c == '_' => {}
        _ => return false,
    }
    name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// True when `raw` is a documented `api_key` source literal: exactly `none`,
/// `keyring` or `env:NAME` with a valid env name.
///
/// Used by the config loader to screen `api_key` values before
/// deserialization, so a raw key never reaches a serde error message.
pub(crate) fn is_valid_api_key_source(raw: &str) -> bool {
    match raw {
        "none" | "keyring" => true,
        _ => raw.strip_prefix("env:").is_some_and(is_valid_env_name),
    }
}

/// Root user configuration.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub default_provider: Option<String>,
    #[serde(default)]
    pub context: ContextConfig,
    #[serde(default)]
    pub ui: UiConfig,
    #[serde(default)]
    pub menu: MenuConfig,
    #[serde(default)]
    pub update: UpdateConfig,
    #[serde(default)]
    pub providers: BTreeMap<String, ProviderConfig>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: default_version(),
            default_provider: None,
            context: ContextConfig::default(),
            ui: UiConfig::default(),
            menu: MenuConfig::default(),
            update: UpdateConfig::default(),
            providers: BTreeMap::new(),
        }
    }
}

/// Context-builder budgets and filters.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ContextConfig {
    /// 131_072
    pub max_file_bytes: usize,
    /// 1_048_576
    pub max_total_bytes: usize,
    /// 500
    pub max_files: usize,
    /// Per-request token cap in addition to the provider window; `None`
    /// (default) leaves the provider-derived budget unchanged.
    #[serde(default)]
    pub max_context_tokens: Option<u32>,
    /// true
    pub use_gitignore: bool,
    /// false
    pub follow_symlinks: bool,
    /// true
    pub skip_secret_files: bool,
    /// [".git", "node_modules", ".venv", "target", "dist", "build"]
    pub extra_ignore: Vec<String>,
}

impl Default for ContextConfig {
    fn default() -> Self {
        Self {
            max_file_bytes: default_max_file_bytes(),
            max_total_bytes: default_max_total_bytes(),
            max_files: default_max_files(),
            max_context_tokens: None,
            use_gitignore: true,
            follow_symlinks: false,
            skip_secret_files: true,
            extra_ignore: default_extra_ignore(),
        }
    }
}

/// UI preferences.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UiConfig {
    /// "system" (`system | en | ru | zh-CN`)
    pub locale: String,
    /// "system"
    pub theme: String,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            locale: "system".to_string(),
            theme: "system".to_string(),
        }
    }
}

/// Shell-menu integration preferences.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct MenuConfig {
    /// true
    pub enabled: bool,
    /// true
    pub show_settings_item: bool,
}

impl Default for MenuConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            show_settings_item: true,
        }
    }
}

/// Auto-update preferences.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct UpdateConfig {
    /// "stable"
    pub channel: String,
    /// true
    pub check: bool,
}

impl Default for UpdateConfig {
    fn default() -> Self {
        Self {
            channel: "stable".to_string(),
            check: true,
        }
    }
}

/// Provider adapter kind.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum ProviderKind {
    /// `"openai_compat"`
    #[serde(rename = "openai_compat")]
    OpenAiCompat,
    /// `"anthropic"`
    #[serde(rename = "anthropic")]
    Anthropic,
    /// `"gemini"`
    #[serde(rename = "gemini")]
    Gemini,
}

/// Where a provider's API key comes from.
///
/// Serializes exactly as `"none"`, `"keyring"` or `"env:NAME"`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum ApiKeySource {
    /// No key (local servers).
    #[default]
    None,
    /// OS keychain, service `by.lv24.what-is-this`, account = provider id.
    Keyring,
    /// Read from the named environment variable.
    Env(String),
}

impl Serialize for ApiKeySource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => serializer.serialize_str("none"),
            Self::Keyring => serializer.serialize_str("keyring"),
            Self::Env(name) => serializer.serialize_str(&format!("env:{name}")),
        }
    }
}

impl<'de> Deserialize<'de> for ApiKeySource {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        match raw.as_str() {
            "none" => Ok(Self::None),
            "keyring" => Ok(Self::Keyring),
            _ => match raw.strip_prefix("env:") {
                Some(name) if is_valid_env_name(name) => Ok(Self::Env(name.to_string())),
                // Never echo `raw`: a mistyped source is usually a raw API key
                // and this message reaches logs, terminals and the GUI.
                _ => Err(de::Error::custom(
                    "invalid api_key source: expected \"none\", \"keyring\" or \"env:NAME\"",
                )),
            },
        }
    }
}

/// One configured provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub label: String,
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: ApiKeySource,
    #[serde(default)]
    pub context_window: Option<u32>,
    #[serde(default = "default_max_output_tokens")]
    pub max_output_tokens: u32,
    /// Allow plain `http` for a non-loopback host. Intended only for
    /// trusted private networks (e.g. a corporate gateway); prefer HTTPS.
    #[serde(default)]
    pub allow_insecure_http: bool,
    #[serde(default)]
    pub headers: BTreeMap<String, String>,
}

#[cfg(test)]
mod tests {
    use crate::config::Config;

    use super::*;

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
        assert_eq!(cfg.ui.locale, "system");
        assert_eq!(cfg.update.channel, "stable");
        cfg.validate().unwrap();
    }

    #[test]
    fn provider_kind_uses_spec_names() {
        assert_eq!(
            serde_json::to_string(&ProviderKind::OpenAiCompat).unwrap(),
            "\"openai_compat\""
        );
        assert_eq!(
            serde_json::to_string(&ProviderKind::Anthropic).unwrap(),
            "\"anthropic\""
        );
        assert_eq!(
            serde_json::to_string(&ProviderKind::Gemini).unwrap(),
            "\"gemini\""
        );
    }

    #[test]
    fn api_key_source_round_trips() {
        let cases = [
            ("none", ApiKeySource::None),
            ("keyring", ApiKeySource::Keyring),
            (
                "env:OPENAI_API_KEY",
                ApiKeySource::Env("OPENAI_API_KEY".to_string()),
            ),
        ];
        for (text, value) in cases {
            let serialized = serde_json::to_string(&value).unwrap();
            assert_eq!(serialized, format!("\"{text}\""));
            let back: ApiKeySource = serde_json::from_str(&serialized).unwrap();
            assert_eq!(back, value);
        }
        // Empty env names and unknown sources are rejected.
        assert!(serde_json::from_str::<ApiKeySource>("\"env:\"").is_err());
        assert!(serde_json::from_str::<ApiKeySource>("\"env:9BAD\"").is_err());
        assert!(serde_json::from_str::<ApiKeySource>("\"bogus\"").is_err());
    }

    #[test]
    fn invalid_api_key_source_never_echoes_the_value() {
        // A pasted raw key is the common mistake; the error reaches logs and
        // the GUI, so it must name the expected forms only.
        let err = serde_json::from_str::<ApiKeySource>("\"sk-live-SENTINEL-abc123\"")
            .unwrap_err()
            .to_string();
        assert!(
            !err.contains("SENTINEL"),
            "api_key error leaked the value: {err}"
        );
        assert!(err.contains("invalid api_key source"), "{err}");
        assert!(err.contains("env:NAME"), "{err}");
    }
}
