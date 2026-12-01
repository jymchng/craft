//! Windows named pipe transport (newline-delimited JSON).
//!
//! # Status: untested
//!
//! The Windows implementation below is compiled only under `cfg(windows)` and
//! has **never been compiled or run** in this repository's CI (which targets
//! Linux). It reuses the same line framing as the Unix socket transport, which
//! is fully tested. Treat it as unverified until it has a Windows CI job.
//! On every other platform [`NamedPipeTransport::connect`] fails with
//! [`TransportError::Unsupported`].

use async_trait::async_trait;

use super::{Connection, DEFAULT_MAX_FRAME_BYTES, Transport};
#[cfg(windows)]
use super::{
    TransportFeatures,
    line::{LineSink, LineStream},
};
use crate::error::TransportError;

/// Connects to a local craft daemon over a Windows named pipe such as
/// `\\.\pipe\craft`.
#[derive(Debug, Clone)]
pub struct NamedPipeTransport {
    name: String,
    max_frame_bytes: usize,
}

impl NamedPipeTransport {
    /// A transport for the pipe called `name` (full `\\.\pipe\...` path).
    #[must_use]
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }

    /// The pipe name.
    #[must_use]
    pub fn pipe_name(&self) -> &str {
        &self.name
    }
}

#[async_trait]
impl Transport for NamedPipeTransport {
    fn name(&self) -> &'static str {
        "named-pipe"
    }

    #[cfg(windows)]
    async fn connect(&self) -> Result<Connection, TransportError> {
        use tokio::net::windows::named_pipe::ClientOptions;

        let pipe = ClientOptions::new()
            .open(&self.name)
            .map_err(|e| TransportError::Connect(format!("{}: {e}", self.name)))?;
        let (read, write) = tokio::io::split(pipe);
        Ok(Connection {
            sink: Box::new(LineSink::new(write)),
            stream: Box::new(LineStream::new(read, self.max_frame_bytes)),
            features: TransportFeatures {
                server_push: true,
                connection_scoped_auth: true,
            },
        })
    }

    #[cfg(not(windows))]
    async fn connect(&self) -> Result<Connection, TransportError> {
        let _ = self.max_frame_bytes;
        Err(TransportError::Unsupported(
            "named pipes are only available on Windows".into(),
        ))
    }
}
