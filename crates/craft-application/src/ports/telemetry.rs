//! Best-effort operational telemetry.
//!
//! Telemetry is **never required for correctness** (PRD 04 §4.3). It is the
//! boundary class opposite to durable events:
//!
//! * [`TelemetrySink::record`] is synchronous, non-blocking and infallible. It
//!   may drop. A slow or dead exporter must never slow the agent down, fail a
//!   turn or fill memory.
//! * Buffers are **bounded**; overflow drops the *newest* record and counts it
//!   ([`TelemetrySink::dropped`]). Durable events are never routed here.
//! * Labels must be low-cardinality: never put session, turn, event or trace
//!   ids in `labels` (use [`TelemetryRecord::trace`] for correlation).
//! * Callers must have redacted secrets before recording; the optional
//!   `observability` feature provides a [`RedactingTelemetrySink`] that does it
//!   once more at the boundary.

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::trace::{SpanId, TraceId};
use tokio::sync::mpsc;

/// What kind of measurement a record is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TelemetryKind {
    /// Monotonic count increment.
    Counter,
    /// Point-in-time level.
    Gauge,
    /// One observation of a distribution (latency, size).
    Histogram,
    /// A finished span (name = operation, value = duration in milliseconds).
    Span,
    /// A structured log line (message in `attributes["message"]`).
    Log,
}

/// One telemetry observation.
#[derive(Debug, Clone, PartialEq)]
pub struct TelemetryRecord {
    /// Metric/span/log name, e.g. `craft_provider_latency_ms`.
    pub name: String,
    /// Kind.
    pub kind: TelemetryKind,
    /// Value (count, level, observation or duration).
    pub value: f64,
    /// Low-cardinality dimensions (provider, model, outcome, ...).
    pub labels: Vec<(String, String)>,
    /// High-cardinality or free-form attributes; exporters may drop them.
    pub attributes: Vec<(String, String)>,
    /// Trace correlation.
    pub trace: Option<(TraceId, SpanId)>,
    /// When it was observed.
    pub at: DateTime<Utc>,
}

impl TelemetryRecord {
    /// A record with no labels, attributes or trace.
    pub fn new(
        name: impl Into<String>,
        kind: TelemetryKind,
        value: f64,
        at: DateTime<Utc>,
    ) -> Self {
        Self {
            name: name.into(),
            kind,
            value,
            labels: Vec::new(),
            attributes: Vec::new(),
            trace: None,
            at,
        }
    }

    /// Add a label.
    #[must_use]
    pub fn label(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.labels.push((key.into(), value.into()));
        self
    }

    /// Add an attribute.
    #[must_use]
    pub fn attribute(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.attributes.push((key.into(), value.into()));
        self
    }

    /// Attach trace context.
    #[must_use]
    pub fn with_trace(mut self, trace: TraceId, span: SpanId) -> Self {
        self.trace = Some((trace, span));
        self
    }
}

/// Destination of telemetry records. See the module documentation for the
/// contract (non-blocking, infallible, bounded, lossy).
#[async_trait]
pub trait TelemetrySink: Send + Sync {
    /// Record an observation. Must not block and must not panic.
    fn record(&self, record: TelemetryRecord);

    /// Number of records dropped so far (overflow or exporter failure).
    fn dropped(&self) -> u64 {
        0
    }

    /// Try to deliver buffered records within `deadline`; best effort.
    async fn flush(&self, _deadline: std::time::Duration) {}
}

/// Discards everything.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoopTelemetrySink;

#[async_trait]
impl TelemetrySink for NoopTelemetrySink {
    fn record(&self, _record: TelemetryRecord) {}
}

/// A bounded in-process buffer: `record` never blocks, a full buffer drops the
/// new record and bumps a counter. The consumer end is handed to whatever
/// exports the records.
#[derive(Debug, Clone)]
pub struct BoundedTelemetrySink {
    tx: mpsc::Sender<TelemetryRecord>,
    dropped: Arc<AtomicU64>,
}

impl BoundedTelemetrySink {
    /// Create a sink with room for `capacity` records (at least 1) and the
    /// receiver the exporter drains.
    #[must_use]
    pub fn new(capacity: usize) -> (Self, mpsc::Receiver<TelemetryRecord>) {
        let (tx, rx) = mpsc::channel(capacity.max(1));
        (
            Self {
                tx,
                dropped: Arc::new(AtomicU64::new(0)),
            },
            rx,
        )
    }
}

#[async_trait]
impl TelemetrySink for BoundedTelemetrySink {
    fn record(&self, record: TelemetryRecord) {
        if self.tx.try_send(record).is_err() {
            // Full or closed: telemetry is lossy by design.
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Redacts secrets from labels and attributes before forwarding to `inner`.
#[cfg(feature = "observability")]
#[derive(Debug)]
pub struct RedactingTelemetrySink<S> {
    inner: S,
    redactor: craft_observability::Redactor,
}

#[cfg(feature = "observability")]
impl<S: TelemetrySink> RedactingTelemetrySink<S> {
    /// Wrap `inner`.
    pub fn new(inner: S, redactor: craft_observability::Redactor) -> Self {
        Self { inner, redactor }
    }

    fn scrub(&self, pairs: Vec<(String, String)>) -> Vec<(String, String)> {
        pairs
            .into_iter()
            .map(|(k, v)| {
                let v = if craft_observability::is_sensitive_key(&k) {
                    craft_observability::REDACTED.to_owned()
                } else {
                    self.redactor.redact_str(&v).into_owned()
                };
                (k, v)
            })
            .collect()
    }
}

#[cfg(feature = "observability")]
#[async_trait]
impl<S: TelemetrySink> TelemetrySink for RedactingTelemetrySink<S> {
    fn record(&self, mut record: TelemetryRecord) {
        record.labels = self.scrub(std::mem::take(&mut record.labels));
        record.attributes = self.scrub(std::mem::take(&mut record.attributes));
        self.inner.record(record);
    }

    fn dropped(&self) -> u64 {
        self.inner.dropped()
    }

    async fn flush(&self, deadline: std::time::Duration) {
        self.inner.flush(deadline).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::clock::test_epoch;

    fn rec() -> TelemetryRecord {
        TelemetryRecord::new("m", TelemetryKind::Counter, 1.0, test_epoch()).label("provider", "x")
    }

    #[test]
    fn bounded_sink_drops_instead_of_blocking() {
        let (sink, mut rx) = BoundedTelemetrySink::new(2);
        for _ in 0..5 {
            sink.record(rec());
        }
        assert_eq!(sink.dropped(), 3);
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_ok());
        assert!(rx.try_recv().is_err());
        // Draining frees room again.
        sink.record(rec());
        assert!(rx.try_recv().is_ok());
    }

    #[test]
    fn closed_receiver_counts_as_dropped_not_as_error() {
        let (sink, rx) = BoundedTelemetrySink::new(1);
        drop(rx);
        sink.record(rec());
        assert_eq!(sink.dropped(), 1);
    }

    #[tokio::test]
    async fn noop_sink_accepts_everything() {
        let s = NoopTelemetrySink;
        s.record(rec());
        assert_eq!(s.dropped(), 0);
        s.flush(std::time::Duration::from_millis(1)).await;
    }

    #[test]
    fn builders() {
        let r = rec()
            .attribute("a", "b")
            .with_trace(TraceId::new(), SpanId::new());
        assert_eq!(r.labels.len(), 1);
        assert_eq!(r.attributes.len(), 1);
        assert!(r.trace.is_some());
    }
}
