//! Tool parameters and handlers for the What Is This? MCP server.
//!
//! Each tool returns one JSON string (stable English keys) as the single
//! text content of its [`CallToolResult`](rmcp::model::CallToolResult);
//! tool-level failures surface as `Err(String)` (an `isError` result).
//! Malformed/missing params are rejected before the handler runs and surface
//! the same way: a tool-level error result (`isError: true`) with a
//! `failed to deserialize parameters: …` message. Unknown tools and other
//! protocol violations remain JSON-RPC protocol errors.
//!
//! [`wit_ask`](ask_tool) and [`context_preview_tool`] return **summaries**
//! only: per-file accounting (`ContextFile`), byte/token totals and the
//! truncation flag. The assembled prompt (`ContextBundle::text`) and the
//! tree beyond the preview are never serialized here — agents must not pay
//! for the files twice. In particular, never add
//! `serde_json::to_value(&bundle)`.
//!
//! Key state is resolved through core [`resolve_api_key`](wit_core::resolve_api_key)
//! over a [`KeyringStore`](wit_core::KeyringStore); values are never exposed,
//! only presence. A broken keychain degrades: `has_key=false` for
//! [`list_providers_tool`], and a tool error with a `what-is-this setup` hint
//! for [`ask_tool`] on cloud providers (local loopback providers proceed
//! keyless).
//!
//! [`WIT_KEYRING_DISABLED`] mirrors the `wit-cli` test seam: when truthy,
//! keyring-backed lookups resolve to "no key" without touching the OS
//! keychain.
//!
//! The only filesystem side effect of these tools is
//! [`list_models_cached`](wit_core::list_models_cached), used by
//! [`list_models_tool`]: it reads the models cache and, on a successful
//! network fetch, rewrites that provider's entry (best-effort).

#![forbid(unsafe_code)]

use std::env;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::Deserialize;
use tokio::sync::mpsc;
use wit_core::{
    ApiKeySource, ChatEvent, ChatRequest, Config, ContextBundle, KEYRING_SERVICE, KeyringStore,
    ProviderClient, ProviderConfig, ProviderKind, SecretStore, SecretString, Usage, WitError,
    assemble, build_messages, list_models_cached, resolve_api_key as core_resolve_api_key, walk,
};

use crate::server::AppContext;

/// Env var disabling OS-keychain access: a test/CI seam shared with `wit-cli`.
///
/// When set to a truthy value (`1`, `true`, `yes` or `on`, any case),
/// keyring-backed lookups never touch the OS keychain: [`has_key`] reports
/// `false` and [`resolve_key`] yields "no key". Never set in production.
pub const WIT_KEYRING_DISABLED_ENV: &str = "WIT_KEYRING_DISABLED";

/// True when [`WIT_KEYRING_DISABLED_ENV`] holds a truthy value.
fn keyring_disabled() -> bool {
    env::var(WIT_KEYRING_DISABLED_ENV)
        .map(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
        .unwrap_or(false)
}

/// Parameters of the `wit_ask` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct AskParams {
    /// Files or directories to ask about.
    pub paths: Vec<String>,
    /// Question to answer.
    pub question: String,
    /// Provider id (defaults to the configured default provider).
    #[serde(default)]
    pub provider: Option<String>,
    /// Model id (defaults to the provider's model).
    #[serde(default)]
    pub model: Option<String>,
}

/// Parameters of the `wit_list_models` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListModelsParams {
    /// Provider id.
    pub provider: String,
    /// Ignore the cache and refetch from the network.
    #[serde(default)]
    pub refresh: bool,
}

/// Parameters of the `wit_context_preview` tool.
#[derive(Debug, Deserialize, JsonSchema)]
pub struct PreviewParams {
    /// Files or directories to preview.
    pub paths: Vec<String>,
}

/// Answer a question over the selected paths: resolve provider/model/key
/// exactly like `ask`, build context with `walk`+`assemble`, stream the chat
/// and concatenate the answer. Returns `{answer, provider, model, usage,
/// context}` where `context` is a summary, never file contents.
pub async fn ask_tool(app: &AppContext, params: AskParams) -> Result<String, String> {
    let config = &app.config;
    let (provider_id, pcfg) = match params.provider.as_deref() {
        Some(id) => lookup_provider(config, id),
        None => resolve_provider(config),
    }
    .map_err(|err| err.to_string())?;
    let model = params.model.unwrap_or_else(|| pcfg.model.clone());

    let key = match resolve_key(&pcfg, &provider_id) {
        Ok(key) => key,
        Err(_) if is_local_provider(&pcfg) => None,
        Err(err) => {
            return Err(format!(
                "{err}; store the key with `what-is-this setup` or use an `env:NAME` key source"
            ));
        }
    };
    if key.is_none() && !is_local_provider(&pcfg) {
        return Err(format!(
            "no API key for provider {provider_id:?}; store one with `what-is-this setup`"
        ));
    }

    let bundle = build_bundle(
        config,
        &params.paths,
        pcfg.context_window,
        pcfg.max_output_tokens,
    )?;
    let messages = build_messages(&bundle, &params.question);
    let client = ProviderClient::build(&pcfg, key).map_err(|err| err.to_string())?;
    let req = ChatRequest {
        model: model.clone(),
        messages,
        max_output_tokens: pcfg.max_output_tokens,
        reasoning_effort: None,
    };
    let (answer, usage) = collect_answer(client, req)
        .await
        .map_err(|err| err.to_string())?;
    let (input_tokens, output_tokens) = match &usage {
        Some(usage) => (usage.input_tokens, usage.output_tokens),
        None => (None, None),
    };
    serde_json::to_string(&serde_json::json!({
        "answer": answer,
        "provider": provider_id,
        "model": model,
        "usage": {
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
        },
        "context": context_summary(&bundle),
    }))
    .map_err(|err| err.to_string())
}

/// List configured providers as `{id, kind, label, default_model, has_key,
/// local}[]`, sorted by id. Never exposes key values; a broken keychain
/// degrades to `has_key: false`.
pub fn list_providers_tool(app: &AppContext) -> Result<String, String> {
    let mut entries = Vec::new();
    for (id, cfg) in &app.config.providers {
        entries.push(serde_json::json!({
            "id": id,
            "kind": provider_kind_label(&cfg.kind),
            "label": cfg.label,
            "default_model": cfg.model,
            "has_key": has_key(cfg, id),
            "local": is_local_provider(cfg),
        }));
    }
    serde_json::to_string(&entries).map_err(|err| err.to_string())
}

/// List model ids for one provider, cache first with a live fetch on
/// miss/expiry (`refresh` forces the fetch). Returns a JSON array of ids.
///
/// This is the only tool with a filesystem side effect: on a successful
/// network fetch [`list_models_cached`] rewrites the provider's cache entry
/// (best-effort; a write failure still returns the fresh models).
pub async fn list_models_tool(
    app: &AppContext,
    params: ListModelsParams,
) -> Result<String, String> {
    let (id, cfg) =
        lookup_provider(&app.config, &params.provider).map_err(|err| err.to_string())?;
    // Lenient: a broken keychain must not hard-fail the listing; the fetch
    // then proceeds without a key and any failure is a tool error.
    let key = resolve_key(&cfg, &id).unwrap_or(None);
    let now_unix = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs())
        .unwrap_or(0);
    let (models, _) = list_models_cached(
        &cfg,
        &id,
        key,
        &app.paths.models_cache_file(),
        now_unix,
        params.refresh,
    )
    .await
    .map_err(|err| err.to_string())?;
    let ids: Vec<&str> = models.iter().map(|model| model.id.as_str()).collect();
    serde_json::to_string(&ids).map_err(|err| err.to_string())
}

/// Preview the context for the selected paths: per-file include/skip reasons
/// plus tree, byte/token totals and the truncation flag. Never file contents.
pub fn context_preview_tool(app: &AppContext, params: PreviewParams) -> Result<String, String> {
    // Provider-independent: no context-window budget, only the byte cap.
    let bundle = build_bundle(&app.config, &params.paths, None, 0)?;
    serde_json::to_string(&serde_json::json!({
        "files": bundle.files,
        "tree": bundle.tree,
        "total_bytes": bundle.total_bytes,
        "estimated_tokens": bundle.estimated_tokens,
        "truncated": bundle.truncated,
    }))
    .map_err(|err| err.to_string())
}

/// Pick the active provider: `default_provider`, else the single configured
/// one. Mirrors the `wit-cli` provider resolution.
fn resolve_provider(config: &Config) -> wit_core::Result<(String, ProviderConfig)> {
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

/// Look up a provider by explicit id.
fn lookup_provider(config: &Config, id: &str) -> wit_core::Result<(String, ProviderConfig)> {
    config
        .providers
        .get(id)
        .cloned()
        .map(|provider| (id.to_string(), provider))
        .ok_or_else(|| WitError::Config(format!("unknown provider {id:?}")))
}

/// Resolve a provider API key from its configured source (keychain or env).
///
/// A keychain failure is a [`WitError::Secret`]; callers degrade to "no key"
/// for local providers (they need none) and report a tool error otherwise.
/// When the [`WIT_KEYRING_DISABLED_ENV`] seam is active, a keyring source
/// resolves to "no key" without touching the OS keychain.
fn resolve_key(cfg: &ProviderConfig, provider_id: &str) -> wit_core::Result<Option<SecretString>> {
    if keyring_disabled() && matches!(cfg.api_key, ApiKeySource::Keyring) {
        return Ok(None);
    }
    let store = KeyringStore::new(KEYRING_SERVICE);
    core_resolve_api_key(cfg, provider_id, &store, &|name| env::var(name).ok())
}

/// Presence of a provider's key, without ever exposing a value.
///
/// A keychain failure reports `false`, never an error. When the
/// [`WIT_KEYRING_DISABLED_ENV`] seam is active, a keyring source reports
/// `false` without touching the OS keychain.
fn has_key(cfg: &ProviderConfig, provider_id: &str) -> bool {
    match &cfg.api_key {
        ApiKeySource::None => false,
        ApiKeySource::Keyring if keyring_disabled() => false,
        ApiKeySource::Keyring => {
            let store = KeyringStore::new(KEYRING_SERVICE);
            matches!(store.get(provider_id), Ok(Some(_)))
        }
        ApiKeySource::Env(name) => env::var(name)
            .map(|value| !value.trim().is_empty())
            .unwrap_or(false),
    }
}

/// True for self-hosted providers: a loopback base-url host needs no API key.
/// Mirrors the `wit-cli` check.
fn is_local_provider(cfg: &ProviderConfig) -> bool {
    let url = cfg.base_url.trim().to_ascii_lowercase();
    let Some((_, rest)) = url.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    let authority = authority.split('@').next_back().unwrap_or("");
    let host = if let Some(after_bracket) = authority.strip_prefix('[') {
        after_bracket.split(']').next().unwrap_or("")
    } else {
        authority.split(':').next().unwrap_or("")
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

/// Adapter kind as configured (`openai_compat`, `anthropic`, `gemini`).
fn provider_kind_label(kind: &ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpenAiCompat => "openai_compat",
        ProviderKind::Anthropic => "anthropic",
        ProviderKind::Gemini => "gemini",
    }
}

/// Walk the selections and assemble the prompt under the provider budget.
fn build_bundle(
    config: &Config,
    paths: &[String],
    context_window: Option<u32>,
    max_output_tokens: u32,
) -> Result<ContextBundle, String> {
    let selections: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
    let walked = walk(&selections, &config.context).map_err(|err| err.to_string())?;
    assemble(&walked, &config.context, context_window, max_output_tokens)
        .map_err(|err| err.to_string())
}

/// Summary of an assembled bundle: per-file accounting plus totals, never
/// the prompt text or file contents.
fn context_summary(bundle: &ContextBundle) -> serde_json::Value {
    serde_json::json!({
        "files": bundle.files,
        "total_bytes": bundle.total_bytes,
        "estimated_tokens": bundle.estimated_tokens,
        "truncated": bundle.truncated,
    })
}

/// Fold one stream event into the collected answer.
///
/// Only [`ChatEvent::Delta`] text is collected and only [`ChatEvent::Done`]
/// carries usage. Reasoning is the model's scratch output, never the answer:
/// it is dropped so it can never end up in the MCP tool result.
fn absorb(event: ChatEvent, text: &mut String, usage: &mut Option<Usage>) {
    match event {
        ChatEvent::Delta(piece) => text.push_str(&piece),
        ChatEvent::Reasoning(_) => {}
        ChatEvent::Done { usage: done_usage } => *usage = done_usage,
    }
}

/// Stream a chat completion and concatenate the full text plus final usage.
async fn collect_answer(
    client: ProviderClient,
    req: ChatRequest,
) -> wit_core::Result<(String, Option<Usage>)> {
    let (tx, mut rx) = mpsc::channel::<wit_core::Result<ChatEvent>>(32);
    let task = tokio::spawn(async move { client.stream_chat(req, tx).await });
    let mut text = String::new();
    let mut usage = None;
    while let Some(event) = rx.recv().await {
        absorb(event?, &mut text, &mut usage);
    }
    task.await
        .map_err(|err| WitError::Provider(format!("chat task failed: {err}")))??;
    Ok((text, usage))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absorb_drops_reasoning_and_keeps_answer_and_usage() {
        let mut text = String::new();
        let mut usage = None;
        absorb(
            ChatEvent::Reasoning("scratch".to_string()),
            &mut text,
            &mut usage,
        );
        assert!(text.is_empty(), "reasoning must never become the answer");
        absorb(ChatEvent::Delta("Hi".to_string()), &mut text, &mut usage);
        absorb(
            ChatEvent::Reasoning("more scratch".to_string()),
            &mut text,
            &mut usage,
        );
        absorb(
            ChatEvent::Delta(" there".to_string()),
            &mut text,
            &mut usage,
        );
        absorb(
            ChatEvent::Done {
                usage: Some(Usage {
                    input_tokens: Some(3),
                    output_tokens: Some(2),
                }),
            },
            &mut text,
            &mut usage,
        );
        assert_eq!(text, "Hi there");
        assert_eq!(
            usage,
            Some(Usage {
                input_tokens: Some(3),
                output_tokens: Some(2),
            })
        );
    }
}
