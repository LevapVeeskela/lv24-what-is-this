//! Token-aware byte budgets and token estimates for prompt assembly.

use crate::ContextConfig;

/// Tokens reserved for the system prompt and framing.
const RESERVE_TOKENS: u32 = 1024;

/// Conservative bytes-per-token estimate (covers code and Cyrillic).
const BYTES_PER_TOKEN: usize = 3;

/// Effective byte budget for the assembled prompt.
///
/// `(context_window - max_output_tokens - 1024) * 3`, computed with
/// saturating subtraction and capped by `cfg.max_total_bytes`. Without a
/// known `context_window` only the byte cap applies. The result may be zero,
/// in which case the caller still renders the tree but no file contents.
pub fn effective_byte_budget(
    cfg: &ContextConfig,
    context_window: Option<u32>,
    max_output_tokens: u32,
) -> usize {
    context_window
        .map(|window| {
            window
                .saturating_sub(max_output_tokens)
                .saturating_sub(RESERVE_TOKENS) as usize
                * BYTES_PER_TOKEN
        })
        .map_or(cfg.max_total_bytes, |budget| {
            budget.min(cfg.max_total_bytes)
        })
}

/// Conservative token estimate for a byte count: `ceil(bytes / 3)`.
pub fn estimate_tokens(bytes: usize) -> usize {
    bytes.div_ceil(BYTES_PER_TOKEN)
}

#[cfg(test)]
mod tests {
    use super::*;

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
    fn token_estimate_is_conservative() {
        assert_eq!(estimate_tokens(0), 0);
        assert_eq!(estimate_tokens(1), 1);
        assert_eq!(estimate_tokens(3), 1);
        assert_eq!(estimate_tokens(4), 2);
    }
}
