//! # craft-client
//!
//! The official Rust SDK for the craft protocol (PRD 9.7). It depends on
//! `craft-protocol` and on no other craft crate (AC-014): everything it does,
//! a third-party client in any language can do from `docs/api/`.
//!
//! ```text
//!  your application
//!        │  typed calls: client.sessions().create(..).await
//!        ▼
//!  ┌─────────────────────────── Client ────────────────────────────┐
//!  │ api (typed namespaces) ─► call pipeline: ids, meta, retries    │
//!  │ subscriptions (replay → live, dedupe, gaps, acks, resync)      │
//!  │ server requests (handler, capability gating)                   │
//!  │ supervisor: reconnect with backoff, re-hello, re-auth          │
//!  └───────────────┬───────────────────────────────────────────────┘
//!                  │ one link = bounded writer queue + reader task
//!                  ▼
//!     Transport: WebSocket │ Unix socket │ named pipe │ in-memory │ HTTP
//! ```
//!
//! ## Quick tour
//!
//! * [`Client::connect`] with [`ConnectOptions`]: `client.hello` (protocol and
//!   capability negotiation), `auth.authenticate`, then a [`ServerInfo`].
//! * Typed calls through namespaces ([`api`]): `client.sessions().create(..)`,
//!   `client.turns().start(..)`, ... or the generic [`Client::call`].
//! * [`Client::subscribe_session`]: a `Stream` of [`SessionEvent`] with replay,
//!   deduplication, gap repair, batched acks and automatic reconnection.
//! * [`ServerRequestHandler`]: answer `permission.request` / `input.request`.
//! * Errors: [`ClientError`] keeps the server's structured error.
//! * [`Client::close`] shuts everything down within a deadline.
//!
//! ## End-to-end example (in-memory server)
//!
//! ```
//! use std::sync::Arc;
//! use craft_client::{Client, ConnectOptions, Endpoint};
//! use craft_client::transport::memory_pair;
//! use craft_protocol::jsonrpc::{Message, Response};
//! use craft_protocol::methods::{ClientHelloResult, Method, Request};
//!
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! let (connector, mut acceptor) = memory_pair();
//!
//! // A tiny scripted server: answers client.hello and system.health.
//! tokio::spawn(async move {
//!     let mut peer = acceptor.accept().await.unwrap();
//!     while let Some(Ok(Message::Request(req))) = peer.recv().await {
//!         let result = match Request::from_jsonrpc(&req).unwrap().method() {
//!             Method::ClientHello => serde_json::json!({
//!                 "client_id": "cli_1", "connection_id": "con_1", "protocol_version": 1,
//!                 "capabilities": [],
//!                 "server": {"protocol": {"min": 1, "max": 1}, "server_version": "test",
//!                            "features": [], "limits": {"max_page_size": 100,
//!                            "max_event_batch": 100, "max_frame_bytes": 1048576}},
//!                 "auth": {"required": false, "credential_types": []}
//!             }),
//!             _ => serde_json::json!({"status": "ok", "uptime_secs": 7}),
//!         };
//!         peer.send(Response::success(req.id, result).into()).await.unwrap();
//!     }
//! });
//!
//! let client = Client::connect(ConnectOptions::new(Endpoint::Memory(connector))).await.unwrap();
//! assert_eq!(client.server_info().protocol_version.get(), 1);
//! let health = client.system().health().await.unwrap();
//! assert_eq!(health.uptime_secs, 7);
//! let report = client.close().await;
//! assert_eq!(report.aborted_tasks, 0);
//! # let _ = std::marker::PhantomData::<(Arc<()>, ClientHelloResult)>;
//! # }
//! ```
//!
//! ## Guarantees
//!
//! * No detached tasks: the supervisor, subscriptions, link readers/writers
//!   and server-request handlers are owned (`JoinSet`) and cancelled through a
//!   `CancellationToken`; [`Client::close`] joins them under a deadline and
//!   dropping the last handle aborts them.
//! * Bounded memory: bounded request/control queues and subscription buffers
//!   with documented backpressure (see [`ConnectOptions::send_queue`] and the
//!   [`subscription`] module).
//! * Cancellation: dropping a request future (or [`PendingRequest::cancel`])
//!   sends `$/cancelRequest` and frees the pending slot.
//! * Retries only where repeating is safe (see [`RetryPolicy`]); idempotency
//!   keys are generated for `keyed` methods and reused across retries.
//! * Secrets never appear in `Debug` output or errors ([`Secret`]).

#![warn(missing_docs)]

pub mod api;
mod client;
mod engine;
mod error;
mod link;
mod options;
mod pending;
mod secret;
mod server_requests;
pub mod subscription;
mod text;
pub mod transport;
mod util;

pub use api::{ApiCall, WRAPPED_METHODS};
pub use client::{
    Client, ClientStats, CloseReport, ConnectionState, FeedStreamItem, PendingRequest,
};
pub use engine::{CallResponse, ServerInfo};
pub use error::{ClientError, SubscriptionError, TransportError};
pub use options::{
    Auth, CallOptions, ConnectOptions, CorrelationIdGenerator, Endpoint, ReconnectPolicy,
    RetryPolicy,
};
pub use pending::PendingCall;
pub use secret::Secret;
pub use server_requests::{ServerRequestContext, ServerRequestHandler};
pub use subscription::{
    AckMode, AckPolicy, ResyncReason, SessionEvent, SessionSubscription, SubscribeOptions,
    SubscriptionInfo,
};
pub use text::{ItemTextTracker, TextAccumulator, TextState};
pub use transport::{WebSocketConfig, WebSocketTransport};
pub use util::Jitter;

/// The wire contract, re-exported so applications need not name the crate.
pub use craft_protocol as protocol;
