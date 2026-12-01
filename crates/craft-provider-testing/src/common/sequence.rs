//! Ordered response lists.
//!
//! # Selection semantics
//!
//! A [`ResponseSequence`] is consumed **FIFO, one response per matched request**. The
//! mock engine assigns responses inside one short critical section in request-arrival
//! order (see [`MockEngine`](crate::common::MockEngine)), so under concurrency every
//! response is handed out exactly once and which caller receives which response is
//! decided by lock-acquisition order, never by timing of the response itself.
//!
//! What happens after the last response is the [`OnExhausted`] policy.

use super::response::ResponseSpec;

/// What a [`ResponseSequence`] does once every response has been handed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OnExhausted {
    /// Further matching requests fail with
    /// [`MockError::SequenceExhausted`](crate::common::MockError::SequenceExhausted)
    /// (strict mode) or get the fallback response (permissive mode). The default.
    #[default]
    Error,
    /// Keep returning the last response.
    RepeatLast,
}

/// An ordered list of responses with an exhaustion policy.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::{OnExhausted, ResponseSequence, ResponseSpec};
/// use serde_json::json;
///
/// let seq = ResponseSequence::new([
///     ResponseSpec::json(429, json!({"error": "slow down"})),
///     ResponseSpec::json(200, json!({"ok": true})),
/// ]);
/// assert_eq!(seq.select(0).and_then(|r| r.status()), Some(429));
/// assert_eq!(seq.select(1).and_then(|r| r.status()), Some(200));
/// assert!(seq.select(2).is_none());
///
/// let sticky = seq.on_exhausted(OnExhausted::RepeatLast);
/// assert_eq!(sticky.select(7).and_then(|r| r.status()), Some(200));
/// ```
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResponseSequence {
    items: Vec<ResponseSpec>,
    on_exhausted: OnExhausted,
}

impl ResponseSequence {
    /// A sequence of `items` with the [`OnExhausted::Error`] policy.
    #[must_use]
    pub fn new(items: impl IntoIterator<Item = ResponseSpec>) -> Self {
        Self {
            items: items.into_iter().collect(),
            on_exhausted: OnExhausted::Error,
        }
    }

    /// Sets the exhaustion policy.
    #[must_use]
    pub fn on_exhausted(mut self, policy: OnExhausted) -> Self {
        self.on_exhausted = policy;
        self
    }

    /// Appends a response.
    #[must_use]
    pub fn then(mut self, item: ResponseSpec) -> Self {
        self.items.push(item);
        self
    }

    /// Number of responses.
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Whether the sequence has no responses.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The exhaustion policy.
    #[must_use]
    pub fn policy(&self) -> OnExhausted {
        self.on_exhausted
    }

    /// The response for the `cursor`-th request (zero-based), or `None` when exhausted
    /// under [`OnExhausted::Error`] (or when the sequence is empty).
    #[must_use]
    pub fn select(&self, cursor: usize) -> Option<&ResponseSpec> {
        match self.on_exhausted {
            OnExhausted::Error => self.items.get(cursor),
            OnExhausted::RepeatLast => self.items.get(cursor).or_else(|| self.items.last()),
        }
    }

    pub(crate) fn map(mut self, f: impl Fn(ResponseSpec) -> ResponseSpec) -> Self {
        self.items = self.items.into_iter().map(f).collect();
        self
    }
}
