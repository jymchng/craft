//! Wraps a provider stream so the router can finish attempt bookkeeping when the
//! stream ends, fails or is dropped.

use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use craft_observability::CircuitBreaker;
use futures::{Stream, StreamExt};

use super::attempt::AttemptReporter;
use super::is_health_failure;
use crate::error::ProviderError;
use crate::stream::{ChatStream, StreamEvent, normalize_item};

pub(super) struct RoutedStream {
    first: Option<StreamEvent>,
    inner: ChatStream,
    reporter: AttemptReporter,
    breaker: Arc<CircuitBreaker>,
    finished: bool,
    ended: bool,
}

impl RoutedStream {
    pub(super) fn new(
        first: StreamEvent,
        inner: ChatStream,
        mut reporter: AttemptReporter,
        breaker: Arc<CircuitBreaker>,
    ) -> Self {
        track(&mut reporter, &first);
        Self {
            first: Some(first),
            inner,
            reporter,
            breaker,
            finished: false,
            ended: false,
        }
    }
}

impl RoutedStream {
    /// Reports the stream's outcome to the circuit breaker. The router's permit for
    /// the attempt was released at the first event, so a fresh one is requested; if
    /// the breaker has meanwhile moved on (open, or probe slots busy) the verdict is
    /// dropped, which is acceptable for a health heuristic.
    fn verdict(&self, ok: bool) {
        if let Ok(p) = self.breaker.try_acquire() {
            if ok {
                p.record_success();
            } else {
                p.record_failure();
            }
        }
    }

    fn finish_ok(&mut self, reason: crate::types::FinishReason) {
        self.finished = true;
        self.verdict(true);
        self.reporter.finish_success(reason, None);
    }
}

fn track(reporter: &mut AttemptReporter, ev: &StreamEvent) {
    match ev {
        StreamEvent::TextDelta { text } | StreamEvent::ReasoningSummaryDelta { text, .. } => {
            reporter.content(text.chars().count());
        }
        StreamEvent::ToolCallDelta {
            name,
            arguments_delta,
            ..
        } => {
            let n = name.as_ref().map_or(0, |n| n.chars().count());
            reporter.content(n + arguments_delta.chars().count());
        }
        StreamEvent::Usage(u) => reporter.reported_usage(u.clone()),
        _ => {}
    }
}

impl Stream for RoutedStream {
    type Item = Result<StreamEvent, ProviderError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = &mut *self;
        if this.ended {
            return Poll::Ready(None);
        }
        if let Some(ev) = this.first.take() {
            if let StreamEvent::Finish { reason, .. } = &ev {
                this.finish_ok(*reason);
            }
            return Poll::Ready(Some(Ok(ev)));
        }
        match this.inner.poll_next_unpin(cx) {
            Poll::Pending => Poll::Pending,
            Poll::Ready(Some(item)) => match normalize_item(item) {
                Ok(ev) => {
                    track(&mut this.reporter, &ev);
                    if let StreamEvent::Finish { reason, .. } = &ev {
                        this.finish_ok(*reason);
                    }
                    Poll::Ready(Some(Ok(ev)))
                }
                Err(e) => {
                    this.ended = true;
                    if !this.finished {
                        if is_health_failure(&e) {
                            this.verdict(false);
                        }
                        this.reporter.finish_failed(&e);
                    }
                    Poll::Ready(Some(Err(e)))
                }
            },
            Poll::Ready(None) => {
                this.ended = true;
                if !this.finished {
                    let e =
                        ProviderError::stream_interrupted("stream ended without a finish event");
                    this.verdict(false);
                    this.reporter.finish_failed(&e);
                }
                Poll::Ready(None)
            }
        }
    }
}
