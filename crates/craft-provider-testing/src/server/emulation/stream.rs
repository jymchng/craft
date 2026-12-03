//! [`StreamOptions`]: how a streamed [`Reply`](super::Reply) is delivered.

use std::time::Duration;

use bytes::Bytes;

use super::ApiError;
use crate::common::{ResponseSpec, SseEvent, StreamStep, TransportFailure};

/// How a streamed response ends.
///
/// Event counts include the provider's terminal marker, so `TruncateAfter(n)` with `n`
/// smaller than the event count always loses the marker.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StreamEnding {
    /// Every event, then a clean close (the default).
    #[default]
    Complete,
    /// The first `n` events, then a clean close: no terminal marker, no error. The
    /// client sees a truncated stream.
    TruncateAfter(usize),
    /// The first `n` events and `bytes` bytes of the next one, then a clean close: the
    /// last event is cut mid-way.
    TruncateMidEvent {
        /// Whole events delivered before the cut.
        events: usize,
        /// Bytes of the following event delivered before the clean close.
        bytes: usize,
    },
    /// The first `n` events, then the connection is aborted: the client sees a
    /// transport error (reset / incomplete chunked body), not a clean EOF.
    AbortAfter(usize),
    /// The first `n` events, then a provider-native error event, then a clean close.
    ErrorAfter(usize, ApiError),
    /// The first `n` events, then silence until the client disconnects or the server
    /// stops. Use it to prove incremental delivery and to test client timeouts and
    /// cancellation.
    HangAfter(usize),
}

/// Delivery options for a streamed response.
///
/// ```
/// use std::time::Duration;
/// use craft_provider_testing::server::emulation::StreamOptions;
///
/// let opts = StreamOptions::new()
///     .chunk_size(4)                          // 4-character text deltas / argument fragments
///     .event_delay(Duration::from_millis(5))  // silence before every event
///     .split_bytes(7)                         // cut every event into 7-byte TCP writes
///     .abort_after(3);                        // then kill the connection
/// # let _ = opts;
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamOptions {
    pub(crate) chunk_size: Option<usize>,
    pub(crate) event_delay: Option<Duration>,
    pub(crate) split_bytes: Option<usize>,
    pub(crate) ending: StreamEnding,
    pub(crate) terminal_marker: bool,
    pub(crate) include_usage: bool,
    pub(crate) pings: bool,
}

impl Default for StreamOptions {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamOptions {
    /// Whole-piece deltas, no delays, every event, terminal marker, usage and (Anthropic)
    /// `ping` included.
    #[must_use]
    pub fn new() -> Self {
        Self {
            chunk_size: None,
            event_delay: None,
            split_bytes: None,
            ending: StreamEnding::Complete,
            terminal_marker: true,
            include_usage: true,
            pings: true,
        }
    }

    /// Splits text, reasoning and tool-argument text into pieces of at most `chars`
    /// characters (one delta per piece).
    #[must_use]
    pub fn chunk_size(mut self, chars: usize) -> Self {
        self.chunk_size = Some(chars);
        self
    }

    /// Stays silent for `delay` before every event ([`StreamStep::Delay`], virtual-time
    /// friendly).
    #[must_use]
    pub fn event_delay(mut self, delay: Duration) -> Self {
        self.event_delay = Some(delay);
        self
    }

    /// Cuts every event's bytes into body chunks of at most `bytes` bytes, so an event
    /// arrives over several TCP writes. Exercises the client's incremental SSE parser.
    #[must_use]
    pub fn split_bytes(mut self, bytes: usize) -> Self {
        self.split_bytes = Some(bytes.max(1));
        self
    }

    /// Omits the provider's terminal marker (`data: [DONE]` / `message_stop`) while
    /// keeping the stream otherwise intact and cleanly closed.
    #[must_use]
    pub fn without_terminal_marker(mut self) -> Self {
        self.terminal_marker = false;
        self
    }

    /// Omits the usage report (OpenAI: the trailing usage chunk, which real servers only
    /// send when `stream_options.include_usage` was requested).
    #[must_use]
    pub fn without_usage(mut self) -> Self {
        self.include_usage = false;
        self
    }

    /// Omits Anthropic `ping` events.
    #[must_use]
    pub fn without_pings(mut self) -> Self {
        self.pings = false;
        self
    }

    /// Sets the ending explicitly.
    #[must_use]
    pub fn ending(mut self, ending: StreamEnding) -> Self {
        self.ending = ending;
        self
    }

    /// See [`StreamEnding::TruncateAfter`].
    #[must_use]
    pub fn truncate_after(self, events: usize) -> Self {
        self.ending(StreamEnding::TruncateAfter(events))
    }

    /// See [`StreamEnding::TruncateMidEvent`].
    #[must_use]
    pub fn truncate_mid_event(self, events: usize, bytes: usize) -> Self {
        self.ending(StreamEnding::TruncateMidEvent { events, bytes })
    }

    /// See [`StreamEnding::AbortAfter`].
    #[must_use]
    pub fn abort_after(self, events: usize) -> Self {
        self.ending(StreamEnding::AbortAfter(events))
    }

    /// See [`StreamEnding::ErrorAfter`].
    #[must_use]
    pub fn error_after(self, events: usize, error: ApiError) -> Self {
        self.ending(StreamEnding::ErrorAfter(events, error))
    }

    /// See [`StreamEnding::HangAfter`].
    #[must_use]
    pub fn hang_after(self, events: usize) -> Self {
        self.ending(StreamEnding::HangAfter(events))
    }
}

/// Turns rendered events into a streaming `200 text/event-stream` response, applying
/// pacing, byte splitting and the requested ending.
pub(crate) fn sse_response(
    mut events: Vec<SseEvent>,
    opts: &StreamOptions,
    error_event: impl FnOnce(&ApiError) -> SseEvent,
    request_id: Option<&str>,
) -> ResponseSpec {
    let mut tail: Vec<StreamStep> = Vec::new();
    let mut partial: Option<Bytes> = None;
    match &opts.ending {
        StreamEnding::Complete => {}
        StreamEnding::TruncateAfter(n) => events.truncate(*n),
        StreamEnding::TruncateMidEvent { events: n, bytes } => {
            if let Some(next) = events.get(*n) {
                let rendered = next.render();
                let cut = (*bytes).min(rendered.len());
                partial = Some(Bytes::copy_from_slice(&rendered.as_bytes()[..cut]));
            }
            events.truncate(*n);
        }
        StreamEnding::AbortAfter(n) => {
            events.truncate(*n);
            tail.push(StreamStep::Error(TransportFailure::io(
                "connection aborted by the mock server",
            )));
        }
        StreamEnding::ErrorAfter(n, err) => {
            events.truncate(*n);
            events.push(error_event(err));
        }
        StreamEnding::HangAfter(n) => {
            events.truncate(*n);
            tail.push(StreamStep::Hang);
        }
    }
    let mut steps: Vec<StreamStep> = Vec::new();
    for ev in &events {
        if let Some(d) = opts.event_delay {
            steps.push(StreamStep::Delay(d));
        }
        let bytes = Bytes::from(ev.render());
        match opts.split_bytes {
            Some(n) => steps.extend(StreamStep::chunked(&bytes, n)),
            None => steps.push(StreamStep::Chunk(bytes)),
        }
    }
    if let Some(p) = partial.filter(|p| !p.is_empty()) {
        if let Some(d) = opts.event_delay {
            steps.push(StreamStep::Delay(d));
        }
        steps.push(StreamStep::Chunk(p));
    }
    steps.extend(tail);
    let mut spec = ResponseSpec::stream(200, steps).with_content_type("text/event-stream");
    if let Some(id) = request_id {
        spec = spec.with_header("x-request-id", id);
    }
    spec
}
