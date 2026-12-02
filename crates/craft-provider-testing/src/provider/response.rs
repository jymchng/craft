//! Scripted completions: [`MockResponse`] and [`MockToolCall`].
//!
//! One [`MockResponse`] describes a whole model answer. The same description
//! produces both the [`ChatResponse`] returned by `complete()` and the stream of
//! [`StreamEvent`]s returned by `stream()`, and the two are guaranteed to accumulate
//! to the same `ChatResponse` (see the property test in `tests/provider_equivalence.rs`).
//! Two normalisations make that hold, and mirror what a real streaming
//! reconstruction does: empty text blocks are dropped and adjacent text blocks are
//! merged (likewise adjacent plain reasoning blocks).

use std::time::Duration;

use craft_provider::{
    ChatResponse, ContentBlock, FinishReason, Metadata, ProviderError, ProviderResult, StreamEvent,
    Usage,
};
use serde_json::{Value, json};

use super::script::ChunkKind;
use super::script::MockStreamChunk;

#[derive(Debug, Clone, PartialEq)]
enum Args {
    Json(Value),
    Raw(String),
}

/// A scripted tool call with a stable id.
///
/// ```
/// use serde_json::json;
/// use craft_provider_testing::provider::MockToolCall;
///
/// let call = MockToolCall::new("call-1", "get_weather").arguments(json!({"city": "Singapore"}));
/// assert_eq!(call.id(), "call-1");
/// assert_eq!(call.name(), "get_weather");
///
/// // Arguments that are not valid JSON, for error-path tests: `complete()` fails with
/// // `ResponseParse`, exactly as a real adapter does with a malformed tool call.
/// let broken = MockToolCall::new("call-2", "get_weather").raw_arguments("{\"city\": ");
/// assert_eq!(broken.name(), "get_weather");
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct MockToolCall {
    id: String,
    name: String,
    args: Args,
}

impl MockToolCall {
    /// A call with empty-object arguments (`{}`).
    #[must_use]
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            args: Args::Json(json!({})),
        }
    }

    /// Sets JSON arguments.
    #[must_use]
    pub fn arguments(mut self, arguments: Value) -> Self {
        self.args = Args::Json(arguments);
        self
    }

    /// Sets the raw arguments text, which need not be valid JSON.
    #[must_use]
    pub fn raw_arguments(mut self, raw: impl Into<String>) -> Self {
        self.args = Args::Raw(raw.into());
        self
    }

    /// The call id.
    #[must_use]
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The tool name.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    fn args_text(&self) -> String {
        match &self.args {
            Args::Json(v) => v.to_string(),
            Args::Raw(s) => s.clone(),
        }
    }

    /// Parses arguments the way `StreamAccumulator` does (blank becomes `{}`).
    fn args_value(&self) -> ProviderResult<Value> {
        let text = self.args_text();
        if text.trim().is_empty() {
            return Ok(Value::Object(serde_json::Map::new()));
        }
        serde_json::from_str::<Value>(&text).map_err(|e| {
            ProviderError::from_json_error(&format!("arguments of tool call {:?}", self.name), &e)
        })
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Block {
    Text(String),
    Reasoning {
        text: String,
        signature: Option<String>,
        redacted: Option<String>,
    },
    Tool(MockToolCall),
}

#[derive(Debug, Clone, PartialEq)]
enum UsageSpec {
    /// The provider's default usage.
    Default,
    /// No usage reported.
    Absent,
    /// This usage.
    Fixed(Usage),
}

/// A scripted model answer. See the [module docs](self).
///
/// ```
/// use craft_provider::FinishReason;
/// use craft_provider_testing::provider::{MockResponse, MockToolCall};
/// use serde_json::json;
///
/// // Text, then a tool call; finish reason defaults to `ToolCalls` when a call is present.
/// let mixed = MockResponse::text("Let me check.")
///     .with_tool_call(MockToolCall::new("call-1", "get_weather").arguments(json!({"city": "Oslo"})))
///     .usage_tokens(40, 12)
///     .metadata("region", json!("eu"));
///
/// // Structured output.
/// let structured = MockResponse::json(json!({"answer": 42}));
///
/// // Truncated by the output limit, with no usage reported.
/// let cut = MockResponse::text("partial").finish_reason(FinishReason::Length).no_usage();
/// # let _ = (mixed, structured, cut);
/// ```
#[derive(Debug, Clone)]
pub struct MockResponse {
    blocks: Vec<Block>,
    finish: Option<FinishReason>,
    raw_finish: Option<String>,
    usage: UsageSpec,
    metadata: Metadata,
    id: Option<String>,
    model: Option<String>,
    request_id: Option<String>,
    latency: Option<Duration>,
    chunk_size: Option<usize>,
    chunk_delay: Option<Duration>,
}

impl Default for MockResponse {
    fn default() -> Self {
        Self::empty()
    }
}

impl MockResponse {
    /// An empty completion (no content blocks, finish reason `Stop`).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            blocks: Vec::new(),
            finish: None,
            raw_finish: None,
            usage: UsageSpec::Default,
            metadata: Metadata::new(),
            id: None,
            model: None,
            request_id: None,
            latency: None,
            chunk_size: None,
            chunk_delay: None,
        }
    }

    /// A plain text completion. Empty text yields an empty completion.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::empty().with_text(text)
    }

    /// A completion consisting of tool calls (finish reason `ToolCalls`).
    #[must_use]
    pub fn tool_calls(calls: impl IntoIterator<Item = MockToolCall>) -> Self {
        calls.into_iter().fold(Self::empty(), Self::with_tool_call)
    }

    /// Structured output: one text block holding the compact JSON serialisation of
    /// `value`.
    #[must_use]
    pub fn json(value: Value) -> Self {
        Self::text(value.to_string())
    }

    /// Appends a text block.
    #[must_use]
    pub fn with_text(mut self, text: impl Into<String>) -> Self {
        self.blocks.push(Block::Text(text.into()));
        self
    }

    /// Appends a reasoning block.
    #[must_use]
    pub fn with_reasoning(mut self, text: impl Into<String>) -> Self {
        self.blocks.push(Block::Reasoning {
            text: text.into(),
            signature: None,
            redacted: None,
        });
        self
    }

    /// Appends a reasoning block with an integrity signature.
    #[must_use]
    pub fn with_signed_reasoning(
        mut self,
        text: impl Into<String>,
        signature: impl Into<String>,
    ) -> Self {
        self.blocks.push(Block::Reasoning {
            text: text.into(),
            signature: Some(signature.into()),
            redacted: None,
        });
        self
    }

    /// Appends a redacted (opaque) reasoning block.
    #[must_use]
    pub fn with_redacted_reasoning(mut self, data: impl Into<String>) -> Self {
        self.blocks.push(Block::Reasoning {
            text: String::new(),
            signature: None,
            redacted: Some(data.into()),
        });
        self
    }

    /// Appends a tool call.
    #[must_use]
    pub fn with_tool_call(mut self, call: MockToolCall) -> Self {
        self.blocks.push(Block::Tool(call));
        self
    }

    /// Overrides the finish reason (default: `ToolCalls` when the response has a tool
    /// call, otherwise `Stop`).
    #[must_use]
    pub fn finish_reason(mut self, reason: FinishReason) -> Self {
        self.finish = Some(reason);
        self
    }

    /// Sets the provider's own finish reason string (default: the normalised
    /// reason's snake-case name).
    #[must_use]
    pub fn raw_finish_reason(mut self, raw: impl Into<String>) -> Self {
        self.raw_finish = Some(raw.into());
        self
    }

    /// Reports this usage.
    #[must_use]
    pub fn usage(mut self, usage: Usage) -> Self {
        self.usage = UsageSpec::Fixed(usage);
        self
    }

    /// Reports provider usage with the given input and output tokens.
    #[must_use]
    pub fn usage_tokens(self, input: u64, output: u64) -> Self {
        self.usage(Usage::reported(input, output))
    }

    /// Reports no usage at all (overrides the provider default).
    #[must_use]
    pub fn no_usage(mut self) -> Self {
        self.usage = UsageSpec::Absent;
        self
    }

    /// Adds a `provider_metadata` entry (overrides a provider-level default of the
    /// same key).
    #[must_use]
    pub fn metadata(mut self, key: impl Into<String>, value: Value) -> Self {
        self.metadata.insert(key.into(), value);
        self
    }

    /// Fixes the response id (default `mock-resp-<invocation index>`).
    #[must_use]
    pub fn response_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Fixes the reported serving model (default: the request's model).
    #[must_use]
    pub fn served_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Fixes the provider request id (default `mock-req-<invocation index>`).
    #[must_use]
    pub fn request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    /// Simulated latency before the response (`complete`) or before the first stream
    /// event (`stream`). Uses `tokio::time::sleep`, so it is virtual under
    /// `start_paused`. Cancellation and the call deadline interrupt it.
    #[must_use]
    pub fn latency(mut self, latency: Duration) -> Self {
        self.latency = Some(latency);
        self
    }

    /// When streamed, split text, reasoning and tool-call argument text into pieces of
    /// at most `chars` characters (minimum 1). Default: one piece per block.
    /// Has no effect on `complete()`.
    #[must_use]
    pub fn chunk_size(mut self, chars: usize) -> Self {
        self.chunk_size = Some(chars.max(1));
        self
    }

    /// When streamed, wait this long before every content chunk.
    #[must_use]
    pub fn chunk_delay(mut self, delay: Duration) -> Self {
        self.chunk_delay = Some(delay);
        self
    }

    pub(crate) fn resolve(
        &self,
        defaults: &Defaults<'_>,
        request_model: &str,
        index: u64,
    ) -> Resolved {
        let blocks = normalize(&self.blocks);
        let has_tool = blocks.iter().any(|b| matches!(b, Block::Tool(_)));
        let finish = self.finish.unwrap_or(if has_tool {
            FinishReason::ToolCalls
        } else {
            FinishReason::Stop
        });
        let usage = match &self.usage {
            UsageSpec::Default => defaults.usage.cloned(),
            UsageSpec::Absent => None,
            UsageSpec::Fixed(u) => Some(u.clone()),
        };
        let mut metadata = defaults.metadata.clone();
        metadata.extend(self.metadata.clone());
        Resolved {
            blocks,
            finish,
            raw_finish: Some(
                self.raw_finish
                    .clone()
                    .unwrap_or_else(|| finish_label(finish).to_owned()),
            ),
            usage,
            metadata,
            id: self
                .id
                .clone()
                .unwrap_or_else(|| format!("mock-resp-{index}")),
            model: self
                .model
                .clone()
                .unwrap_or_else(|| request_model.to_owned()),
            request_id: self
                .request_id
                .clone()
                .unwrap_or_else(|| format!("mock-req-{index}")),
            latency: self.latency,
            chunk_size: self.chunk_size,
            chunk_delay: self.chunk_delay,
        }
    }
}

/// Provider-level defaults applied to responses that do not override them.
pub(crate) struct Defaults<'a> {
    pub usage: Option<&'a Usage>,
    pub metadata: &'a Metadata,
}

fn finish_label(f: FinishReason) -> &'static str {
    match f {
        FinishReason::Stop => "stop",
        FinishReason::Length => "length",
        FinishReason::ToolCalls => "tool_calls",
        FinishReason::ContentFilter => "content_filter",
        FinishReason::Refusal => "refusal",
        FinishReason::Other => "other",
    }
}

/// Drops empty text and merges what `StreamAccumulator` would merge.
fn normalize(blocks: &[Block]) -> Vec<Block> {
    let mut out: Vec<Block> = Vec::with_capacity(blocks.len());
    for b in blocks {
        match b {
            Block::Text(t) if t.is_empty() => {}
            Block::Text(t) => match out.last_mut() {
                Some(Block::Text(prev)) => prev.push_str(t),
                _ => out.push(Block::Text(t.clone())),
            },
            Block::Reasoning {
                text,
                signature,
                redacted,
            } => match out.last_mut() {
                Some(Block::Reasoning {
                    text: pt,
                    signature: ps,
                    redacted: pr,
                }) if redacted.is_none() && pr.is_none() => {
                    pt.push_str(text);
                    if signature.is_some() {
                        *ps = signature.clone();
                    }
                }
                _ => out.push(b.clone()),
            },
            Block::Tool(_) => out.push(b.clone()),
        }
    }
    out
}

/// A response with every default applied.
#[derive(Debug, Clone)]
pub(crate) struct Resolved {
    blocks: Vec<Block>,
    finish: FinishReason,
    raw_finish: Option<String>,
    usage: Option<Usage>,
    metadata: Metadata,
    id: String,
    model: String,
    request_id: String,
    pub latency: Option<Duration>,
    chunk_size: Option<usize>,
    chunk_delay: Option<Duration>,
}

impl Resolved {
    /// The `complete()` result. Tool calls with unparsable arguments or without a
    /// name fail with `ResponseParse`, as the stream accumulator does.
    pub fn to_chat_response(&self) -> ProviderResult<ChatResponse> {
        let mut content = Vec::with_capacity(self.blocks.len());
        for b in &self.blocks {
            content.push(match b {
                Block::Text(t) => ContentBlock::Text { text: t.clone() },
                Block::Reasoning {
                    text,
                    signature,
                    redacted,
                } => ContentBlock::Reasoning {
                    text: text.clone(),
                    signature: signature.clone(),
                    redacted_data: redacted.clone(),
                },
                Block::Tool(c) => {
                    if c.name.is_empty() {
                        return Err(ProviderError::response_parse(
                            "tool call in stream has no name",
                        ));
                    }
                    ContentBlock::ToolCall {
                        id: c.id.clone(),
                        name: c.name.clone(),
                        arguments: c.args_value()?,
                    }
                }
            });
        }
        Ok(ChatResponse {
            id: Some(self.id.clone()),
            model: self.model.clone(),
            content,
            finish_reason: self.finish,
            raw_finish_reason: self.raw_finish.clone(),
            usage: self.usage.clone(),
            request_id: Some(self.request_id.clone()),
            provider_metadata: self.metadata.clone(),
        })
    }

    /// The streamed form of the same response.
    pub fn to_chunks(&self) -> Vec<MockStreamChunk> {
        let ev = |e: StreamEvent| MockStreamChunk {
            kind: ChunkKind::Event(e),
        };
        let mut out = Vec::new();
        if let Some(l) = self.latency {
            out.push(MockStreamChunk::delay(l));
        }
        out.push(ev(StreamEvent::Start {
            id: Some(self.id.clone()),
            model: Some(self.model.clone()),
            request_id: Some(self.request_id.clone()),
        }));
        let delay = |out: &mut Vec<MockStreamChunk>| {
            if let Some(d) = self.chunk_delay {
                out.push(MockStreamChunk::delay(d));
            }
        };
        let mut tool_index = 0u32;
        for b in &self.blocks {
            match b {
                Block::Text(t) => {
                    for piece in split(t, self.chunk_size) {
                        delay(&mut out);
                        out.push(ev(StreamEvent::TextDelta { text: piece }));
                    }
                }
                Block::Reasoning {
                    text,
                    signature,
                    redacted,
                } => {
                    if redacted.is_some() {
                        delay(&mut out);
                        out.push(ev(StreamEvent::ReasoningSummaryDelta {
                            text: text.clone(),
                            signature: signature.clone(),
                            redacted_data: redacted.clone(),
                        }));
                        continue;
                    }
                    let mut pieces = split(text, self.chunk_size);
                    if pieces.is_empty() {
                        pieces.push(String::new());
                    }
                    let last = pieces.len() - 1;
                    for (i, piece) in pieces.into_iter().enumerate() {
                        delay(&mut out);
                        out.push(ev(StreamEvent::ReasoningSummaryDelta {
                            text: piece,
                            signature: if i == last { signature.clone() } else { None },
                            redacted_data: None,
                        }));
                    }
                }
                Block::Tool(c) => {
                    let index = tool_index;
                    tool_index += 1;
                    delay(&mut out);
                    out.push(MockStreamChunk::tool_call_start(
                        index,
                        c.id.clone(),
                        c.name.clone(),
                    ));
                    for piece in split(&c.args_text(), self.chunk_size) {
                        delay(&mut out);
                        out.push(MockStreamChunk::tool_call_delta(index, piece));
                    }
                }
            }
        }
        if let Some(u) = &self.usage {
            out.push(ev(StreamEvent::Usage(u.clone())));
        }
        if !self.metadata.is_empty() {
            out.push(ev(StreamEvent::ProviderMetadata(self.metadata.clone())));
        }
        out.push(ev(StreamEvent::Finish {
            reason: self.finish,
            raw_reason: self.raw_finish.clone(),
        }));
        out
    }
}

/// Splits `s` into pieces of at most `size` characters (one piece when `None`).
/// Empty input gives no pieces.
fn split(s: &str, size: Option<usize>) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let Some(size) = size else {
        return vec![s.to_owned()];
    };
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut n = 0usize;
    for c in s.chars() {
        cur.push(c);
        n += 1;
        if n == size {
            out.push(std::mem::take(&mut cur));
            n = 0;
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::split;

    #[test]
    fn split_respects_char_boundaries() {
        assert_eq!(split("héllo", Some(2)), vec!["hé", "ll", "o"]);
        assert_eq!(split("abc", None), vec!["abc"]);
        assert!(split("", Some(3)).is_empty());
    }
}
