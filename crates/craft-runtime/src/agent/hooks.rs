//! Optional collaborators of the loop that the composition root may supply.

use std::fmt::Debug;

use async_trait::async_trait;
use craft_domain::entities::{ArtifactRef, TokenUsage};
use craft_domain::ids::{ProviderInvocationId, SessionId};
use craft_domain::names::{ModelId, ProviderId};

/// A known price of one request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Price {
    /// Cost in micro-US-dollars.
    pub cost_micro_usd: u64,
    /// What priced it (recorded as the usage record's `price_source`).
    pub source: String,
}

/// Prices token usage. Without an estimator the cost budget of a session is
/// not enforced (only tokens and duration are), and usage records are
/// **unpriced** (`price_source` absent): a zero cost then means "unknown",
/// never "free".
pub trait CostEstimator: Send + Sync + Debug {
    /// Cost of `usage` in micro-US-dollars.
    fn cost_micro_usd(&self, provider: &ProviderId, model: &ModelId, usage: &TokenUsage) -> u64;

    /// The price of `usage`, or `None` when this estimator has no price for
    /// the model. The default prices every model with
    /// [`cost_micro_usd`](Self::cost_micro_usd) and the source
    /// `cost_estimator`; an estimator backed by a partial price table
    /// overrides it.
    fn price(&self, provider: &ProviderId, model: &ModelId, usage: &TokenUsage) -> Option<Price> {
        Some(Price {
            cost_micro_usd: self.cost_micro_usd(provider, model, usage),
            source: craft_domain::entities::PRICE_SOURCE_COST_ESTIMATOR.to_owned(),
        })
    }
}

/// What a captured payload is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CaptureKind {
    /// The normalized request the loop sent to the provider.
    NormalizedRequest,
    /// The normalized response the loop received.
    NormalizedResponse,
    /// Diagnostic only: the request as the loop saw it (adapter-level wire
    /// payloads are captured by the provider crate's recorder).
    RawRequest,
    /// Diagnostic only: the response as the loop saw it.
    RawResponse,
}

/// Stores provider payloads as artifacts. The loop calls it according to the
/// session's [`CapturePolicy`](craft_domain::entities::CapturePolicy):
///
/// * `Minimal`: never called, no references are recorded;
/// * `Standard`: normalized request and response;
/// * `Diagnostic`: additionally the raw kinds.
///
/// Bodies are redacted before the call. Without a hook no references are
/// recorded at all.
#[async_trait]
pub trait PayloadCapture: Send + Sync + Debug {
    /// Store `body`; `None` means "not stored" (the record simply has no
    /// reference).
    async fn capture(
        &self,
        session: SessionId,
        invocation: ProviderInvocationId,
        kind: CaptureKind,
        body: serde_json::Value,
    ) -> Option<ArtifactRef>;
}
