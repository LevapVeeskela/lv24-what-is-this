#![forbid(unsafe_code)]

//! Shared loading, key-state and streaming helpers for CLI commands.
//!
//! [`load_config`] loads but never validates: each command decides whether
//! the merged config must validate (`set` and `validate`, providers,
//! doctor, ask validate; `path`/`edit`/`show`/`get` do not, so
//! `config path` works on a broken config). Keyring failures never
//! hard-fail the read-only commands: [`key_state`] reports them as
//! [`KeyState::StoreUnavailable`] and callers degrade gracefully.
//!
//! [`KEYRING_DISABLED_ENV`] is a test/CI seam: when truthy, keyring-backed
//! lookups never touch the OS keychain (see its docs).

use std::collections::BTreeMap;
use std::env;
use std::future::Future;

use tokio::sync::mpsc;
use wit_core::resolve_api_key as core_resolve_api_key;
use wit_core::{
    ApiKeySource, AppPaths, ChatEvent, ChatRequest, Config, KEYRING_SERVICE, KeyringStore,
    LoadedConfig, ProviderClient, ProviderConfig, SecretStore, SecretString, Usage, WitError,
};

use crate::cli::Cli;

/// Env var disabling OS-keychain access: a test/CI seam.
///
/// When set to a truthy value (`1`, `true`, `yes` or `on`, any case),
/// keyring-backed lookups never touch the OS keychain: [`key_state`]
/// reports [`KeyState::StoreUnavailable`] and [`resolve_api_key`]
/// resolves a keyring source to "no key". This lets integration tests
/// exercise keychain-failure paths deterministically (e.g. a cloud `ask`
/// with a keyring source gets [`missing_key_error`] without a real
/// keychain). Never set in production.
pub const KEYRING_DISABLED_ENV: &str = "WIT_KEYRING_DISABLED";

/// True when [`KEYRING_DISABLED_ENV`] holds a truthy value.
///
/// Public so commands honour the seam without touching the keychain
/// themselves (e.g. `doctor`'s reachability probe).
pub fn keyring_disabled() -> bool {
    env::var(KEYRING_DISABLED_ENV)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Resolve paths: `--config <FILE>` wins, otherwise `WIT_CONFIG_DIR`/platform discovery.
pub fn paths_for(cli: &Cli) -> wit_core::Result<AppPaths> {
    match &cli.config {
        Some(path) => Ok(AppPaths::from_config_file(path)),
        None => AppPaths::discover(),
    }
}

/// Load paths and the layered (user + project overlay) config.
pub fn load_config(cli: &Cli) -> wit_core::Result<(AppPaths, LoadedConfig)> {
    let paths = paths_for(cli)?;
    let cwd = env::current_dir()
        .map_err(|e| WitError::Config(format!("cannot determine working directory: {e}")))?;
    let loaded = Config::load(&paths, &cwd)?;
    Ok((paths, loaded))
}

/// Pick the active provider: `default_provider`, else the single configured one.
///
/// Errors with [`WitError::NoProvider`] when nothing is configured and with
/// [`WitError::Config`] when the choice is ambiguous or dangling.
pub fn resolve_provider(loaded: &LoadedConfig) -> wit_core::Result<(String, ProviderConfig)> {
    let config = &loaded.config;
    if let Some(default) = &config.default_provider {
        return config
            .providers
            .get(default)
            .cloned()
            .map(|provider| (default.clone(), provider))
            .ok_or_else(|| WitError::Config(format!("unknown default_provider {default:?}")));
    }
    if config.providers.len() == 1 {
        let (id, provider) = config
            .providers
            .iter()
            .next()
            .expect("single provider present");
        return Ok((id.clone(), provider.clone()));
    }
    if config.providers.is_empty() {
        return Err(WitError::NoProvider);
    }
    Err(WitError::Config(
        "multiple providers configured but no default_provider is set".to_string(),
    ))
}

/// Look up a provider by explicit id (`--provider`).
pub fn lookup_provider(
    loaded: &LoadedConfig,
    id: &str,
) -> wit_core::Result<(String, ProviderConfig)> {
    loaded
        .config
        .providers
        .get(id)
        .cloned()
        .map(|provider| (id.to_string(), provider))
        .ok_or_else(|| WitError::Config(format!("unknown provider {id:?}")))
}

/// Resolve a provider API key from its configured source (keychain or env).
///
/// A keychain failure is a [`WitError::Secret`]; read-only commands
/// (`providers`, `doctor`) degrade to "no key" instead of failing. When
/// the [`KEYRING_DISABLED_ENV`] seam is active, a keyring source resolves
/// to "no key" without touching the OS keychain.
pub fn resolve_api_key(
    cfg: &ProviderConfig,
    provider_id: &str,
) -> wit_core::Result<Option<SecretString>> {
    resolve_api_key_inner(cfg, provider_id, keyring_disabled())
}

/// [`resolve_api_key`] with an explicit seam flag (the flag cannot come
/// from the process environment in unit tests: `unsafe` is forbidden in
/// this crate, so env mutation is untestable here).
fn resolve_api_key_inner(
    cfg: &ProviderConfig,
    provider_id: &str,
    keyring_disabled: bool,
) -> wit_core::Result<Option<SecretString>> {
    // Seam: pretend the keychain holds nothing without touching it. Cloud
    // callers turn the resulting "no key" into [`missing_key_error`];
    // local providers proceed keyless.
    if keyring_disabled && matches!(cfg.api_key, ApiKeySource::Keyring) {
        return Ok(None);
    }
    let store = KeyringStore::new(KEYRING_SERVICE);
    core_resolve_api_key(cfg, provider_id, &store, &|name| env::var(name).ok())
}

/// Resolve a key for commands that must have one (`ask`).
///
/// A keychain failure degrades to "no key" for local providers (they never
/// need a key) but stays a [`WitError::Secret`] for cloud providers, which
/// the caller turns into [`missing_key_error`].
pub fn resolve_key_or_none_if_local(
    cfg: &ProviderConfig,
    provider_id: &str,
) -> wit_core::Result<Option<SecretString>> {
    match resolve_api_key(cfg, provider_id) {
        Ok(key) => Ok(key),
        Err(_) if is_local_provider(cfg) => Ok(None),
        Err(err) => Err(err),
    }
}

/// Error for a cloud provider with no key: names `what-is-this setup`.
///
/// A missing key is a secret-availability problem ([`WitError::Secret`],
/// exit 4), symmetric with a keychain failure.
pub fn missing_key_error(provider_id: &str) -> WitError {
    WitError::Secret(format!(
        "no API key for provider {provider_id:?}; store one with `what-is-this setup`"
    ))
}

/// Presence of a provider's key, without ever exposing a value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyState {
    /// `api_key = "none"`.
    NoneSource,
    /// Keychain holds an entry.
    Keyring,
    /// The named env var is set and non-blank.
    Env(String),
    /// No key where one was expected.
    Missing,
    /// The keychain itself failed; presence is unknown.
    StoreUnavailable,
}

/// Determine key presence; a keychain failure becomes
/// [`KeyState::StoreUnavailable`], never an error. When the
/// [`KEYRING_DISABLED_ENV`] seam is active, a keyring source reports
/// [`KeyState::StoreUnavailable`] without touching the OS keychain.
pub fn key_state(cfg: &ProviderConfig, provider_id: &str) -> KeyState {
    key_state_inner(cfg, provider_id, keyring_disabled())
}

/// [`key_state`] with an explicit seam flag (see [`resolve_api_key_inner`]
/// for why the flag is a parameter).
fn key_state_inner(cfg: &ProviderConfig, provider_id: &str, keyring_disabled: bool) -> KeyState {
    match &cfg.api_key {
        ApiKeySource::None => KeyState::NoneSource,
        ApiKeySource::Keyring if keyring_disabled => KeyState::StoreUnavailable,
        ApiKeySource::Keyring => {
            let store = KeyringStore::new(KEYRING_SERVICE);
            match store.get(provider_id) {
                Ok(Some(_)) => KeyState::Keyring,
                Ok(None) => KeyState::Missing,
                Err(_) => KeyState::StoreUnavailable,
            }
        }
        ApiKeySource::Env(name) => match env::var(name).map(|value| value.trim().to_string()) {
            Ok(value) if !value.is_empty() => KeyState::Env(name.clone()),
            _ => KeyState::Missing,
        },
    }
}

/// Key presence per provider id for the secret-free menu cache.
///
/// Thin wrapper over [`wit_core::menu::key_presence`] that honors the
/// [`KEYRING_DISABLED_ENV`] seam: when the seam is active, keyring-backed
/// lookups never touch the OS keychain and count as absent.
pub fn key_presence(cfg: &Config) -> BTreeMap<String, bool> {
    wit_core::menu::key_presence(cfg, keyring_disabled())
}

/// Display label for a [`KeyState`]: source names only, never values.
pub fn key_state_label(state: &KeyState) -> String {
    match state {
        KeyState::NoneSource => "none".to_string(),
        KeyState::Keyring => "keyring".to_string(),
        KeyState::Env(name) => format!("env:{name}"),
        KeyState::Missing => "missing".to_string(),
        KeyState::StoreUnavailable => "keyring (unavailable)".to_string(),
    }
}

/// True for self-hosted providers: a loopback base-url host.
///
/// Thin wrapper over [`wit_core::is_local_provider`], kept so existing call
/// sites (`ask`, `setup`, `providers`, `doctor`) keep working.
pub fn is_local_provider(cfg: &ProviderConfig) -> bool {
    wit_core::is_local_provider(cfg)
}

/// Run a network future with a 15 s timeout.
pub async fn with_timeout<T>(
    label: &str,
    task: impl Future<Output = wit_core::Result<T>>,
) -> wit_core::Result<T> {
    match tokio::time::timeout(std::time::Duration::from_secs(15), task).await {
        Ok(result) => result,
        Err(_) => Err(WitError::Provider(format!("{label} timed out after 15 s"))),
    }
}

/// Stream a chat completion, collecting the full text and final usage.
///
/// When `echo` is true each delta is printed to stdout and flushed
/// immediately (plain `ask` mode); otherwise nothing is printed and the
/// caller renders the collected result (`--json`, `providers test --chat`).
/// Stream errors surface after any partial output; callers send them to
/// stderr and keep the mapped exit code.
pub async fn collect_stream(
    client: ProviderClient,
    req: ChatRequest,
    echo: bool,
) -> wit_core::Result<(String, Option<Usage>)> {
    let (tx, mut rx) = mpsc::channel::<wit_core::Result<ChatEvent>>(32);
    let task = tokio::spawn(async move { client.stream_chat(req, tx).await });
    let mut text = String::new();
    let mut usage = None;
    while let Some(event) = rx.recv().await {
        match event? {
            ChatEvent::Delta(piece) => {
                if echo {
                    use std::io::Write as _;
                    print!("{piece}");
                    std::io::stdout().flush()?;
                }
                text.push_str(&piece);
            }
            // Reasoning is the model's scratch output, never the answer:
            // drop it so it cannot reach stdout (plain or `--json`) and is
            // never stored as the collected answer.
            ChatEvent::Reasoning(_) => {}
            ChatEvent::Done { usage: done_usage } => {
                usage = done_usage;
            }
        }
    }
    task.await
        .map_err(|err| WitError::Provider(format!("chat task failed: {err}")))??;
    Ok((text, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_with(base_url: &str) -> ProviderConfig {
        ProviderConfig {
            kind: wit_core::ProviderKind::OpenAiCompat,
            label: "test".to_string(),
            base_url: base_url.to_string(),
            model: "m".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 8,
            allow_insecure_http: false,
            headers: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn loopback_hosts_are_local() {
        for url in [
            "http://localhost:11434/v1",
            "http://127.0.0.1:11434/v1",
            "http://[::1]:11434/v1",
            "https://localhost:8443/v1",
            "http://user@localhost:11434/v1",
        ] {
            assert!(is_local_provider(&provider_with(url)), "{url}");
        }
        for url in [
            "https://api.openai.com/v1",
            "https://api.example.com/v1",
            "http://example.com/v1",
            "not a url",
        ] {
            assert!(!is_local_provider(&provider_with(url)), "{url}");
        }
    }

    #[test]
    fn key_state_reports_source_without_values() {
        let none = ProviderConfig {
            api_key: ApiKeySource::None,
            ..provider_with("https://api.example.com/v1")
        };
        assert_eq!(key_state(&none, "x"), KeyState::NoneSource);
        assert_eq!(key_state_label(&KeyState::NoneSource), "none");

        let missing_env = ProviderConfig {
            api_key: ApiKeySource::Env("WIT_TEST_MISSING_KEY_XYZ".to_string()),
            ..provider_with("https://api.example.com/v1")
        };
        assert_eq!(key_state(&missing_env, "x"), KeyState::Missing);

        let present_env = ProviderConfig {
            api_key: ApiKeySource::Env("PATH".to_string()),
            ..provider_with("https://api.example.com/v1")
        };
        // PATH is always set and non-empty where tests run; this exercises
        // the present-env branch without mutating process state (`unsafe`
        // is forbidden in this crate, so no set_var in tests).
        assert_eq!(
            key_state(&present_env, "x"),
            KeyState::Env("PATH".to_string())
        );
        assert_eq!(key_state_label(&key_state(&present_env, "x")), "env:PATH");
    }

    #[test]
    fn missing_key_error_names_setup() {
        let err = missing_key_error("openai");
        assert!(err.to_string().contains("what-is-this setup"), "{err}");
        assert!(
            matches!(err, WitError::Secret(_)),
            "missing cloud key is a secret error (exit 4), got: {err}"
        );
    }

    #[test]
    fn key_presence_maps_key_state_to_bool() {
        use wit_core::Config;

        let mut cfg = Config::default();
        // A cloud provider with `none` needs a key: absent.
        cfg.providers.insert(
            "none-cloud".to_string(),
            ProviderConfig {
                api_key: ApiKeySource::None,
                ..provider_with("https://api.example.com/v1")
            },
        );
        // A local keyless provider (loopback URL) is invokable: present.
        cfg.providers.insert(
            "none-local".to_string(),
            ProviderConfig {
                api_key: ApiKeySource::None,
                ..provider_with("http://127.0.0.1:11434/v1")
            },
        );
        cfg.providers.insert(
            "missing".to_string(),
            ProviderConfig {
                api_key: ApiKeySource::Env("WIT_TEST_MISSING_KEY_XYZ".to_string()),
                ..provider_with("https://api.example.com/v1")
            },
        );
        cfg.providers.insert(
            "env".to_string(),
            ProviderConfig {
                api_key: ApiKeySource::Env("PATH".to_string()),
                ..provider_with("https://api.example.com/v1")
            },
        );
        // PATH is always set and non-empty where tests run (see
        // `key_state_reports_source_without_values` above).
        let presence = key_presence(&cfg);
        assert_eq!(presence.get("none-cloud"), Some(&false));
        assert_eq!(presence.get("none-local"), Some(&true));
        assert_eq!(presence.get("missing"), Some(&false));
        assert_eq!(presence.get("env"), Some(&true));
    }

    #[test]
    fn keyring_disabled_seam_never_touches_the_keychain() {
        let keyring = ProviderConfig {
            api_key: ApiKeySource::Keyring,
            ..provider_with("https://api.example.com/v1")
        };
        // Disabled: presence is unknown even if the OS keychain would
        // answer, and resolution yields "no key" without an error.
        assert_eq!(
            key_state_inner(&keyring, "x", true),
            KeyState::StoreUnavailable
        );
        assert!(
            resolve_api_key_inner(&keyring, "x", true)
                .expect("seam never errors")
                .is_none()
        );
        // Enabled flag off: a non-keyring source behaves exactly as before.
        let none = ProviderConfig {
            api_key: ApiKeySource::None,
            ..provider_with("https://api.example.com/v1")
        };
        assert_eq!(key_state_inner(&none, "x", true), KeyState::NoneSource);
        assert!(
            resolve_api_key_inner(&none, "x", true)
                .expect("none never errors")
                .is_none()
        );
    }

    #[tokio::test]
    async fn collect_stream_keeps_only_the_answer_not_reasoning() {
        use wiremock::matchers::{method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};
        use wit_core::{ChatMessage, ChatRole};

        let server = MockServer::start().await;
        let sse_body = concat!(
            "data: {\"choices\":[{\"delta\":{\"reasoning_content\":\"Thinking\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"reasoning\":\"Hard\"}}]}\n\n",
            "data: {\"choices\":[{\"delta\":{\"content\":\"Hi\"}}]}\n\n",
            "data: [DONE]\n\n",
        );
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/event-stream")
                    .set_body_string(sse_body),
            )
            .mount(&server)
            .await;
        let client =
            ProviderClient::build(&provider_with(&format!("{}/v1", server.uri())), None).unwrap();
        let req = ChatRequest {
            model: "m".to_string(),
            messages: vec![ChatMessage {
                role: ChatRole::User,
                content: "hi".to_string(),
            }],
            max_output_tokens: 64,
            reasoning_effort: None,
        };
        let (text, usage) = collect_stream(client, req, false).await.unwrap();
        // Reasoning never reaches stdout/`--json`: only the answer is kept.
        assert_eq!(text, "Hi");
        assert!(usage.is_none(), "no usage chunk was sent");
    }
}
