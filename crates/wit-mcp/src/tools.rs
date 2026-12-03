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
//! [`wit_ask`](ask_tool) and [`context_preview_cancellable`] return **summaries**
//! only: per-file accounting (`ContextFile`), byte/token totals and the
//! truncation flag. The preview also returns the selection manifest as a
//! `roots` array (display name, kind and file count per selected root), so
//! an agent can map a root-attributed path back to its selection. The
//! assembled prompt (`ContextBundle::text`) and the tree beyond the preview
//! are never serialized here — agents must not pay for the files twice. In
//! particular, never add `serde_json::to_value(&bundle)`.
//!
//! Every tool validates its selected paths before walking or resolving a
//! provider: at most [`MAX_SELECTED_PATHS`] paths, at most
//! [`MAX_SELECTED_PATH_LEN`] UTF-8 bytes each, no NUL bytes, and every path
//! must exist as a file, directory or symlink. Rejections are clean tool
//! errors, so a malformed selection cannot start a walk or a provider call.
//! Relative paths resolve against the server's working directory, exactly
//! like the CLI.
//!
//! [`wit_ask`](ask_tool) also puts a [`STREAM_TOTAL_TIMEOUT`] backstop around
//! the whole collected provider stream: the transport fails a silent stream
//! after its 120 s idle read timeout, and the backstop bounds a provider that
//! trickles bytes forever. On expiry the stream task is aborted and the tool
//! returns a provider error instead of holding the MCP turn open.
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

use std::collections::HashSet;
use std::env;
use std::path::{Component, Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use schemars::JsonSchema;
use serde::Deserialize;
use tokio::sync::{Semaphore, mpsc};
use wit_core::{
    ApiKeySource, ChatEvent, ChatRequest, Config, ContextBundle, KEYRING_SERVICE, KeyringStore,
    ProviderClient, ProviderConfig, ProviderKind, SecretStore, SecretString, Usage, WalkResult,
    WitError, assemble_cancellable, list_models_cached, prioritize_paths,
    resolve_api_key as core_resolve_api_key, walk_cancellable,
};

use crate::server::AppContext;

/// Maximum number of selected paths accepted by one tool call.
///
/// Reuses the launch-request contract cap
/// ([`wit_contract::request::MAX_REQUEST_PATHS`]) so the CLI, the GUI request
/// files and the MCP tools agree on how large one selection may be.
const MAX_SELECTED_PATHS: usize = wit_contract::request::MAX_REQUEST_PATHS;

/// Maximum UTF-8 byte length of one selected path.
///
/// Reuses the launch-request contract cap
/// ([`wit_contract::request::MAX_PATH_LEN`]), which keeps a hostile or buggy
/// client from sending a megabyte-long path.
const MAX_SELECTED_PATH_LEN: usize = wit_contract::request::MAX_PATH_LEN;

/// Total wall-clock cap for one collected `wit_ask` stream.
///
/// Matches the CLI `ask` backstop. The transport's 120 s idle read timeout
/// already fails a silent stream; this outer limit also bounds a provider
/// that keeps trickling bytes without ever finishing.
const STREAM_TOTAL_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Limit CPU/filesystem/keychain work independently of network streams.
const MAX_BLOCKING_JOBS: usize = 4;
static BLOCKING_JOBS: Semaphore = Semaphore::const_new(MAX_BLOCKING_JOBS);

/// A cancelled call may not interrupt a blocking filesystem syscall.
/// Transfer the permit to the blocking closure so cancellation cannot
/// release capacity before the actual work has finished.
pub(crate) async fn blocking_job<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    blocking_job_cancellable(move |_| work()).await
}

/// Signal the blocking worker when the request future is dropped.
struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

pub(crate) async fn blocking_job_cancellable<T: Send + 'static>(
    work: impl FnOnce(&dyn Fn() -> bool) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    let cancellation = Arc::new(AtomicBool::new(false));
    let _guard = CancelOnDrop(Arc::clone(&cancellation));
    let permit = BLOCKING_JOBS
        .acquire()
        .await
        .map_err(|_| "blocking job scheduler closed".to_string())?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        work(&|| cancellation.load(Ordering::Relaxed))
    })
    .await
    .map_err(|err| format!("blocking job failed: {err}"))?
}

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
///
/// Unknown fields are rejected (`deny_unknown_fields`) so a typo such as
/// `path` instead of `paths` is a clean tool error, not a silently ignored
/// argument.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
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
    /// Prefer paths matching question terms (default: false).
    #[serde(default)]
    pub relevant: bool,
    /// Rank by path and bounded local content-prefix matches (default: false).
    #[serde(default)]
    pub content_relevant: bool,
    /// Explicit configured keyless local embedding provider id.
    #[serde(default)]
    pub embedding_provider: Option<String>,
    /// Count using the selected single-model local llama.cpp tokenizer.
    #[serde(default)]
    pub local_tokenizer: bool,
}

/// Parameters of the `wit_list_models` tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListModelsParams {
    /// Provider id.
    pub provider: String,
    /// Ignore the cache and refetch from the network.
    #[serde(default)]
    pub refresh: bool,
}

/// Parameters of the `wit_list_providers` tool: none.
///
/// An explicit empty struct (rather than no `Parameters` extractor) keeps the
/// tool schema strict: unknown arguments are rejected instead of silently
/// ignored, matching the other tools.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ListProvidersParams {}

/// Parameters of the `wit_context_preview` tool.
#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PreviewParams {
    /// Files or directories to preview.
    pub paths: Vec<String>,
}

/// Answer a question over the selected paths: resolve provider/model/key
/// exactly like `ask`, build context with `walk`+`assemble`, stream the chat
/// and concatenate the answer. Returns `{answer, provider, model, usage,
/// context}` where `context` is a summary, never file contents.
pub(crate) async fn ask_tool(
    app: &AppContext,
    params: AskParams,
    prepared: impl AsyncFnOnce(),
) -> Result<String, String> {
    let config = app.config.clone();
    let question = params.question;
    wit_core::validate_question(&question).map_err(|e| e.to_string())?;
    if usize::from(params.relevant)
        + usize::from(params.content_relevant)
        + usize::from(params.embedding_provider.is_some())
        > 1
    {
        return Err(
            "relevant, content_relevant and embedding_provider are mutually exclusive".into(),
        );
    }
    enum PreparedWalk {
        Plain(wit_core::WalkResult),
        Semantic(wit_core::SemanticInput, wit_core::LocalInference),
    }
    let semantic_question = question.clone();
    let local_tokenizer = params.local_tokenizer;
    let ranking_question = (params.relevant || params.content_relevant).then(|| question.clone());
    // Validate and resolve inputs in the same bounded blocking job as the
    // filesystem walk, so OS keychain and metadata calls cannot block an
    // async worker. Selection errors still precede provider resolution.
    let (provider_id, pcfg, model, key, context, walked) = blocking_job_cancellable(move |cancelled| {
        let selections = validate_selected_paths(&params.paths)?;
        let (provider_id, pcfg) = match params.provider.as_deref() {
            Some(id) => lookup_provider(&config, id),
            None => resolve_provider(&config),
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
        let mut walked = walk_cancellable(&selections, &config.context, cancelled)
            .map_err(|err| err.to_string())?;
        if let Some(question) = ranking_question {
            if params.content_relevant {
                wit_core::prioritize_content(&mut walked, &config.context, &question, cancelled)
                    .map_err(|err| err.to_string())?;
            } else {
                prioritize_paths(&mut walked, &question);
            }
        }
        let walked = if let Some(id)=params.embedding_provider.as_deref() {
            let (_,embedding)=lookup_provider(&config,id).map_err(|e|e.to_string())?;
            let client=wit_core::LocalInference::new(&embedding,&embedding.model).map_err(|e|e.to_string())?;
            let input=wit_core::SemanticInput::prepare(walked,&config.context,&semantic_question,cancelled)
                .map_err(|e|e.to_string())?;
            PreparedWalk::Semantic(input,client)
        } else {PreparedWalk::Plain(walked)};
        Ok((provider_id, pcfg, model, key, config.context.clone(), walked))
    }).await?;
    let walked = match walked {
        PreparedWalk::Plain(walked) => walked,
        PreparedWalk::Semantic(input, client) => {
            input.rank(&client).await.map_err(|e| e.to_string())?
        }
    };
    let window = pcfg.context_window;
    let output = pcfg.max_output_tokens;
    let bundle = blocking_job_cancellable(move |cancelled| {
        assemble_cancellable(&walked, &context, window, output, cancelled)
            .map_err(|e| e.to_string())
    })
    .await?;
    prepared().await;
    let messages = if local_tokenizer {
        let tokenizer = wit_core::LocalInference::new(&pcfg, &model).map_err(|e| e.to_string())?;
        let messages = wit_core::build_messages(&bundle, &question);
        tokenizer
            .check_chat_budget(&messages, window, output)
            .await
            .map_err(|e| e.to_string())?;
        messages
    } else {
        wit_core::checked_opening_messages(&bundle, &question, window, output)
            .map_err(|e| e.to_string())?
    };
    let client = ProviderClient::build(&pcfg, key).map_err(|err| err.to_string())?;
    let client = if local_tokenizer {
        client.with_stream_usage()
    } else {
        client
    };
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
    let key = {
        let cfg = cfg.clone();
        let id = id.clone();
        blocking_job(move || Ok(resolve_key(&cfg, &id).unwrap_or(None))).await?
    };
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

/// Preview the context for the selected paths: the selection manifest
/// (`roots`), per-file include/skip reasons, the tree, byte/token totals and
/// the truncation flag. Never file contents or absolute paths.
pub(crate) fn context_preview_cancellable(
    app: &AppContext,
    params: PreviewParams,
    cancelled: &dyn Fn() -> bool,
) -> Result<String, String> {
    let selections = validate_selected_paths(&params.paths)?;
    let walked = walk_cancellable(&selections, &app.config.context, cancelled)
        .map_err(|err| err.to_string())?;
    // Provider-independent: no context-window budget, only the byte cap.
    let bundle = assemble_cancellable(&walked, &app.config.context, None, 0, cancelled)
        .map_err(|err| err.to_string())?;
    let roots = root_summaries(&walked, &bundle)?;
    serde_json::to_string(&serde_json::json!({
        "roots": roots,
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

/// Use the same locality policy as CLI, desktop and the menu cache.
fn is_local_provider(cfg: &ProviderConfig) -> bool {
    wit_core::is_local_provider(cfg)
}

/// Adapter kind as configured (`openai_compat`, `anthropic`, `gemini`).
fn provider_kind_label(kind: &ProviderKind) -> &'static str {
    match kind {
        ProviderKind::OpenAiCompat => "openai_compat",
        ProviderKind::Anthropic => "anthropic",
        ProviderKind::Gemini => "gemini",
    }
}

/// Validate the selected paths of one tool call before any walk or provider
/// resolution.
///
/// Rules reuse the launch-request contract: at least one path, at most
/// [`MAX_SELECTED_PATHS`] paths, at most [`MAX_SELECTED_PATH_LEN`] UTF-8
/// bytes per path, no NUL bytes, and every path must resolve to a file, a
/// directory or a symlink. A directly selected symlink is allowed; a symlink
/// inside a selected directory (or alongside a usable root) is listed as
/// `skipped: symlink`, while a selection of only symlinks has no usable
/// context, exactly as the CLI behaves. Repeated paths are collapsed (first
/// occurrence wins) after lexical normalization, so one selection cannot
/// multiply a directory walk by repeating the same root in another spelling.
/// Relative paths resolve against the server's working directory, exactly
/// like the CLI.
fn validate_selected_paths(paths: &[String]) -> Result<Vec<PathBuf>, String> {
    if paths.is_empty() {
        return Err("paths must contain at least one file or directory".to_string());
    }
    if paths.len() > MAX_SELECTED_PATHS {
        return Err(format!(
            "too many paths: {} selected, maximum is {MAX_SELECTED_PATHS}",
            paths.len()
        ));
    }
    let aggregate = paths
        .iter()
        .map(String::len)
        .fold(0usize, usize::saturating_add);
    if aggregate as u64 > wit_contract::request::MAX_REQUEST_BYTES {
        return Err(format!(
            "selected paths exceed {} aggregate bytes",
            wit_contract::request::MAX_REQUEST_BYTES
        ));
    }
    let mut selections = Vec::with_capacity(paths.len());
    let mut seen: HashSet<PathBuf> = HashSet::with_capacity(paths.len());
    for raw in paths {
        if raw.is_empty() {
            return Err("path must not be empty".to_string());
        }
        // `String::len` is the UTF-8 byte length, the same unit as the
        // contract cap.
        if raw.len() > MAX_SELECTED_PATH_LEN {
            return Err(format!(
                "path is too long: {} bytes, maximum is {MAX_SELECTED_PATH_LEN}",
                raw.len()
            ));
        }
        if raw.contains('\0') {
            return Err("path must not contain a NUL byte".to_string());
        }
        let path = PathBuf::from(raw);
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) => {
                let kind = metadata.file_type();
                if !(kind.is_file() || kind.is_dir() || kind.is_symlink()) {
                    // Sockets, FIFOs and device nodes are not selections:
                    // walking or reading them can block or never terminate.
                    return Err(format!(
                        "path is not a file or directory: {}",
                        one_line(raw)
                    ));
                }
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(format!("path does not exist: {}", one_line(raw)));
            }
            Err(err) => {
                return Err(format!(
                    "cannot access path {}: {}",
                    one_line(raw),
                    one_line(&err.to_string())
                ));
            }
        }
        if !seen.insert(dedupe_key(&path)) {
            continue;
        }
        selections.push(path);
    }
    Ok(selections)
}

/// Lexical dedupe key for a selected path.
///
/// Makes the path absolute, resolves `.` and `..` components lexically (no
/// filesystem access, so a symlink and its target stay distinct) and
/// case-folds on Windows and macOS, where the default filesystems are
/// case-insensitive. Two spellings of the same root are then walked once.
fn dedupe_key(path: &Path) -> PathBuf {
    let absolute = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    fold_case(normalize_lexically(&absolute))
}

/// Resolve `.` and `..` components without touching the filesystem.
///
/// `..` pops the previous normal component; at a filesystem root it is a
/// no-op (the OS resolves it the same way). Leading `..` components of a
/// still-relative path are preserved, so the fallback key stays honest.
fn normalize_lexically(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => match normalized.components().next_back() {
                Some(Component::Normal(_)) => {
                    normalized.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => normalized.push(component.as_os_str()),
            },
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Case-fold a dedupe key on case-insensitive default filesystems.
#[cfg(any(windows, target_os = "macos"))]
fn fold_case(path: PathBuf) -> PathBuf {
    PathBuf::from(path.to_string_lossy().to_lowercase())
}

/// Case-sensitive filesystems keep the path as-is.
#[cfg(not(any(windows, target_os = "macos")))]
fn fold_case(path: PathBuf) -> PathBuf {
    path
}

/// Render client-supplied text on one line for a tool error.
///
/// Escapes ASCII/C1 controls (`\n`, `\r`, `\t`, every other control as
/// `\u{..}`, which covers the ANSI ESC prefix and DEL) and the common bidi,
/// zero-width and line/paragraph-separator characters, so a crafted path
/// cannot inject extra lines, ANSI sequences or direction overrides into an
/// MCP error. Printable non-ASCII text stays readable.
fn one_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() || is_display_control(ch) => {
                out.push_str(&format!("\\u{{{:x}}}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out
}

/// Format/separator characters that can split a line or spoof direction.
fn is_display_control(ch: char) -> bool {
    matches!(
        ch,
        '\u{2028}'
            | '\u{2029}'
            | '\u{ad}'
            | '\u{200b}'..='\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
    )
}

/// One `- <name> (<kind>)` line of the assembled context's `## Selected`
/// manifest.
#[derive(Debug, PartialEq, Eq)]
struct ManifestRoot {
    /// Root display label: the basename, parent-qualified when basenames
    /// collide, then ` (2)`, ` (3)` on residual collisions.
    name: String,
    /// `file` or `directory` (the manifest keeps the core classification).
    kind: String,
}

/// Selection manifest for the preview: each selected root with the display
/// name the core renderer uses, its kind and the number of walked files
/// attributed to it.
///
/// The names are read back from the `## Selected` section the core renderer
/// produced, so they cannot drift from the `ContextFile::path` prefixes
/// (basename, parent-qualified on collisions, ` (2)` on residual collisions).
/// Only that manifest section is parsed; the rest of the prompt, including
/// every file body, never enters the payload.
fn root_summaries(
    walked: &WalkResult,
    bundle: &ContextBundle,
) -> Result<Vec<serde_json::Value>, String> {
    let manifest = parse_manifest(&bundle.text)?;
    if manifest.len() != walked.roots.len() {
        return Err(format!(
            "internal error: context manifest lists {} roots for {} selected paths",
            manifest.len(),
            walked.roots.len()
        ));
    }
    let mut counts = vec![0usize; walked.roots.len()];
    for attribution in walked.root_attribution().into_iter().flatten() {
        counts[attribution.root] += 1;
    }
    Ok(manifest
        .into_iter()
        .enumerate()
        .map(|(index, root)| {
            serde_json::json!({
                "name": root.name,
                "kind": root.kind,
                "files": counts[index],
            })
        })
        .collect())
}

/// Parse the `## Selected` manifest that starts every assembled context.
///
/// The renderer emits `## Selected\n- <name> (<kind>)\n…\n\n## Tree\n`.
/// Labels are sanitized upstream, so a root name can never contain a raw
/// newline or forge the tree header; the first `\n\n## Tree\n` therefore
/// always ends the manifest.
fn parse_manifest(text: &str) -> Result<Vec<ManifestRoot>, String> {
    let manifest = text
        .split_once("\n\n## Tree\n")
        .map(|(manifest, _)| manifest)
        .ok_or_else(|| "internal error: context bundle has no tree section".to_string())?;
    let mut roots = Vec::new();
    for line in manifest.lines() {
        if line == "## Selected" {
            continue;
        }
        let entry = line
            .strip_prefix("- ")
            .ok_or_else(|| "internal error: malformed context manifest entry".to_string())?;
        let (name, kind) = entry
            .rsplit_once(" (")
            .ok_or_else(|| "internal error: context manifest entry has no root kind".to_string())?;
        let kind = kind.strip_suffix(')').ok_or_else(|| {
            "internal error: context manifest root kind is not closed".to_string()
        })?;
        roots.push(ManifestRoot {
            name: name.to_string(),
            kind: kind.to_string(),
        });
    }
    if roots.is_empty() {
        return Err("internal error: context manifest lists no roots".to_string());
    }
    Ok(roots)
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
    collect_answer_within(client, req, STREAM_TOTAL_TIMEOUT).await
}

/// [`collect_answer`] with an explicit total wall-clock limit.
///
/// Split out so a test can use a short limit instead of waiting 30 minutes.
/// On expiry the stream task is aborted, the receiver is dropped and the call
/// returns a provider error; it never waits for the provider to finish. The
/// final task join is bounded by the same deadline, so a task that closes its
/// channel early and then stalls cannot hold the call past the limit.
async fn collect_answer_within(
    client: ProviderClient,
    req: ChatRequest,
    limit: Duration,
) -> wit_core::Result<(String, Option<Usage>)> {
    let (tx, mut rx) = mpsc::channel::<wit_core::Result<ChatEvent>>(32);
    // Dropping an MCP call (e.g. client cancellation) must abort its
    // provider request even when no further stream events arrive.
    let mut tasks = tokio::task::JoinSet::new();
    tasks.spawn(async move { client.stream_chat(req, tx).await });
    let deadline_at = tokio::time::Instant::now() + limit;
    let deadline = tokio::time::sleep_until(deadline_at);
    tokio::pin!(deadline);
    let mut text = String::new();
    let mut usage = None;
    loop {
        tokio::select! {
            _ = &mut deadline => {
                tasks.shutdown().await;
                return Err(stream_timeout_error(limit));
            }
            event = rx.recv() => {
                let Some(event) = event else { break };
                match event {
                    Ok(event) => absorb(event, &mut text, &mut usage),
                    Err(err) => {
                        // Do not leave a task that reported an error running.
                        tasks.shutdown().await;
                        return Err(err);
                    }
                }
            }
        }
    }
    tokio::select! {
        // A completed task wins a tie with the deadline; the join itself is
        // still bounded, so an early channel close cannot bypass the limit.
        biased;
        result = tasks.join_next() => {
            result
                .ok_or_else(|| WitError::Provider("missing chat task".into()))?
                .map_err(|err| WitError::Provider(format!("chat task failed: {err}")))??;
            Ok((text, usage))
        }
        _ = &mut deadline => {
            tasks.shutdown().await;
            Err(stream_timeout_error(limit))
        }
    }
}

/// Provider error for an expired `wit_ask` stream limit.
fn stream_timeout_error(limit: Duration) -> WitError {
    WitError::Provider(format!(
        "chat stream timed out after {}",
        describe_duration(limit)
    ))
}

/// Human-readable duration for the stream-limit error (`30 minutes`,
/// `1 second`, `200 ms`).
fn describe_duration(limit: Duration) -> String {
    let secs = limit.as_secs();
    if secs >= 60 && secs.is_multiple_of(60) {
        format!("{} minutes", secs / 60)
    } else if secs == 1 {
        "1 second".to_string()
    } else if secs > 0 {
        format!("{secs} seconds")
    } else {
        format!("{} ms", limit.as_millis())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wit_core::{assemble, walk};

    #[tokio::test]
    async fn dropping_mcp_job_signals_running_worker() {
        let (started_tx, started_rx) = tokio::sync::oneshot::channel();
        let (stopped_tx, stopped_rx) = tokio::sync::oneshot::channel();
        let task = tokio::spawn(blocking_job_cancellable(move |cancelled| {
            let _ = started_tx.send(());
            let deadline = std::time::Instant::now() + Duration::from_secs(5);
            while !cancelled() && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            let _ = stopped_tx.send(cancelled());
            Ok(())
        }));
        tokio::time::timeout(Duration::from_secs(5), started_rx)
            .await
            .unwrap()
            .unwrap();
        task.abort();
        let _ = task.await;
        assert!(
            tokio::time::timeout(Duration::from_secs(2), stopped_rx)
                .await
                .unwrap()
                .unwrap()
        );
    }

    #[tokio::test]
    async fn blocking_jobs_are_bounded_under_concurrent_load() {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let mut tasks = tokio::task::JoinSet::new();
        for _ in 0..12 {
            let active = Arc::clone(&active);
            let peak = Arc::clone(&peak);
            tasks.spawn(async move {
                blocking_job(move || {
                    let current = active.fetch_add(1, Ordering::SeqCst) + 1;
                    peak.fetch_max(current, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(20));
                    active.fetch_sub(1, Ordering::SeqCst);
                    Ok(())
                })
                .await
            });
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            let mut completed = 0;
            while let Some(result) = tasks.join_next().await {
                result.unwrap().unwrap();
                completed += 1;
            }
            assert_eq!(completed, 12);
        })
        .await
        .unwrap();
        assert!(peak.load(Ordering::SeqCst) <= MAX_BLOCKING_JOBS);
        assert_eq!(active.load(Ordering::SeqCst), 0);
    }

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

    #[test]
    fn selected_paths_are_capped_and_existence_checked() {
        assert!(
            validate_selected_paths(&[])
                .unwrap_err()
                .contains("at least one"),
            "an empty selection is an input error"
        );

        let too_many = vec!["x".to_string(); MAX_SELECTED_PATHS + 1];
        let error = validate_selected_paths(&too_many).unwrap_err();
        assert!(error.contains("too many paths"), "{error}");
        assert!(error.contains(&MAX_SELECTED_PATHS.to_string()), "{error}");

        let too_long = vec!["a".repeat(MAX_SELECTED_PATH_LEN + 1)];
        let error = validate_selected_paths(&too_long).unwrap_err();
        assert!(error.contains("too long"), "{error}");
        assert!(
            error.contains(&MAX_SELECTED_PATH_LEN.to_string()),
            "{error}"
        );

        let aggregate = vec!["a".repeat(MAX_SELECTED_PATH_LEN); 9];
        let error = validate_selected_paths(&aggregate).unwrap_err();
        assert!(error.contains("aggregate bytes"), "{error}");
        let error = validate_selected_paths(&[String::new()]).unwrap_err();
        assert!(error.contains("must not be empty"), "{error}");

        let error = validate_selected_paths(&["bad\0path".to_string()]).unwrap_err();
        assert!(error.contains("NUL"), "{error}");

        let dir = tempfile::tempdir().unwrap();

        // Exactly the cap is accepted; repeated valid roots collapse to one.
        let at_cap_path = dir.path().to_string_lossy().into_owned();
        let at_cap = vec![at_cap_path; MAX_SELECTED_PATHS];
        let validated = validate_selected_paths(&at_cap).expect("exactly the cap is accepted");
        assert_eq!(validated.len(), 1, "duplicates collapse after validation");

        let missing = dir.path().join("nope.txt");
        let error = validate_selected_paths(&[missing.to_string_lossy().into_owned()]).unwrap_err();
        assert!(error.contains("does not exist"), "{error}");

        // Existing files and directories pass unchanged.
        let file = dir.path().join("a.txt");
        std::fs::write(&file, "hello\n").unwrap();
        let validated = validate_selected_paths(&[
            dir.path().to_string_lossy().into_owned(),
            file.to_string_lossy().into_owned(),
        ])
        .expect("existing selections are valid");
        assert_eq!(validated, vec![dir.path().to_path_buf(), file]);

        // Repeated roots are walked once; the first occurrence wins.
        let twice = validate_selected_paths(&[
            dir.path().to_string_lossy().into_owned(),
            dir.path().to_string_lossy().into_owned(),
        ])
        .expect("duplicate roots are valid");
        assert_eq!(twice, vec![dir.path().to_path_buf()]);
    }

    #[test]
    fn duplicate_roots_collapse_case_and_dot_segments() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("rootA");
        std::fs::create_dir(&root).unwrap();
        let plain = root.to_string_lossy().into_owned();
        let dotted = format!("{plain}/./");
        let parented = format!("{plain}/../rootA");

        let validated = validate_selected_paths(&[plain.clone(), dotted, parented])
            .expect("spellings of the same root are valid");
        assert_eq!(
            validated,
            vec![root.clone()],
            "`.` and `..` spellings must collapse to the first selection"
        );

        #[cfg(any(windows, target_os = "macos"))]
        {
            let upper = plain.to_uppercase();
            if upper != plain {
                let validated = validate_selected_paths(&[plain.clone(), upper])
                    .expect("case variants are valid on a case-insensitive default filesystem");
                assert_eq!(
                    validated,
                    vec![root.clone()],
                    "case variants of the same root must collapse"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn symlink_and_target_stay_distinct_selections() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let validated = validate_selected_paths(&[
            target.to_string_lossy().into_owned(),
            link.to_string_lossy().into_owned(),
        ])
        .expect("a symlink and its target are both valid selections");
        assert_eq!(
            validated,
            vec![target, link],
            "the dedupe key must not resolve symlinks"
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlink_only_selection_is_no_usable_context() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "target\n").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();

        let cfg = wit_core::ContextConfig::default();
        let walked = walk(&[link], &cfg).unwrap();
        assert_eq!(walked.files.len(), 1);
        assert_eq!(walked.files[0].status, wit_core::WalkStatus::Symlink);
        let error = assemble(&walked, &cfg, None, 4_096).unwrap_err();
        assert!(
            matches!(error, WitError::NoUsableContext),
            "a symlink-only selection must have no usable context, got {error}"
        );
    }

    #[test]
    fn tool_error_paths_are_escaped_to_one_line() {
        let rendered = one_line("bad\npath\r\t\u{1b}[31m\u{202e}txt");
        for forbidden in ['\n', '\r', '\t', '\u{1b}', '\u{202e}'] {
            assert!(
                !rendered.contains(forbidden),
                "control {forbidden:?} must be escaped: {rendered:?}"
            );
        }
        assert!(rendered.contains("\\n"), "{rendered:?}");
        assert!(rendered.contains("\\u{1b}"), "{rendered:?}");
        assert!(
            rendered.contains("[31m"),
            "printable text stays: {rendered:?}"
        );

        let error = validate_selected_paths(&["missing\nfile\u{1b}[31m".to_string()]).unwrap_err();
        assert!(!error.contains('\n'), "{error:?}");
        assert!(!error.contains('\u{1b}'), "{error:?}");
        assert!(error.contains("\\n"), "{error:?}");
        assert!(error.contains("\\u{1b}"), "{error:?}");
    }

    #[test]
    fn manifest_parsing_keeps_root_names_and_kinds() {
        let roots = parse_manifest(
            "## Selected\n\
             - a (directory)\n\
             - team/proj (2) (file)\n\
             \n\
             ## Tree\n\
             a/\n\
             \n\
             ## Files\n",
        )
        .expect("a well-formed manifest parses");
        assert_eq!(
            roots,
            vec![
                ManifestRoot {
                    name: "a".to_string(),
                    kind: "directory".to_string(),
                },
                ManifestRoot {
                    name: "team/proj (2)".to_string(),
                    kind: "file".to_string(),
                },
            ]
        );
        assert!(parse_manifest("no manifest here").is_err());
        assert!(parse_manifest("## Selected\n\n## Tree\n").is_err());
    }

    #[test]
    fn preview_roots_match_root_attributed_paths() {
        let dir = tempfile::tempdir().unwrap();
        let root_a = dir.path().join("rootA");
        let root_b = dir.path().join("rootB");
        std::fs::create_dir_all(&root_a).unwrap();
        std::fs::create_dir_all(&root_b).unwrap();
        std::fs::write(root_a.join("index.ts"), "export const a = 1;\n").unwrap();
        std::fs::write(root_b.join("index.ts"), "export const b = 2;\n").unwrap();
        let cfg = wit_core::ContextConfig::default();
        let walked = walk(&[root_a, root_b], &cfg).unwrap();
        let bundle = assemble(&walked, &cfg, None, 4_096).unwrap();

        let paths: Vec<&str> = bundle.files.iter().map(|file| file.path.as_str()).collect();
        assert_eq!(paths, vec!["rootA/index.ts", "rootB/index.ts"]);
        let roots = root_summaries(&walked, &bundle).unwrap();
        assert_eq!(
            roots,
            vec![
                serde_json::json!({"name": "rootA", "kind": "directory", "files": 1}),
                serde_json::json!({"name": "rootB", "kind": "directory", "files": 1}),
            ]
        );
        // The manifest labels are exactly the path prefixes.
        for (root, path) in roots.iter().zip(&paths) {
            let name = root["name"].as_str().unwrap();
            assert_eq!(*path, format!("{name}/index.ts"));
        }
        // Every walked file is attributed to exactly one root.
        let attributed: u64 = roots
            .iter()
            .map(|root| root["files"].as_u64().expect("files count"))
            .sum();
        assert_eq!(attributed as usize, bundle.files.len());
    }

    #[tokio::test]
    async fn stream_deadline_aborts_a_stalled_provider() {
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local address");
        // Accept one connection, read the request, never answer: only the
        // outer stream deadline can end the wait.
        let _server = std::thread::spawn(move || {
            let Ok((mut socket, _)) = listener.accept() else {
                return;
            };
            let mut buffer = [0_u8; 1024];
            loop {
                match std::io::Read::read(&mut socket, &mut buffer) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
            }
        });

        let cfg = ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "stalled".to_string(),
            base_url: format!("http://{address}/v1"),
            model: "m".to_string(),
            api_key: ApiKeySource::None,
            context_window: None,
            max_output_tokens: 8,
            allow_insecure_http: false,
            headers: std::collections::BTreeMap::new(),
        };
        let client = ProviderClient::build(&cfg, None).expect("client builds");
        let req = ChatRequest {
            model: "m".to_string(),
            messages: Vec::new(),
            max_output_tokens: 8,
            reasoning_effort: None,
        };
        let started = std::time::Instant::now();
        let error = tokio::time::timeout(
            Duration::from_secs(10),
            collect_answer_within(client, req, Duration::from_millis(200)),
        )
        .await
        .expect("the stream deadline must not hang the test")
        .expect_err("a stalled stream must hit the total limit");
        assert!(matches!(error, WitError::Provider(_)), "{error}");
        assert!(error.to_string().contains("timed out after"), "{error}");
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the deadline must fire promptly, took {:?}",
            started.elapsed()
        );
    }
}
