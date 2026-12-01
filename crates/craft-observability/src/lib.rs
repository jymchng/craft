//! Observability and resilience primitives for craft (PRD sections 21.4, 22, 24).
//!
//! * [`init_tracing`] installs a `tracing` subscriber (pretty / compact / JSON,
//!   env-filter, optional rolling file) whose output is passed through the
//!   [`Redactor`].
//! * [`Redactor`] and [`Secret`] keep credentials out of logs and events.
//! * [`MetricsRegistry`] is a dependency-free metrics registry with a Prometheus
//!   text renderer and the PRD 22.2 metrics pre-declared in [`metrics::catalog`].
//! * [`resilience`] provides [`RetryPolicy`] / [`retry_async`] and
//!   [`CircuitBreaker`] with injectable clock and randomness.
//! * [`LogContext`] and [`craft_span!`] define the structured-field convention.
//!
//! The crate holds no global state other than the process-wide tracing
//! subscriber, which `init_tracing` installs explicitly.

pub mod fields;
pub mod logging;
pub mod metrics;
pub mod redaction;
pub mod resilience;
mod secret;

pub use fields::{
    COMPONENT, CONVENTIONAL_FIELDS, CORRELATION_ID, LogContext, OPERATION, RUNTIME_ID, SESSION_ID,
    TURN_ID, WORKER_ID,
};
pub use logging::{
    InitOptions, RedactingMakeWriter, RedactingWriter, TracingGuard, TracingInitError,
    build_subscriber, init_tracing, init_tracing_with,
};
pub use metrics::{
    Counter, Gauge, Histogram, MetricDef, MetricKind, MetricsError, MetricsRegistry,
    catalog as metric_catalog,
};
pub use redaction::{REDACTED, RedactionError, Redactor, is_sensitive_key};
pub use resilience::{
    CircuitBreaker, CircuitError, CircuitOpen, CircuitState, Clock, FixedJitter, Idempotency,
    JitterSource, ManualClock, Permit, RetryBudget, RetryDecision, RetryError, RetryPolicy,
    SplitMix64, SystemClock, retry_async,
};
pub use secret::Secret;
