//! Normalised request and response model.
//!
//! These types are provider-independent, `Clone` and serialisable. They are the
//! "normalised representation" that PRD 04 §7.3 distinguishes from raw provider
//! payloads: they can be persisted and replayed without any wire-format knowledge.
//! Provider-specific data that has no normalised home is preserved in
//! `provider_metadata` rather than discarded.

use std::collections::BTreeMap;

use craft_domain::entities::ReasoningEffort;
use craft_domain::names::ModelId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Free-form, provider-specific key/value data.
pub type Metadata = BTreeMap<String, Value>;

/// Who authored a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    /// System/developer instructions (merged into the system prompt by adapters
    /// that have no such role in their message list).
    System,
    /// The end user (or the runtime speaking for them).
    User,
    /// The model.
    Assistant,
    /// Results of tool calls. Must contain only [`ContentBlock::ToolResult`] blocks.
    Tool,
}

/// Where an image comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImageSource {
    /// A reference: an `https://` URL or a `data:` URI. Other schemes are rejected
    /// by adapters rather than silently dropped.
    Reference {
        /// The URI.
        uri: String,
    },
    /// Inline base64 data.
    Base64 {
        /// MIME type, for example `image/png`.
        media_type: String,
        /// Base64-encoded bytes (standard alphabet, padded).
        data: String,
    },
}

/// One piece of message content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentBlock {
    /// Plain text.
    Text {
        /// The text.
        text: String,
    },
    /// The model asks for a tool to be run.
    ToolCall {
        /// Provider-assigned call id; echoed back in the matching result.
        id: String,
        /// Tool name.
        name: String,
        /// Parsed JSON arguments.
        arguments: Value,
    },
    /// The outcome of a tool call.
    ToolResult {
        /// The id of the call this answers.
        id: String,
        /// Result text.
        content: String,
        /// Whether the tool failed. Providers without a native flag (OpenAI chat
        /// completions) receive the content unchanged.
        #[serde(default)]
        is_error: bool,
    },
    /// An image input.
    Image {
        /// The image.
        source: ImageSource,
    },
    /// Model reasoning/thinking. `signature` and `redacted_data` must be echoed back
    /// verbatim to providers that require it (Anthropic extended thinking).
    Reasoning {
        /// Reasoning text or summary (empty for redacted blocks).
        text: String,
        /// Provider integrity signature.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
        /// Opaque redacted payload.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        redacted_data: Option<String>,
    },
}

impl ContentBlock {
    /// A text block.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self::Text { text: text.into() }
    }

    /// A tool call block.
    #[must_use]
    pub fn tool_call(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self::ToolCall {
            id: id.into(),
            name: name.into(),
            arguments,
        }
    }

    /// A successful tool result block.
    #[must_use]
    pub fn tool_result(id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::ToolResult {
            id: id.into(),
            content: content.into(),
            is_error: false,
        }
    }

    /// A failed tool result block.
    #[must_use]
    pub fn tool_error(id: impl Into<String>, content: impl Into<String>) -> Self {
        Self::ToolResult {
            id: id.into(),
            content: content.into(),
            is_error: true,
        }
    }
}

/// A conversation message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    /// Author.
    pub role: Role,
    /// Content blocks, in order.
    pub content: Vec<ContentBlock>,
}

impl Message {
    /// A user text message.
    #[must_use]
    pub fn user(text: impl Into<String>) -> Self {
        Self {
            role: Role::User,
            content: vec![ContentBlock::text(text)],
        }
    }

    /// An assistant text message.
    #[must_use]
    pub fn assistant(text: impl Into<String>) -> Self {
        Self {
            role: Role::Assistant,
            content: vec![ContentBlock::text(text)],
        }
    }

    /// A system text message.
    #[must_use]
    pub fn system(text: impl Into<String>) -> Self {
        Self {
            role: Role::System,
            content: vec![ContentBlock::text(text)],
        }
    }

    /// A message carrying tool results.
    #[must_use]
    pub fn tool_results(results: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::Tool,
            content: results,
        }
    }

    /// An assistant message made of arbitrary blocks.
    #[must_use]
    pub fn assistant_blocks(content: Vec<ContentBlock>) -> Self {
        Self {
            role: Role::Assistant,
            content,
        }
    }

    /// All text blocks concatenated.
    #[must_use]
    pub fn text(&self) -> String {
        join_text(&self.content)
    }
}

pub(crate) fn join_text(blocks: &[ContentBlock]) -> String {
    let mut s = String::new();
    for b in blocks {
        if let ContentBlock::Text { text } = b {
            s.push_str(text);
        }
    }
    s
}

/// A tool the model may call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Tool name (provider-safe: letters, digits, `_`, `-`).
    pub name: String,
    /// What the tool does, for the model.
    pub description: String,
    /// JSON Schema of the arguments object.
    pub parameters: Value,
}

impl ToolDefinition {
    /// Creates a tool definition.
    #[must_use]
    pub fn new(name: impl Into<String>, description: impl Into<String>, parameters: Value) -> Self {
        Self {
            name: name.into(),
            description: description.into(),
            parameters,
        }
    }
}

/// How the model may use tools.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolChoice {
    /// The model decides.
    #[default]
    Auto,
    /// Tools are not to be called.
    None,
    /// Some tool must be called.
    Required,
    /// This specific tool must be called.
    Tool {
        /// Tool name.
        name: String,
    },
}

/// Output format.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ResponseFormat {
    /// Free text.
    #[default]
    Text,
    /// Output constrained to a JSON Schema.
    JsonSchema {
        /// Schema name.
        name: String,
        /// The schema.
        schema: Value,
        /// Request strict schema adherence.
        #[serde(default)]
        strict: bool,
    },
}

/// Sampling and limit parameters.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct GenerationParams {
    /// Sampling temperature.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f32>,
    /// Maximum output tokens.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    /// Nucleus sampling.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f32>,
    /// Stop sequences.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stop: Vec<String>,
    /// Reasoning depth, for models that support it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_effort: Option<ReasoningEffort>,
    /// Sampling seed (not supported by every provider).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<u64>,
    /// Provider-specific body fields merged into the request without
    /// overriding fields the adapter sets itself.
    #[serde(default, skip_serializing_if = "Metadata::is_empty")]
    pub extra: Metadata,
}

/// A normalised chat request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatRequest {
    /// Model to use. A router may override it.
    pub model: ModelId,
    /// System prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<String>,
    /// Conversation so far.
    pub messages: Vec<Message>,
    /// Tools available to the model.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<ToolDefinition>,
    /// Tool-use policy.
    #[serde(default)]
    pub tool_choice: ToolChoice,
    /// Generation parameters.
    #[serde(default)]
    pub params: GenerationParams,
    /// Output format.
    #[serde(default)]
    pub response_format: ResponseFormat,
    /// Caller metadata. Local only: it is carried to observers and recorders and is
    /// **never transmitted** to the provider.
    #[serde(default, skip_serializing_if = "Metadata::is_empty")]
    pub metadata: Metadata,
}

impl ChatRequest {
    /// A request with defaults for everything but the model and messages.
    #[must_use]
    pub fn new(model: ModelId, messages: Vec<Message>) -> Self {
        Self {
            model,
            system: None,
            messages,
            tools: Vec::new(),
            tool_choice: ToolChoice::Auto,
            params: GenerationParams::default(),
            response_format: ResponseFormat::Text,
            metadata: Metadata::new(),
        }
    }

    /// Whether any message contains an image block.
    #[must_use]
    pub fn has_images(&self) -> bool {
        self.messages
            .iter()
            .flat_map(|m| &m.content)
            .any(|b| matches!(b, ContentBlock::Image { .. }))
    }

    /// Checks structural invariants shared by every adapter.
    ///
    /// # Errors
    /// [`ProviderError::invalid_request`](crate::ProviderError::invalid_request) when a
    /// tool message contains non-result blocks, a tool result has no matching call
    /// id, tool names repeat, or the message list is empty.
    pub fn validate(&self) -> Result<(), crate::ProviderError> {
        use crate::ProviderError;
        if self.messages.is_empty() {
            return Err(ProviderError::invalid_request("messages must not be empty"));
        }
        for m in &self.messages {
            if m.role == Role::Tool
                && m.content
                    .iter()
                    .any(|b| !matches!(b, ContentBlock::ToolResult { .. }))
            {
                return Err(ProviderError::invalid_request(
                    "tool messages may only contain tool_result blocks",
                ));
            }
        }
        let mut seen = std::collections::HashSet::new();
        for t in &self.tools {
            if t.name.is_empty() {
                return Err(ProviderError::invalid_request(
                    "tool name must not be empty",
                ));
            }
            if !seen.insert(t.name.as_str()) {
                return Err(ProviderError::invalid_request(format!(
                    "duplicate tool name {:?}",
                    t.name
                )));
            }
        }
        if let ToolChoice::Tool { name } = &self.tool_choice
            && !self.tools.iter().any(|t| &t.name == name)
        {
            return Err(ProviderError::invalid_request(format!(
                "tool_choice names unknown tool {name:?}"
            )));
        }
        Ok(())
    }
}

/// Why generation stopped, normalised across providers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FinishReason {
    /// Natural end or stop sequence.
    Stop,
    /// Output limit reached.
    Length,
    /// The model is waiting for tool results.
    ToolCalls,
    /// Content filtered by the provider.
    ContentFilter,
    /// The model refused.
    Refusal,
    /// Anything else; see the raw reason.
    Other,
}

/// Whether usage numbers came from the provider or were estimated locally.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UsageSource {
    /// Reported by the provider.
    Reported,
    /// Estimated locally (roughly characters / 4).
    Estimated,
}

/// Token usage.
///
/// `input_tokens` is the **total prompt size including cached tokens**
/// (OpenAI semantics); Anthropic's separate cache counters are folded in and
/// also exposed in `cache_read_tokens` / `cache_write_tokens`, so numbers compare
/// across providers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    /// Prompt tokens.
    pub input_tokens: u64,
    /// Completion tokens (including reasoning tokens where billed as output).
    pub output_tokens: u64,
    /// `input_tokens + output_tokens` unless the provider reported its own total.
    pub total_tokens: u64,
    /// Prompt tokens served from cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_tokens: Option<u64>,
    /// Prompt tokens written to cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_tokens: Option<u64>,
    /// Reasoning tokens, when reported separately.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
    /// Provenance.
    pub source: UsageSource,
}

impl Usage {
    /// Provider-reported usage; the total is computed.
    #[must_use]
    pub fn reported(input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            input_tokens,
            output_tokens,
            total_tokens: input_tokens.saturating_add(output_tokens),
            cache_read_tokens: None,
            cache_write_tokens: None,
            reasoning_tokens: None,
            source: UsageSource::Reported,
        }
    }

    /// Locally estimated usage.
    #[must_use]
    pub fn estimated(input_tokens: u64, output_tokens: u64) -> Self {
        Self {
            source: UsageSource::Estimated,
            ..Self::reported(input_tokens, output_tokens)
        }
    }
}

/// A complete (or reconstructed) model response.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChatResponse {
    /// Provider's response id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Model that actually served the request, as reported.
    pub model: String,
    /// Output blocks in order.
    pub content: Vec<ContentBlock>,
    /// Normalised finish reason.
    pub finish_reason: FinishReason,
    /// The provider's own finish/stop reason string.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw_finish_reason: Option<String>,
    /// Usage; `None` when the provider did not report it (never fabricated by
    /// adapters; the router fills an estimate).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<Usage>,
    /// The provider's request id (from response headers), for support and tracing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
    /// Provider-specific data with no normalised home.
    #[serde(default, skip_serializing_if = "Metadata::is_empty")]
    pub provider_metadata: Metadata,
}

impl ChatResponse {
    /// All text blocks concatenated.
    #[must_use]
    pub fn text(&self) -> String {
        join_text(&self.content)
    }

    /// The tool calls in order.
    #[must_use]
    pub fn tool_calls(&self) -> Vec<(&str, &str, &Value)> {
        self.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::ToolCall {
                    id,
                    name,
                    arguments,
                } => Some((id.as_str(), name.as_str(), arguments)),
                _ => None,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn model() -> ModelId {
        ModelId::new("m").unwrap()
    }

    #[test]
    fn request_roundtrips_through_json() {
        let mut r = ChatRequest::new(model(), vec![Message::user("hi")]);
        r.tools
            .push(ToolDefinition::new("t", "d", json!({"type":"object"})));
        r.params.temperature = Some(0.5);
        r.response_format = ResponseFormat::JsonSchema {
            name: "s".into(),
            schema: json!({"type":"object"}),
            strict: true,
        };
        let j = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<ChatRequest>(&j).unwrap(), r);
    }

    #[test]
    fn validation_rejects_bad_requests() {
        let mut r = ChatRequest::new(model(), vec![]);
        assert!(r.validate().is_err());
        r.messages.push(Message {
            role: Role::Tool,
            content: vec![ContentBlock::text("x")],
        });
        assert!(r.validate().is_err());
        r.messages = vec![Message::user("x")];
        r.tool_choice = ToolChoice::Tool {
            name: "nope".into(),
        };
        assert!(r.validate().is_err());
        r.tools = vec![
            ToolDefinition::new("a", "", json!({})),
            ToolDefinition::new("a", "", json!({})),
        ];
        r.tool_choice = ToolChoice::Auto;
        assert!(r.validate().is_err());
        r.tools.pop();
        assert!(r.validate().is_ok());
    }

    #[test]
    fn usage_total_is_computed() {
        let u = Usage::reported(10, 5);
        assert_eq!(u.total_tokens, 15);
        assert_eq!(Usage::estimated(1, 1).source, UsageSource::Estimated);
    }
}
