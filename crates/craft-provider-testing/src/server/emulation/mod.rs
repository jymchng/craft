//! Provider API emulation: turn a *normalised script* into the real wire format.
//!
//! The production adapters (`OpenAiCompatibleProvider`, `AnthropicProvider`) parse
//! provider-specific JSON and SSE. This module renders those formats from a small
//! provider-neutral model so a test can say *what the model answers* and let the
//! emulation worry about *how that looks on the wire*:
//!
//! | Type | Role |
//! |---|---|
//! | [`Reply`], [`ToolCall`] | one scripted model answer (text, reasoning, tool calls, finish reason, usage) |
//! | [`StreamOptions`] | how a streamed answer is delivered: piece size, pacing, byte splitting, how it ends |
//! | [`ApiError`] | a provider-native error (401, 429 + `retry-after`, 5xx, context length, ...) |
//! | [`openai`] | Chat Completions JSON, SSE chunks (`[DONE]`), `/v1/models`, error schema, auth |
//! | [`anthropic`] | Messages JSON, SSE events (`message_stop`, `ping`, `error`), `/v1/models`, error schema, auth |
//!
//! Every renderer returns a [`ResponseSpec`](crate::common::ResponseSpec), so the
//! output plugs into any route, sequence or handler of the server (and of
//! [`MockedTransport`](crate::transport::MockedTransport)).
//!
//! # Relationship to `MockedProvider`
//!
//! [`MockResponse`](crate::provider::MockResponse), [`MockToolCall`](crate::provider::MockToolCall)
//! and [`MockStreamChunk`](crate::provider::MockStreamChunk) deliberately expose no
//! read access to their contents, so the server cannot render them directly.
//! [`Reply::from_mock_response`] bridges the gap through the public
//! [`MockedProvider`](crate::provider::MockedProvider) API: the scenario script that
//! drives the runtime-level mock can drive the HTTP-level mock too. [`Reply`] itself
//! mirrors the `MockResponse` vocabulary (`text`, `tool_calls`, `finish_reason`,
//! `usage_tokens`, ...) and converts from the production
//! [`ChatResponse`](craft_provider::ChatResponse).
//!
//! # Example
//!
//! ```
//! use craft_provider_testing::server::emulation::{openai, Reply, StreamOptions, ToolCall};
//! use serde_json::json;
//!
//! let reply = Reply::text("Checking.")
//!     .with_tool_call(ToolCall::new("call_1", "get_weather").arguments(json!({"city": "Oslo"})));
//!
//! // Non-streaming Chat Completions body.
//! let body = openai::chat_completion_body(&reply, "gpt-4o");
//! assert_eq!(body["choices"][0]["finish_reason"], "tool_calls");
//!
//! // The same answer as an SSE stream, tool arguments split into 5-character fragments.
//! let sse = openai::chat_stream(&reply, "gpt-4o", &StreamOptions::new().chunk_size(5));
//! assert_eq!(sse.headers().and_then(|h| h.get("content-type")), Some("text/event-stream"));
//! ```

pub mod anthropic;
mod error;
pub mod openai;
mod reply;
mod stream;

pub use error::{ApiError, ApiErrorKind};
pub use reply::{Reply, ToolCall};
pub use stream::{StreamEnding, StreamOptions};

pub(crate) use stream::sse_response;

/// Which provider API a server emulates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Dialect {
    /// OpenAI-compatible Chat Completions (`/v1/chat/completions`, `/v1/models`).
    OpenAi,
    /// Anthropic Messages (`/v1/messages`, `/v1/models`).
    Anthropic,
}

impl Dialect {
    /// The path of the main (chat) endpoint.
    #[must_use]
    pub fn chat_path(self) -> &'static str {
        match self {
            Self::OpenAi => "/v1/chat/completions",
            Self::Anthropic => "/v1/messages",
        }
    }

    /// A human-readable name used in diagnostics and route labels.
    #[must_use]
    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "openai",
            Self::Anthropic => "anthropic",
        }
    }
}
