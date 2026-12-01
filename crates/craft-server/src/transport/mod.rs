//! Transports: TCP (HTTP, WebSocket, SSE), unix domain socket and Windows
//! named pipe. Every transport only establishes the peer's identity and adapts
//! its framing; limits, dispatch and teardown are shared
//! ([`crate::connection::supervisor`]).

pub mod http;
pub mod pipe;
#[cfg(unix)]
pub mod unix;
pub mod ws;

use std::sync::Arc;

use tokio_util::sync::CancellationToken;

use crate::dispatch::Dispatcher;
use crate::state::ServerShared;

/// What every transport task needs.
#[derive(Clone)]
pub(crate) struct TransportEnv {
    pub shared: Arc<ServerShared>,
    pub dispatcher: Dispatcher,
    /// Cancelled when the server stops accepting new connections.
    pub accept: CancellationToken,
}
