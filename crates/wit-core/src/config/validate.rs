//! Validation of the merged [`Config`](super::model::Config).

use super::model::{ApiKeySource, Config, is_valid_env_name};
use crate::error::{Result, WitError};
use crate::locale::SUPPORTED_LOCALES;

/// Header names that must never be set explicitly (case-insensitive).
/// `anthropic-version` is owned by the Anthropic adapter (`2023-06-01`); a
/// user-configured value would append a second header value.
const RESERVED_HEADERS: &[&str] = &[
    "anthropic-version",
    "authorization",
    "x-api-key",
    "x-goog-api-key",
    "host",
    "content-length",
];

/// Update channels accepted by the updater (`Channel::parse`).
const UPDATE_CHANNELS: &[&str] = &["stable", "beta"];

/// UI themes accepted by the desktop settings command.
const THEMES: &[&str] = &["system", "light", "dark"];

fn invalid_id(id: &str) -> bool {
    id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl Config {
    /// Check every rule from the spec; fails fast with a descriptive message.
    pub fn validate(&self) -> Result<()> {
        if self.version != 1 {
            return Err(WitError::Config(format!(
                "unsupported config version {}: expected 1",
                self.version
            )));
        }
        for (id, provider) in &self.providers {
            if invalid_id(id) {
                return Err(WitError::Config(format!(
                    "invalid provider id {id:?}: use only [a-z0-9_-]"
                )));
            }
            let url = provider
                .base_url
                .parse::<url::Url>()
                .map_err(|e| WitError::Config(format!("provider {id:?}: invalid base_url: {e}")))?;
            if !url.username().is_empty()
                || url.password().is_some()
                || url.query().is_some()
                || url.fragment().is_some()
            {
                return Err(WitError::Config(format!(
                    "provider {id:?}: base_url must not contain userinfo, query or fragment"
                )));
            }
            match url.scheme() {
                "https" => {
                    if url.host_str().is_none_or(str::is_empty) {
                        return Err(WitError::Config(format!(
                            "provider {id:?}: base_url has no host"
                        )));
                    }
                }
                "http" => {
                    let host = url.host_str().unwrap_or_default();
                    let normalized = host
                        .trim_start_matches('[')
                        .trim_end_matches(']')
                        .to_ascii_lowercase();
                    if normalized != "127.0.0.1"
                        && normalized != "localhost"
                        && normalized != "::1"
                        && !provider.allow_insecure_http
                    {
                        return Err(WitError::Config(format!(
                            "provider {id:?}: plain http is only allowed for \
                             127.0.0.1, localhost or ::1, got {host:?}; \
                             set allow_insecure_http = true only for a trusted private host"
                        )));
                    }
                }
                scheme => {
                    return Err(WitError::Config(format!(
                        "provider {id:?}: unsupported base_url scheme {scheme:?}"
                    )));
                }
            }
            if provider.model.trim().is_empty() {
                return Err(WitError::Config(format!(
                    "provider {id:?}: model must not be empty"
                )));
            }
            if provider.max_output_tokens == 0 {
                return Err(WitError::Config(format!(
                    "provider {id:?}: max_output_tokens must be positive"
                )));
            }
            if let Some(window) = provider.context_window
                && window <= provider.max_output_tokens
            {
                return Err(WitError::Config(format!(
                    "provider {id:?}: context_window ({window}) must exceed \
                     max_output_tokens ({})",
                    provider.max_output_tokens
                )));
            }
            for name in provider.headers.keys() {
                if RESERVED_HEADERS.contains(&name.trim().to_ascii_lowercase().as_str()) {
                    return Err(WitError::Config(format!(
                        "provider {id:?}: reserved header name {name:?}"
                    )));
                }
            }
            if let ApiKeySource::Env(var) = &provider.api_key
                && !is_valid_env_name(var)
            {
                // Never echo `var`: `--key-env` may carry a pasted raw key.
                return Err(WitError::Config(format!(
                    "provider {id:?}: invalid env var name: expected [A-Za-z_][A-Za-z0-9_]*"
                )));
            }
        }
        if let Some(default) = &self.default_provider
            && !self.providers.contains_key(default)
        {
            return Err(WitError::Config(format!(
                "unknown default_provider {default:?}"
            )));
        }
        if self.context.max_file_bytes == 0
            || self.context.max_total_bytes == 0
            || self.context.max_files == 0
        {
            return Err(WitError::Config(
                "context limits (max_file_bytes, max_total_bytes, max_files) \
                 must be positive"
                    .to_string(),
            ));
        }
        if self.context.max_context_tokens == Some(0) {
            return Err(WitError::Config(
                "context.max_context_tokens must be positive when set".to_string(),
            ));
        }
        // Compile every extra-ignore glob here so `config validate`/`doctor`
        // fail fast (exit 3) instead of `ask` failing later as a context
        // error. `globset` is the crate the walker uses, so the verdicts match.
        for pattern in &self.context.extra_ignore {
            globset::Glob::new(pattern).map_err(|e| {
                WitError::Config(format!(
                    "context.extra_ignore: invalid ignore pattern {pattern:?}: {e}"
                ))
            })?;
        }
        if !UPDATE_CHANNELS
            .iter()
            .any(|known| known.eq_ignore_ascii_case(self.update.channel.trim()))
        {
            return Err(WitError::Config(format!(
                "update.channel must be stable or beta, got {:?}",
                self.update.channel
            )));
        }
        if !THEMES.contains(&self.ui.theme.as_str()) {
            return Err(WitError::Config(format!(
                "ui.theme must be system, light or dark, got {:?}",
                self.ui.theme
            )));
        }
        if self.ui.locale != "system" && !SUPPORTED_LOCALES.contains(&self.ui.locale.as_str()) {
            return Err(WitError::Config(format!(
                "ui.locale must be system, en, ru or zh-CN, got {:?}",
                self.ui.locale
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::ProviderConfig;

    fn valid_provider() -> ProviderConfig {
        ProviderConfig {
            kind: crate::config::ProviderKind::OpenAiCompat,
            label: "Test".to_string(),
            base_url: "https://api.example.com/v1".to_string(),
            model: "model".to_string(),
            api_key: ApiKeySource::None,
            context_window: Some(8000),
            max_output_tokens: 4096,
            allow_insecure_http: false,
            headers: BTreeMap::new(),
        }
    }

    fn config_with(mutate: impl FnOnce(&mut Config)) -> Config {
        let mut cfg = Config::default();
        cfg.providers.insert("good".to_string(), valid_provider());
        cfg.default_provider = Some("good".to_string());
        mutate(&mut cfg);
        cfg
    }

    #[test]
    fn validation_rejects_bad_configs() {
        let cases: &[(&str, Config)] = &[
            ("bad version", config_with(|c| c.version = 2)),
            (
                "bad provider id",
                config_with(|c| {
                    c.providers.insert("Bad Id!".to_string(), valid_provider());
                }),
            ),
            (
                "unparseable base_url",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().base_url = "not a url".to_string();
                }),
            ),
            (
                "plain http off loopback",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().base_url =
                        "http://example.com/v1".to_string();
                }),
            ),
            (
                "empty model",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().model = "  ".to_string();
                }),
            ),
            (
                "unknown default_provider",
                config_with(|c| c.default_provider = Some("ghost".to_string())),
            ),
            (
                "zero max_output_tokens",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().max_output_tokens = 0;
                }),
            ),
            (
                "context_window below max_output_tokens",
                config_with(|c| {
                    let p = c.providers.get_mut("good").unwrap();
                    p.context_window = Some(p.max_output_tokens);
                }),
            ),
            (
                "zero context limits",
                config_with(|c| c.context.max_files = 0),
            ),
            (
                "zero max_context_tokens",
                config_with(|c| c.context.max_context_tokens = Some(0)),
            ),
            (
                "reserved header",
                config_with(|c| {
                    c.providers
                        .get_mut("good")
                        .unwrap()
                        .headers
                        .insert("Authorization".to_string(), "x".to_string());
                }),
            ),
            (
                "reserved anthropic-version header",
                config_with(|c| {
                    c.providers
                        .get_mut("good")
                        .unwrap()
                        .headers
                        .insert("Anthropic-Version".to_string(), "2020-01-01".to_string());
                }),
            ),
            (
                "bad env name",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().api_key =
                        ApiKeySource::Env("9BAD".to_string());
                }),
            ),
            (
                "userinfo in base_url",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().base_url =
                        "https://user:secret-token@example.com/v1".to_string();
                }),
            ),
            (
                "query in base_url",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().base_url =
                        "https://api.example.com/v1?key=secret-token".to_string();
                }),
            ),
            (
                "fragment in base_url",
                config_with(|c| {
                    c.providers.get_mut("good").unwrap().base_url =
                        "https://api.example.com/v1#frag".to_string();
                }),
            ),
        ];
        for (name, cfg) in cases {
            assert!(cfg.validate().is_err(), "case {name} must fail validation");
        }
        // Loopback http and https hosts are accepted.
        for url in [
            "http://127.0.0.1:11434/v1",
            "http://localhost:11434/v1",
            "http://[::1]:11434/v1",
            "https://api.example.com/v1",
        ] {
            let cfg = config_with(|c| {
                c.providers.get_mut("good").unwrap().base_url = url.to_string();
            });
            assert!(cfg.validate().is_ok(), "url {url} must validate");
        }
    }

    #[test]
    fn base_url_with_userinfo_query_or_fragment_never_echoes_url() {
        for url in [
            "https://user:secret-token@example.com/v1",
            "https://api.example.com/v1?key=secret-token",
            "https://api.example.com/v1#frag",
        ] {
            let cfg = config_with(|c| {
                c.providers.get_mut("good").unwrap().base_url = url.to_string();
            });
            let err = cfg.validate().unwrap_err().to_string();
            assert!(
                err.contains("must not contain userinfo, query or fragment"),
                "unexpected message for {url}: {err}"
            );
            assert!(
                !err.contains("secret-token"),
                "error must not echo the raw URL for {url}: {err}"
            );
        }
    }

    #[test]
    fn malformed_base_url_never_echoes_token() {
        // Unparseable URLs and hostless URLs must not echo the raw value:
        // a malformed URL can itself contain a pasted token.
        for url in [
            "not a url with SENTINEL-TOKEN-xyz789",
            "https://api.example.com:SENTINEL-TOKEN-xyz789/v1",
        ] {
            let cfg = config_with(|c| {
                c.providers.get_mut("good").unwrap().base_url = url.to_string();
            });
            let err = cfg.validate().unwrap_err().to_string();
            assert!(
                err.contains("invalid base_url") || err.contains("has no host"),
                "unexpected message for {url:?}: {err}"
            );
            assert!(
                !err.contains("SENTINEL-TOKEN-xyz789"),
                "error must not echo the raw URL for {url:?}: {err}"
            );
        }
    }

    #[test]
    fn non_loopback_http_rejected_by_default_with_hint() {
        let cfg = config_with(|c| {
            c.providers.get_mut("good").unwrap().base_url =
                "http://100.92.194.44:8080/v1".to_string();
        });
        let err = cfg.validate().unwrap_err().to_string();
        assert!(
            err.contains("plain http is only allowed"),
            "unexpected message: {err}"
        );
        assert!(
            err.contains("allow_insecure_http = true"),
            "rejection must hint at the opt-in flag, got: {err}"
        );
    }

    #[test]
    fn non_loopback_http_accepted_with_opt_in() {
        for url in [
            "http://100.92.194.44:8080/v1",
            "http://gateway.corp.example/v1",
        ] {
            let cfg = config_with(|c| {
                let p = c.providers.get_mut("good").unwrap();
                p.base_url = url.to_string();
                p.allow_insecure_http = true;
            });
            assert!(
                cfg.validate().is_ok(),
                "url {url} must validate with opt-in"
            );
        }
    }

    #[test]
    fn https_and_loopback_http_unaffected_by_opt_in() {
        // https anywhere and loopback http validate with or without the flag.
        for url in [
            "https://api.example.com/v1",
            "http://127.0.0.1:11434/v1",
            "http://localhost:11434/v1",
            "http://[::1]:11434/v1",
        ] {
            for allow in [false, true] {
                let cfg = config_with(|c| {
                    let p = c.providers.get_mut("good").unwrap();
                    p.base_url = url.to_string();
                    p.allow_insecure_http = allow;
                });
                assert!(
                    cfg.validate().is_ok(),
                    "url {url} (allow={allow}) must validate"
                );
            }
        }
        // Unsupported schemes are still rejected even with the flag.
        let cfg = config_with(|c| {
            let p = c.providers.get_mut("good").unwrap();
            p.base_url = "ftp://example.com/v1".to_string();
            p.allow_insecure_http = true;
        });
        assert!(cfg.validate().is_err(), "ftp must stay rejected");
    }

    #[test]
    fn max_context_tokens_round_trips_and_validates() {
        // Absent means "no extra cap" and survives the round trip as None.
        let plain = r#"
[context]
max_file_bytes = 131072
max_total_bytes = 1048576
max_files = 500
use_gitignore = true
follow_symlinks = false
skip_secret_files = true
extra_ignore = [".git"]
"#;
        let cfg: Config = toml::from_str(plain).expect("context table must parse");
        assert_eq!(cfg.context.max_context_tokens, None);
        cfg.validate().expect("default cap must validate");

        // A positive cap loads, validates and serializes back unchanged.
        let capped = r#"
[context]
max_file_bytes = 131072
max_total_bytes = 1048576
max_files = 500
max_context_tokens = 8192
use_gitignore = true
follow_symlinks = false
skip_secret_files = true
extra_ignore = [".git"]
"#;
        let cfg: Config = toml::from_str(capped).expect("capped config must parse");
        assert_eq!(cfg.context.max_context_tokens, Some(8192));
        cfg.validate().expect("positive cap must validate");
        let back = toml::to_string(&cfg).expect("config must serialize");
        assert!(
            back.contains("max_context_tokens = 8192"),
            "cap must survive serialization, got:\n{back}"
        );
        let again: Config = toml::from_str(&back).expect("re-parse must work");
        assert_eq!(again, cfg);

        // The smallest positive cap is accepted; zero is rejected.
        let mut cfg = config_with(|c| c.context.max_context_tokens = Some(1));
        assert!(cfg.validate().is_ok());
        cfg.context.max_context_tokens = Some(0);
        let err = cfg.validate().unwrap_err().to_string();
        assert!(
            err.contains("max_context_tokens must be positive"),
            "unexpected message: {err}"
        );
    }

    #[test]
    fn insecure_http_flag_round_trips_and_validates() {
        // A user config with the flag loads, validates and serializes back.
        let raw = r#"
version = 1

[providers.corp]
kind = "openai_compat"
label = "Corporate gateway"
base_url = "http://100.92.194.44:8080/v1"
model = "corp-model"
api_key = "none"
allow_insecure_http = true
"#;
        let cfg: Config = toml::from_str(raw).expect("flagged config must parse");
        assert!(cfg.providers["corp"].allow_insecure_http);
        cfg.validate().expect("flagged config must validate");
        let back = toml::to_string(&cfg).expect("config must serialize");
        assert!(
            back.contains("allow_insecure_http = true"),
            "flag must survive serialization, got:\n{back}"
        );
        let again: Config = toml::from_str(&back).expect("re-parse must work");
        assert_eq!(again, cfg);
        // The flag defaults to false when absent.
        let plain = r#"
[providers.x]
kind = "openai_compat"
label = "X"
base_url = "https://api.example.com/v1"
model = "m"
"#;
        let cfg: Config = toml::from_str(plain).expect("minimal provider must parse");
        assert!(!cfg.providers["x"].allow_insecure_http);
    }

    #[test]
    fn validation_rejects_invalid_extra_ignore_globs() {
        let cfg = config_with(|c| c.context.extra_ignore = vec!["[bad".to_string()]);
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("extra_ignore"), "{err}");
        assert!(err.contains("[bad"), "message must name the pattern: {err}");
        assert!(err.contains("invalid ignore pattern"), "{err}");

        // Real globs, including recursive and character-class forms, pass.
        let ok = [
            "**/*.log",
            "node_modules",
            "*.{tmp,bak}",
            "build/**",
            "vendor?",
            "[Bb]in",
        ];
        for pattern in ok {
            let cfg = config_with(|c| {
                c.context.extra_ignore = vec![pattern.to_string()];
            });
            assert!(cfg.validate().is_ok(), "pattern {pattern:?} must validate");
        }
    }

    #[test]
    fn validation_rejects_unknown_update_channel() {
        let cfg = config_with(|c| c.update.channel = "nightly".to_string());
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("update.channel"), "{err}");
        assert!(err.contains("stable or beta"), "{err}");
        assert!(err.contains("nightly"), "{err}");

        // Both documented channels pass; the updater parses case-insensitively
        // and trims, so validation must not be stricter than it.
        for channel in ["stable", "beta", "Beta", " beta "] {
            let cfg = config_with(|c| c.update.channel = channel.to_string());
            assert!(cfg.validate().is_ok(), "channel {channel:?} must validate");
        }
    }

    #[test]
    fn validation_rejects_unknown_theme() {
        let cfg = config_with(|c| c.ui.theme = "neon".to_string());
        let err = cfg.validate().unwrap_err().to_string();
        assert!(err.contains("ui.theme"), "{err}");
        assert!(err.contains("system, light or dark"), "{err}");
        assert!(err.contains("neon"), "{err}");

        for theme in ["system", "light", "dark"] {
            let cfg = config_with(|c| c.ui.theme = theme.to_string());
            assert!(cfg.validate().is_ok(), "theme {theme:?} must validate");
        }
    }

    #[test]
    fn invalid_env_var_name_never_echoes_the_value() {
        // `--key-env` may carry a pasted raw key; the error must not repeat it.
        let cfg = config_with(|c| {
            c.providers.get_mut("good").unwrap().api_key =
                ApiKeySource::Env("sk-live-SENTINEL-abc123".to_string());
        });
        let err = cfg.validate().unwrap_err().to_string();
        assert!(!err.contains("SENTINEL"), "env var error leaked: {err}");
        assert!(err.contains("invalid env var name"), "{err}");
        assert!(err.contains("[A-Za-z_][A-Za-z0-9_]*"), "{err}");
    }
}
