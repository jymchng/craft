//! Server metrics on top of the `craft-observability` registry.
//!
//! The observability catalog describes session/worker/provider/tool metrics;
//! the server adds the request-path series below. Labels are bounded sets
//! (method names are the closed protocol registry, `status` is `ok` or an
//! error kind, `transport` is one of five values); identifiers such as session
//! or client ids are never labels.

use std::time::Duration;

use craft_observability::metrics::{MetricDef, MetricKind, MetricsRegistry, catalog};

const LATENCY: &[f64] = catalog::LATENCY_BUCKETS;

/// Requests handled, by method and outcome.
pub const REQUESTS_TOTAL: MetricDef = MetricDef {
    name: "craft_server_requests_total",
    help: "JSON-RPC requests handled, by method and status (ok or error kind)",
    kind: MetricKind::Counter,
    labels: &["method", "status"],
    buckets: &[],
};
/// Request latency, by method.
pub const REQUEST_DURATION_SECONDS: MetricDef = MetricDef {
    name: "craft_server_request_duration_seconds",
    help: "JSON-RPC request handling latency in seconds, by method",
    kind: MetricKind::Histogram,
    labels: &["method"],
    buckets: LATENCY,
};
/// Open connections, by transport.
pub const ACTIVE_CONNECTIONS: MetricDef = MetricDef {
    name: "craft_server_active_connections",
    help: "Currently open client connections, by transport",
    kind: MetricKind::Gauge,
    labels: &["transport"],
    buckets: &[],
};
/// Connections accepted since start.
pub const CONNECTIONS_TOTAL: MetricDef = MetricDef {
    name: "craft_server_connections_total",
    help: "Client connections accepted, by transport",
    kind: MetricKind::Counter,
    labels: &["transport"],
    buckets: &[],
};
/// Failed authentications, by coarse reason.
pub const AUTH_FAILURES_TOTAL: MetricDef = MetricDef {
    name: "craft_server_auth_failures_total",
    help: "Failed authentication attempts, by reason",
    kind: MetricKind::Counter,
    labels: &["reason"],
    buckets: &[],
};
/// Active event subscriptions.
pub const SUBSCRIPTIONS_ACTIVE: MetricDef = MetricDef {
    name: "craft_server_subscriptions_active",
    help: "Active session event subscriptions",
    kind: MetricKind::Gauge,
    labels: &[],
    buckets: &[],
};
/// Events waiting in a subscription buffer when a batch is written.
pub const SUBSCRIPTION_BACKLOG_EVENTS: MetricDef = MetricDef {
    name: "craft_server_subscription_backlog_events",
    help: "Events buffered for a subscriber when a batch was written (consumer lag)",
    kind: MetricKind::Histogram,
    labels: &[],
    buckets: &[0.0, 1.0, 2.0, 5.0, 10.0, 25.0, 50.0, 100.0, 250.0, 500.0],
};
/// Event batches delivered.
pub const EVENT_BATCHES_TOTAL: MetricDef = MetricDef {
    name: "craft_server_event_batches_total",
    help: "event.notify batches written to subscribers, by phase",
    kind: MetricKind::Counter,
    labels: &["phase"],
    buckets: &[],
};
/// Subscriptions ended because the consumer was too slow.
pub const SLOW_CONSUMERS_TOTAL: MetricDef = MetricDef {
    name: "craft_server_slow_consumers_total",
    help: "Subscriptions or connections terminated because the client could not keep up",
    kind: MetricKind::Counter,
    labels: &["kind"],
    buckets: &[],
};
/// Ephemeral stream updates, by what happened to them at the bridge.
pub const STREAM_UPDATES_TOTAL: MetricDef = MetricDef {
    name: "craft_server_stream_updates_total",
    help: "Ephemeral stream updates handled by subscription bridges, by outcome (sent, dropped_slow_consumer, dropped_filtered, dropped_unrepresentable)",
    kind: MetricKind::Counter,
    labels: &["outcome"],
    buckets: &[],
};
/// Rejected frames, by reason.
pub const REJECTED_FRAMES_TOTAL: MetricDef = MetricDef {
    name: "craft_server_rejected_frames_total",
    help: "Inbound frames rejected before dispatch, by reason",
    kind: MetricKind::Counter,
    labels: &["reason"],
    buckets: &[],
};

const ALL: &[&MetricDef] = &[
    &REQUESTS_TOTAL,
    &REQUEST_DURATION_SECONDS,
    &ACTIVE_CONNECTIONS,
    &CONNECTIONS_TOTAL,
    &AUTH_FAILURES_TOTAL,
    &SUBSCRIPTIONS_ACTIVE,
    &SUBSCRIPTION_BACKLOG_EVENTS,
    &EVENT_BATCHES_TOTAL,
    &SLOW_CONSUMERS_TOTAL,
    &STREAM_UPDATES_TOTAL,
    &REJECTED_FRAMES_TOTAL,
];

/// Handle to the registry with typed recording helpers. Recording never
/// fails the request path: registry errors are ignored (they only occur on
/// series overflow, which the registry itself counts).
#[derive(Debug, Clone)]
pub struct ServerMetrics {
    registry: MetricsRegistry,
}

impl ServerMetrics {
    /// Registers the server metrics in `registry`.
    #[must_use]
    pub fn new(registry: MetricsRegistry) -> Self {
        for def in ALL {
            if let Err(e) = registry.register(def) {
                tracing::error!(metric = def.name, error = %e, "invalid server metric definition");
            }
        }
        Self { registry }
    }

    /// The underlying registry (rendered by `GET /metrics`).
    #[must_use]
    pub fn registry(&self) -> &MetricsRegistry {
        &self.registry
    }

    /// Records one handled request.
    pub fn request(&self, method: &str, status: &str, elapsed: Duration) {
        if let Ok(c) = self.registry.counter(&REQUESTS_TOTAL, &[method, status]) {
            c.inc();
        }
        if let Ok(h) = self
            .registry
            .histogram(&REQUEST_DURATION_SECONDS, &[method])
        {
            h.observe_duration(elapsed);
        }
    }

    /// A connection opened.
    pub fn connection_opened(&self, transport: &str) {
        if let Ok(g) = self.registry.gauge(&ACTIVE_CONNECTIONS, &[transport]) {
            g.inc();
        }
        if let Ok(c) = self.registry.counter(&CONNECTIONS_TOTAL, &[transport]) {
            c.inc();
        }
    }

    /// A connection closed.
    pub fn connection_closed(&self, transport: &str) {
        if let Ok(g) = self.registry.gauge(&ACTIVE_CONNECTIONS, &[transport]) {
            g.dec();
        }
    }

    /// Open connections of a transport (for tests and `system.info`).
    #[must_use]
    pub fn active_connections(&self, transport: &str) -> f64 {
        self.registry
            .gauge(&ACTIVE_CONNECTIONS, &[transport])
            .map_or(0.0, |g| g.get())
    }

    /// A failed authentication.
    pub fn auth_failure(&self, reason: &str) {
        if let Ok(c) = self.registry.counter(&AUTH_FAILURES_TOTAL, &[reason]) {
            c.inc();
        }
    }

    /// A subscription started (`+1`) or ended (`-1`).
    pub fn subscription_delta(&self, delta: i8) {
        if let Ok(g) = self.registry.gauge(&SUBSCRIPTIONS_ACTIVE, &[]) {
            if delta >= 0 {
                g.inc();
            } else {
                g.dec();
            }
        }
    }

    /// Consumer lag (buffered events) observed when a batch is written.
    #[allow(clippy::cast_precision_loss)]
    pub fn subscription_backlog(&self, buffered: usize) {
        if let Ok(h) = self.registry.histogram(&SUBSCRIPTION_BACKLOG_EVENTS, &[]) {
            h.observe(buffered as f64);
        }
    }

    /// One batch written.
    pub fn event_batch(&self, phase: &str) {
        if let Ok(c) = self.registry.counter(&EVENT_BATCHES_TOTAL, &[phase]) {
            c.inc();
        }
    }

    /// A slow consumer was cut off.
    pub fn slow_consumer(&self, kind: &str) {
        if let Ok(c) = self.registry.counter(&SLOW_CONSUMERS_TOTAL, &[kind]) {
            c.inc();
        }
    }

    /// `count` stream updates met `outcome` (`sent`, `dropped_slow_consumer`,
    /// `dropped_filtered`, `dropped_unrepresentable`).
    pub fn stream_updates(&self, outcome: &str, count: usize) {
        if count == 0 {
            return;
        }
        if let Ok(c) = self.registry.counter(&STREAM_UPDATES_TOTAL, &[outcome]) {
            #[allow(clippy::cast_precision_loss)]
            c.inc_by(count as f64);
        }
    }

    /// A frame was rejected before dispatch.
    pub fn rejected_frame(&self, reason: &str) {
        if let Ok(c) = self.registry.counter(&REJECTED_FRAMES_TOTAL, &[reason]) {
            c.inc();
        }
    }
}
