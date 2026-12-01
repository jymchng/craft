//! Framing of the worker channel: a 4-byte big-endian length followed by that
//! many bytes of UTF-8 JSON (one [`Message`](super::wire::Message) per frame).
//!
//! Hostile-input rules:
//!
//! * the length is checked against the configured maximum **before** any
//!   buffer is allocated, so a peer cannot make us allocate more than
//!   `max_frame` bytes per frame;
//! * a zero length is a protocol error (there is no empty message);
//! * the body is decoded with `serde_json`, which never panics on malformed
//!   input; every decoding failure is a typed [`FrameError`].

use std::fmt;

use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

/// Default upper bound of one frame body (16 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Why a frame could not be read or written.
#[derive(Debug)]
pub enum FrameError {
    /// The peer closed the connection cleanly between frames.
    Closed,
    /// I/O failure (including a connection closed in the middle of a frame).
    Io(std::io::Error),
    /// The announced length exceeds the limit (or is zero).
    BadLength {
        /// Announced length.
        announced: u64,
        /// Configured limit.
        limit: usize,
    },
    /// The body is not a valid message.
    Decode(String),
    /// The message could not be encoded (a bug: our own types always encode).
    Encode(String),
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("connection closed"),
            Self::Io(e) => write!(f, "i/o error: {e}"),
            Self::BadLength { announced, limit } => {
                write!(f, "frame length {announced} outside 1..={limit}")
            }
            Self::Decode(e) => write!(f, "malformed frame: {e}"),
            Self::Encode(e) => write!(f, "cannot encode frame: {e}"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Encode `message` as one frame (length prefix included).
///
/// # Errors
///
/// [`FrameError::Encode`] if serialization fails, [`FrameError::BadLength`]
/// if the encoded body exceeds `max_frame`.
pub fn encode<T: Serialize>(message: &T, max_frame: usize) -> Result<Vec<u8>, FrameError> {
    let body = serde_json::to_vec(message).map_err(|e| FrameError::Encode(e.to_string()))?;
    if body.is_empty() || body.len() > max_frame {
        return Err(FrameError::BadLength {
            announced: body.len() as u64,
            limit: max_frame,
        });
    }
    let len = u32::try_from(body.len()).map_err(|_| FrameError::BadLength {
        announced: body.len() as u64,
        limit: max_frame,
    })?;
    let mut out = Vec::with_capacity(body.len() + 4);
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(&body);
    Ok(out)
}

/// Decode one frame body.
///
/// # Errors
///
/// [`FrameError::Decode`] when `body` is not a valid `T`.
pub fn decode<T: DeserializeOwned>(body: &[u8]) -> Result<T, FrameError> {
    serde_json::from_slice(body).map_err(|e| FrameError::Decode(bounded(&e.to_string())))
}

/// Error text from untrusted input is bounded before it is logged anywhere.
fn bounded(text: &str) -> String {
    text.chars().take(200).collect()
}

/// Read one frame body. Not cancel-safe: dropping the future mid-frame leaves
/// the stream at an undefined position (the connection must then be closed).
///
/// # Errors
///
/// See [`FrameError`].
pub async fn read_body<R: AsyncRead + Unpin>(
    reader: &mut R,
    max_frame: usize,
) -> Result<Vec<u8>, FrameError> {
    let mut len = [0u8; 4];
    // Distinguish a clean close (no byte of the next frame) from a torn one.
    let first = reader.read(&mut len[..1]).await.map_err(FrameError::Io)?;
    if first == 0 {
        return Err(FrameError::Closed);
    }
    reader
        .read_exact(&mut len[1..])
        .await
        .map_err(FrameError::Io)?;
    let announced = u32::from_be_bytes(len);
    let size = usize::try_from(announced).unwrap_or(usize::MAX);
    if size == 0 || size > max_frame {
        return Err(FrameError::BadLength {
            announced: u64::from(announced),
            limit: max_frame,
        });
    }
    let mut body = vec![0u8; size];
    reader.read_exact(&mut body).await.map_err(FrameError::Io)?;
    Ok(body)
}

/// Read and decode one frame.
///
/// # Errors
///
/// See [`FrameError`].
pub async fn read_frame<T: DeserializeOwned, R: AsyncRead + Unpin>(
    reader: &mut R,
    max_frame: usize,
) -> Result<T, FrameError> {
    let body = read_body(reader, max_frame).await?;
    decode(&body)
}

/// Encode and write one frame, then flush.
///
/// # Errors
///
/// See [`FrameError`].
pub async fn write_frame<T: Serialize, W: AsyncWrite + Unpin>(
    writer: &mut W,
    message: &T,
    max_frame: usize,
) -> Result<(), FrameError> {
    let bytes = encode(message, max_frame)?;
    writer.write_all(&bytes).await.map_err(FrameError::Io)?;
    writer.flush().await.map_err(FrameError::Io)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[tokio::test]
    async fn round_trip_and_clean_close() {
        let (mut a, mut b) = tokio::io::duplex(1024);
        write_frame(&mut a, &serde_json::json!({"x": 1}), 64)
            .await
            .unwrap();
        drop(a);
        let v: serde_json::Value = read_frame(&mut b, 64).await.unwrap();
        assert_eq!(v, serde_json::json!({"x": 1}));
        assert!(matches!(
            read_frame::<serde_json::Value, _>(&mut b, 64).await,
            Err(FrameError::Closed)
        ));
    }

    #[tokio::test]
    async fn oversized_and_zero_lengths_are_refused_before_allocation() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&u32::MAX.to_be_bytes()).await.unwrap();
        assert!(matches!(
            read_body(&mut b, 1024).await,
            Err(FrameError::BadLength { .. })
        ));
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&0u32.to_be_bytes()).await.unwrap();
        assert!(matches!(
            read_body(&mut b, 1024).await,
            Err(FrameError::BadLength { .. })
        ));
        assert!(encode(&"x".repeat(100), 10).is_err());
    }

    #[tokio::test]
    async fn torn_frame_is_an_io_error_and_garbage_a_decode_error() {
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&[0, 0]).await.unwrap();
        drop(a);
        assert!(matches!(
            read_body(&mut b, 64).await,
            Err(FrameError::Io(_))
        ));
        let (mut a, mut b) = tokio::io::duplex(64);
        a.write_all(&3u32.to_be_bytes()).await.unwrap();
        a.write_all(b"{{{").await.unwrap();
        assert!(matches!(
            read_frame::<serde_json::Value, _>(&mut b, 64).await,
            Err(FrameError::Decode(_))
        ));
    }
}
