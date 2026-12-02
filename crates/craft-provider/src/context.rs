//! Per-call context: cancellation, deadline, correlation and routing hints.

use std::time::Duration;

use craft_domain::names::{ModelId, ProviderId};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

/// A provider (and optionally model) selected at some routing level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderBinding {
    /// Provider to use.
    pub provider: ProviderId,
    /// Model override for this level.
    pub model: Option<ModelId>,
}

impl ProviderBinding {
    /// Binds a provider without a model override.
    #[must_use]
    pub fn new(provider: ProviderId) -> Self {
        Self {
            provider,
            model: None,
        }
    }

    /// Adds a model override.
    #[must_use]
    pub fn with_model(mut self, model: ModelId) -> Self {
        self.model = Some(model);
        self
    }
}

/// Routing hints, resolved by the router in precedence order
/// `model_override` (for the model only) > `agent` > `session` > `project` > the
/// router default. Plain adapters ignore them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RouteHints {
    /// Per-agent binding (highest precedence).
    pub agent: Option<ProviderBinding>,
    /// Per-session binding.
    pub session: Option<ProviderBinding>,
    /// Per-project binding.
    pub project: Option<ProviderBinding>,
    /// Overrides the model regardless of which level selected the provider.
    pub model_override: Option<ModelId>,
}

/// Cancellation, deadline, correlation and routing information for one call.
///
/// Cloning is cheap; clones share the cancellation token.
#[derive(Debug, Clone)]
pub struct CallContext {
    /// Cancelling this aborts the call and drops its connection.
    pub cancel: CancellationToken,
    /// Absolute deadline for the whole call (including retries in the router).
    pub deadline: Option<Instant>,
    /// Id of the provider invocation (PRD 04 `ProviderInvocationId`), if the
    /// caller records invocations.
    pub invocation_id: Option<String>,
    /// Correlation id for logs.
    pub correlation_id: Option<String>,
    /// Trace id for distributed tracing.
    pub trace_id: Option<String>,
    /// 1-based attempt number; set by the router so adapters and transports can log it.
    pub attempt: u32,
    /// Routing hints.
    pub route: RouteHints,
}

impl Default for CallContext {
    fn default() -> Self {
        Self::new()
    }
}

impl CallContext {
    /// A context with a fresh cancellation token, no deadline and no hints.
    #[must_use]
    pub fn new() -> Self {
        Self::with_cancel(CancellationToken::new())
    }

    /// A context bound to an existing cancellation token.
    #[must_use]
    pub fn with_cancel(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            deadline: None,
            invocation_id: None,
            correlation_id: None,
            trace_id: None,
            attempt: 1,
            route: RouteHints::default(),
        }
    }

    /// Sets the deadline `timeout` from now.
    #[must_use]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.deadline = Some(Instant::now() + timeout);
        self
    }

    /// Sets an absolute deadline.
    #[must_use]
    pub fn with_deadline(mut self, deadline: Instant) -> Self {
        self.deadline = Some(deadline);
        self
    }

    /// Sets the correlation id.
    #[must_use]
    pub fn with_correlation_id(mut self, id: impl Into<String>) -> Self {
        self.correlation_id = Some(id.into());
        self
    }

    /// Sets the invocation id.
    #[must_use]
    pub fn with_invocation_id(mut self, id: impl Into<String>) -> Self {
        self.invocation_id = Some(id.into());
        self
    }

    /// Sets the trace id.
    #[must_use]
    pub fn with_trace_id(mut self, id: impl Into<String>) -> Self {
        self.trace_id = Some(id.into());
        self
    }

    /// Sets the routing hints.
    #[must_use]
    pub fn with_route(mut self, route: RouteHints) -> Self {
        self.route = route;
        self
    }

    /// Time left until the deadline (`None` without one; zero when expired).
    #[must_use]
    pub fn remaining(&self) -> Option<Duration> {
        self.deadline
            .map(|d| d.saturating_duration_since(Instant::now()))
    }

    /// A copy whose token is a child of this one, so it can be cancelled
    /// independently (for example by dropping a stream) without cancelling the caller.
    #[must_use]
    pub fn child(&self) -> Self {
        let mut c = self.clone();
        c.cancel = self.cancel.child_token();
        c
    }

    /// `Err(Cancelled)` or `Err(Timeout)` when the call should not proceed.
    ///
    /// # Errors
    /// Cancellation or an expired deadline.
    pub fn check(&self) -> Result<(), crate::ProviderError> {
        if self.cancel.is_cancelled() {
            return Err(crate::ProviderError::cancelled());
        }
        if self.remaining() == Some(Duration::ZERO) {
            return Err(crate::ProviderError::timeout("call deadline exceeded"));
        }
        Ok(())
    }
}
