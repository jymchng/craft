//! The handshake: the worker sends [`Hello`], the control plane answers
//! [`Welcome`] or `Refused` (and closes). Both run before the [`RpcPeer`]
//! starts, with a deadline, so a silent or hostile peer cannot hold a
//! connection open.
//!
//! [`RpcPeer`]: super::peer::RpcPeer

use std::time::Duration;

use tokio::io::{AsyncRead, AsyncWrite};

use super::error::{WireError, WireErrorCode};
use super::frame::{self, FrameError};
use super::wire::{Hello, Message, VersionRange, Welcome};

/// Largest handshake frame (the welcome carries the configuration).
pub const HANDSHAKE_MAX_FRAME: usize = 4 * 1024 * 1024;

/// Why a handshake failed.
#[derive(Debug)]
pub enum HandshakeError {
    /// Transport or framing failure.
    Frame(FrameError),
    /// The peer did not complete the handshake in time.
    Timeout,
    /// The peer sent something other than the expected message.
    Unexpected(&'static str),
    /// The control plane refused the worker.
    Refused(WireError),
}

impl std::fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Frame(e) => write!(f, "handshake failed: {e}"),
            Self::Timeout => f.write_str("handshake timed out"),
            Self::Unexpected(what) => write!(f, "handshake failed: unexpected {what}"),
            Self::Refused(e) => write!(f, "refused by the control plane: {e}"),
        }
    }
}

impl std::error::Error for HandshakeError {}

/// Worker side: send `hello`, wait for the answer.
///
/// # Errors
///
/// See [`HandshakeError`]; a refusal carries the daemon's typed reason.
pub async fn worker_handshake<R, W>(
    reader: &mut R,
    writer: &mut W,
    hello: &Hello,
    timeout: Duration,
) -> Result<Welcome, HandshakeError>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let exchange = async {
        frame::write_frame(writer, &Message::Hello(hello.clone()), HANDSHAKE_MAX_FRAME)
            .await
            .map_err(HandshakeError::Frame)?;
        match frame::read_frame::<Message, _>(reader, HANDSHAKE_MAX_FRAME)
            .await
            .map_err(HandshakeError::Frame)?
        {
            Message::Welcome(w) => {
                if VersionRange::current()
                    .negotiate(VersionRange {
                        min: w.protocol,
                        max: w.protocol,
                    })
                    .is_none()
                {
                    return Err(HandshakeError::Refused(WireError::new(
                        WireErrorCode::VersionMismatch,
                        format!("control plane chose unsupported version {}", w.protocol),
                    )));
                }
                Ok(*w)
            }
            Message::Refused(e) => Err(HandshakeError::Refused(e)),
            _ => Err(HandshakeError::Unexpected("message instead of welcome")),
        }
    };
    tokio::time::timeout(timeout, exchange)
        .await
        .unwrap_or(Err(HandshakeError::Timeout))
}

/// Control-plane side: read the `Hello`.
///
/// # Errors
///
/// See [`HandshakeError`].
pub async fn read_hello<R: AsyncRead + Unpin>(
    reader: &mut R,
    timeout: Duration,
) -> Result<Hello, HandshakeError> {
    let read = async {
        match frame::read_frame::<Message, _>(reader, HANDSHAKE_MAX_FRAME)
            .await
            .map_err(HandshakeError::Frame)?
        {
            Message::Hello(h) => Ok(h),
            _ => Err(HandshakeError::Unexpected("message instead of hello")),
        }
    };
    tokio::time::timeout(timeout, read)
        .await
        .unwrap_or(Err(HandshakeError::Timeout))
}

/// Control-plane side: answer.
///
/// # Errors
///
/// Transport failure.
pub async fn answer<W: AsyncWrite + Unpin>(
    writer: &mut W,
    answer: Result<Welcome, WireError>,
) -> Result<(), FrameError> {
    let message = match answer {
        Ok(w) => Message::Welcome(Box::new(w)),
        Err(e) => Message::Refused(e),
    };
    frame::write_frame(writer, &message, HANDSHAKE_MAX_FRAME).await
}
