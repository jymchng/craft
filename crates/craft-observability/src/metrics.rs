//! Lightweight in-process metrics registry with a Prometheus text renderer.
//!
//! Counters, gauges and histograms are lock-free on the hot path (atomics);
//! the registry takes a read lock to find a series and a write lock only to
//! create one. Handles ([`Counter`], [`Gauge`], [`Histogram`]) are cheap to
//! clone and should be cached by callers on hot paths.
//!
//! The PRD 22.2 metrics are pre-declared in [`catalog`]. There is no global
//! registry: the daemon creates one [`MetricsRegistry`] and shares it.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

/// Maximum number of distinct label sets per metric. Further label sets get a
/// detached handle (updates are accepted but not exported) and increment the
/// overflow counter, bounding memory use under hostile or buggy labels.
pub const MAX_SERIES_PER_METRIC: usize = 10_000;

/// Metric type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetricKind {
    /// Monotonically increasing value.
    Counter,
    /// Value that can go up and down.
    Gauge,
    /// Distribution over fixed buckets.
    Histogram,
}

impl MetricKind {
    fn as_str(self) -> &'static str {
        match self {
            MetricKind::Counter => "counter",
            MetricKind::Gauge => "gauge",
            MetricKind::Histogram => "histogram",
        }
    }
}

/// Static description of a metric.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MetricDef {
    /// Metric name (`craft_..._total` for counters).
    pub name: &'static str,
    /// One-line help text.
    pub help: &'static str,
    /// Metric type.
    pub kind: MetricKind,
    /// Label names, in render order.
    pub labels: &'static [&'static str],
    /// Histogram upper bounds (ascending); empty for other kinds.
    pub buckets: &'static [f64],
}

/// Errors from the registry.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum MetricsError {
    /// Name is not a valid Prometheus metric name.
    #[error("invalid metric name `{0}`")]
    InvalidName(String),
    /// A label name is invalid, duplicated or reserved.
    #[error("invalid label name `{label}` on metric `{metric}`")]
    InvalidLabel {
        /// Metric.
        metric: String,
        /// Label.
        label: String,
    },
    /// Histogram buckets are empty, unsorted or non-finite.
    #[error("invalid histogram buckets for `{0}`")]
    InvalidBuckets(String),
    /// The metric exists with a different definition.
    #[error("metric `{0}` is already registered with a different definition")]
    Conflict(String),
    /// Wrong metric kind requested for a registered name.
    #[error("metric `{name}` is a {actual}, not a {requested}")]
    KindMismatch {
        /// Metric.
        name: String,
        /// Registered kind.
        actual: &'static str,
        /// Requested kind.
        requested: &'static str,
    },
    /// Wrong number of label values.
    #[error("metric `{name}` expects {expected} label value(s), got {got}")]
    LabelArity {
        /// Metric.
        name: String,
        /// Expected count.
        expected: usize,
        /// Provided count.
        got: usize,
    },
}

/// f64 stored in an atomic via its bit pattern.
#[derive(Debug, Default)]
struct AtomicF64(AtomicU64);

impl AtomicF64 {
    fn get(&self) -> f64 {
        f64::from_bits(self.0.load(Ordering::Relaxed))
    }
    fn set(&self, v: f64) {
        self.0.store(v.to_bits(), Ordering::Relaxed);
    }
    fn add(&self, v: f64) {
        // `fetch_update` retries the CAS until it succeeds; the closure always
        // returns `Some`, so the result cannot be an error.
        let _ = self
            .0
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |bits| {
                Some((f64::from_bits(bits) + v).to_bits())
            });
    }
}

/// A monotonically increasing counter.
#[derive(Debug, Clone, Default)]
pub struct Counter(Arc<AtomicF64>);

impl Counter {
    /// Adds one.
    pub fn inc(&self) {
        self.0.add(1.0);
    }
    /// Adds `v`; negative, NaN and infinite values are ignored.
    pub fn inc_by(&self, v: f64) {
        if v.is_finite() && v >= 0.0 {
            self.0.add(v);
        }
    }
    /// Current value.
    pub fn get(&self) -> f64 {
        self.0.get()
    }
}

/// A gauge.
#[derive(Debug, Clone, Default)]
pub struct Gauge(Arc<AtomicF64>);

impl Gauge {
    /// Sets the value; NaN is ignored.
    pub fn set(&self, v: f64) {
        if !v.is_nan() {
            self.0.set(v);
        }
    }
    /// Adds `v` (may be negative); NaN is ignored.
    pub fn add(&self, v: f64) {
        if !v.is_nan() {
            self.0.add(v);
        }
    }
    /// Adds one.
    pub fn inc(&self) {
        self.0.add(1.0);
    }
    /// Subtracts one.
    pub fn dec(&self) {
        self.0.add(-1.0);
    }
    /// Current value.
    pub fn get(&self) -> f64 {
        self.0.get()
    }
}

#[derive(Debug)]
struct HistogramInner {
    bounds: &'static [f64],
    /// Per-bucket (non-cumulative) counts; the last slot is `+Inf`.
    counts: Vec<AtomicU64>,
    sum: AtomicF64,
}

/// A histogram with fixed buckets.
#[derive(Debug, Clone)]
pub struct Histogram(Arc<HistogramInner>);

impl Histogram {
    fn new(bounds: &'static [f64]) -> Self {
        Self(Arc::new(HistogramInner {
            bounds,
            counts: (0..=bounds.len()).map(|_| AtomicU64::new(0)).collect(),
            sum: AtomicF64::default(),
        }))
    }

    /// Records an observation; NaN is ignored.
    pub fn observe(&self, v: f64) {
        if v.is_nan() {
            return;
        }
        let idx = self.0.bounds.partition_point(|b| *b < v);
        if let Some(slot) = self.0.counts.get(idx) {
            slot.fetch_add(1, Ordering::Relaxed);
        }
        self.0.sum.add(v);
    }

    /// Records a duration in seconds.
    pub fn observe_duration(&self, d: std::time::Duration) {
        self.observe(d.as_secs_f64());
    }

    /// Total number of observations.
    pub fn count(&self) -> u64 {
        self.0
            .counts
            .iter()
            .map(|c| c.load(Ordering::Relaxed))
            .sum()
    }

    /// Sum of observed values.
    pub fn sum(&self) -> f64 {
        self.0.sum.get()
    }
}

#[derive(Debug, Clone)]
enum Series {
    Counter(Counter),
    Gauge(Gauge),
    Histogram(Histogram),
}

#[derive(Debug)]
struct Family {
    def: MetricDef,
    series: RwLock<BTreeMap<Vec<String>, Series>>,
}

impl Family {
    fn new_series(&self) -> Series {
        match self.def.kind {
            MetricKind::Counter => Series::Counter(Counter::default()),
            MetricKind::Gauge => Series::Gauge(Gauge::default()),
            MetricKind::Histogram => Series::Histogram(Histogram::new(self.def.buckets)),
        }
    }
}

#[derive(Debug, Default)]
struct RegistryInner {
    families: RwLock<BTreeMap<&'static str, Arc<Family>>>,
    overflow: AtomicU64,
}

/// A set of metrics. Cloning shares the underlying storage.
#[derive(Debug, Clone, Default)]
pub struct MetricsRegistry {
    inner: Arc<RegistryInner>,
}

fn valid_metric_name(name: &str) -> bool {
    let mut c = name.chars();
    matches!(c.next(), Some(f) if f.is_ascii_alphabetic() || f == '_' || f == ':')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == ':')
}

fn valid_label_name(name: &str) -> bool {
    let mut c = name.chars();
    matches!(c.next(), Some(f) if f.is_ascii_alphabetic() || f == '_')
        && c.all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
        && !name.starts_with("__")
}

fn validate_def(def: &MetricDef) -> Result<(), MetricsError> {
    if !valid_metric_name(def.name) {
        return Err(MetricsError::InvalidName(def.name.to_owned()));
    }
    for (i, l) in def.labels.iter().enumerate() {
        let reserved = def.kind == MetricKind::Histogram && *l == "le";
        if !valid_label_name(l) || reserved || def.labels[..i].contains(l) {
            return Err(MetricsError::InvalidLabel {
                metric: def.name.to_owned(),
                label: (*l).to_owned(),
            });
        }
    }
    if def.kind == MetricKind::Histogram {
        let sorted = def.buckets.windows(2).all(|w| w[0] < w[1]);
        if def.buckets.is_empty() || !sorted || def.buckets.iter().any(|b| !b.is_finite()) {
            return Err(MetricsError::InvalidBuckets(def.name.to_owned()));
        }
    }
    Ok(())
}

impl MetricsRegistry {
    /// An empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// A registry with every metric in [`catalog::ALL`] pre-declared.
    pub fn with_catalog() -> Self {
        let r = Self::new();
        for def in catalog::ALL {
            // Catalog definitions are validated by a unit test.
            if let Err(e) = r.register(def) {
                tracing::error!(metric = def.name, error = %e, "invalid catalog metric definition");
            }
        }
        r
    }

    /// Declares a metric. Re-declaring an identical definition is a no-op.
    /// Unlabelled metrics get their single series immediately so they render as
    /// zero before first use.
    pub fn register(&self, def: &MetricDef) -> Result<(), MetricsError> {
        self.family(def).map(|_| ())
    }

    fn family(&self, def: &MetricDef) -> Result<Arc<Family>, MetricsError> {
        {
            let fams = self
                .inner
                .families
                .read()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(f) = fams.get(def.name) {
                return if f.def == *def {
                    Ok(Arc::clone(f))
                } else {
                    Err(MetricsError::Conflict(def.name.to_owned()))
                };
            }
        }
        validate_def(def)?;
        let mut fams = self
            .inner
            .families
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(f) = fams.get(def.name) {
            return if f.def == *def {
                Ok(Arc::clone(f))
            } else {
                Err(MetricsError::Conflict(def.name.to_owned()))
            };
        }
        let fam = Arc::new(Family {
            def: *def,
            series: RwLock::new(BTreeMap::new()),
        });
        if def.labels.is_empty() {
            fam.series
                .write()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(Vec::new(), fam.new_series());
        }
        fams.insert(def.name, Arc::clone(&fam));
        Ok(fam)
    }

    fn series(
        &self,
        def: &MetricDef,
        labels: &[&str],
        want: MetricKind,
    ) -> Result<Series, MetricsError> {
        if def.kind != want {
            return Err(MetricsError::KindMismatch {
                name: def.name.to_owned(),
                actual: def.kind.as_str(),
                requested: want.as_str(),
            });
        }
        let fam = self.family(def)?;
        if labels.len() != def.labels.len() {
            return Err(MetricsError::LabelArity {
                name: def.name.to_owned(),
                expected: def.labels.len(),
                got: labels.len(),
            });
        }
        let key: Vec<String> = labels.iter().map(|s| (*s).to_owned()).collect();
        {
            let map = fam.series.read().unwrap_or_else(PoisonError::into_inner);
            if let Some(s) = map.get(&key) {
                return Ok(s.clone());
            }
        }
        let mut map = fam.series.write().unwrap_or_else(PoisonError::into_inner);
        if let Some(s) = map.get(&key) {
            return Ok(s.clone());
        }
        let series = fam.new_series();
        if map.len() >= MAX_SERIES_PER_METRIC {
            self.inner.overflow.fetch_add(1, Ordering::Relaxed);
            return Ok(series); // detached
        }
        map.insert(key, series.clone());
        Ok(series)
    }

    /// Returns the counter series for `labels`, creating it on first use.
    pub fn counter(&self, def: &MetricDef, labels: &[&str]) -> Result<Counter, MetricsError> {
        match self.series(def, labels, MetricKind::Counter)? {
            Series::Counter(c) => Ok(c),
            _ => Err(MetricsError::Conflict(def.name.to_owned())),
        }
    }

    /// Returns the gauge series for `labels`, creating it on first use.
    pub fn gauge(&self, def: &MetricDef, labels: &[&str]) -> Result<Gauge, MetricsError> {
        match self.series(def, labels, MetricKind::Gauge)? {
            Series::Gauge(g) => Ok(g),
            _ => Err(MetricsError::Conflict(def.name.to_owned())),
        }
    }

    /// Returns the histogram series for `labels`, creating it on first use.
    pub fn histogram(&self, def: &MetricDef, labels: &[&str]) -> Result<Histogram, MetricsError> {
        match self.series(def, labels, MetricKind::Histogram)? {
            Series::Histogram(h) => Ok(h),
            _ => Err(MetricsError::Conflict(def.name.to_owned())),
        }
    }

    /// Number of label sets dropped because a metric exceeded [`MAX_SERIES_PER_METRIC`].
    pub fn overflowed_series(&self) -> u64 {
        self.inner.overflow.load(Ordering::Relaxed)
    }

    /// Renders all series in the Prometheus text exposition format (version
    /// 0.0.4). Output order is deterministic: metrics by name, series by label
    /// values.
    pub fn render_prometheus(&self) -> String {
        let fams: Vec<Arc<Family>> = self
            .inner
            .families
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .values()
            .cloned()
            .collect();
        let mut out = String::new();
        for fam in fams {
            let map = fam.series.read().unwrap_or_else(PoisonError::into_inner);
            if map.is_empty() {
                continue;
            }
            let def = &fam.def;
            let _ = writeln!(out, "# HELP {} {}", def.name, escape_help(def.help));
            let _ = writeln!(out, "# TYPE {} {}", def.name, def.kind.as_str());
            for (values, series) in map.iter() {
                match series {
                    Series::Counter(c) => {
                        write_sample(&mut out, def.name, def.labels, values, None, c.get())
                    }
                    Series::Gauge(g) => {
                        write_sample(&mut out, def.name, def.labels, values, None, g.get())
                    }
                    Series::Histogram(h) => {
                        let mut cumulative = 0u64;
                        let bucket_name = format!("{}_bucket", def.name);
                        for (i, bound) in h.0.bounds.iter().enumerate() {
                            cumulative += h.0.counts[i].load(Ordering::Relaxed);
                            write_sample(
                                &mut out,
                                &bucket_name,
                                def.labels,
                                values,
                                Some(("le", &fmt_f64(*bound))),
                                cumulative as f64,
                            );
                        }
                        cumulative += h.0.counts[h.0.bounds.len()].load(Ordering::Relaxed);
                        write_sample(
                            &mut out,
                            &bucket_name,
                            def.labels,
                            values,
                            Some(("le", "+Inf")),
                            cumulative as f64,
                        );
                        write_sample(
                            &mut out,
                            &format!("{}_sum", def.name),
                            def.labels,
                            values,
                            None,
                            h.sum(),
                        );
                        write_sample(
                            &mut out,
                            &format!("{}_count", def.name),
                            def.labels,
                            values,
                            None,
                            cumulative as f64,
                        );
                    }
                }
            }
        }
        let overflow = self.overflowed_series();
        if overflow > 0 {
            out.push_str("# HELP craft_metrics_series_overflow_total Label sets dropped because a metric exceeded its series limit\n");
            out.push_str("# TYPE craft_metrics_series_overflow_total counter\n");
            let _ = writeln!(out, "craft_metrics_series_overflow_total {overflow}");
        }
        out
    }
}

fn escape_help(s: &str) -> String {
    s.replace('\\', "\\\\").replace('\n', "\\n")
}

fn escape_label_value(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace('\n', "\\n")
}

fn fmt_f64(v: f64) -> String {
    if v.is_nan() {
        "NaN".to_owned()
    } else if v == f64::INFINITY {
        "+Inf".to_owned()
    } else if v == f64::NEG_INFINITY {
        "-Inf".to_owned()
    } else if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        format!("{v}")
    }
}

fn write_sample(
    out: &mut String,
    name: &str,
    label_names: &[&str],
    label_values: &[String],
    extra: Option<(&str, &str)>,
    value: f64,
) {
    out.push_str(name);
    if !label_names.is_empty() || extra.is_some() {
        out.push('{');
        let mut first = true;
        for (n, v) in label_names.iter().zip(label_values) {
            if !first {
                out.push(',');
            }
            first = false;
            let _ = write!(out, "{n}=\"{}\"", escape_label_value(v));
        }
        if let Some((n, v)) = extra {
            if !first {
                out.push(',');
            }
            let _ = write!(out, "{n}=\"{}\"", escape_label_value(v));
        }
        out.push('}');
    }
    let _ = writeln!(out, " {}", fmt_f64(value));
}

/// Pre-declared metrics (PRD 22.2). Names follow Prometheus conventions:
/// counters end in `_total`, durations are in seconds.
pub mod catalog {
    use super::{MetricDef, MetricKind};

    /// Default latency buckets (seconds) for request-scale operations.
    pub const LATENCY_BUCKETS: &[f64] = &[
        0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
    ];
    /// Buckets (seconds) for long-running operations such as turns and processes.
    pub const LONG_DURATION_BUCKETS: &[f64] = &[
        1.0, 5.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0, 1800.0, 3600.0,
    ];

    const fn counter(
        name: &'static str,
        help: &'static str,
        labels: &'static [&'static str],
    ) -> MetricDef {
        MetricDef {
            name,
            help,
            kind: MetricKind::Counter,
            labels,
            buckets: &[],
        }
    }
    const fn gauge(
        name: &'static str,
        help: &'static str,
        labels: &'static [&'static str],
    ) -> MetricDef {
        MetricDef {
            name,
            help,
            kind: MetricKind::Gauge,
            labels,
            buckets: &[],
        }
    }
    const fn histogram(
        name: &'static str,
        help: &'static str,
        labels: &'static [&'static str],
        buckets: &'static [f64],
    ) -> MetricDef {
        MetricDef {
            name,
            help,
            kind: MetricKind::Histogram,
            labels,
            buckets,
        }
    }

    // --- Sessions ---------------------------------------------------------
    /// Sessions created.
    pub const SESSIONS_CREATED_TOTAL: MetricDef =
        counter("craft_sessions_created_total", "Sessions created", &[]);
    /// Sessions currently active.
    pub const SESSIONS_ACTIVE: MetricDef =
        gauge("craft_sessions_active", "Sessions currently active", &[]);
    /// Sessions running in the background.
    pub const SESSIONS_BACKGROUND: MetricDef = gauge(
        "craft_sessions_background",
        "Sessions running in the background",
        &[],
    );
    /// Sessions queued for a worker.
    pub const SESSIONS_QUEUED: MetricDef = gauge(
        "craft_sessions_queued",
        "Sessions queued for execution",
        &[],
    );
    /// Sessions that ended in failure.
    pub const SESSIONS_FAILED_TOTAL: MetricDef =
        counter("craft_sessions_failed_total", "Sessions that failed", &[]);
    /// Sessions that completed.
    pub const SESSIONS_COMPLETED_TOTAL: MetricDef = counter(
        "craft_sessions_completed_total",
        "Sessions that completed",
        &[],
    );

    // --- Runtime ----------------------------------------------------------
    /// Workers currently active.
    pub const WORKERS_ACTIVE: MetricDef =
        gauge("craft_workers_active", "Workers currently active", &[]);
    /// Worker restarts.
    pub const WORKER_RESTARTS_TOTAL: MetricDef = counter(
        "craft_worker_restarts_total",
        "Worker restarts by reason",
        &["reason"],
    );
    /// Runtime recoveries.
    pub const RUNTIME_RECOVERIES_TOTAL: MetricDef = counter(
        "craft_runtime_recoveries_total",
        "Runtime recovery attempts by outcome",
        &["outcome"],
    );
    /// Runtime execution duration.
    pub const RUNTIME_EXECUTION_DURATION_SECONDS: MetricDef = histogram(
        "craft_runtime_execution_duration_seconds",
        "Runtime execution duration in seconds",
        &[],
        LONG_DURATION_BUCKETS,
    );
    /// Heartbeat failures.
    pub const HEARTBEAT_FAILURES_TOTAL: MetricDef = counter(
        "craft_heartbeat_failures_total",
        "Missed or failed worker heartbeats",
        &[],
    );
    /// Queue latency.
    pub const QUEUE_LATENCY_SECONDS: MetricDef = histogram(
        "craft_queue_latency_seconds",
        "Time from queueing to start of execution in seconds",
        &[],
        LATENCY_BUCKETS,
    );

    // --- Providers --------------------------------------------------------
    /// Provider requests.
    pub const PROVIDER_REQUESTS_TOTAL: MetricDef = counter(
        "craft_provider_requests_total",
        "Provider requests",
        &["provider", "model"],
    );
    /// Provider request latency.
    pub const PROVIDER_REQUEST_DURATION_SECONDS: MetricDef = histogram(
        "craft_provider_request_duration_seconds",
        "Provider request latency in seconds",
        &["provider", "model"],
        LATENCY_BUCKETS,
    );
    /// Provider token consumption (`direction` is `input` or `output`).
    pub const PROVIDER_TOKENS_TOTAL: MetricDef = counter(
        "craft_provider_tokens_total",
        "Tokens consumed (direction is input or output)",
        &["provider", "model", "direction"],
    );
    /// Provider failures.
    pub const PROVIDER_FAILURES_TOTAL: MetricDef = counter(
        "craft_provider_failures_total",
        "Provider request failures by reason",
        &["provider", "reason"],
    );
    /// Provider retries.
    pub const PROVIDER_RETRIES_TOTAL: MetricDef = counter(
        "craft_provider_retries_total",
        "Provider request retries",
        &["provider"],
    );
    /// Estimated provider cost in USD.
    pub const PROVIDER_ESTIMATED_COST_USD_TOTAL: MetricDef = counter(
        "craft_provider_estimated_cost_usd_total",
        "Estimated provider cost in US dollars",
        &["provider", "model"],
    );

    // --- Tools ------------------------------------------------------------
    /// Tool invocations.
    pub const TOOL_INVOCATIONS_TOTAL: MetricDef = counter(
        "craft_tool_invocations_total",
        "Tool invocations",
        &["tool"],
    );
    /// Tool execution duration.
    pub const TOOL_EXECUTION_DURATION_SECONDS: MetricDef = histogram(
        "craft_tool_execution_duration_seconds",
        "Tool execution duration in seconds",
        &["tool"],
        LATENCY_BUCKETS,
    );
    /// Tool failures.
    pub const TOOL_FAILURES_TOTAL: MetricDef =
        counter("craft_tool_failures_total", "Tool failures", &["tool"]);
    /// Permission denials.
    pub const PERMISSION_DENIALS_TOTAL: MetricDef = counter(
        "craft_permission_denials_total",
        "Permission denials",
        &["tool"],
    );
    /// Approval latency.
    pub const APPROVAL_LATENCY_SECONDS: MetricDef = histogram(
        "craft_approval_latency_seconds",
        "Time from approval request to decision in seconds",
        &[],
        LONG_DURATION_BUCKETS,
    );

    // --- Processes --------------------------------------------------------
    /// Active processes.
    pub const PROCESSES_ACTIVE: MetricDef = gauge(
        "craft_processes_active",
        "Execution processes currently running",
        &[],
    );
    /// Process failures.
    pub const PROCESS_FAILURES_TOTAL: MetricDef = counter(
        "craft_process_failures_total",
        "Execution processes that failed",
        &[],
    );
    /// CPU time consumed by execution processes.
    pub const PROCESS_CPU_SECONDS_TOTAL: MetricDef = counter(
        "craft_process_cpu_seconds_total",
        "CPU seconds consumed by execution processes",
        &[],
    );
    /// Memory used by execution processes.
    pub const PROCESS_MEMORY_BYTES: MetricDef = gauge(
        "craft_process_memory_bytes",
        "Resident memory of execution processes in bytes",
        &[],
    );

    /// Every pre-declared metric.
    pub const ALL: &[&MetricDef] = &[
        &SESSIONS_CREATED_TOTAL,
        &SESSIONS_ACTIVE,
        &SESSIONS_BACKGROUND,
        &SESSIONS_QUEUED,
        &SESSIONS_FAILED_TOTAL,
        &SESSIONS_COMPLETED_TOTAL,
        &WORKERS_ACTIVE,
        &WORKER_RESTARTS_TOTAL,
        &RUNTIME_RECOVERIES_TOTAL,
        &RUNTIME_EXECUTION_DURATION_SECONDS,
        &HEARTBEAT_FAILURES_TOTAL,
        &QUEUE_LATENCY_SECONDS,
        &PROVIDER_REQUESTS_TOTAL,
        &PROVIDER_REQUEST_DURATION_SECONDS,
        &PROVIDER_TOKENS_TOTAL,
        &PROVIDER_FAILURES_TOTAL,
        &PROVIDER_RETRIES_TOTAL,
        &PROVIDER_ESTIMATED_COST_USD_TOTAL,
        &TOOL_INVOCATIONS_TOTAL,
        &TOOL_EXECUTION_DURATION_SECONDS,
        &TOOL_FAILURES_TOTAL,
        &PERMISSION_DENIALS_TOTAL,
        &APPROVAL_LATENCY_SECONDS,
        &PROCESSES_ACTIVE,
        &PROCESS_FAILURES_TOTAL,
        &PROCESS_CPU_SECONDS_TOTAL,
        &PROCESS_MEMORY_BYTES,
    ];
}

#[cfg(test)]
mod tests {
    use super::catalog::*;
    use super::*;
    use std::collections::HashSet;
    use std::thread;

    #[test]
    fn catalog_is_valid_unique_and_conventional() {
        let mut seen = HashSet::new();
        for def in ALL {
            validate_def(def).unwrap();
            assert!(seen.insert(def.name), "duplicate {}", def.name);
            assert!(def.name.starts_with("craft_"));
            assert!(!def.help.is_empty());
            if def.kind == MetricKind::Counter {
                assert!(def.name.ends_with("_total"), "{}", def.name);
            }
            if def.kind == MetricKind::Histogram {
                assert!(def.name.ends_with("_seconds"), "{}", def.name);
            }
        }
        assert_eq!(ALL.len(), 27);
        let r = MetricsRegistry::with_catalog();
        assert!(r.render_prometheus().contains("craft_sessions_active 0"));
    }

    #[test]
    fn labelled_metrics_render_only_after_use() {
        let r = MetricsRegistry::with_catalog();
        assert!(
            !r.render_prometheus()
                .contains("craft_provider_requests_total")
        );
        r.counter(&PROVIDER_REQUESTS_TOTAL, &["p", "m"])
            .unwrap()
            .inc();
        assert!(
            r.render_prometheus()
                .contains("craft_provider_requests_total{provider=\"p\",model=\"m\"} 1")
        );
    }

    #[test]
    fn counter_semantics() {
        let r = MetricsRegistry::new();
        let c = r.counter(&SESSIONS_CREATED_TOTAL, &[]).unwrap();
        c.inc();
        c.inc_by(2.5);
        c.inc_by(-1.0);
        c.inc_by(f64::NAN);
        c.inc_by(f64::INFINITY);
        assert_eq!(c.get(), 3.5);
        // Same series via a second lookup.
        assert_eq!(r.counter(&SESSIONS_CREATED_TOTAL, &[]).unwrap().get(), 3.5);
    }

    #[test]
    fn gauge_semantics() {
        let r = MetricsRegistry::new();
        let g = r.gauge(&SESSIONS_ACTIVE, &[]).unwrap();
        g.set(5.0);
        g.inc();
        g.dec();
        g.add(-2.0);
        g.set(f64::NAN);
        assert_eq!(g.get(), 3.0);
    }

    #[test]
    fn histogram_buckets_are_inclusive_upper_bounds() {
        let r = MetricsRegistry::new();
        let h = r.histogram(&QUEUE_LATENCY_SECONDS, &[]).unwrap();
        h.observe(0.005); // exactly on the first bound -> first bucket
        h.observe(0.006);
        h.observe(1000.0); // +Inf only
        h.observe(f64::NAN);
        assert_eq!(h.count(), 3);
        let text = r.render_prometheus();
        assert!(
            text.contains("craft_queue_latency_seconds_bucket{le=\"0.005\"} 1\n"),
            "{text}"
        );
        assert!(text.contains("craft_queue_latency_seconds_bucket{le=\"0.01\"} 2\n"));
        assert!(text.contains("craft_queue_latency_seconds_bucket{le=\"+Inf\"} 3\n"));
        assert!(text.contains("craft_queue_latency_seconds_count 3\n"));
    }

    #[test]
    fn errors_for_misuse() {
        let r = MetricsRegistry::new();
        assert!(matches!(
            r.counter(&SESSIONS_ACTIVE, &[]),
            Err(MetricsError::KindMismatch { .. })
        ));
        assert!(matches!(
            r.counter(&PROVIDER_REQUESTS_TOTAL, &["only-one"]),
            Err(MetricsError::LabelArity {
                expected: 2,
                got: 1,
                ..
            })
        ));
        let mut conflicting = SESSIONS_CREATED_TOTAL;
        conflicting.help = "different";
        r.register(&SESSIONS_CREATED_TOTAL).unwrap();
        assert!(matches!(
            r.register(&conflicting),
            Err(MetricsError::Conflict(_))
        ));
        let bad_name = MetricDef {
            name: "1bad",
            ..SESSIONS_CREATED_TOTAL
        };
        assert!(matches!(
            r.register(&bad_name),
            Err(MetricsError::InvalidName(_))
        ));
        let bad_label = MetricDef {
            name: "x_total",
            labels: &["le", "le"],
            ..SESSIONS_CREATED_TOTAL
        };
        assert!(matches!(
            r.register(&bad_label),
            Err(MetricsError::InvalidLabel { .. })
        ));
        let bad_buckets = MetricDef {
            buckets: &[2.0, 1.0],
            ..QUEUE_LATENCY_SECONDS
        };
        assert!(matches!(
            MetricsRegistry::new().register(&bad_buckets),
            Err(MetricsError::InvalidBuckets(_))
        ));
    }

    #[test]
    fn series_cardinality_is_bounded() {
        let r = MetricsRegistry::new();
        for i in 0..(MAX_SERIES_PER_METRIC + 5) {
            r.counter(&TOOL_INVOCATIONS_TOTAL, &[&format!("t{i}")])
                .unwrap()
                .inc();
        }
        assert_eq!(r.overflowed_series(), 5);
        assert!(
            r.render_prometheus()
                .contains("craft_metrics_series_overflow_total 5")
        );
    }

    #[test]
    fn label_values_are_escaped() {
        let r = MetricsRegistry::new();
        r.counter(&TOOL_INVOCATIONS_TOTAL, &["a\"b\\c\nd"])
            .unwrap()
            .inc();
        assert!(r.render_prometheus().contains(r#"tool="a\"b\\c\nd""#));
    }

    #[test]
    fn concurrent_updates_are_exact() {
        const THREADS: usize = 8;
        const PER_THREAD: usize = 20_000;
        let r = MetricsRegistry::with_catalog();
        let handles: Vec<_> = (0..THREADS)
            .map(|t| {
                let r = r.clone();
                thread::spawn(move || {
                    // Mix cached-handle and lookup-per-call access, and shared + per-thread series.
                    let shared = r.counter(&TOOL_INVOCATIONS_TOTAL, &["shared"]).unwrap();
                    let gauge = r.gauge(&SESSIONS_ACTIVE, &[]).unwrap();
                    let hist = r
                        .histogram(&TOOL_EXECUTION_DURATION_SECONDS, &["shared"])
                        .unwrap();
                    for i in 0..PER_THREAD {
                        shared.inc();
                        gauge.inc();
                        hist.observe(0.5);
                        if i % 100 == 0 {
                            r.counter(&TOOL_INVOCATIONS_TOTAL, &[&format!("t{t}")])
                                .unwrap()
                                .inc();
                        }
                    }
                    for _ in 0..PER_THREAD / 2 {
                        gauge.dec();
                    }
                })
            })
            .collect();
        // Render concurrently with the writers; it must never panic or deadlock.
        for _ in 0..50 {
            let _ = r.render_prometheus();
        }
        for h in handles {
            h.join().unwrap();
        }
        let total = (THREADS * PER_THREAD) as f64;
        assert_eq!(
            r.counter(&TOOL_INVOCATIONS_TOTAL, &["shared"])
                .unwrap()
                .get(),
            total
        );
        assert_eq!(r.gauge(&SESSIONS_ACTIVE, &[]).unwrap().get(), total / 2.0);
        let h = r
            .histogram(&TOOL_EXECUTION_DURATION_SECONDS, &["shared"])
            .unwrap();
        assert_eq!(h.count(), total as u64);
        assert_eq!(h.sum(), total * 0.5);
        for t in 0..THREADS {
            assert_eq!(
                r.counter(&TOOL_INVOCATIONS_TOTAL, &[&format!("t{t}")])
                    .unwrap()
                    .get(),
                (PER_THREAD / 100) as f64
            );
        }
    }

    #[test]
    fn golden_render() {
        const DEMO_BUCKETS: &[f64] = &[0.1, 1.0, 10.0];
        const REQS: MetricDef = MetricDef {
            name: "demo_requests_total",
            help: "Requests handled",
            kind: MetricKind::Counter,
            labels: &["method", "code"],
            buckets: &[],
        };
        const INFLIGHT: MetricDef = MetricDef {
            name: "demo_inflight",
            help: "In-flight requests\nsecond line",
            kind: MetricKind::Gauge,
            labels: &[],
            buckets: &[],
        };
        const LAT: MetricDef = MetricDef {
            name: "demo_latency_seconds",
            help: "Latency",
            kind: MetricKind::Histogram,
            labels: &["method"],
            buckets: DEMO_BUCKETS,
        };
        let r = MetricsRegistry::new();
        r.counter(&REQS, &["GET", "200"]).unwrap().inc_by(3.0);
        r.counter(&REQS, &["POST", "500"]).unwrap().inc();
        r.gauge(&INFLIGHT, &[]).unwrap().set(2.5);
        let h = r.histogram(&LAT, &["GET"]).unwrap();
        for v in [0.05, 0.5, 0.5, 5.0, 50.0] {
            h.observe(v);
        }
        let expected = "\
# HELP demo_inflight In-flight requests\\nsecond line
# TYPE demo_inflight gauge
demo_inflight 2.5
# HELP demo_latency_seconds Latency
# TYPE demo_latency_seconds histogram
demo_latency_seconds_bucket{method=\"GET\",le=\"0.1\"} 1
demo_latency_seconds_bucket{method=\"GET\",le=\"1\"} 3
demo_latency_seconds_bucket{method=\"GET\",le=\"10\"} 4
demo_latency_seconds_bucket{method=\"GET\",le=\"+Inf\"} 5
demo_latency_seconds_sum{method=\"GET\"} 56.05
demo_latency_seconds_count{method=\"GET\"} 5
# HELP demo_requests_total Requests handled
# TYPE demo_requests_total counter
demo_requests_total{method=\"GET\",code=\"200\"} 3
demo_requests_total{method=\"POST\",code=\"500\"} 1
";
        assert_eq!(r.render_prometheus(), expected);
    }

    #[test]
    fn number_formatting() {
        assert_eq!(fmt_f64(1.0), "1");
        assert_eq!(fmt_f64(0.25), "0.25");
        assert_eq!(fmt_f64(-3.0), "-3");
        assert_eq!(fmt_f64(f64::INFINITY), "+Inf");
        assert_eq!(fmt_f64(f64::NAN), "NaN");
    }
}
