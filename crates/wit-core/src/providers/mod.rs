//! Provider presets, HTTP layer, model listing and streaming chat.

pub mod anthropic;
mod discovery;
pub mod gemini;
mod http;
mod local_inference;
pub use local_inference::LocalInference;
pub mod models_cache;
pub mod openai;
pub mod preset;
pub mod sse;
pub mod tool_calls;

use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::Result;
use crate::secrets::SecretString;

pub use anthropic::AnthropicProvider;
pub use discovery::{DiscoveredProvider, DiscoveryStatus, discover_local_providers};
pub use gemini::GeminiProvider;
pub use models_cache::{
    CachedModels, MAX_FUTURE_SKEW_SECS, MODELS_CACHE_VERSION, MODELS_TTL_SECS, ModelsCacheFile,
    list_models_cached, model_cache_scope,
};
pub use openai::OpenAiProvider;
pub use preset::{ProviderPreset, preset, presets};
pub use sse::{SseDecoder, SseEvent};

/// A model id as reported by a provider's model-listing endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// Provider-reported model id.
    pub id: String,
    /// Reasoning-effort levels this model accepts, in provider order.
    ///
    /// Values are canonical [`REASONING_EFFORTS`] spellings (lowercase), so
    /// a consumer can map them straight onto a selector. The list comes from
    /// the provider's model metadata when it reports any
    /// (`capabilities.reasoning.effort`, or a `reasoning_efforts` array);
    /// otherwise [`known_reasoning_efforts`] supplies a static fallback for
    /// models known to support levels through a gateway that reports none.
    /// Empty means "no dynamic levels reported": callers keep their own
    /// default ladder and must not invent one.
    pub reasoning_efforts: Vec<String>,
}

/// Role of a single chat message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatRole {
    /// System prompt.
    System,
    /// End-user message.
    User,
    /// Assistant message.
    Assistant,
}

/// One message in a chat request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatMessage {
    /// Message role.
    pub role: ChatRole,
    /// Message text.
    pub content: String,
}

/// Reasoning-effort scale understood by OpenAI-compatible providers.
///
/// Ordered from cheapest to most expensive; [`ChatRequest::reasoning_effort`]
/// carries one of these spellings. Adapters send the value verbatim and
/// leave it out entirely when it is `None` or empty, so a provider that
/// does not know the field keeps working.
pub const REASONING_EFFORTS: [&str; 7] =
    ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// True when `value` is one of [`REASONING_EFFORTS`], ignoring case and
/// surrounding whitespace.
///
/// Callers that accept the value from a user or a UI validate with this
/// before building a [`ChatRequest`]: an unknown effort is a caller error,
/// not something to send to the provider.
#[must_use]
pub fn is_valid_reasoning_effort(value: &str) -> bool {
    let value = value.trim();
    REASONING_EFFORTS
        .iter()
        .any(|effort| value.eq_ignore_ascii_case(effort))
}

/// Static reasoning-effort ladder for models whose gateway reports no
/// metadata in `/models`.
///
/// Some OpenAI-compatible gateways (Transitcard) return model ids only, so
/// the levels the model actually accepts are not discoverable from the
/// listing. For models we know, this returns the levels in
/// [`REASONING_EFFORTS`] order; an unknown model yields an empty list, which
/// means "unknown" — never a guess.
///
/// Matching is prefix-based on the model name after any `vendor/` segment,
/// ignoring case and surrounding whitespace: `glm-5.3` covers
/// `glm-5.3-flash`, `GLM-5.3`, `zai/glm-5.3-flash`.
///
/// | Model family     | Levels |
/// |------------------|--------|
/// | `glm-5.3*`       | all of [`REASONING_EFFORTS`] (`none` … `max`) |
/// | `deepseek-v4.1*` | `low`, `high`, `max` |
#[must_use]
pub fn known_reasoning_efforts(model_id: &str) -> Vec<String> {
    let model_id = model_id.trim().to_ascii_lowercase();
    let name = model_id.rsplit('/').next().unwrap_or(&model_id);
    if name.starts_with("glm-5.3") {
        canonical_reasoning_efforts(REASONING_EFFORTS)
    } else if name.starts_with("deepseek-v4.1") {
        canonical_reasoning_efforts(["low", "high", "max"])
    } else {
        Vec::new()
    }
}

/// Canonical, deduplicated effort list for provider-reported values.
///
/// Keeps only entries that name a [`REASONING_EFFORTS`] level (case and
/// surrounding whitespace ignored), rewrites them to the canonical lowercase
/// spelling and orders them as the ladder does (cheapest → most expensive),
/// so a UI selector never renders a descending or provider-scrambled order.
/// Invalid and duplicate entries are dropped rather than failing the
/// listing: a model with a typo in one level still reports the others.
pub(crate) fn canonical_reasoning_efforts<'a, I>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = &'a str>,
{
    let mut efforts: Vec<String> = Vec::new();
    for value in values {
        let value = value.trim();
        let Some(canonical) = REASONING_EFFORTS
            .iter()
            .find(|effort| value.eq_ignore_ascii_case(effort))
        else {
            continue;
        };
        if !efforts.iter().any(|seen| seen == canonical) {
            efforts.push((*canonical).to_string());
        }
    }
    efforts.sort_by_key(|effort| {
        REASONING_EFFORTS
            .iter()
            .position(|known| known == effort)
            .unwrap_or(REASONING_EFFORTS.len())
    });
    efforts
}

/// Input to [`ProviderClient::stream_chat`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRequest {
    /// Model id to use.
    pub model: String,
    /// Conversation messages.
    pub messages: Vec<ChatMessage>,
    /// Cap on generated tokens.
    pub max_output_tokens: u32,
    /// Provider hint for how much reasoning work to spend on the turn
    /// (e.g. `none`, `low`, `high`); one of [`REASONING_EFFORTS`].
    ///
    /// `None` (or an empty string) omits the field from the request, which
    /// keeps the provider/model default. Only the OpenAI-compatible adapter
    /// sends it; Anthropic and Gemini ignore it.
    pub reasoning_effort: Option<String>,
}

/// Token usage reported when a stream finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Usage {
    /// Prompt tokens consumed.
    pub input_tokens: Option<u32>,
    /// Completion tokens produced.
    pub output_tokens: Option<u32>,
}

/// One event on a chat stream.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatEvent {
    /// A slice of generated answer text.
    Delta(String),
    /// A slice of provider reasoning/thinking text.
    ///
    /// This is the model's chain-of-thought style scratch output (e.g.
    /// OpenAI-compatible `delta.reasoning_content`), never part of the
    /// answer: consumers must not print it as the reply or store it in
    /// conversation history.
    Reasoning(String),
    /// The stream finished, optionally with usage.
    Done {
        /// Token usage, when the provider reported it.
        usage: Option<Usage>,
    },
}

/// True for self-hosted providers: a loopback base-url host.
///
/// Config validation only allows plain HTTP for loopback hosts, so any
/// loopback base URL is a local server that needs no API key. This is the
/// shared policy behind keyless-local handling in the CLI, the menu cache
/// and the desktop backend.
#[must_use]
pub fn is_local_provider(cfg: &ProviderConfig) -> bool {
    let Ok(url) = url::Url::parse(&cfg.base_url) else {
        return false;
    };
    matches!(url.scheme(), "http" | "https")
        && matches!(url.host_str(), Some("localhost" | "127.0.0.1" | "[::1]"))
}

/// Client for a configured provider.
#[derive(Debug, Clone)]
pub enum ProviderClient {
    /// OpenAI-compatible (`openai_compat`) provider.
    OpenAi(OpenAiProvider),
    /// Anthropic (`anthropic`) provider.
    Anthropic(AnthropicProvider),
    /// Gemini (`gemini`) provider.
    Gemini(GeminiProvider),
}

impl From<OpenAiProvider> for ProviderClient {
    fn from(value: OpenAiProvider) -> Self {
        Self::OpenAi(value)
    }
}
impl ProviderClient {
    pub async fn tool_round(
        &self,
        dialogue: &mut tool_calls::ToolDialogue,
    ) -> Result<tool_calls::ToolRound> {
        match self {
            Self::OpenAi(p) => p.tool_round(dialogue).await,
            Self::Anthropic(p) => p.tool_round(dialogue).await,
            Self::Gemini(p) => p.tool_round(dialogue).await,
        }
    }

    /// Build a client for `cfg`, using the already-resolved `key`.
    pub fn build(cfg: &ProviderConfig, key: Option<SecretString>) -> Result<Self> {
        match cfg.kind {
            ProviderKind::OpenAiCompat => Ok(Self::OpenAi(OpenAiProvider::new(cfg, key)?)),
            ProviderKind::Anthropic => Ok(Self::Anthropic(AnthropicProvider::new(cfg, key)?)),
            ProviderKind::Gemini => Ok(Self::Gemini(GeminiProvider::new(cfg, key)?)),
        }
    }

    /// Request usage from an explicitly compatible OpenAI streaming server.
    /// Default adapters preserve their existing request shape.
    pub fn with_stream_usage(mut self) -> Self {
        if let Self::OpenAi(provider) = &mut self {
            provider.enable_stream_usage();
        }
        self
    }

    /// List the models available from this provider.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        match self {
            Self::OpenAi(provider) => provider.list_models().await,
            Self::Anthropic(provider) => provider.list_models().await,
            Self::Gemini(provider) => provider.list_models().await,
        }
    }

    /// Stream a chat completion, dispatching to the provider adapter.
    pub async fn stream_chat(
        &self,
        req: ChatRequest,
        tx: mpsc::Sender<Result<ChatEvent>>,
    ) -> Result<()> {
        match self {
            Self::OpenAi(provider) => provider.stream_chat(req, tx).await,
            Self::Anthropic(provider) => provider.stream_chat(req, tx).await,
            Self::Gemini(provider) => provider.stream_chat(req, tx).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn provider_with(base_url: &str) -> ProviderConfig {
        ProviderConfig {
            kind: ProviderKind::OpenAiCompat,
            label: "test".to_string(),
            base_url: base_url.to_string(),
            model: "m".to_string(),
            api_key: crate::config::ApiKeySource::None,
            context_window: None,
            max_output_tokens: 8,
            allow_insecure_http: false,
            headers: std::collections::BTreeMap::new(),
        }
    }

    #[test]
    fn reasoning_efforts_are_validated_case_insensitively() {
        for effort in REASONING_EFFORTS {
            assert!(is_valid_reasoning_effort(effort), "{effort}");
            assert!(
                is_valid_reasoning_effort(&effort.to_uppercase()),
                "{effort}"
            );
            assert!(
                is_valid_reasoning_effort(&format!("  {effort}  ")),
                "{effort}"
            );
        }
        for effort in ["", "turbo", "highest", "xh"] {
            assert!(!is_valid_reasoning_effort(effort), "{effort}");
        }
    }

    #[test]
    fn known_reasoning_efforts_follow_the_model_family() {
        let all: Vec<String> = REASONING_EFFORTS
            .iter()
            .map(|effort| (*effort).to_string())
            .collect();
        for id in [
            "glm-5.3-flash",
            "GLM-5.3",
            "zai/glm-5.3-flash",
            "  glm-5.3-flash  ",
        ] {
            assert_eq!(known_reasoning_efforts(id), all, "{id}");
        }
        for id in ["deepseek-v4.1-flash", "opencode-go/deepseek-v4.1-flash"] {
            assert_eq!(known_reasoning_efforts(id), ["low", "high", "max"], "{id}");
        }
        for id in ["gpt-5", "glm-4.6", "deepseek-v3", "", "  "] {
            assert!(
                known_reasoning_efforts(id).is_empty(),
                "{id} must stay unknown"
            );
        }
    }

    #[test]
    fn canonical_efforts_filter_dedupe_and_follow_the_ladder() {
        assert_eq!(
            canonical_reasoning_efforts(["High", "low", "high", "max", "turbo"]),
            // Canonical casing, duplicates/unknowns dropped, ladder order.
            ["low", "high", "max"]
        );
        assert_eq!(
            canonical_reasoning_efforts(REASONING_EFFORTS),
            REASONING_EFFORTS.map(str::to_string)
        );
        assert!(canonical_reasoning_efforts(["turbo"]).is_empty());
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
}
