//! Validation of the merged [`Config`](super::model::Config).

use super::model::{ApiKeySource, Config, is_valid_env_name};
use crate::error::{Result, WitError};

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
                    if normalized != "127.0.0.1" && normalized != "localhost" && normalized != "::1"
                    {
                        return Err(WitError::Config(format!(
                            "provider {id:?}: plain http is only allowed for \
                             127.0.0.1, localhost or ::1, got {host:?}"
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
                return Err(WitError::Config(format!(
                    "provider {id:?}: invalid env var name {var:?}"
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
}
