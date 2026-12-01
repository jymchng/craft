//! Model provider abstraction for craft.
//!
//! This crate is a leaf adapter layer (ADR 0007): it knows how to talk to model
//! APIs and nothing about sessions, storage or clients. The agent runtime depends on
//! the [`Provider`] trait; composition code wires concrete providers.
//!
//! # Layers
//!
//! ```text
//!   runtime ──► Provider (trait) ──► ProviderRouter ──► OpenAiCompatibleProvider
//!                                     retry / breaker    AnthropicProvider
//!                                     fallback / usage        │
//!                                     observer                ▼
//!                                                      HttpTransport (trait)
//!                                                             │
//!                                                      ReqwestTransport ──► network
//! ```
//!
//! * [`types`]: the normalised request/response model (serialisable, replayable).
//! * [`stream`]: [`StreamEvent`], [`ChatStream`] and the [`StreamAccumulator`].
//! * [`transport`]: the HTTP seam ([`HttpTransport`]) and its production
//!   implementation ([`ReqwestTransport`], feature `reqwest-transport`).
//! * [`sse`]: incremental Server-Sent Events parsing.
//! * [`adapters`]: [`OpenAiCompatibleProvider`] and [`AnthropicProvider`].
//! * [`credentials`]: [`CredentialResolver`] and friends; secrets never leave
//!   [`Secret`](craft_observability::Secret).
//! * [`router`]: [`ProviderRouter`], [`ProviderRegistry`], [`InvocationObserver`].
//!
//! # Test seams
//!
//! Three seams make provider behaviour testable without a network (PRD 03):
//! implement [`HttpTransport`] to script HTTP exchanges against the real adapters;
//! implement [`Provider`] to script model behaviour for runtime tests; or run a
//! loopback HTTP server and point an adapter's `base_url` at it to exercise
//! [`ReqwestTransport`] end to end. Nothing in this crate branches on `cfg(test)`.
//!
//! # Example: scripted transport
//!
//! ```
//! use std::sync::Arc;
//! use async_trait::async_trait;
//! use craft_domain::names::ModelId;
//! use craft_provider::*;
//!
//! #[derive(Debug)]
//! struct Canned;
//!
//! #[async_trait]
//! impl HttpTransport for Canned {
//!     async fn send(&self, req: HttpRequest, _ctx: &CallContext) -> Result<HttpResponse, TransportError> {
//!         assert_eq!(req.url.path(), "/v1/chat/completions");
//!         let body = br#"{"id":"c1","model":"m","choices":[{"message":{"content":"hi"},"finish_reason":"stop"}]}"#;
//!         Ok(HttpResponse::from_bytes(200, Headers::new(), bytes::Bytes::from_static(body)))
//!     }
//! }
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() -> Result<(), ProviderError> {
//! let provider = OpenAiCompatibleProvider::builder()
//!     .api_key("example-key-not-real")
//!     .transport(Arc::new(Canned))
//!     .build()?;
//! let request = ChatRequest::new(ModelId::new("gpt-4o").unwrap(), vec![Message::user("hello")]);
//! let response = provider.complete(request, &CallContext::new()).await?;
//! assert_eq!(response.text(), "hi");
//! assert_eq!(response.finish_reason, FinishReason::Stop);
//! # Ok(()) }
//! ```

#![warn(missing_docs)]

pub mod adapters;
pub mod context;
pub mod credentials;
pub mod error;
pub mod provider;
pub mod router;
pub mod sse;
pub mod stream;
pub mod transport;
pub mod types;

pub use adapters::anthropic::{
    ANTHROPIC_BASE_URL, AnthropicProvider, AnthropicProviderBuilder, DEFAULT_API_VERSION,
};
pub use adapters::openai_compatible::{
    LOCAL_BASE_URL, MaxTokensField, OPENAI_BASE_URL, OpenAiCompatibleProvider,
    OpenAiCompatibleProviderBuilder,
};
pub use adapters::{AuthScheme, ProviderConfig, Timeouts, parse_retry_after};
pub use context::{CallContext, ProviderBinding, RouteHints};
pub use credentials::{
    ChainResolver, CredentialResolver, CredentialSpec, EnvResolver, FileResolver, KeyringResolver,
};
pub use error::{ProviderError, ProviderErrorKind, ProviderResult, TimeoutPhase, TransportError};
pub use provider::{
    Provider, ProviderCapabilities, check_provider_supported, check_request_supported,
};
pub use router::{
    AttemptOutcome, AttemptRecord, AttemptStart, BindingSource, FallbackPolicy, FallbackTarget,
    InvocationObserver, ProviderRegistry, ProviderRouter, ProviderRouterBuilder, Resolution,
    UsageRecord, UsageSink,
};
pub use sse::{SseEvent, SseParser, sse_events};
pub use stream::{ChatStream, EventStream, StreamAccumulator, StreamEvent, normalize_item};
pub use transport::{
    BodyStream, Headers, HttpMethod, HttpRequest, HttpResponse, HttpTransport, RequestBody,
    collect_body,
};
#[cfg(feature = "reqwest-transport")]
pub use transport::{ReqwestTransport, ReqwestTransportBuilder};
pub use types::{
    ChatRequest, ChatResponse, ContentBlock, FinishReason, GenerationParams, ImageSource, Message,
    Metadata, ResponseFormat, Role, ToolChoice, ToolDefinition, Usage, UsageSource,
};
