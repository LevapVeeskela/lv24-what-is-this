//! Token-aware byte budgets and token estimates for prompt assembly.

use crate::ContextConfig;

/// Tokens reserved for the system prompt and framing.
const RESERVE_TOKENS: u32 = 1024;

/// Conservative bytes-per-token estimate (covers code and Cyrillic).
const BYTES_PER_TOKEN: usize = 3;

/// Effective token budget for the assembled prompt.
///
/// The provider-derived budget is
/// `context_window - max_output_tokens - 1024` (saturating); the optional
/// user cap [`ContextConfig::max_context_tokens`] is applied on top as a
/// `min`, so it can only tighten the budget and never widen it. Without a
/// known `context_window` the user cap is the only token limit; with
/// neither, there is no token limit and `None` is returned.
pub fn effective_token_budget(
    cfg: &ContextConfig,
    context_window: Option<u32>,
    max_output_tokens: u32,
) -> Option<u32> {
    let provider = context_window.map(|window| {
        window
            .saturating_sub(max_output_tokens)
            .saturating_sub(RESERVE_TOKENS)
    });
    match (provider, cfg.max_context_tokens) {
        (Some(provider), Some(user)) => Some(provider.min(user)),
        (Some(provider), None) => Some(provider),
        (None, user) => user,
    }
}

/// Effective byte budget for the assembled prompt.
///
/// [`effective_token_budget`] converted with [`BYTES_PER_TOKEN`], then capped
/// by `cfg.max_total_bytes`. Without any token limit only the byte cap
/// applies. The result may be zero, in which case the caller still renders
/// the tree but no file contents.
pub fn effective_byte_budget(
    cfg: &ContextConfig,
    context_window: Option<u32>,
    max_output_tokens: u32,
) -> usize {
    effective_token_budget(cfg, context_window, max_output_tokens).map_or(
        cfg.max_total_bytes,
        |tokens| {
            (tokens as usize)
                .saturating_mul(BYTES_PER_TOKEN)
                .min(cfg.max_total_bytes)
        },
    )
}

/// Conservative token estimate for a byte count: `ceil(bytes / 3)`.
pub fn estimate_tokens(bytes: usize) -> usize {
    bytes.div_ceil(BYTES_PER_TOKEN)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn capped(tokens: u32) -> ContextConfig {
        ContextConfig {
            max_context_tokens: Some(tokens),
            ..ContextConfig::default()
        }
    }

    #[test]
    fn token_budget_wins_over_the_byte_cap() {
        let cfg = ContextConfig::default();
        assert_eq!(
            effective_byte_budget(&cfg, Some(32_768), 4_096),
            (32_768 - 4_096 - 1_024) * 3
        );
        assert_eq!(
            effective_byte_budget(&cfg, Some(8_000), 4_096),
            (8_000 - 4_096 - 1_024) * 3
        );
        assert_eq!(
            effective_byte_budget(&cfg, None, 4_096),
            cfg.max_total_bytes
        );
        assert_eq!(effective_byte_budget(&cfg, Some(1_000), 4_096), 0);
    }

    #[test]
    fn user_cap_smaller_than_the_provider_window_wins() {
        let cfg = capped(8_192);
        assert_eq!(
            effective_token_budget(&cfg, Some(128_000), 4_096),
            Some(8_192)
        );
        assert_eq!(effective_byte_budget(&cfg, Some(128_000), 4_096), 8_192 * 3);
        // The cap also applies when the provider window is unknown.
        assert_eq!(effective_token_budget(&cfg, None, 4_096), Some(8_192));
        assert_eq!(effective_byte_budget(&cfg, None, 4_096), 8_192 * 3);
    }

    #[test]
    fn user_cap_larger_than_the_provider_window_does_not_raise_the_budget() {
        let cfg = capped(1_000_000);
        assert_eq!(
            effective_token_budget(&cfg, Some(32_768), 4_096),
            Some(32_768 - 4_096 - 1_024)
        );
        assert_eq!(
            effective_byte_budget(&cfg, Some(32_768), 4_096),
            (32_768 - 4_096 - 1_024) * 3
        );
        // The byte cap still wins over a huge token budget.
        assert_eq!(
            effective_byte_budget(&cfg, Some(u32::MAX), 4_096),
            cfg.max_total_bytes
        );
    }

    #[test]
    fn absent_user_cap_keeps_the_provider_derived_budget() {
        let cfg = ContextConfig::default();
        assert_eq!(
            effective_token_budget(&cfg, Some(32_768), 4_096),
            Some(32_768 - 4_096 - 1_024)
        );
        assert_eq!(effective_token_budget(&cfg, None, 4_096), None);
        assert_eq!(
            effective_byte_budget(&cfg, None, 4_096),
            cfg.max_total_bytes
        );
    }

    #[test]
    fn user_cap_is_clamped_by_the_byte_cap() {
        let cfg = capped(1_000_000);
        assert_eq!(
            effective_byte_budget(&cfg, None, 4_096),
            cfg.max_total_bytes
        );
    }

    #[test]
    fn token_estimate_is_conservative() {
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
        assert_eq!(estimate_tokens(3), 1);
        assert_eq!(estimate_tokens(4), 2);
    }
}
