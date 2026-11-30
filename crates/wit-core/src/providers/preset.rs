//! Built-in provider presets.

use crate::config::ProviderKind;

/// A built-in provider preset.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderPreset {
    /// Stable preset id (e.g. `"openai"`).
    pub id: &'static str,
    /// Human-readable label.
    pub label: &'static str,
    /// Adapter kind this preset uses.
    pub kind: ProviderKind,
    /// Base URL including the API version segment (`""` for `custom`).
    pub base_url: &'static str,
    /// True for loopback presets that need no key.
    pub local: bool,
    /// Conventional env var holding the key (`None` for local/custom).
    pub key_env: Option<&'static str>,
    /// Default context window.
    pub context_window: u32,
    /// Default cap on generated tokens.
    pub max_output_tokens: u32,
}

/// Default context window for hosted presets.
const HOSTED_WINDOW: u32 = 128_000;
/// Default context window for local presets.
const LOCAL_WINDOW: u32 = 32_768;
/// Default cap on generated tokens for every preset.
const DEFAULT_MAX_OUTPUT: u32 = 4096;

/// All built-in presets.
static PRESETS: &[ProviderPreset] = &[
    ProviderPreset {
        id: "openai",
        label: "OpenAI",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://api.openai.com/v1",
        local: false,
        key_env: Some("OPENAI_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "anthropic",
        label: "Anthropic",
        kind: ProviderKind::Anthropic,
        base_url: "https://api.anthropic.com/v1",
        local: false,
        key_env: Some("ANTHROPIC_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "gemini",
        label: "Google Gemini",
        kind: ProviderKind::Gemini,
        base_url: "https://generativelanguage.googleapis.com/v1beta",
        local: false,
        key_env: Some("GEMINI_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "openrouter",
        label: "OpenRouter",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://openrouter.ai/api/v1",
        local: false,
        key_env: Some("OPENROUTER_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "groq",
        label: "Groq",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://api.groq.com/openai/v1",
        local: false,
        key_env: Some("GROQ_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "mistral",
        label: "Mistral",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://api.mistral.ai/v1",
        local: false,
        key_env: Some("MISTRAL_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "deepseek",
        label: "DeepSeek",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://api.deepseek.com/v1",
        local: false,
        key_env: Some("DEEPSEEK_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "xai",
        label: "xAI",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://api.x.ai/v1",
        local: false,
        key_env: Some("XAI_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "together",
        label: "Together",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://api.together.xyz/v1",
        local: false,
        key_env: Some("TOGETHER_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "fireworks",
        label: "Fireworks",
        kind: ProviderKind::OpenAiCompat,
        base_url: "https://api.fireworks.ai/inference/v1",
        local: false,
        key_env: Some("FIREWORKS_API_KEY"),
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "ollama",
        label: "Ollama",
        kind: ProviderKind::OpenAiCompat,
        base_url: "http://127.0.0.1:11434/v1",
        local: true,
        key_env: None,
        context_window: LOCAL_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "lm-studio",
        label: "LM Studio",
        kind: ProviderKind::OpenAiCompat,
        base_url: "http://127.0.0.1:1234/v1",
        local: true,
        key_env: None,
        context_window: LOCAL_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "vllm",
        label: "vLLM",
        kind: ProviderKind::OpenAiCompat,
        base_url: "http://127.0.0.1:8000/v1",
        local: true,
        key_env: None,
        context_window: LOCAL_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "llama-cpp",
        label: "llama.cpp server",
        kind: ProviderKind::OpenAiCompat,
        base_url: "http://127.0.0.1:8080/v1",
        local: true,
        key_env: None,
        context_window: LOCAL_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
    ProviderPreset {
        id: "custom",
        label: "Custom OpenAI-compatible",
        kind: ProviderKind::OpenAiCompat,
        base_url: "",
        local: false,
        key_env: None,
        context_window: HOSTED_WINDOW,
        max_output_tokens: DEFAULT_MAX_OUTPUT,
    },
];

/// All built-in presets.
pub fn presets() -> &'static [ProviderPreset] {
    PRESETS
}

/// Look up a preset by id.
pub fn preset(id: &str) -> Option<&'static ProviderPreset> {
    PRESETS.iter().find(|p| p.id == id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn presets_cover_hosted_local_and_custom() {
        let ids: Vec<_> = presets().iter().map(|p| p.id).collect();
        for id in [
            "openai",
            "anthropic",
            "gemini",
            "openrouter",
            "ollama",
            "lm-studio",
            "vllm",
            "custom",
        ] {
            assert!(ids.contains(&id), "missing preset {id}");
        }
        assert!(preset("ollama").unwrap().local);
        assert!(!preset("openai").unwrap().local);
    }
}
