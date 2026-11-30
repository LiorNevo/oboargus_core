//! Token estimation, provider usage normalization, and context ceilings.
//!
//! Estimates intentionally err high. The provider's reported usage is the
//! measured anchor; content produced after that anchor is estimated until the
//! next provider response.

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Default share of the window kept free for the reply and maintenance.
pub const DEFAULT_RESERVE_SHARE: f64 = 0.15;
/// Default minimum reserve when the window can afford it.
pub const DEFAULT_RESERVE_MIN_TOKENS: usize = 16_000;
/// Default verbatim tail retained beside a checkpoint.
pub const DEFAULT_KEEP_TOKENS: usize = 15_000;
/// Conservative image token estimate.
pub const IMAGE_TOKEN_ESTIMATE: usize = 1_500;
/// Characters per token used by the high-side text estimate.
const CHARS_PER_TOKEN: f64 = 3.2;
/// Per-message framing overhead.
const MESSAGE_OVERHEAD: usize = 16;

/// A measured-plus-estimated prompt size.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenEstimate {
    /// Provider-reported input/cache/reasoning footprint.
    pub measured: usize,
    /// Estimated content produced since the measured anchor.
    pub estimated: usize,
}

impl TokenEstimate {
    /// Total prompt size.
    pub fn total(self) -> usize {
        self.measured.saturating_add(self.estimated)
    }
}

/// Normalized provider usage.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderUsage {
    /// Uncached input tokens.
    pub input_tokens: usize,
    /// Cached input tokens.
    pub cached_tokens: usize,
    /// Output tokens.
    pub output_tokens: usize,
    /// Reasoning tokens.
    pub reasoning_tokens: usize,
    /// Provider-reported total.
    pub total_tokens: usize,
}

impl ProviderUsage {
    /// Prompt-side footprint.
    ///
    /// OpenAI's `prompt_tokens` already includes cache hits; providers that
    /// report cache separately may report a cache count larger than the
    /// uncached input, so the two are compared instead of added.
    pub fn prompt_tokens(self) -> usize {
        self.input_tokens.max(self.cached_tokens)
    }
}

/// Estimates text at the high side of a typical tokenizer.
pub fn estimate_text(text: &str) -> usize {
    let chars = text.chars().count();
    if chars == 0 {
        return 0;
    }
    ((chars as f64 / CHARS_PER_TOKEN).ceil() as usize).saturating_add(MESSAGE_OVERHEAD)
}

/// Estimates serialized structured content.
pub fn estimate_json(value: &Value) -> usize {
    serde_json::to_string(value)
        .map(|text| estimate_text(&text))
        .unwrap_or(0)
}

/// Estimates one message.
pub fn estimate_message(role: &str, content: &str) -> usize {
    estimate_text(role).saturating_add(estimate_text(content))
}

/// Estimates a list of provider messages.
pub fn estimate_messages(messages: &[Value]) -> usize {
    messages.iter().map(estimate_json).sum()
}

/// Parses an OpenAI-compatible usage object.
pub fn parse_usage(value: &Value) -> Option<ProviderUsage> {
    let usage = value.get("usage").unwrap_or(value);
    let input = token(usage, &["prompt_tokens", "input_tokens"])?;
    let output = token(usage, &["completion_tokens", "output_tokens"]).unwrap_or(0);
    let total = token(usage, &["total_tokens"]).unwrap_or_else(|| input + output);
    let cached = usage
        .get("prompt_tokens_details")
        .and_then(|details| details.get("cached_tokens"))
        .and_then(Value::as_u64)
        .or_else(|| {
            usage
                .get("input_tokens_details")
                .and_then(|details| details.get("cached_tokens"))
                .and_then(Value::as_u64)
        })
        .unwrap_or(0) as usize;
    let reasoning = usage
        .get("completion_tokens_details")
        .and_then(|details| details.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .or_else(|| {
            usage
                .get("output_tokens_details")
                .and_then(|details| details.get("reasoning_tokens"))
                .and_then(Value::as_u64)
        })
        .unwrap_or(0) as usize;
    Some(ProviderUsage {
        input_tokens: input,
        cached_tokens: cached,
        output_tokens: output,
        reasoning_tokens: reasoning,
        total_tokens: total,
    })
}

fn token(value: &Value, keys: &[&str]) -> Option<usize> {
    keys.iter()
        .find_map(|key| value.get(*key).and_then(Value::as_u64))
        .map(|value| value as usize)
}

/// The reserve kept free below the context window.
pub fn reserve_tokens(
    window: usize,
    reserve_share: f64,
    reserve_min: usize,
    answer_tokens: usize,
) -> usize {
    if window == 0 {
        return 0;
    }
    let share = (window as f64 * reserve_share.clamp(0.0, 0.9)).floor() as usize;
    let floor = if window >= reserve_min.saturating_mul(2) {
        reserve_min
    } else {
        0
    };
    share.max(floor).max(answer_tokens).min(window)
}

/// The usable ceiling, or `None` when no window is known.
pub fn context_ceiling(
    window: usize,
    reserve_share: f64,
    reserve_min: usize,
    answer_tokens: usize,
) -> Option<usize> {
    if window == 0 {
        return None;
    }
    Some(
        window
            .saturating_sub(reserve_tokens(
                window,
                reserve_share,
                reserve_min,
                answer_tokens,
            ))
            .max(1),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn text_estimate_is_high_side_and_handles_empty() {
        assert_eq!(estimate_text(""), 0);
        assert!(estimate_text("hello") >= 17);
        assert!(estimate_text(&"a".repeat(320)) >= 100);
    }

    #[test]
    fn usage_normalizes_openai_shapes() {
        let usage = json!({
            "prompt_tokens": 100,
            "completion_tokens": 20,
            "total_tokens": 120,
            "prompt_tokens_details": {"cached_tokens": 40},
            "completion_tokens_details": {"reasoning_tokens": 5}
        });
        let parsed = parse_usage(&usage).expect("usage");
        assert_eq!(parsed.input_tokens, 100);
        assert_eq!(parsed.cached_tokens, 40);
        assert_eq!(parsed.output_tokens, 20);
        assert_eq!(parsed.reasoning_tokens, 5);
        assert_eq!(parsed.prompt_tokens(), 100);
    }

    #[test]
    fn unknown_window_has_no_ceiling() {
        assert_eq!(context_ceiling(0, 0.15, 16_000, 2_048), None);
    }

    #[test]
    fn ceiling_reserves_share_or_floor() {
        assert_eq!(context_ceiling(20_000, 0.15, 16_000, 2_048), Some(17_000));
        assert_eq!(context_ceiling(200_000, 0.15, 16_000, 2_048), Some(170_000));
        assert_eq!(context_ceiling(200_000, 0.0, 16_000, 2_048), Some(184_000));
    }

    #[test]
    fn answer_tokens_are_part_of_the_reserve() {
        assert_eq!(context_ceiling(10_000, 0.01, 16_000, 4_000), Some(6_000));
    }
}
