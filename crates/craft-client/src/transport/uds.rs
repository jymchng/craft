//! Unix domain socket transport (newline-delimited JSON).

use std::path::{Path, PathBuf};

use async_trait::async_trait;
use tokio::net::UnixStream;

use super::line::{LineSink, LineStream};
use super::{Connection, DEFAULT_MAX_FRAME_BYTES, Transport, TransportFeatures};
use crate::error::TransportError;

/// Connects to a local craft daemon over a Unix domain socket.
///
/// Authentication is by filesystem permissions plus `local_owner` credentials
/// (see [`Auth::LocalOwnerSocket`](crate::Auth::LocalOwnerSocket)).
#[derive(Debug, Clone)]
pub struct UnixTransport {
    path: PathBuf,
    max_frame_bytes: usize,
}

impl UnixTransport {
    /// A transport for the socket at `path`.
    #[must_use]
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            max_frame_bytes: DEFAULT_MAX_FRAME_BYTES,
        }
    }

    /// Sets the maximum accepted line length.
    #[must_use]
    pub fn with_max_frame_bytes(mut self, max: usize) -> Self {
        self.max_frame_bytes = max;
        self
    }

    /// The socket path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }
}

#[async_trait]
impl Transport for UnixTransport {
    fn name(&self) -> &'static str {
        "unix"
    }

    async fn connect(&self) -> Result<Connection, TransportError> {
        let stream = UnixStream::connect(&self.path)
            .await
            .map_err(|e| TransportError::Connect(format!("{}: {e}", self.path.display())))?;
        let (read, write) = stream.into_split();
        Ok(Connection {
            sink: Box::new(LineSink::new(write)),
            stream: Box::new(LineStream::new(read, self.max_frame_bytes)),
            features: TransportFeatures {
                server_push: true,
                connection_scoped_auth: true,
            },
        })
    }
}
