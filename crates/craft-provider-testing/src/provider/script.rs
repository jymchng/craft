//! Streaming scripts: [`MockStreamChunk`] and the player that turns a script into the
//! production [`StreamEvent`] stream.
//!
//! # Script semantics
//!
//! A script is emitted **in the order given** ("configurable chunk ordering"), with
//! two conveniences so that the common script `[text("Hello"), text(", world")]` is a
//! well-formed stream:
//!
//! * a `Start` event is inserted before the first event chunk (after any leading
//!   delays) unless the script contains an explicit [`MockStreamChunk::start`]; a script
//!   with no event chunk but an `error`/`truncate` gets none;
//! * a `Finish` event (`ToolCalls` if the script has tool-call chunks, else `Stop`)
//!   is appended unless the script contains an explicit finish, an
//!   [`error`](MockStreamChunk::error) or a [`truncate`](MockStreamChunk::truncate).
//!
//! Everything else is verbatim: no usage is injected, and chunks are not reordered. To
//! simulate a stream that ends without its terminal event, finish the script with
//! `truncate()`; the consumer then sees what a dropped connection produces
//! (`StreamInterrupted` from `collect_response`). A script of only `truncate()` yields
//! a stream with no events at all.
//!
//! # Time
//!
//! [`MockStreamChunk::delay`] waits with [`tokio::time::sleep`], so tests running under
//! `#[tokio::test(start_paused = true)]` (or `tokio::time::pause()`) advance virtual
//! time instead of sleeping. A pending delay is raced against the stream's
//! cancellation token and the call deadline, so cancellation and timeouts are prompt.

use std::collections::VecDeque;
use std::time::Duration;

use craft_provider::{EventStream, FinishReason, Metadata, ProviderError, StreamEvent, Usage};
use futures::StreamExt;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::error::MockError;

#[derive(Debug, Clone)]
pub(crate) enum ChunkKind {
    Event(StreamEvent),
    Delay(Duration),
    Error(MockError),
    Truncate,
}

/// One step of a scripted stream. See the [module docs](self) for the semantics.
///
/// ```
/// use std::time::Duration;
/// use craft_provider::FinishReason;
/// use craft_provider_testing::provider::MockStreamChunk;
///
/// let script = [
///     MockStreamChunk::text("Hel"),
///     MockStreamChunk::delay(Duration::from_millis(50)),
///     MockStreamChunk::text("lo"),
///     MockStreamChunk::usage_tokens(12, 2),
///     MockStreamChunk::finish(FinishReason::Stop),
/// ];
/// assert_eq!(script.len(), 5);
/// ```
#[derive(Debug, Clone)]
pub struct MockStreamChunk {
    pub(crate) kind: ChunkKind,
}

impl MockStreamChunk {
    fn event(ev: StreamEvent) -> Self {
        Self {
            kind: ChunkKind::Event(ev),
        }
    }

    /// An explicit `Start` event (suppresses the automatic one).
    #[must_use]
    pub fn start(id: impl Into<String>, model: impl Into<String>) -> Self {
        Self::event(StreamEvent::Start {
            id: Some(id.into()),
            model: Some(model.into()),
            request_id: None,
        })
    }

    /// A text delta.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::event(StreamEvent::TextDelta { text: text.into() })
    }

    /// A reasoning (summary) delta.
    #[must_use]
    pub fn reasoning(text: impl Into<String>) -> Self {
        Self::event(StreamEvent::ReasoningSummaryDelta {
            text: text.into(),
            signature: None,
            redacted_data: None,
        })
    }

    /// The first delta of a tool call: carries the call id and tool name and no
    /// arguments yet. `index` is the opaque per-response key; later
    /// [`tool_call_delta`](Self::tool_call_delta)s with the same index extend it.
    #[must_use]
    pub fn tool_call_start(index: u32, id: impl Into<String>, name: impl Into<String>) -> Self {
        Self::event(StreamEvent::ToolCallDelta {
            index,
            id: Some(id.into()),
            name: Some(name.into()),
            arguments_delta: String::new(),
        })
    }

    /// A fragment of the JSON arguments text of tool call `index`. Fragments may split
    /// the JSON anywhere (partial arguments).
    #[must_use]
    pub fn tool_call_delta(index: u32, arguments_fragment: impl Into<String>) -> Self {
        Self::event(StreamEvent::ToolCallDelta {
            index,
            id: None,
            name: None,
            arguments_delta: arguments_fragment.into(),
        })
    }

    /// A tool call delta carrying id, name and a first argument fragment at once.
    #[must_use]
    pub fn tool_call(
        index: u32,
        id: impl Into<String>,
        name: impl Into<String>,
        arguments_fragment: impl Into<String>,
    ) -> Self {
        Self::event(StreamEvent::ToolCallDelta {
            index,
            id: Some(id.into()),
            name: Some(name.into()),
            arguments_delta: arguments_fragment.into(),
        })
    }

    /// A cumulative usage snapshot.
    #[must_use]
    pub fn usage(usage: Usage) -> Self {
        Self::event(StreamEvent::Usage(usage))
    }

    /// Provider-reported usage with the given input and output tokens.
    #[must_use]
    pub fn usage_tokens(input: u64, output: u64) -> Self {
        Self::usage(Usage::reported(input, output))
    }

    /// Provider metadata to merge into the response's `provider_metadata`.
    #[must_use]
    pub fn metadata(metadata: Metadata) -> Self {
        Self::event(StreamEvent::ProviderMetadata(metadata))
    }

    /// An explicit terminal `Finish` event.
    #[must_use]
    pub fn finish(reason: FinishReason) -> Self {
        Self::event(StreamEvent::Finish {
            reason,
            raw_reason: None,
        })
    }

    /// A `Finish` event with the provider's own reason string.
    #[must_use]
    pub fn finish_with_raw(reason: FinishReason, raw: impl Into<String>) -> Self {
        Self::event(StreamEvent::Finish {
            reason,
            raw_reason: Some(raw.into()),
        })
    }

    /// Any production event, verbatim (escape hatch for unusual orderings).
    #[must_use]
    pub fn raw_event(event: StreamEvent) -> Self {
        Self::event(event)
    }

    /// Waits before the next chunk (virtual-time friendly).
    #[must_use]
    pub fn delay(duration: Duration) -> Self {
        Self {
            kind: ChunkKind::Delay(duration),
        }
    }

    /// A terminal failure delivered as an `Err` item. The stream ends after it and no
    /// `Finish` is appended. The automatic `Start` is inserted before the first
    /// *event* chunk only, so a script that begins with `error(..)` fails as its very
    /// first item (the router may still retry or fall back), while `[text(..),
    /// error(..)]` fails mid-stream (the router surfaces it to the consumer).
    #[must_use]
    pub fn error(error: MockError) -> Self {
        Self {
            kind: ChunkKind::Error(error),
        }
    }

    /// Ends the stream here without a `Finish` (a dropped connection).
    #[must_use]
    pub fn truncate() -> Self {
        Self {
            kind: ChunkKind::Truncate,
        }
    }
}

/// A script item after preparation.
#[derive(Debug, Clone)]
pub(crate) enum PlayItem {
    Event(StreamEvent),
    Delay(Duration),
    Fail(ProviderError),
    End,
}

/// Inserts the automatic `Start`/`Finish` and resolves errors.
pub(crate) fn prepare(
    chunks: &[MockStreamChunk],
    auto_start: StreamEvent,
    to_error: impl Fn(&MockError) -> ProviderError,
) -> Vec<PlayItem> {
    let mut has_start = false;
    let mut has_terminal = false;
    let mut has_tool = false;
    for c in chunks {
        match &c.kind {
            ChunkKind::Event(StreamEvent::Start { .. }) => has_start = true,
            ChunkKind::Event(StreamEvent::Finish { .. } | StreamEvent::Error(_))
            | ChunkKind::Error(_)
            | ChunkKind::Truncate => has_terminal = true,
            ChunkKind::Event(StreamEvent::ToolCallDelta { .. }) => has_tool = true,
            _ => {}
        }
    }
    let mut out = Vec::with_capacity(chunks.len() + 2);
    let mut start = (!has_start).then_some(auto_start);
    for c in chunks {
        if let Some(s) = start.take_if(|_| matches!(c.kind, ChunkKind::Event(_))) {
            out.push(PlayItem::Event(s));
        }
        out.push(match &c.kind {
            ChunkKind::Event(ev) => PlayItem::Event(ev.clone()),
            ChunkKind::Delay(d) => PlayItem::Delay(*d),
            ChunkKind::Error(e) => PlayItem::Fail(to_error(e)),
            ChunkKind::Truncate => PlayItem::End,
        });
    }
    if !has_terminal && let Some(s) = start.take() {
        out.push(PlayItem::Event(s));
    }
    if !has_terminal {
        let (reason, raw) = if has_tool {
            (FinishReason::ToolCalls, "tool_calls")
        } else {
            (FinishReason::Stop, "stop")
        };
        out.push(PlayItem::Event(StreamEvent::Finish {
            reason,
            raw_reason: Some(raw.to_owned()),
        }));
    }
    out
}

enum Paused {
    Elapsed,
    Cancelled,
    Deadline,
}

async fn pause(token: &CancellationToken, deadline: Option<Instant>, d: Duration) -> Paused {
    let deadline_hit = async {
        match deadline {
            Some(dl) => tokio::time::sleep_until(dl).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        biased;
        () = token.cancelled() => Paused::Cancelled,
        () = deadline_hit => Paused::Deadline,
        () = tokio::time::sleep(d) => Paused::Elapsed,
    }
}

/// Waits `d`, racing cancellation and the deadline. Returns the error to surface.
pub(crate) async fn wait_latency(
    token: &CancellationToken,
    deadline: Option<Instant>,
    d: Duration,
) -> Result<(), ProviderError> {
    match pause(token, deadline, d).await {
        Paused::Elapsed => Ok(()),
        Paused::Cancelled => Err(ProviderError::cancelled()),
        Paused::Deadline => Err(ProviderError::timeout("call deadline exceeded")),
    }
}

struct Player {
    items: VecDeque<PlayItem>,
    token: CancellationToken,
    deadline: Option<Instant>,
    done: bool,
}

/// Plays prepared items as an event stream. The stream ends (without an item) as soon
/// as `token` is cancelled; the wrapping `ChatStream` reports the cancellation.
pub(crate) fn play(
    items: Vec<PlayItem>,
    token: CancellationToken,
    deadline: Option<Instant>,
) -> EventStream {
    let state = Player {
        items: items.into(),
        token,
        deadline,
        done: false,
    };
    futures::stream::unfold(state, |mut st| async move {
        loop {
            if st.done || st.token.is_cancelled() {
                return None;
            }
            match st.items.pop_front()? {
                PlayItem::Delay(d) => match pause(&st.token, st.deadline, d).await {
                    Paused::Elapsed => {}
                    Paused::Cancelled => return None,
                    Paused::Deadline => {
                        st.done = true;
                        return Some((Err(ProviderError::timeout("call deadline exceeded")), st));
                    }
                },
                PlayItem::Event(ev) => return Some((Ok(ev), st)),
                PlayItem::Fail(e) => {
                    st.done = true;
                    return Some((Err(e), st));
                }
                PlayItem::End => return None,
            }
        }
    })
    .boxed()
}
