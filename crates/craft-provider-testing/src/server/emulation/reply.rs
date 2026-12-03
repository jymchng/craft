//! [`Reply`] and [`ToolCall`]: the provider-neutral script of one model answer.

use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, ChatResponse, ContentBlock, FinishReason, Message, Provider,
    ProviderError, Usage,
};
use serde_json::{Value, json};

use crate::provider::{MockResponse, MockedProvider};

#[derive(Debug, Clone, PartialEq)]
enum Args {
    Json(Value),
    Raw(String),
}

/// A scripted tool call with a stable id. Mirrors
/// [`MockToolCall`](crate::provider::MockToolCall).
///
/// ```
/// use craft_provider_testing::server::emulation::ToolCall;
/// use serde_json::json;
///
/// let call = ToolCall::new("call_1", "get_weather").arguments(json!({"city": "Oslo"}));
/// assert_eq!(call.arguments_text(), r#"{"city":"Oslo"}"#);
///
/// // Arguments that are not valid JSON, for error-path tests.
/// let broken = ToolCall::new("call_2", "get_weather").raw_arguments("{\"city\": ");
/// assert_eq!(broken.arguments_text(), "{\"city\": ");
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    id: String,
    name: String,
    args: Args,
}

impl ToolCall {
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

    /// The arguments exactly as they travel on the wire (compact JSON, or the raw text).
    #[must_use]
    pub fn arguments_text(&self) -> String {
        match &self.args {
            Args::Json(v) => v.to_string(),
            Args::Raw(s) => s.clone(),
        }
    }

    /// The arguments as a JSON value; unparsable raw text stays a string value.
    #[must_use]
    pub fn arguments_value(&self) -> Value {
        match &self.args {
            Args::Json(v) => v.clone(),
            Args::Raw(s) => serde_json::from_str(s).unwrap_or_else(|_| Value::String(s.clone())),
        }
    }
}

/// One normalised content block of a [`Reply`].
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Block {
    Text(String),
    Reasoning {
        text: String,
        signature: Option<String>,
    },
    Tool(ToolCall),
}

#[derive(Debug, Clone, PartialEq)]
enum UsageSpec {
    Default,
    Absent,
    Fixed(Usage),
}

/// One scripted model answer, independent of any provider's wire format.
///
/// The vocabulary mirrors [`MockResponse`]. A `Reply` renders to a non-streaming JSON
/// body ([`openai::chat_completion`](super::openai::chat_completion),
/// [`anthropic::message`](super::anthropic::message)) or to an SSE stream
/// ([`openai::chat_stream`](super::openai::chat_stream),
/// [`anthropic::message_stream`](super::anthropic::message_stream)); both forms describe
/// the same answer, which is what the stream-vs-complete equivalence tests rely on.
///
/// Normalisation matches a real stream reconstruction: empty text blocks are dropped and
/// adjacent text blocks (and adjacent unsigned reasoning blocks) are merged.
///
/// ```
/// use craft_provider::FinishReason;
/// use craft_provider_testing::server::emulation::{Reply, ToolCall};
/// use serde_json::json;
///
/// let mixed = Reply::text("Let me check.")
///     .with_tool_call(ToolCall::new("call_1", "get_weather").arguments(json!({"city": "Oslo"})))
///     .usage_tokens(40, 12);
/// assert_eq!(mixed.resolved_finish(), FinishReason::ToolCalls);
///
/// let cut = Reply::text("partial").finish_reason(FinishReason::Length).no_usage();
/// assert_eq!(cut.resolved_finish(), FinishReason::Length);
/// ```
#[derive(Debug, Clone, PartialEq)]
pub struct Reply {
    blocks: Vec<Block>,
    finish: Option<FinishReason>,
    raw_finish: Option<String>,
    usage: UsageSpec,
    id: Option<String>,
    model: Option<String>,
    request_id: Option<String>,
}

impl Default for Reply {
    fn default() -> Self {
        Self::empty()
    }
}

/// Usage reported when a reply does not set its own.
const DEFAULT_USAGE: (u64, u64) = (10, 5);

impl Reply {
    /// An empty answer (no blocks, finish reason `Stop`).
    #[must_use]
    pub fn empty() -> Self {
        Self {
            blocks: Vec::new(),
            finish: None,
            raw_finish: None,
            usage: UsageSpec::Default,
            id: None,
            model: None,
            request_id: None,
        }
    }

    /// A plain text answer. Empty text yields an empty answer.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::empty().with_text(text)
    }

    /// An answer consisting of tool calls (finish reason `ToolCalls`).
    #[must_use]
    pub fn tool_calls(calls: impl IntoIterator<Item = ToolCall>) -> Self {
        calls.into_iter().fold(Self::empty(), Self::with_tool_call)
    }

    /// Structured output: one text block holding the compact JSON of `value`.
    #[must_use]
    pub fn json(value: &Value) -> Self {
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
        });
        self
    }

    /// Appends a reasoning block with a signature (Anthropic `thinking` blocks).
    #[must_use]
    pub fn with_signed_reasoning(
        mut self,
        text: impl Into<String>,
        signature: impl Into<String>,
    ) -> Self {
        self.blocks.push(Block::Reasoning {
            text: text.into(),
            signature: Some(signature.into()),
        });
        self
    }

    /// Appends a tool call.
    #[must_use]
    pub fn with_tool_call(mut self, call: ToolCall) -> Self {
        self.blocks.push(Block::Tool(call));
        self
    }

    /// Sets the normalised finish reason (default: `ToolCalls` if a call is present,
    /// else `Stop`).
    #[must_use]
    pub fn finish_reason(mut self, reason: FinishReason) -> Self {
        self.finish = Some(reason);
        self
    }

    /// Sets the provider's own finish/stop reason string, sent verbatim.
    #[must_use]
    pub fn raw_finish_reason(mut self, raw: impl Into<String>) -> Self {
        self.raw_finish = Some(raw.into());
        self
    }

    /// Sets the reported usage.
    #[must_use]
    pub fn usage(mut self, usage: Usage) -> Self {
        self.usage = UsageSpec::Fixed(usage);
        self
    }

    /// Reports provider usage with these token counts.
    #[must_use]
    pub fn usage_tokens(self, input: u64, output: u64) -> Self {
        self.usage(Usage::reported(input, output))
    }

    /// Reports no usage at all.
    #[must_use]
    pub fn no_usage(mut self) -> Self {
        self.usage = UsageSpec::Absent;
        self
    }

    /// Sets the response id (`chatcmpl-..` / `msg_..`).
    #[must_use]
    pub fn response_id(mut self, id: impl Into<String>) -> Self {
        self.id = Some(id.into());
        self
    }

    /// Sets the model name reported in the response (default: the server's model).
    #[must_use]
    pub fn served_model(mut self, model: impl Into<String>) -> Self {
        self.model = Some(model.into());
        self
    }

    /// Sets the `x-request-id` response header value.
    #[must_use]
    pub fn request_id(mut self, id: impl Into<String>) -> Self {
        self.request_id = Some(id.into());
        self
    }

    // ----- resolved view used by the renderers --------------------------------------

    /// The normalised blocks.
    pub(crate) fn blocks(&self) -> Vec<Block> {
        let mut out: Vec<Block> = Vec::with_capacity(self.blocks.len());
        for b in &self.blocks {
            match b {
                Block::Text(t) if t.is_empty() => {}
                Block::Text(t) => match out.last_mut() {
                    Some(Block::Text(prev)) => prev.push_str(t),
                    _ => out.push(b.clone()),
                },
                Block::Reasoning { text, signature } => match out.last_mut() {
                    Some(Block::Reasoning {
                        text: pt,
                        signature: ps,
                    }) => {
                        pt.push_str(text);
                        if signature.is_some() {
                            ps.clone_from(signature);
                        }
                    }
                    _ => out.push(b.clone()),
                },
                Block::Tool(_) => out.push(b.clone()),
            }
        }
        out
    }

    /// The finish reason that will be sent.
    #[must_use]
    pub fn resolved_finish(&self) -> FinishReason {
        self.finish.unwrap_or_else(|| {
            if self.blocks.iter().any(|b| matches!(b, Block::Tool(_))) {
                FinishReason::ToolCalls
            } else {
                FinishReason::Stop
            }
        })
    }

    pub(crate) fn raw_finish(&self) -> Option<&str> {
        self.raw_finish.as_deref()
    }

    /// The usage that will be sent, if any.
    #[must_use]
    pub fn resolved_usage(&self) -> Option<Usage> {
        match &self.usage {
            UsageSpec::Default => Some(Usage::reported(DEFAULT_USAGE.0, DEFAULT_USAGE.1)),
            UsageSpec::Absent => None,
            UsageSpec::Fixed(u) => Some(u.clone()),
        }
    }

    pub(crate) fn id_or(&self, default: &str) -> String {
        self.id.clone().unwrap_or_else(|| default.to_owned())
    }

    pub(crate) fn model_or(&self, default: &str) -> String {
        self.model.clone().unwrap_or_else(|| default.to_owned())
    }

    pub(crate) fn request_id_header(&self) -> Option<&str> {
        self.request_id.as_deref()
    }

    // ----- conversions ----------------------------------------------------------------

    /// Converts a production [`ChatResponse`] (for example one returned by a
    /// [`MockedProvider`]) into a reply. Text, reasoning, tool calls, the normalised finish
    /// reason, usage and the response id are carried over; the provider-specific raw finish
    /// reason is not.
    #[must_use]
    pub fn from_chat_response(response: &ChatResponse) -> Self {
        let mut reply = Self::empty();
        for block in &response.content {
            match block {
                ContentBlock::Text { text } => reply = reply.with_text(text.clone()),
                ContentBlock::Reasoning {
                    text, signature, ..
                } => {
                    reply.blocks.push(Block::Reasoning {
                        text: text.clone(),
                        signature: signature.clone(),
                    });
                }
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } => {
                    reply = reply.with_tool_call(
                        ToolCall::new(id.clone(), name.clone()).arguments(arguments.clone()),
                    );
                }
                _ => {}
            }
        }
        // The raw finish reason is provider-specific (a `MockedProvider` reports `tool_calls`,
        // which is not an Anthropic stop reason), so only the normalised reason is carried
        // over; each dialect derives its own wire value. Set it again with
        // `Reply::raw_finish_reason` when a specific wire value is wanted.
        reply.finish = Some(response.finish_reason);
        reply.usage = response
            .usage
            .clone()
            .map_or(UsageSpec::Absent, UsageSpec::Fixed);
        reply.id.clone_from(&response.id);
        reply
    }

    /// Renders a [`MockResponse`] (the scripted answer type of
    /// [`MockedProvider`]) into a reply by running it through a private
    /// `MockedProvider`, so one scenario script can drive both the runtime-level mock and
    /// this HTTP-level one.
    ///
    /// Latency and chunk pacing configured on the `MockResponse` are not carried over
    /// (use [`StreamOptions`](super::StreamOptions) on the server side). A response that
    /// the mock itself cannot produce (for example a tool call with
    /// [`raw_arguments`](crate::provider::MockToolCall::raw_arguments) that are not
    /// valid JSON) is an error; use [`ToolCall::raw_arguments`] for that.
    ///
    /// # Errors
    /// The mock could not be built or could not produce the response.
    pub async fn from_mock_response(response: &MockResponse) -> Result<Self, ProviderError> {
        let mock = MockedProvider::builder()
            .respond_with(response.clone())
            .build()?;
        let model = ModelId::new("mock-model")
            .map_err(|_| ProviderError::configuration("invalid built-in model id"))?;
        let request = ChatRequest::new(model, vec![Message::user("convert")]);
        let produced = mock.complete(request, &CallContext::new()).await?;
        Ok(Self::from_chat_response(&produced))
    }
}

/// Splits `s` into pieces of at most `size` characters (one piece when `None`). Empty
/// input gives no pieces.
pub(crate) fn split_chars(s: &str, size: Option<usize>) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    let Some(size) = size.filter(|n| *n > 0) else {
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
    use super::*;

    #[test]
    fn normalisation_drops_empty_and_merges_adjacent_text() {
        let r = Reply::text("").with_text("a").with_text("b");
        assert_eq!(r.blocks(), vec![Block::Text("ab".into())]);
    }

    #[test]
    fn split_respects_char_boundaries() {
        assert_eq!(split_chars("héllo", Some(2)), vec!["hé", "ll", "o"]);
        assert_eq!(split_chars("abc", None), vec!["abc"]);
        assert!(split_chars("", Some(3)).is_empty());
    }
}
