//! An SSE response body that the adapters can read to its end after the
//! provider's terminal event.
//!
//! An adapter stops interpreting a stream at the terminal event (`message_stop`,
//! `[DONE]`), but the HTTP body usually has a few bytes left: the end of the chunked
//! encoding, sometimes a trailing comment or blank line. A body dropped before its
//! end cannot return its HTTP/1.1 connection to the pool, so every streamed call
//! would pay for a new connection. [`SseBody::drain`] reads the remainder within a
//! small budget ([`DRAIN_MAX_BYTES`], [`DRAIN_MAX_TIME`]) and gives up (dropping the
//! body, which closes the connection) when the server keeps the body open.
//!
//! The drain never delays an event: adapters yield every event first and drain when
//! the consumer polls again. [`SseBody::finish_buffered`] consumes, without waiting,
//! an end of body that has already arrived, so even a consumer that drops the stream
//! right after `Finish` keeps the connection when the server ended the body promptly.
//! Cancellation is honoured throughout because the transport's body stream observes
//! the call's cancellation token.

use std::collections::VecDeque;
use std::time::Duration;

use futures::{FutureExt, StreamExt};

use crate::error::TransportError;
use crate::sse::{DEFAULT_MAX_EVENT_BYTES, SseEvent, SseParser};
use crate::transport::BodyStream;

/// Most bytes read after the terminal event before the body is dropped instead.
pub(crate) const DRAIN_MAX_BYTES: usize = 64 * 1024;
/// Longest wait for the end of the body after the terminal event. Covers a server
/// that writes the terminating chunk as a separate segment (Nagle plus delayed ACK
/// can hold it back for tens of milliseconds); a server that keeps the body open
/// costs the consumer at most this long after `Finish`.
pub(crate) const DRAIN_MAX_TIME: Duration = Duration::from_millis(250);

/// How a drain ended (for tracing and tests).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum DrainOutcome {
    /// The body ended: the connection can be reused.
    Complete,
    /// More than [`DRAIN_MAX_BYTES`] arrived; the body was dropped.
    TooManyBytes,
    /// The body did not end within [`DRAIN_MAX_TIME`]; it was dropped.
    TimedOut,
    /// The body failed (including cancellation); it was dropped.
    Failed,
}

/// A body stream plus an incremental SSE parser.
pub(crate) struct SseBody {
    body: BodyStream,
    parser: SseParser,
    pending: VecDeque<SseEvent>,
    ended: bool,
}

impl SseBody {
    pub(crate) fn new(body: BodyStream) -> Self {
        Self {
            body,
            parser: SseParser::with_limit(DEFAULT_MAX_EVENT_BYTES),
            pending: VecDeque::new(),
            ended: false,
        }
    }

    /// The next event; `None` once the body has ended (an incomplete trailing event
    /// is discarded, as [`crate::sse::sse_events`] does).
    ///
    /// # Errors
    /// A transport error, or `BodyTooLarge` for an event over the parser limit.
    pub(crate) async fn next_event(&mut self) -> Option<Result<SseEvent, TransportError>> {
        loop {
            if let Some(ev) = self.pending.pop_front() {
                return Some(Ok(ev));
            }
            if self.ended {
                return None;
            }
            match self.body.next().await {
                Some(Ok(bytes)) => match self.parser.push(&bytes) {
                    Ok(events) => self.pending.extend(events),
                    Err(e) => {
                        self.ended = true;
                        return Some(Err(TransportError::BodyTooLarge { limit: e.limit }));
                    }
                },
                Some(Err(e)) => {
                    self.ended = true;
                    return Some(Err(e));
                }
                None => {
                    self.ended = true;
                    self.parser.finish();
                }
            }
        }
    }

    /// Consumes whatever the transport has already buffered, without waiting.
    /// Returns `true` when the body is known to have ended.
    pub(crate) fn finish_buffered(&mut self) -> bool {
        let mut read = 0usize;
        while !self.ended && read <= DRAIN_MAX_BYTES {
            match self.body.next().now_or_never() {
                Some(Some(Ok(bytes))) => read += bytes.len(),
                Some(Some(Err(_)) | None) => self.ended = true,
                None => return false,
            }
        }
        self.ended
    }

    /// Reads the rest of the body within the drain budget. Events after the
    /// terminal one are ignored: the response is already complete.
    pub(crate) async fn drain(mut self) -> DrainOutcome {
        if self.ended {
            return DrainOutcome::Complete;
        }
        let read_to_end = async {
            let mut read = 0usize;
            loop {
                match self.body.next().await {
                    None => return DrainOutcome::Complete,
                    Some(Err(_)) => return DrainOutcome::Failed,
                    Some(Ok(bytes)) => {
                        read += bytes.len();
                        if read > DRAIN_MAX_BYTES {
                            return DrainOutcome::TooManyBytes;
                        }
                    }
                }
            }
        };
        let outcome = tokio::time::timeout(DRAIN_MAX_TIME, read_to_end)
            .await
            .unwrap_or(DrainOutcome::TimedOut);
        tracing::trace!(?outcome, "stream body drained after its terminal event");
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bytes::Bytes;

    fn body(items: Vec<Result<&'static [u8], TransportError>>, hang: bool) -> BodyStream {
        let s = futures::stream::iter(
            items
                .into_iter()
                .map(|r| r.map(Bytes::from_static))
                .collect::<Vec<_>>(),
        );
        if hang {
            s.chain(futures::stream::pending()).boxed()
        } else {
            s.boxed()
        }
    }

    #[tokio::test]
    async fn events_then_a_clean_end() {
        let mut b = SseBody::new(body(
            vec![Ok(b"data: a\n\nda"), Ok(b"ta: b\n\ndata: c")],
            false,
        ));
        assert_eq!(b.next_event().await.unwrap().unwrap().data, "a");
        assert_eq!(b.next_event().await.unwrap().unwrap().data, "b");
        // The incomplete trailing event is discarded.
        assert!(b.next_event().await.is_none());
        assert!(b.finish_buffered());
        assert_eq!(b.drain().await, DrainOutcome::Complete);
    }

    #[tokio::test]
    async fn errors_end_the_body() {
        let mut b = SseBody::new(body(vec![Err(TransportError::Io("reset".into()))], false));
        assert!(b.next_event().await.unwrap().is_err());
        assert!(b.next_event().await.is_none());
    }

    #[tokio::test]
    async fn buffered_remainder_is_consumed_without_waiting() {
        let mut b = SseBody::new(body(
            vec![Ok(b"data: x\n\n"), Ok(b": trailing comment\n")],
            false,
        ));
        assert_eq!(b.next_event().await.unwrap().unwrap().data, "x");
        assert!(b.finish_buffered(), "the end was already there");
        let mut b = SseBody::new(body(vec![Ok(b"data: x\n\n")], true));
        assert_eq!(b.next_event().await.unwrap().unwrap().data, "x");
        assert!(
            !b.finish_buffered(),
            "a body that has not ended is not waited for"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn drain_is_bounded_in_time() {
        let mut b = SseBody::new(body(vec![Ok(b"data: x\n\n")], true));
        let _ = b.next_event().await;
        let started = tokio::time::Instant::now();
        assert_eq!(b.drain().await, DrainOutcome::TimedOut);
        assert_eq!(started.elapsed(), DRAIN_MAX_TIME);
    }

    #[tokio::test]
    async fn drain_is_bounded_in_bytes() {
        static BIG: [u8; DRAIN_MAX_BYTES] = [b' '; DRAIN_MAX_BYTES];
        let b = SseBody::new(body(vec![Ok(&BIG), Ok(b"x")], true));
        assert_eq!(b.drain().await, DrainOutcome::TooManyBytes);
    }

    #[tokio::test]
    async fn drain_reports_failures() {
        let b = SseBody::new(body(
            vec![Ok(b"data: x\n\n"), Err(TransportError::Cancelled)],
            false,
        ));
        assert_eq!(b.drain().await, DrainOutcome::Failed);
    }
}
