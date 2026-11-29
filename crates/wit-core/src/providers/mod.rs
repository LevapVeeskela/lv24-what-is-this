//! Provider presets, HTTP layer, model listing and streaming chat.

pub mod anthropic;
mod http;
pub mod openai;
pub mod preset;
pub mod sse;

use tokio::sync::mpsc;

use crate::config::{ProviderConfig, ProviderKind};
use crate::error::{Result, WitError};
use crate::secrets::SecretString;

pub use anthropic::AnthropicProvider;
pub use openai::OpenAiProvider;
pub use preset::{ProviderPreset, preset, presets};
pub use sse::{SseDecoder, SseEvent};

/// A model id as reported by a provider's model-listing endpoint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelInfo {
    /// Provider-reported model id.
    pub id: String,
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

/// Input to [`ProviderClient::stream_chat`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatRequest {
    /// Model id to use.
    pub model: String,
    /// Conversation messages.
    pub messages: Vec<ChatMessage>,
    /// Cap on generated tokens.
    pub max_output_tokens: u32,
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
    /// A slice of generated text.
    Delta(String),
    /// The stream finished, optionally with usage.
    Done {
        /// Token usage, when the provider reported it.
        usage: Option<Usage>,
    },
}

/// Client for a configured provider.
///
/// OpenAI-compatible and Anthropic adapters exist; only `Gemini` still
/// reports "adapter not implemented".
#[derive(Debug, Clone)]
pub enum ProviderClient {
    /// OpenAI-compatible (`openai_compat`) provider.
    OpenAi(OpenAiProvider),
    /// Anthropic (`anthropic`) provider.
    Anthropic(AnthropicProvider),
}

impl ProviderClient {
    /// Build a client for `cfg`. Returns
    /// `WitError::Provider("adapter not implemented")` for kinds whose
    /// adapter does not exist yet (Gemini).
    pub fn build(cfg: &ProviderConfig, key: Option<SecretString>) -> Result<Self> {
        match cfg.kind {
            ProviderKind::OpenAiCompat => Ok(Self::OpenAi(OpenAiProvider::new(cfg, key)?)),
            ProviderKind::Anthropic => Ok(Self::Anthropic(AnthropicProvider::new(cfg, key)?)),
            ProviderKind::Gemini => Err(WitError::Provider("adapter not implemented".to_string())),
        }
    }

    /// List the models available from this provider.
    pub async fn list_models(&self) -> Result<Vec<ModelInfo>> {
        match self {
            Self::OpenAi(provider) => provider.list_models().await,
            Self::Anthropic(provider) => provider.list_models().await,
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
        }
    }
}
