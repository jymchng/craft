//! Optional collaborators of the loop that the composition root may supply.

use std::fmt::Debug;

use async_trait::async_trait;
use craft_domain::entities::{ArtifactRef, TokenUsage};
use craft_domain::ids::{ProviderInvocationId, SessionId};
use craft_domain::names::{ModelId, ProviderId};

/// Prices token usage. Without an estimator the cost budget of a session is
/// not enforced (only tokens and duration are).
pub trait CostEstimator: Send + Sync + Debug {
    /// Cost of `usage` in micro-US-dollars.
    fn cost_micro_usd(&self, provider: &ProviderId, model: &ModelId, usage: &TokenUsage) -> u64;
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
