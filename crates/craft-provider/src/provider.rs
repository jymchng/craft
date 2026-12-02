//! The [`Provider`] trait and capability discovery.

use async_trait::async_trait;
use craft_domain::entities::{ModelCapabilities, ModelInfo};
use craft_domain::names::{ModelId, ProviderId};
use serde::{Deserialize, Serialize};

use crate::context::CallContext;
use crate::error::{ProviderError, ProviderResult};
use crate::stream::ChatStream;
use crate::types::{ChatRequest, ChatResponse, ResponseFormat};

/// What a provider (protocol implementation) can do at all. This is the ceiling;
/// individual models may support less, see [`ModelCapabilities`] from
/// [`Provider::model_metadata`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCapabilities {
    /// Server-sent streaming.
    pub streaming: bool,
    /// Tool/function calling.
    pub tool_calling: bool,
    /// Image input.
    pub image_input: bool,
    /// Reasoning controls / reasoning output.
    pub reasoning: bool,
    /// Schema-constrained output.
    pub structured_output: bool,
    /// `list_models` is implemented by the remote API.
    pub model_listing: bool,
    /// Streams carry usage.
    pub stream_usage: bool,
}

impl ProviderCapabilities {
    /// No capabilities (useful as a fold seed).
    pub const NONE: Self = Self {
        streaming: false,
        tool_calling: false,
        image_input: false,
        reasoning: false,
        structured_output: false,
        model_listing: false,
        stream_usage: false,
    };

    /// Component-wise OR.
    #[must_use]
    pub fn union(self, other: Self) -> Self {
        Self {
            streaming: self.streaming || other.streaming,
            tool_calling: self.tool_calling || other.tool_calling,
            image_input: self.image_input || other.image_input,
            reasoning: self.reasoning || other.reasoning,
            structured_output: self.structured_output || other.structured_output,
            model_listing: self.model_listing || other.model_listing,
            stream_usage: self.stream_usage || other.stream_usage,
        }
    }
}

struct Flags {
    streaming: bool,
    tool_calling: bool,
    image_input: bool,
    reasoning: bool,
    structured_output: bool,
}

fn check_flags(request: &ChatRequest, streaming: bool, f: &Flags, who: &str) -> ProviderResult<()> {
    let name = request.model.as_str();
    let need = |ok: bool, capability: &str, what: &str| {
        if ok {
            Ok(())
        } else {
            Err(ProviderError::unsupported(
                capability,
                format!("{who} {name} does not support {what}"),
            ))
        }
    };
    if streaming {
        need(f.streaming, "streaming", "streaming")?;
    }
    if !request.tools.is_empty() {
        need(f.tool_calling, "tool_calling", "tool calling")?;
    }
    if request.has_images() {
        need(f.image_input, "image_input", "image input")?;
    }
    if request.params.reasoning_effort.is_some() {
        need(f.reasoning, "reasoning", "reasoning effort")?;
    }
    if matches!(request.response_format, ResponseFormat::JsonSchema { .. }) {
        need(
            f.structured_output,
            "structured_output",
            "structured output",
        )?;
    }
    Ok(())
}

/// Checks `request` against model capabilities and returns
/// [`ProviderError::unsupported`] naming the first missing capability.
///
/// Adapters call this so unsupported features are rejected instead of being
/// silently ignored.
///
/// # Errors
/// `Unsupported` when the request needs a capability `caps` lacks.
pub fn check_request_supported(
    request: &ChatRequest,
    caps: &ModelCapabilities,
    streaming: bool,
) -> ProviderResult<()> {
    check_flags(
        request,
        streaming,
        &Flags {
            streaming: caps.streaming,
            tool_calling: caps.tool_calling,
            image_input: caps.image_input,
            reasoning: caps.reasoning,
            structured_output: caps.structured_output,
        },
        "model",
    )
}

/// Like [`check_request_supported`] against the provider-level ceiling.
///
/// # Errors
/// `Unsupported` when the request needs a capability the provider lacks.
pub fn check_provider_supported(
    request: &ChatRequest,
    caps: &ProviderCapabilities,
    streaming: bool,
) -> ProviderResult<()> {
    check_flags(
        request,
        streaming,
        &Flags {
            streaming: caps.streaming,
            tool_calling: caps.tool_calling,
            image_input: caps.image_input,
            reasoning: caps.reasoning,
            structured_output: caps.structured_output,
        },
        "provider for model",
    )
}

/// A model provider.
///
/// Implementations: the HTTP adapters in [`crate::adapters`], the
/// [`ProviderRouter`](crate::ProviderRouter), and (in a later wave) test doubles.
/// The trait is object-safe and always used as `Arc<dyn Provider>`.
///
/// # Contract
///
/// * `ctx.cancel` aborts the call; a cancelled call returns
///   [`ProviderError::cancelled`] and its connection is dropped.
/// * `ctx.deadline` bounds the call; expiry yields a `Timeout` error.
/// * A request needing a capability the provider/model lacks fails with
///   `Unsupported`; it is never degraded silently.
/// * `stream` returns `Err` for failures that occur before the response begins
///   (connection, HTTP status). Failures afterwards are items in the stream.
#[async_trait]
pub trait Provider: Send + Sync + std::fmt::Debug {
    /// Stable provider id.
    fn id(&self) -> &ProviderId;

    /// Provider-level capability ceiling.
    fn capabilities(&self) -> ProviderCapabilities;

    /// Lists available models.
    async fn list_models(&self, ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>>;

    /// Metadata and capabilities for one model.
    async fn model_metadata(&self, model: &ModelId, ctx: &CallContext)
    -> ProviderResult<ModelInfo>;

    /// Runs a request to completion.
    async fn complete(
        &self,
        request: ChatRequest,
        ctx: &CallContext,
    ) -> ProviderResult<ChatResponse>;

    /// Starts a streaming request.
    async fn stream(&self, request: ChatRequest, ctx: &CallContext) -> ProviderResult<ChatStream>;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{ContentBlock, Message, ToolDefinition};
    use craft_domain::entities::ReasoningEffort;
    use serde_json::json;

    fn caps(all: bool) -> ModelCapabilities {
        ModelCapabilities {
            context_window: 1000,
            max_output_tokens: None,
            tool_calling: all,
            streaming: all,
            image_input: all,
            reasoning: all,
            structured_output: all,
            provider_specific: Default::default(),
        }
    }

    #[test]
    fn unsupported_features_are_named() {
        let mut r = ChatRequest::new(ModelId::new("m").unwrap(), vec![Message::user("x")]);
        assert!(check_request_supported(&r, &caps(false), false).is_ok());
        assert!(check_request_supported(&r, &caps(false), true).is_err());
        r.tools.push(ToolDefinition::new("t", "", json!({})));
        let e = check_request_supported(&r, &caps(false), false).unwrap_err();
        assert!(e.to_string().contains("tool_calling"));
        r.tools.clear();
        r.messages.push(Message {
            role: crate::types::Role::User,
            content: vec![ContentBlock::Image {
                source: crate::types::ImageSource::Reference {
                    uri: "https://x/y.png".into(),
                },
            }],
        });
        assert!(check_request_supported(&r, &caps(false), false).is_err());
        r.messages.pop();
        r.params.reasoning_effort = Some(ReasoningEffort::High);
        assert!(check_request_supported(&r, &caps(false), false).is_err());
        assert!(check_request_supported(&r, &caps(true), true).is_ok());
    }

    #[test]
    fn union_is_or() {
        let a = ProviderCapabilities {
            streaming: true,
            ..ProviderCapabilities::NONE
        };
        let b = ProviderCapabilities {
            tool_calling: true,
            ..ProviderCapabilities::NONE
        };
        let u = a.union(b);
        assert!(u.streaming && u.tool_calling && !u.reasoning);
    }
}
