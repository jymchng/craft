//! Token counting (PRD 01 §11.5).
//!
//! Counting is pluggable. The provider-reported usage is the source of truth
//! *after* a call; before a call the engine needs an estimate. The default is
//! the `chars / 4` heuristic, wrapped by a [`CalibratedCounter`] that learns the
//! ratio between estimate and provider-reported input tokens.

use std::fmt::Debug;
use std::sync::Mutex;

use craft_provider::{ContentBlock, Message, ToolDefinition};

/// Fixed cost assumed for an image block (providers bill images by size; the
/// engine has no pixel data, so it reserves a conservative constant).
pub const IMAGE_TOKEN_ESTIMATE: u64 = 1_000;

/// Per-message framing overhead (role markers, separators).
pub const MESSAGE_OVERHEAD_TOKENS: u64 = 4;

/// Counts tokens for model input. Implementations must be deterministic for a
/// given internal state and monotonic in the input length.
pub trait TokenCounter: Send + Sync + Debug {
    /// Tokens of a plain string.
    fn count_text(&self, text: &str) -> u64;

    /// Tokens of one content block.
    fn count_block(&self, block: &ContentBlock) -> u64 {
        match block {
            ContentBlock::Text { text } => self.count_text(text),
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => self
                .count_text(id)
                .saturating_add(self.count_text(name))
                .saturating_add(self.count_text(&arguments.to_string()))
                .saturating_add(MESSAGE_OVERHEAD_TOKENS),
            ContentBlock::ToolResult { id, content, .. } => self
                .count_text(id)
                .saturating_add(self.count_text(content))
                .saturating_add(MESSAGE_OVERHEAD_TOKENS),
            ContentBlock::Image { .. } => IMAGE_TOKEN_ESTIMATE,
            ContentBlock::Reasoning { text, .. } => self.count_text(text),
        }
    }

    /// Tokens of one message.
    fn count_message(&self, message: &Message) -> u64 {
        message
            .content
            .iter()
            .fold(MESSAGE_OVERHEAD_TOKENS, |acc, b| {
                acc.saturating_add(self.count_block(b))
            })
    }

    /// Tokens of a message list.
    fn count_messages(&self, messages: &[Message]) -> u64 {
        messages
            .iter()
            .fold(0u64, |acc, m| acc.saturating_add(self.count_message(m)))
    }

    /// Tokens of the tool definitions sent with a request.
    fn count_tools(&self, tools: &[ToolDefinition]) -> u64 {
        tools.iter().fold(0u64, |acc, t| {
            acc.saturating_add(self.count_text(&t.name))
                .saturating_add(self.count_text(&t.description))
                .saturating_add(self.count_text(&t.parameters.to_string()))
                .saturating_add(MESSAGE_OVERHEAD_TOKENS)
        })
    }

    /// Feed back an observation: the engine estimated `estimated_input` tokens
    /// and the provider reported `reported_input`. Counters that calibrate
    /// override this; the default ignores it.
    fn observe(&self, _estimated_input: u64, _reported_input: u64) {}
}

/// The `chars / 4` estimator (rounded up).
#[derive(Debug, Clone, Copy)]
pub struct EstimatingCounter {
    chars_per_token: u64,
}

impl Default for EstimatingCounter {
    fn default() -> Self {
        Self { chars_per_token: 4 }
    }
}

impl EstimatingCounter {
    /// An estimator with a custom ratio (clamped to at least 1).
    #[must_use]
    pub fn with_chars_per_token(chars_per_token: u64) -> Self {
        Self {
            chars_per_token: chars_per_token.max(1),
        }
    }
}

impl TokenCounter for EstimatingCounter {
    fn count_text(&self, text: &str) -> u64 {
        let chars = u64::try_from(text.chars().count()).unwrap_or(u64::MAX);
        chars.div_ceil(self.chars_per_token)
    }
}

/// Wraps another counter and scales its results by the observed ratio between
/// provider-reported and estimated input tokens (exponential moving average,
/// clamped to `[0.25, 4.0]` so one outlier cannot wreck the budget).
#[derive(Debug)]
pub struct CalibratedCounter<C> {
    inner: C,
    scale: Mutex<f64>,
}

impl<C: TokenCounter> CalibratedCounter<C> {
    /// Wrap `inner` with a neutral scale of 1.0.
    pub fn new(inner: C) -> Self {
        Self {
            inner,
            scale: Mutex::new(1.0),
        }
    }

    /// The current scale factor.
    pub fn scale(&self) -> f64 {
        *self
            .scale
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

impl<C: TokenCounter> TokenCounter for CalibratedCounter<C> {
    fn count_text(&self, text: &str) -> u64 {
        let raw = self.inner.count_text(text);
        scale_up(raw, self.scale())
    }

    fn observe(&self, estimated_input: u64, reported_input: u64) {
        if estimated_input == 0 || reported_input == 0 {
            return;
        }
        // `estimated_input` was produced with the *current* scale, so divide
        // it out to compare the raw estimate against the provider.
        let mut guard = self
            .scale
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let raw_estimate = (estimated_input as f64) / *guard;
        if !raw_estimate.is_finite() || raw_estimate <= 0.0 {
            return;
        }
        let observed = (reported_input as f64) / raw_estimate;
        let next = 0.7 * *guard + 0.3 * observed;
        *guard = next.clamp(0.25, 4.0);
    }
}

fn scale_up(raw: u64, scale: f64) -> u64 {
    let scaled = (raw as f64 * scale).ceil();
    if scaled.is_finite() && scaled >= 0.0 {
        // Truncation is intended: `scaled` is a non-negative finite whole number.
        scaled as u64
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn char_over_four_rounds_up() {
        let c = EstimatingCounter::default();
        assert_eq!(c.count_text(""), 0);
        assert_eq!(c.count_text("a"), 1);
        assert_eq!(c.count_text("abcd"), 1);
        assert_eq!(c.count_text("abcde"), 2);
        // Multi-byte characters count as one character each.
        assert_eq!(c.count_text("ééééé"), 2);
    }

    #[test]
    fn message_counting_includes_overhead_and_blocks() {
        let c = EstimatingCounter::default();
        let m = Message::user("abcdefgh");
        assert_eq!(c.count_message(&m), MESSAGE_OVERHEAD_TOKENS + 2);
        assert_eq!(
            c.count_messages(&[m.clone(), m]),
            2 * (MESSAGE_OVERHEAD_TOKENS + 2)
        );
    }

    #[test]
    fn calibration_moves_toward_observation_and_is_clamped() {
        let c = CalibratedCounter::new(EstimatingCounter::default());
        assert!((c.scale() - 1.0).abs() < f64::EPSILON);
        // Provider reports twice what we estimated.
        c.observe(100, 200);
        assert!(c.scale() > 1.0);
        for _ in 0..100 {
            c.observe(100, 100_000);
        }
        assert!(c.scale() <= 4.0 + f64::EPSILON);
        for _ in 0..200 {
            c.observe(1_000_000, 1);
        }
        assert!(c.scale() >= 0.25 - f64::EPSILON);
        // Zero observations are ignored.
        let before = c.scale();
        c.observe(0, 10);
        c.observe(10, 0);
        assert!((c.scale() - before).abs() < f64::EPSILON);
    }

    proptest! {
        #[test]
        fn counting_is_monotonic_and_deterministic(a in ".{0,200}", b in ".{0,200}") {
            let c = EstimatingCounter::default();
            let joined = format!("{a}{b}");
            prop_assert!(c.count_text(&joined) >= c.count_text(&a));
            prop_assert_eq!(c.count_text(&joined), c.count_text(&joined));
        }
    }
}
