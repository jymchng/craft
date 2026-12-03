//! [`ServerError`]: why a [`MockedProviderServer`](super::MockedProviderServer) could not start.

use std::io;
use std::net::SocketAddr;

/// Startup failures of
/// [`MockedProviderServerBuilder::build`](super::MockedProviderServerBuilder::build).
///
/// Everything that can go wrong while *running* is reported through the recorded
/// [`MockError`](crate::common::MockError)s and exchange outcomes instead; the server
/// never panics.
#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    /// The listening socket could not be bound.
    #[error("cannot bind the mock provider server to {addr}: {source}")]
    Bind {
        /// The address that was requested.
        addr: SocketAddr,
        /// The operating-system error.
        #[source]
        source: io::Error,
    },
    /// The bound socket's local address could not be read.
    #[error("cannot read the mock provider server's local address: {0}")]
    LocalAddr(#[source] io::Error),
    /// A non-loopback bind was requested without the explicit opt-in.
    #[error(
        "refusing to bind the mock provider server to non-loopback address {addr}: the mock \
         has no real authentication and records requests, so it must not be reachable from \
         the network. Call `dangerously_allow_non_loopback_bind()` to opt in"
    )]
    NonLoopbackBind {
        /// The rejected address.
        addr: SocketAddr,
    },
    /// The builder was configured inconsistently. Every problem is listed.
    #[error("invalid mock provider server configuration: {}", .problems.join("; "))]
    Configuration {
        /// One entry per problem.
        problems: Vec<String>,
    },
}
