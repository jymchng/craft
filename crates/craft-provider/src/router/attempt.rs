//! Per-attempt bookkeeping: observer notifications, usage tracking and metrics.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::SystemTime;

use craft_domain::names::{ModelId, ProviderId};
use craft_observability::MetricsRegistry;
use craft_observability::metric_catalog as catalog;
use tokio::time::Instant;

use super::estimate::chars_to_tokens;
use super::observer::{
    AttemptOutcome, AttemptRecord, AttemptStart, InvocationObserver, UsageRecord, UsageSink,
};
use crate::context::CallContext;
use crate::error::ProviderError;
use crate::types::{FinishReason, Usage};

/// Shared router collaborators.
#[derive(Debug, Default)]
pub(super) struct Hooks {
    pub observer: Option<Arc<dyn InvocationObserver>>,
    pub usage_sink: Option<Arc<dyn UsageSink>>,
    pub metrics: Option<MetricsRegistry>,
}

impl Hooks {
    fn counter(
        &self,
        def: &craft_observability::MetricDef,
        labels: &[&str],
    ) -> Option<craft_observability::Counter> {
        let m = self.metrics.as_ref()?;
        match m.counter(def, labels) {
            Ok(c) => Some(c),
            Err(e) => {
                tracing::debug!(metric = def.name, error = %e, "metric unavailable");
                None
            }
        }
    }

    pub(super) fn inc(&self, def: &craft_observability::MetricDef, labels: &[&str], by: f64) {
        if let Some(c) = self.counter(def, labels) {
            c.inc_by(by);
        }
    }

    fn observe(
        &self,
        def: &craft_observability::MetricDef,
        labels: &[&str],
        d: std::time::Duration,
    ) {
        let Some(m) = self.metrics.as_ref() else {
            return;
        };
        match m.histogram(def, labels) {
            Ok(h) => h.observe_duration(d),
            Err(e) => tracing::debug!(metric = def.name, error = %e, "metric unavailable"),
        }
    }
}

/// State shared by all attempts of one invocation.
#[derive(Debug, Default)]
pub(super) struct CallState {
    attempts: AtomicU32,
    last_end: Mutex<Option<Instant>>,
    last_failure_label: Mutex<Option<String>>,
    fallback_from: Mutex<Option<ProviderId>>,
}

impl CallState {
    pub(super) fn next_attempt(&self) -> u32 {
        self.attempts.fetch_add(1, Ordering::SeqCst) + 1
    }

    pub(super) fn set_fallback_from(&self, p: ProviderId) {
        *self
            .fallback_from
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(p);
    }

    fn note_end(&self, failure: Option<&str>) {
        *self.last_end.lock().unwrap_or_else(PoisonError::into_inner) = Some(Instant::now());
        *self
            .last_failure_label
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = failure.map(str::to_owned);
    }
}

/// Reports one attempt. Exactly one `attempt_finished` is emitted: explicitly via a
/// `finish_*` method, or as `Cancelled` when dropped unfinished.
pub(super) struct AttemptReporter {
    hooks: Arc<Hooks>,
    state: Arc<CallState>,
    start: AttemptStart,
    began: Instant,
    ttft: Option<std::time::Duration>,
    input_chars: usize,
    output_chars: usize,
    last_usage: Option<Usage>,
    done: bool,
}

impl std::fmt::Debug for AttemptReporter {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AttemptReporter")
            .field("attempt", &self.start.attempt)
            .field("provider", &self.start.provider)
            .finish_non_exhaustive()
    }
}

impl AttemptReporter {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn begin(
        hooks: Arc<Hooks>,
        state: Arc<CallState>,
        ctx: &CallContext,
        attempt: u32,
        provider_attempt: u32,
        provider: ProviderId,
        model: ModelId,
        streaming: bool,
        input_chars: usize,
    ) -> Self {
        let now = Instant::now();
        let since_previous_attempt = state
            .last_end
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .map(|end| now.saturating_duration_since(end));
        let retry_reason = state
            .last_failure_label
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let fallback_from = state
            .fallback_from
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let start = AttemptStart {
            invocation_id: ctx.invocation_id.clone(),
            correlation_id: ctx.correlation_id.clone(),
            trace_id: ctx.trace_id.clone(),
            attempt,
            provider_attempt,
            provider,
            model,
            streaming,
            started_at: SystemTime::now(),
            since_previous_attempt,
            retry_reason,
            fallback_from,
        };
        if let Some(o) = &hooks.observer {
            o.attempt_started(&start);
        }
        let labels = [start.provider.as_str(), start.model.as_str()];
        hooks.inc(&catalog::PROVIDER_REQUESTS_TOTAL, &labels, 1.0);
        if provider_attempt > 1 {
            hooks.inc(
                &catalog::PROVIDER_RETRIES_TOTAL,
                &[start.provider.as_str()],
                1.0,
            );
        }
        Self {
            hooks,
            state,
            start,
            began: now,
            ttft: None,
            input_chars,
            output_chars: 0,
            last_usage: None,
            done: false,
        }
    }

    /// Notes streamed content (first call fixes time-to-first-token).
    pub(super) fn content(&mut self, chars: usize) {
        if self.ttft.is_none() {
            self.ttft = Some(Instant::now().saturating_duration_since(self.began));
        }
        self.output_chars += chars;
    }

    /// Notes a provider-reported usage snapshot.
    pub(super) fn reported_usage(&mut self, usage: Usage) {
        self.last_usage = Some(usage);
    }

    /// Notes non-streamed output size.
    pub(super) fn set_output_chars(&mut self, chars: usize) {
        self.output_chars = chars;
    }

    fn effective_usage(&self, reported: Option<Usage>) -> Usage {
        reported
            .or_else(|| self.last_usage.clone())
            .unwrap_or_else(|| {
                Usage::estimated(
                    chars_to_tokens(self.input_chars),
                    chars_to_tokens(self.output_chars),
                )
            })
    }

    fn emit(&mut self, outcome: AttemptOutcome) {
        if self.done {
            return;
        }
        self.done = true;
        let latency = Instant::now().saturating_duration_since(self.began);
        let failure_label = match &outcome {
            AttemptOutcome::Failed { error } | AttemptOutcome::Rejected { error } => {
                Some(error.kind().label().to_owned())
            }
            AttemptOutcome::Cancelled => Some("cancelled".to_owned()),
            AttemptOutcome::Succeeded { .. } => None,
        };
        self.state.note_end(failure_label.as_deref());
        let labels = [self.start.provider.as_str(), self.start.model.as_str()];
        self.hooks.observe(
            &catalog::PROVIDER_REQUEST_DURATION_SECONDS,
            &labels,
            latency,
        );
        if let Some(reason) = failure_label.as_deref() {
            self.hooks.inc(
                &catalog::PROVIDER_FAILURES_TOTAL,
                &[self.start.provider.as_str(), reason],
                1.0,
            );
        }
        if let Some(o) = &self.hooks.observer {
            o.attempt_finished(&AttemptRecord {
                start: self.start.clone(),
                latency,
                time_to_first_token: self.ttft,
                outcome,
            });
        }
    }

    fn record_usage(&self, usage: &Usage, partial: bool) {
        let labels = [self.start.provider.as_str(), self.start.model.as_str()];
        self.hooks.inc(
            &catalog::PROVIDER_TOKENS_TOTAL,
            &[labels[0], labels[1], "input"],
            usage.input_tokens as f64,
        );
        self.hooks.inc(
            &catalog::PROVIDER_TOKENS_TOTAL,
            &[labels[0], labels[1], "output"],
            usage.output_tokens as f64,
        );
        if let Some(s) = &self.hooks.usage_sink {
            s.record_usage(&UsageRecord {
                invocation_id: self.start.invocation_id.clone(),
                provider: self.start.provider.clone(),
                model: self.start.model.clone(),
                attempt: self.start.attempt,
                usage: usage.clone(),
                partial,
            });
        }
    }

    /// Success. Returns the usage to attach to the response: the provider's, or an
    /// estimate when absent.
    pub(super) fn finish_success(
        &mut self,
        finish_reason: FinishReason,
        reported: Option<Usage>,
    ) -> Usage {
        let provider_reported = reported.clone().or_else(|| self.last_usage.clone());
        let usage = self.effective_usage(reported);
        self.record_usage(&usage, false);
        self.emit(AttemptOutcome::Succeeded {
            finish_reason,
            usage: provider_reported,
        });
        usage
    }

    /// Failure. Usage for output already received is still recorded (it was billed).
    pub(super) fn finish_failed(&mut self, error: &ProviderError) {
        if self.done {
            return;
        }
        if error.is_cancelled() {
            self.finish_cancelled();
            return;
        }
        if self.output_chars > 0 {
            let u = self.effective_usage(None);
            self.record_usage(&u, true);
        }
        self.emit(AttemptOutcome::Failed {
            error: error.clone(),
        });
    }

    /// Rejected without being sent.
    pub(super) fn finish_rejected(&mut self, error: &ProviderError) {
        self.emit(AttemptOutcome::Rejected {
            error: error.clone(),
        });
    }

    /// Cancelled or dropped.
    pub(super) fn finish_cancelled(&mut self) {
        if self.done {
            return;
        }
        if self.output_chars > 0 {
            let u = self.effective_usage(None);
            self.record_usage(&u, true);
        }
        self.emit(AttemptOutcome::Cancelled);
    }
}

impl Drop for AttemptReporter {
    fn drop(&mut self) {
        self.finish_cancelled();
    }
}
