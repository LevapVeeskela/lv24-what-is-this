#![forbid(unsafe_code)]

//! Core library for What Is This?.

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod chat;
pub mod config;
pub mod context;
pub mod error;
pub mod locale;
pub mod managed_mcp;
pub mod managed_voice;
pub mod mcp_elicitation;
pub mod mcp_host;
pub mod mcp_oauth;
pub mod mcp_oauth_authorization;
pub mod mcp_oauth_coordinator;
pub mod mcp_oauth_discovery;
pub mod mcp_oauth_loopback;
pub mod mcp_oauth_metadata;
pub mod mcp_oauth_tokens;
pub mod mcp_result;
pub mod menu;
pub mod paths;
pub mod providers;
pub mod searxng;
pub mod secrets;
pub mod voice;

pub use chat::{
    ChatProjection, ChatSession, CompactProjection, MAX_QUESTION_BYTES, SYSTEM_PROMPT,
    build_messages, checked_opening_messages, project_chat_turn, project_chat_turn_compact,
    validate_question,
};
pub use config::{
    ApiKeySource, Config, ContextConfig, LoadedConfig, MenuConfig, ProviderConfig, ProviderKind,
    UiConfig, UpdateConfig,
};
pub use context::{
    ContentIndex, ContextBundle, ContextFile, ContextFileStatus, IndexStats, SemanticInput,
    SkipReason, WalkResult, WalkStatus, WalkedFile, assemble, assemble_cancellable,
    effective_byte_budget, effective_token_budget, estimate_tokens, prioritize_content,
    prioritize_paths, walk, walk_cancellable,
};
pub use error::{Result, WitError};
pub use locale::{SUPPORTED_LOCALES, resolve_locale, system_locale};
pub use menu::{
    MENU_CACHE_VERSION, MenuCache, MenuProvider, MenuTitleSet, MenuTitles, build_menu_cache,
    default_titles, key_presence, write_menu_cache,
};
pub use paths::AppPaths;
pub use providers::{
    AnthropicProvider, CachedModels, ChatEvent, ChatMessage, ChatRequest, ChatRole,
    DiscoveredProvider, DiscoveryStatus, GeminiProvider, LocalInference, MAX_FUTURE_SKEW_SECS,
    MODELS_CACHE_VERSION, MODELS_TTL_SECS, ModelInfo, ModelsCacheFile, OpenAiProvider,
    ProviderClient, ProviderPreset, REASONING_EFFORTS, SseDecoder, SseEvent, Usage,
    discover_local_providers, is_local_provider, is_valid_reasoning_effort,
    known_reasoning_efforts, list_models_cached, preset, presets,
};
pub use secrets::{
    KEYRING_SERVICE, KeyringStore, MemoryStore, SecretStore, SecretString, resolve_api_key,
};
