//! Supervisor metrics, backed by the `craft-observability` catalog.
//!
//! Metrics are best effort and never required for correctness: without a
//! registry every method is a no-op.

use std::fmt;

use craft_observability::{Counter, Gauge, Histogram, MetricsRegistry, metric_catalog as cat};

/// Handles of the metrics the supervisor updates.
#[derive(Clone, Default)]
pub struct SupervisorMetrics {
    inner: Option<Handles>,
    registry: Option<MetricsRegistry>,
}

#[derive(Clone)]
struct Handles {
    workers_active: Gauge,
    sessions_active: Gauge,
    sessions_queued: Gauge,
    heartbeat_failures: Counter,
    queue_latency: Histogram,
    execution_duration: Histogram,
}

impl fmt::Debug for SupervisorMetrics {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SupervisorMetrics")
            .field("enabled", &self.inner.is_some())
            .finish()
    }
}

impl SupervisorMetrics {
    /// Metrics that go nowhere.
    #[must_use]
    pub fn disabled() -> Self {
        Self::default()
    }

    /// Register against `registry` (which should hold the catalog).
    #[must_use]
    pub fn new(registry: &MetricsRegistry) -> Self {
        let handles = (|| {
            Some(Handles {
                workers_active: registry.gauge(&cat::WORKERS_ACTIVE, &[]).ok()?,
                sessions_active: registry.gauge(&cat::SESSIONS_ACTIVE, &[]).ok()?,
                sessions_queued: registry.gauge(&cat::SESSIONS_QUEUED, &[]).ok()?,
                heartbeat_failures: registry.counter(&cat::HEARTBEAT_FAILURES_TOTAL, &[]).ok()?,
                queue_latency: registry.histogram(&cat::QUEUE_LATENCY_SECONDS, &[]).ok()?,
                execution_duration: registry
                    .histogram(&cat::RUNTIME_EXECUTION_DURATION_SECONDS, &[])
                    .ok()?,
            })
        })();
        Self {
            inner: handles,
            registry: Some(registry.clone()),
        }
    }

    pub(crate) fn set_workers(&self, n: usize) {
        if let Some(h) = &self.inner {
            h.workers_active.set(n as f64);
        }
    }

    pub(crate) fn set_active(&self, n: usize) {
        if let Some(h) = &self.inner {
            h.sessions_active.set(n as f64);
        }
    }

    pub(crate) fn set_queued(&self, n: usize) {
        if let Some(h) = &self.inner {
            h.sessions_queued.set(n as f64);
        }
    }

    pub(crate) fn heartbeat_failure(&self) {
        if let Some(h) = &self.inner {
            h.heartbeat_failures.inc();
        }
    }

    pub(crate) fn queue_latency(&self, seconds: f64) {
        if let Some(h) = &self.inner {
            h.queue_latency.observe(seconds.max(0.0));
        }
    }

    pub(crate) fn execution_duration(&self, seconds: f64) {
        if let Some(h) = &self.inner {
            h.execution_duration.observe(seconds.max(0.0));
        }
    }

    pub(crate) fn worker_restart(&self, reason: &str) {
        if let Some(r) = &self.registry
            && let Ok(c) = r.counter(&cat::WORKER_RESTARTS_TOTAL, &[reason])
        {
            c.inc();
        }
    }

    pub(crate) fn recovery(&self, outcome: &str) {
        if let Some(r) = &self.registry
            && let Ok(c) = r.counter(&cat::RUNTIME_RECOVERIES_TOTAL, &[outcome])
        {
            c.inc();
        }
    }
}
