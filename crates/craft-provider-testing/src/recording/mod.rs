//! Live recording and offline replay of provider traffic.
//!
//! The three mock layers of this crate are scripted by hand. This module closes the
//! loop with reality: record what a **live** endpoint really sends through the
//! production adapter once, then replay it forever, offline and deterministically,
//! through each mock layer.
//!
//! ```text
//!   live test (ignored, env-gated)                 default suite (offline)
//!   ------------------------------                 -----------------------
//!   AnthropicProvider                              AnthropicProvider
//!        |                                              |
//!   RecordingTransport --tee--> Cassette --+--> MockedTransport            (no socket)
//!        |                      + Golden   +--> MockedProviderServer + ReqwestTransport
//!   ReqwestTransport                       +--> MockedProvider             (no HTTP)
//!        |
//!   live endpoint
//! ```
//!
//! | Piece | Role |
//! |---|---|
//! | [`RecordingTransport`] | wraps any `HttpTransport`, tees every exchange (chunk boundaries and timing included) without buffering the stream |
//! | [`Cassette`] | ordered, sanitised exchanges plus metadata; versioned, stable JSON on disk |
//! | [`sanitize`] | header allow-lists, placeholders, the `Redactor` content pass, the leak check |
//! | [`Cassette::mocked_transport`], [`Cassette::mocked_server`], [`Cassette::to_mocked_provider`] | replay through each mock layer ([`ReplayOptions`]: matching level, timing, re-chunking) |
//! | [`Golden`], [`GoldenRecorder`] | the normalised requests and outcomes of a scenario, stored next to its cassette |
//! | [`shape`] | request normalisation and structural comparison helpers |
//!
//! Nothing here talks to a network by itself and nothing here is used by the default
//! test suite against a live endpoint: recording happens only in tests that are both
//! `#[ignore]` and gated on an environment variable. See
//! `docs/development/live-testing.md`.
//!
//! # Example: record, save, replay
//!
//! ```
//! use std::sync::Arc;
//! use craft_domain::names::ModelId;
//! use craft_provider::{AnthropicProvider, CallContext, ChatRequest, Message, Provider};
//! use craft_provider_testing::recording::{Cassette, CassetteMeta, RecordingTransport, REPLAY_API_KEY};
//! use craft_provider_testing::transport::MockedTransport;
//! use serde_json::json;
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! // Stand-in for the live endpoint so this example runs offline; a live test wraps
//! // `ReqwestTransport` instead.
//! let live = MockedTransport::builder()
//!     .respond_with_json(200, json!({
//!         "id": "msg_1", "type": "message", "role": "assistant", "model": "m",
//!         "content": [{"type": "text", "text": "Hi!"}],
//!         "stop_reason": "end_turn", "usage": {"input_tokens": 3, "output_tokens": 2}
//!     }))
//!     .build();
//! let recorder = RecordingTransport::new(Arc::new(live)).unwrap();
//! let request = || ChatRequest::new(ModelId::new("m").unwrap(), vec![Message::user("Say hi.")]);
//!
//! // 1. Record through the production adapter.
//! let adapter = AnthropicProvider::builder()
//!     .api_key("dummy-api-key-for-tests")
//!     .base_url("https://live.example.test/v1")
//!     .transport(Arc::new(recorder.clone()))
//!     .build()
//!     .unwrap();
//! let live_reply = adapter.complete(request(), &CallContext::new()).await.unwrap();
//!
//! // 2. Take the cassette: sanitised, stable JSON, no host and no key.
//! let cassette = recorder.cassette(CassetteMeta::synthetic("doc_example", "anthropic", "m"));
//! let on_disk = cassette.to_json().unwrap();
//! assert!(!on_disk.contains("dummy-api-key-for-tests") && !on_disk.contains("live.example.test"));
//!
//! // 3. Replay offline: the same request gets the same answer, any other is refused.
//! let cassette = Cassette::from_json(&on_disk).unwrap();
//! let replay = cassette.clone().into_mocked_transport().unwrap();
//! let adapter = AnthropicProvider::builder()
//!     .api_key(REPLAY_API_KEY)
//!     .base_url(cassette.placeholder_base_url())
//!     .transport(Arc::new(replay.clone()))
//!     .build()
//!     .unwrap();
//! let replayed = adapter.complete(request(), &CallContext::new()).await.unwrap();
//! assert_eq!(replayed.text(), live_reply.text());
//! replay.assert_all_expectations_matched();
//! # }
//! ```

pub mod cassette;
pub mod golden;
pub mod replay;
pub mod sanitize;
pub mod shape;
mod transport;

pub use cassette::{
    CASSETTE_FORMAT_VERSION, Cassette, CassetteError, CassetteMeta, Chunk, Exchange, ExchangeMeta,
    Origin, PLACEHOLDER_HOST, RecordedBody, RecordedHttpRequest, RecordedRequestBody,
    RecordedResponse, StreamEnd, TransportErrorKind,
};
pub use golden::{
    CallKind, GOLDEN_FORMAT_VERSION, Golden, GoldenOutcome, GoldenRecorder, GoldenStep,
    REQUEST_ID_MARKER, StreamRun, event_kinds, normalize_response,
};
pub use replay::{
    REPLAY_API_KEY, ReplayError, ReplayOptions, ReplayTiming, RequestMatching, mock_response,
    response_spec,
};
pub use transport::{DEFAULT_MAX_BODY_BYTES, RecordingTransport};
