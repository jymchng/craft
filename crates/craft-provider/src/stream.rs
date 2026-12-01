//! Streaming: the production event type, the stream handle and the accumulator
//! that reconstructs a [`ChatResponse`].
//!
//! # Event semantics
//!
//! * A well-formed stream is `Start`, any number of deltas / `Usage` /
//!   `ProviderMetadata` events, then exactly one `Finish`.
//! * `ToolCallDelta::index` is an opaque key identifying one tool call within the
//!   response (OpenAI: the `index` field; Anthropic: the content block index). The
//!   first delta for an index normally carries `id` and `name`; later ones carry
//!   argument fragments only.
//! * `Usage` events are cumulative snapshots; the last one wins.
//! * Failures are normally delivered as `Err` items. [`StreamEvent::Error`] exists
//!   so a failed stream can be *recorded* and replayed as plain events;
//!   [`normalize_item`] converts between the two forms and consumers
//!   (accumulator, router) accept either.

use std::collections::BTreeMap;
use std::pin::Pin;
use std::task::{Context, Poll};

use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::error::{ProviderError, ProviderResult};
use crate::types::{ChatResponse, ContentBlock, FinishReason, Metadata, Usage};

/// One incremental piece of a streaming response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    /// The response has begun.
    Start {
        /// Provider response id.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Serving model, as reported.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        model: Option<String>,
        /// Provider request id from response headers.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        request_id: Option<String>,
    },
    /// Text appended to the current text block.
    TextDelta {
        /// The text.
        text: String,
    },
    /// A fragment of a tool call.
    ToolCallDelta {
        /// Opaque per-response key of the tool call.
        index: u32,
        /// Call id (first delta).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        /// Tool name (first delta).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// A fragment of the JSON arguments text.
        arguments_delta: String,
    },
    /// A fragment of reasoning (summary) text.
    ReasoningSummaryDelta {
        /// Reasoning text.
        text: String,
        /// Integrity signature, when the provider sends one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        /// Opaque redacted reasoning payload that must be echoed back verbatim.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        redacted_data: Option<String>,
    },
    /// Cumulative usage snapshot.
    Usage(Usage),
    /// Provider-specific data to merge into `provider_metadata`.
    ProviderMetadata(Metadata),
    /// The response is complete.
    Finish {
        /// Normalised reason.
        reason: FinishReason,
        /// The provider's own reason string.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        raw_reason: Option<String>,
    },
    /// A terminal failure, in recordable form. See the module docs.
    Error(ProviderError),
}

impl StreamEvent {
    /// Converts a stream item into a recordable event (`Err` becomes `Error`).
    #[must_use]
    pub fn from_item(item: ProviderResult<StreamEvent>) -> StreamEvent {
        match item {
            Ok(ev) => ev,
            Err(e) => StreamEvent::Error(e),
        }
    }
}

/// Turns the in-band [`StreamEvent::Error`] form into the `Err` form.
///
/// # Errors
/// The wrapped error for `Error` events and `Err` items.
pub fn normalize_item(item: ProviderResult<StreamEvent>) -> ProviderResult<StreamEvent> {
    match item {
        Ok(StreamEvent::Error(e)) | Err(e) => Err(e),
        Ok(ev) => Ok(ev),
    }
}

/// The boxed event stream inside a [`ChatStream`].
pub type EventStream = BoxStream<'static, ProviderResult<StreamEvent>>;

/// A stream of [`StreamEvent`]s with an explicit cancellation handle.
///
/// **Dropping the stream cancels it**: the underlying HTTP body is dropped (closing
/// the connection) and the stream's cancellation token is triggered so any helper
/// task stops. Use [`ChatStream::cancel`] to cancel without dropping.
#[must_use = "streams do nothing unless polled"]
pub struct ChatStream {
    inner: EventStream,
    cancel: CancellationToken,
    cancel_reported: bool,
}

impl std::fmt::Debug for ChatStream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatStream")
            .field("cancelled", &self.cancel.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl ChatStream {
    /// Wraps a stream. `cancel` is triggered on [`cancel`](Self::cancel) and on drop.
    pub fn new(inner: EventStream, cancel: CancellationToken) -> Self {
        Self {
            inner,
            cancel,
            cancel_reported: false,
        }
    }

    /// Wraps a stream with a fresh token.
    pub fn from_stream(inner: EventStream) -> Self {
        Self::new(inner, CancellationToken::new())
    }

    /// A stream yielding the given items then ending.
    pub fn from_items(items: Vec<ProviderResult<StreamEvent>>) -> Self {
        Self::from_stream(futures::stream::iter(items).boxed())
    }

    /// Cancels the stream; the next poll yields `Err(Cancelled)` once, then ends.
    pub fn cancel(&self) {
        self.cancel.cancel();
    }

    /// The token cancelled by [`cancel`](Self::cancel) and by drop.
    #[must_use]
    pub fn cancel_token(&self) -> &CancellationToken {
        &self.cancel
    }

    /// Reads the stream to the end and reconstructs the full response.
    ///
    /// # Errors
    /// The first stream error, or `StreamInterrupted` when the stream ends before
    /// `Finish`, or `ResponseParse` for invalid tool-call arguments.
    pub async fn collect_response(mut self) -> ProviderResult<ChatResponse> {
        let mut acc = StreamAccumulator::new();
        while let Some(item) = self.next().await {
            acc.push(item?)?;
        }
        acc.finish()
    }
}

impl Stream for ChatStream {
    type Item = ProviderResult<StreamEvent>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.cancel.is_cancelled() {
            // Report the cancellation once so consumers can tell it from a clean end.
            if self.cancel_reported {
                return Poll::Ready(None);
            }
            self.cancel_reported = true;
            return Poll::Ready(Some(Err(ProviderError::cancelled())));
        }
        self.inner.poll_next_unpin(cx)
    }
}

impl Drop for ChatStream {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

#[derive(Debug, Clone)]
enum Block {
    Text(String),
    Reasoning {
        text: String,
        signature: Option<String>,
        redacted_data: Option<String>,
    },
    Tool {
        key: u32,
    },
}

#[derive(Debug, Clone, Default)]
struct ToolAcc {
    id: Option<String>,
    name: Option<String>,
    args: String,
}

/// Rebuilds a [`ChatResponse`] from stream events.
///
/// Feed events with [`push`](Self::push); call [`finish`](Self::finish) after the
/// stream ends. `finish` fails with `StreamInterrupted` when no `Finish` event was
/// seen and with `ResponseParse` when a tool call is missing its name or its
/// accumulated arguments are not valid JSON (empty arguments become `{}`).
/// [`snapshot`](Self::snapshot) gives a best-effort partial response for
/// interrupted streams.
#[derive(Debug, Clone, Default)]
pub struct StreamAccumulator {
    id: Option<String>,
    model: Option<String>,
    request_id: Option<String>,
    blocks: Vec<Block>,
    tools: BTreeMap<u32, ToolAcc>,
    usage: Option<Usage>,
    metadata: Metadata,
    finish: Option<(FinishReason, Option<String>)>,
    started: bool,
}

impl StreamAccumulator {
    /// An empty accumulator.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Whether a `Finish` event has been seen.
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finish.is_some()
    }

    /// Whether any event has been seen.
    #[must_use]
    pub fn has_started(&self) -> bool {
        self.started
    }

    /// Applies one event.
    ///
    /// # Errors
    /// The wrapped error for [`StreamEvent::Error`]; `ResponseParse` for events
    /// after `Finish`.
    pub fn push(&mut self, event: StreamEvent) -> ProviderResult<()> {
        if self.finish.is_some()
            && !matches!(
                event,
                StreamEvent::Error(_) | StreamEvent::Usage(_) | StreamEvent::ProviderMetadata(_)
            )
        {
            return Err(ProviderError::response_parse(
                "stream produced content after its finish event",
            ));
        }
        self.started = true;
        match event {
            StreamEvent::Start {
                id,
                model,
                request_id,
            } => {
                self.id = id.or(self.id.take());
                self.model = model.or(self.model.take());
                self.request_id = request_id.or(self.request_id.take());
            }
            StreamEvent::TextDelta { text } => {
                if text.is_empty() {
                    return Ok(());
                }
                match self.blocks.last_mut() {
                    Some(Block::Text(t)) => t.push_str(&text),
                    _ => self.blocks.push(Block::Text(text)),
                }
            }
            StreamEvent::ReasoningSummaryDelta {
                text,
                signature,
                redacted_data,
            } => match self.blocks.last_mut() {
                Some(Block::Reasoning {
                    text: t,
                    signature: s,
                    redacted_data: r,
                }) if redacted_data.is_none() && r.is_none() => {
                    t.push_str(&text);
                    if signature.is_some() {
                        *s = signature;
                    }
                }
                _ => self.blocks.push(Block::Reasoning {
                    text,
                    signature,
                    redacted_data,
                }),
            },
            StreamEvent::ToolCallDelta {
                index,
                id,
                name,
                arguments_delta,
            } => {
                if !self.tools.contains_key(&index) {
                    self.blocks.push(Block::Tool { key: index });
                }
                let t = self.tools.entry(index).or_default();
                if let Some(id) = id {
                    t.id = Some(id);
                }
                if let Some(name) = name {
                    t.name = Some(name);
                }
                t.args.push_str(&arguments_delta);
            }
            StreamEvent::Usage(u) => self.usage = Some(u),
            StreamEvent::ProviderMetadata(m) => self.metadata.extend(m),
            StreamEvent::Finish { reason, raw_reason } => self.finish = Some((reason, raw_reason)),
            StreamEvent::Error(e) => return Err(e),
        }
        Ok(())
    }

    fn build(&self, strict: bool) -> ProviderResult<Vec<ContentBlock>> {
        let mut out = Vec::with_capacity(self.blocks.len());
        for b in &self.blocks {
            match b {
                Block::Text(t) => out.push(ContentBlock::Text { text: t.clone() }),
                Block::Reasoning {
                    text,
                    signature,
                    redacted_data,
                } => out.push(ContentBlock::Reasoning {
                    text: text.clone(),
                    signature: signature.clone(),
                    redacted_data: redacted_data.clone(),
                }),
                Block::Tool { key } => {
                    let t = self.tools.get(key).cloned().unwrap_or_default();
                    let name = match t.name {
                        Some(n) if !n.is_empty() => n,
                        _ if strict => {
                            return Err(ProviderError::response_parse(
                                "tool call in stream has no name",
                            ));
                        }
                        _ => String::new(),
                    };
                    let id = t.id.unwrap_or_else(|| format!("call_{key}"));
                    let arguments = if t.args.trim().is_empty() {
                        Value::Object(serde_json::Map::new())
                    } else {
                        match serde_json::from_str::<Value>(&t.args) {
                            Ok(v) => v,
                            Err(e) if strict => {
                                return Err(ProviderError::from_json_error(
                                    &format!("arguments of tool call {name:?}"),
                                    &e,
                                ));
                            }
                            Err(_) => Value::String(t.args.clone()),
                        }
                    };
                    out.push(ContentBlock::ToolCall {
                        id,
                        name,
                        arguments,
                    });
                }
            }
        }
        Ok(out)
    }

    /// A best-effort response from what has arrived so far. Invalid tool-call
    /// arguments are kept as a JSON string of the raw text; a missing finish reason
    /// is reported as [`FinishReason::Other`] with raw reason `"interrupted"`.
    #[must_use]
    pub fn snapshot(&self) -> ChatResponse {
        let (finish_reason, raw_finish_reason) = self
            .finish
            .clone()
            .unwrap_or((FinishReason::Other, Some("interrupted".to_owned())));
        ChatResponse {
            id: self.id.clone(),
            model: self.model.clone().unwrap_or_default(),
            content: self.build(false).unwrap_or_default(),
            finish_reason,
            raw_finish_reason,
            usage: self.usage.clone(),
            request_id: self.request_id.clone(),
            provider_metadata: self.metadata.clone(),
        }
    }

    /// Completes the response.
    ///
    /// # Errors
    /// `StreamInterrupted` without a `Finish`; `ResponseParse` for invalid tool calls.
    pub fn finish(self) -> ProviderResult<ChatResponse> {
        let Some((finish_reason, raw_finish_reason)) = self.finish.clone() else {
            return Err(ProviderError::stream_interrupted(
                "stream ended without a finish event",
            ));
        };
        let content = self.build(true)?;
        Ok(ChatResponse {
            id: self.id,
            model: self.model.unwrap_or_default(),
            content,
            finish_reason,
            raw_finish_reason,
            usage: self.usage,
            request_id: self.request_id,
            provider_metadata: self.metadata,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::ProviderErrorKind;
    use serde_json::json;

    fn tc(index: u32, id: Option<&str>, name: Option<&str>, args: &str) -> StreamEvent {
        StreamEvent::ToolCallDelta {
            index,
            id: id.map(str::to_owned),
            name: name.map(str::to_owned),
            arguments_delta: args.to_owned(),
        }
    }

    fn fin() -> StreamEvent {
        StreamEvent::Finish {
            reason: FinishReason::Stop,
            raw_reason: Some("stop".into()),
        }
    }

    #[test]
    fn accumulates_text_tools_and_usage() {
        let mut a = StreamAccumulator::new();
        for e in [
            StreamEvent::Start {
                id: Some("r1".into()),
                model: Some("m".into()),
                request_id: None,
            },
            StreamEvent::TextDelta { text: "Hel".into() },
            StreamEvent::TextDelta { text: "lo".into() },
            tc(0, Some("c1"), Some("a"), "{\"x\":"),
            tc(1, Some("c2"), Some("b"), ""),
            tc(0, None, None, "1}"),
            tc(1, None, None, "{}"),
            StreamEvent::Usage(Usage::reported(3, 4)),
            fin(),
        ] {
            a.push(e).unwrap();
        }
        let r = a.finish().unwrap();
        assert_eq!(r.id.as_deref(), Some("r1"));
        assert_eq!(r.text(), "Hello");
        assert_eq!(
            r.tool_calls(),
            vec![("c1", "a", &json!({"x": 1})), ("c2", "b", &json!({}))]
        );
        assert_eq!(r.usage.unwrap().total_tokens, 7);
    }

    #[test]
    fn missing_finish_is_interruption() {
        let mut a = StreamAccumulator::new();
        a.push(StreamEvent::TextDelta { text: "x".into() }).unwrap();
        let snap = a.snapshot();
        assert_eq!(snap.text(), "x");
        assert_eq!(snap.raw_finish_reason.as_deref(), Some("interrupted"));
        assert!(matches!(
            a.finish().unwrap_err().kind(),
            ProviderErrorKind::StreamInterrupted
        ));
    }

    #[test]
    fn invalid_tool_arguments_fail_at_finish_not_before() {
        let mut a = StreamAccumulator::new();
        a.push(tc(0, Some("c"), Some("t"), "{\"a\":")).unwrap();
        a.push(fin()).unwrap();
        let snap = a.snapshot();
        assert_eq!(snap.tool_calls()[0].2, &json!("{\"a\":"));
        assert!(matches!(
            a.finish().unwrap_err().kind(),
            ProviderErrorKind::ResponseParse
        ));
    }

    #[test]
    fn missing_id_is_synthesised_and_missing_name_rejected() {
        let mut a = StreamAccumulator::new();
        a.push(tc(2, None, Some("t"), "")).unwrap();
        a.push(fin()).unwrap();
        assert_eq!(a.clone().finish().unwrap().tool_calls()[0].0, "call_2");
        let mut b = StreamAccumulator::new();
        b.push(tc(0, Some("c"), None, "{}")).unwrap();
        b.push(fin()).unwrap();
        assert!(b.finish().is_err());
    }

    #[test]
    fn content_after_finish_rejected_but_late_usage_allowed() {
        let mut a = StreamAccumulator::new();
        a.push(fin()).unwrap();
        a.push(StreamEvent::Usage(Usage::reported(1, 1))).unwrap();
        assert!(a.push(StreamEvent::TextDelta { text: "x".into() }).is_err());
        assert!(a.finish().unwrap().usage.is_some());
    }

    #[test]
    fn error_event_aborts() {
        let mut a = StreamAccumulator::new();
        let e = a
            .push(StreamEvent::Error(ProviderError::network("x")))
            .unwrap_err();
        assert!(matches!(e.kind(), ProviderErrorKind::Network));
    }

    #[test]
    fn interleaved_text_and_tools_keep_order() {
        let mut a = StreamAccumulator::new();
        a.push(StreamEvent::TextDelta { text: "a".into() }).unwrap();
        a.push(tc(0, Some("c"), Some("t"), "{}")).unwrap();
        a.push(StreamEvent::TextDelta { text: "b".into() }).unwrap();
        a.push(fin()).unwrap();
        let r = a.finish().unwrap();
        assert!(matches!(r.content[0], ContentBlock::Text { .. }));
        assert!(matches!(r.content[1], ContentBlock::ToolCall { .. }));
        assert!(matches!(r.content[2], ContentBlock::Text { .. }));
    }

    #[tokio::test]
    async fn drop_cancels_token() {
        let s = ChatStream::from_items(vec![]);
        let t = s.cancel_token().clone();
        assert!(!t.is_cancelled());
        drop(s);
        assert!(t.is_cancelled());
    }

    #[tokio::test]
    async fn cancel_reports_once_then_ends() {
        let mut s = ChatStream::from_items(vec![Ok(fin())]);
        s.cancel();
        assert!(s.next().await.unwrap().unwrap_err().is_cancelled());
        assert!(s.next().await.is_none());
    }

    #[tokio::test]
    async fn collect_response_works() {
        let s = ChatStream::from_items(vec![
            Ok(StreamEvent::TextDelta { text: "hi".into() }),
            Ok(fin()),
        ]);
        assert_eq!(s.collect_response().await.unwrap().text(), "hi");
    }

    #[test]
    fn events_serialise() {
        let ev = StreamEvent::Error(ProviderError::server(503, "x"));
        let j = serde_json::to_string(&ev).unwrap();
        assert_eq!(serde_json::from_str::<StreamEvent>(&j).unwrap(), ev);
    }
}
