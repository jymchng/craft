//! Windows named pipe transport.
//!
//! **Not implemented.** Newline-delimited JSON over `\\.\pipe\<name>` needs
//! the pipe's security descriptor restricted to the current user and a
//! client-identity check equivalent to `SO_PEERCRED`; neither can be tested
//! from the Linux CI this crate is developed on, and shipping untested
//! access-control code is worse than refusing to start. Configuring
//! `named_pipe` therefore fails at startup with a clear
//! [`ServerError::Unsupported`] on every platform. The framing and the
//! supervisor are transport-neutral, so the implementation is a reader/writer
//! pair over `tokio::net::windows::named_pipe::NamedPipeServer` plus the
//! identity check.

use crate::error::ServerError;

/// Starts the named pipe listener.
///
/// # Errors
///
/// Always [`ServerError::Unsupported`] (see the module documentation).
pub fn check_supported(name: &str) -> Result<(), ServerError> {
    Err(ServerError::Unsupported(format!(
        "named pipe `{name}`: the Windows named pipe transport is not implemented in this build \
         (use the unix socket on unix, or loopback TCP with a token on Windows)"
    )))
}
