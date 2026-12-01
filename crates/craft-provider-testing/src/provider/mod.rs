//! `MockedProvider`: a deterministic implementation of the production
//! [`craft_provider::Provider`] trait (PRD 03 §5).
//!
//! It replaces the *whole provider*, so there is no HTTP, serialisation or wire format.
//! It is the lowest-cost testing layer and is meant for the agent runtime,
//! conversation/session/tool-execution tests and for exercising the real
//! [`ProviderRouter`](craft_provider::ProviderRouter). It is **not** the tool for
//! adapter wire-format tests (use `MockedTransport` or `MockedProviderServer`).
//!
//! # Pieces
//!
//! | Type | Role |
//! |---|---|
//! | [`MockedProvider`] / [`MockedProviderBuilder`] | the provider and its builder |
//! | [`ScenarioBuilder`] | ordered, matchable, repeatable responses |
//! | [`MockResponse`], [`MockToolCall`] | a scripted completion (text, tool calls, JSON, usage, metadata, finish reason) |
//! | [`MockStreamChunk`] | an explicit stream script |
//! | [`MockError`] | scripted failures mapped onto the real `ProviderError` kinds |
//! | [`InvocationMatcher`] | scenario predicates |
//! | [`Invocation`], [`Diagnostics`], [`MockAssertionError`] | recording and assertions |
//!
//! # Example: a two-turn tool-call agent conversation
//!
//! The first model turn asks for a tool; the runtime runs it and calls the model again
//! with the tool result; the second turn answers. Each invocation consumes the next
//! scenario, and the recorded invocations let the test check what the runtime sent.
//!
//! ```
//! use std::sync::Arc;
//! use craft_domain::names::ModelId;
//! use craft_provider::{
//!     CallContext, ChatRequest, ContentBlock, FinishReason, Message, Provider, ToolDefinition,
//! };
//! use craft_provider_testing::provider::{MockToolCall, MockedProvider};
//! use serde_json::json;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let mock = MockedProvider::builder()
//!     .model("mock-model")
//!     .scenario()
//!         .label("ask for weather")
//!         .respond_with_tool_calls([MockToolCall::new("call-1", "get_weather")
//!             .arguments(json!({"city": "Singapore"}))])
//!     .scenario()
//!         .label("final answer")
//!         .respond_with_text("It is 31 degrees in Singapore.")
//!     .build()
//!     .unwrap();
//!
//! // The runtime under test only sees `Arc<dyn Provider>`; keep a clone to inspect.
//! let provider: Arc<dyn Provider> = Arc::new(mock.clone());
//! let model = ModelId::new("mock-model").unwrap();
//! let weather = ToolDefinition::new("get_weather", "Weather by city", json!({"type": "object"}));
//! let ctx = CallContext::new();
//!
//! // Turn 1: the model requests a tool call.
//! let mut turn1 = ChatRequest::new(model.clone(), vec![Message::user("Weather in Singapore?")]);
//! turn1.tools = vec![weather.clone()];
//! let reply1 = provider.complete(turn1, &ctx).await.unwrap();
//! assert_eq!(reply1.finish_reason, FinishReason::ToolCalls);
//! let (call_id, tool, args) = reply1.tool_calls()[0];
//! assert_eq!((call_id, tool), ("call-1", "get_weather"));
//! assert_eq!(args, &json!({"city": "Singapore"}));
//!
//! // The runtime runs the tool and calls the model again with the result.
//! let mut turn2 = ChatRequest::new(
//!     model,
//!     vec![
//!         Message::user("Weather in Singapore?"),
//!         Message::assistant_blocks(reply1.content.clone()),
//!         Message::tool_results(vec![ContentBlock::tool_result("call-1", "31C, humid")]),
//!     ],
//! );
//! turn2.tools = vec![weather];
//! let reply2 = provider.complete(turn2, &ctx).await.unwrap();
//! assert_eq!(reply2.text(), "It is 31 degrees in Singapore.");
//!
//! // Inspect what the runtime sent.
//! mock.assert_invocation_count(2);
//! mock.assert_all_scenarios_consumed();
//! mock.assert_invocation(1, "second turn carries the tool result", |i| {
//!     i.request.messages.len() == 3 && i.tool_names() == ["get_weather"]
//! });
//! # }
//! ```
//!
//! # Example: streaming
//!
//! ```
//! use craft_domain::names::ModelId;
//! use craft_provider::{CallContext, ChatRequest, Message, Provider, StreamEvent};
//! use craft_provider_testing::provider::MockedProvider;
//! use futures::StreamExt;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! // Derived from a completion: "Hello, world!" streamed in 5-character chunks.
//! let mock = MockedProvider::builder()
//!     .respond_with(craft_provider_testing::provider::MockResponse::text("Hello, world!").chunk_size(5))
//!     .build()
//!     .unwrap();
//! let req = ChatRequest::new(ModelId::new("mock-model").unwrap(), vec![Message::user("hi")]);
//! let mut stream = mock.stream(req, &CallContext::new()).await.unwrap();
//! let mut text = String::new();
//! while let Some(item) = stream.next().await {
//!     if let StreamEvent::TextDelta { text: t } = item.unwrap() {
//!         text.push_str(&t);
//!     }
//! }
//! assert_eq!(text, "Hello, world!");
//! # }
//! ```

mod builder;
mod error;
mod matcher;
mod mock;
mod record;
mod response;
mod scenario;
mod script;

pub use builder::{
    DEFAULT_CONTEXT_WINDOW, DEFAULT_MODEL, DEFAULT_PROVIDER_ID, MockedProviderBuilder,
    ScenarioBuilder,
};
pub use error::MockError;
pub use matcher::{InvocationMatcher, InvocationView};
pub use mock::{Diagnostics, EXHAUSTED_MARKER, MockedProvider};
pub use record::{
    Invocation, InvocationContext, InvocationDisplay, InvocationOutcome, MockAssertionError,
    ScenarioSelection, StreamRecord, StreamStatus,
};
pub use response::{MockResponse, MockToolCall};
pub use scenario::ScenarioStatus;
pub use script::MockStreamChunk;
