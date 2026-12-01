//! # craft-protocol
//!
//! The **public, UI-independent, versioned wire contract** of the craft agent
//! platform: JSON-RPC 2.0 envelopes, the method registry with typed
//! params/results, wire DTOs, the durable event envelope, capability and
//! version negotiation, the error taxonomy and client-side helpers (gap
//! detection, delta accumulation).
//!
//! This crate is deliberately **standalone**: it depends on no other `craft-*`
//! crate and exposes no internal domain struct, so any third-party client
//! (TypeScript, Python, a mobile app, an IDE plugin) can implement the protocol
//! from the documentation in `docs/api/` without linking runtime code
//! (PRD AC-014). A test enforces the absence of `craft-*` dependencies.
//!
//! ## Module map
//!
//! | Module | Contents |
//! |---|---|
//! | [`jsonrpc`] | `Request`, `Response`, `Notification`, `Message` parsing, `RpcError`, request `meta` |
//! | [`error`] | [`error::ErrorKind`] taxonomy, [`error::ErrorCode`], [`error::ErrorData`] |
//! | [`version`] | [`version::PROTOCOL_VERSION`], [`version::negotiate`], compatibility policy |
//! | [`capabilities`] | [`capabilities::CapabilitySet`], well-known names, render filtering |
//! | [`ids`] | Opaque prefixed ids (`ses_...`), correlation ids, idempotency keys |
//! | [`dto`] | Wire DTOs: `Session`, `Turn`, `Item`, `Runtime`, `ApprovalRequest`, `SessionSnapshot`, and the debugging surface (`Execution`, `TranscriptEntry`, `ProviderInvocation`, `ToolInvocation`, `Span`, `Checkpoint`, `ReplayManifest`, `TimelineEntry`, `CapturePolicy`, `RetentionPolicy`, ...) |
//! | [`methods`] | [`methods::Method`] registry, typed [`methods::Request`] / [`methods::Response`]; `transcript.*`, `execution.*`, `provider_invocation.*`, `replay.*`, `artifact.read`, `retention.*`, ... (see `docs/api/debugging-and-replay.md`) |
//! | [`events`] | `EventEnvelope`, event type catalog, typed payloads, subscribe handshake, [`events::GapDetector`], server requests |
//! | [`pagination`] | Cursor pagination types |
//!
//! ## End-to-end example
//!
//! ```
//! use craft_protocol::jsonrpc::{Message, RequestMeta};
//! use craft_protocol::methods::{Method, Request, SessionIdParams};
//! use craft_protocol::ids::{IdempotencyKey, SessionId};
//!
//! // Client: build a typed request and frame it.
//! let typed = Request::SessionInterrupt(craft_protocol::methods::SessionInterruptParams {
//!     session_id: "ses_01J".parse::<SessionId>().unwrap(),
//!     reason: Some("user pressed Ctrl-C".into()),
//! });
//! let meta = RequestMeta {
//!     idempotency_key: Some(IdempotencyKey::new("k-1").unwrap()),
//!     ..RequestMeta::default()
//! };
//! let frame = typed.into_jsonrpc(7, meta).unwrap();
//! let wire = Message::from(frame).to_json_string();
//!
//! // Server: parse the frame and dispatch on the typed request.
//! let Message::Request(raw) = Message::parse(&wire).unwrap() else { panic!() };
//! let parsed = Request::from_jsonrpc(&raw).unwrap();
//! assert_eq!(parsed.method(), Method::SessionInterrupt);
//! assert_eq!(parsed.method().spec().idempotency.as_str(), "natural");
//! # let _ = SessionIdParams { session_id: "ses_01J".parse().unwrap() };
//! ```

#![warn(missing_docs)]

#[macro_use]
mod macros;

pub mod capabilities;
pub mod dto;
pub mod error;
pub mod events;
pub mod ids;
pub mod jsonrpc;
pub mod methods;
pub mod pagination;
pub mod version;

pub use error::{ErrorCode, ErrorData, ErrorKind};
pub use jsonrpc::{Message, Notification, RequestId, RequestMeta, ResponseMeta, RpcError};
pub use version::{PROTOCOL_VERSION, ProtocolVersion};
