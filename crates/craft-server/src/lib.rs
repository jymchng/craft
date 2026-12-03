//! # craft-server
//!
//! Transports, JSON-RPC dispatch and authentication of the craft daemon,
//! composed over the application [`Services`](craft_application::services::Services).
//!
//! The crate implements the public protocol of `craft-protocol` for every
//! client alike (TUI, web, mobile, IDE, CLI, SDKs): the same dispatcher serves
//! plain HTTP, WebSocket, SSE, unix sockets and (on Windows) named pipes. It
//! owns no session state: a connection is only a view, and closing one never
//! stops a session, a turn or a runtime.
//!
//! * [`Server`] / [`ServerBuilder`] / [`ServerHandle`]: lifecycle, listeners,
//!   graceful shutdown.
//! * [`Dispatcher`]: typed request dispatch, authentication and capability
//!   gating, idempotency, error mapping.
//! * [`connection`]: per-connection supervision, bounded queues, rate limits,
//!   presence and the subscription bridge.
//! * [`auth`]: token store, local-owner peer checks, audit.
//! * [`mapping`]: domain to wire DTO mapping (one file per namespace).
//! * [`status`]: which protocol methods are implemented.
//!
//! The binary that wires concrete storage and runtime adapters lives in the
//! daemon crate; this crate depends only on the application ports.

pub mod auth;
pub mod config;
pub mod connection;
pub mod dispatch;
pub mod error;
pub mod error_map;
pub mod mapping;
pub mod metrics;
pub mod ports;
pub mod server;
pub mod state;
pub mod status;
pub mod transport;

pub use auth::{
    AuthContext, ConfigImport, ConfigToken, DurableTokenStore, MemoryTokenStore, NewToken,
    TokenError, TokenInfo, TokenSource, TokenStore,
};
pub use config::{AuthPolicy, Limits, ServerConfig, TcpConfig, UnixConfig};
pub use dispatch::Dispatcher;
pub use error::ServerError;
pub use ports::{
    BackgroundControl, ProcessControl, UnavailableBackgroundControl, UnavailableProcessControl,
};
pub use server::{DrainReport, Server, ServerBuilder, ServerHandle, ShutdownReport};
pub use state::ServerShared;
