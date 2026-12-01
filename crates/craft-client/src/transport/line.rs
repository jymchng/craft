//! Newline-delimited JSON framing shared by the Unix socket and named pipe
//! transports (`docs/api/protocol.md`: one message per line, `\n` terminated,
//! no raw newline inside a message).

use async_trait::async_trait;
use craft_protocol::jsonrpc::Message;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

use super::{FrameSink, FrameStream, Inbound, parse_frame_bytes};
use crate::error::TransportError;

/// Writes one JSON message per line.
pub(crate) struct LineSink<W> {
    writer: W,
}

impl<W> LineSink<W> {
    pub(crate) fn new(writer: W) -> Self {
        Self { writer }
    }
}

#[async_trait]
impl<W: AsyncWrite + Unpin + Send + 'static> FrameSink for LineSink<W> {
    async fn send(&mut self, message: Message) -> Result<(), TransportError> {
        let mut line = message.to_json_string().into_bytes();
        // serde_json escapes control characters, so a compact message never
        // contains a raw newline; guard anyway so a bug cannot corrupt framing.
        if line.contains(&b'\n') {
            return Err(TransportError::Framing(
                "serialized message contains a raw newline".into(),
            ));
        }
        line.push(b'\n');
        self.writer
            .write_all(&line)
            .await
            .map_err(|e| TransportError::Io(e.to_string()))?;
        self.writer
            .flush()
            .await
            .map_err(|e| TransportError::Io(e.to_string()))
    }

    async fn close(&mut self) {
        let _ = self.writer.shutdown().await;
    }
}

/// Reads one JSON message per line, bounded by `max_line`.
pub(crate) struct LineStream<R> {
    reader: BufReader<R>,
    buf: Vec<u8>,
    max_line: usize,
}

impl<R: AsyncRead + Unpin> LineStream<R> {
    pub(crate) fn new(reader: R, max_line: usize) -> Self {
        Self {
            reader: BufReader::new(reader),
            buf: Vec::new(),
            max_line,
        }
    }

    /// Reads up to the next `\n`, enforcing the size limit while reading so a
    /// peer cannot make us buffer an unbounded line. Cancel-safe: partial
    /// data stays in `self.buf` across calls.
    async fn read_line(&mut self) -> Result<Option<Vec<u8>>, TransportError> {
        loop {
            let available = self
                .reader
                .fill_buf()
                .await
                .map_err(|e| TransportError::Io(e.to_string()))?;
            if available.is_empty() {
                // EOF. A trailing partial line without `\n` is a truncated frame.
                return if self.buf.is_empty() {
                    Ok(None)
                } else {
                    Err(TransportError::ConnectionLost(
                        "connection closed in the middle of a frame".into(),
                    ))
                };
            }
            match available.iter().position(|b| *b == b'\n') {
                Some(pos) => {
                    if self.buf.len() + pos > self.max_line {
                        return Err(TransportError::FrameTooLarge {
                            limit: self.max_line,
                        });
                    }
                    self.buf.extend_from_slice(&available[..pos]);
                    self.reader.consume(pos + 1);
                    return Ok(Some(std::mem::take(&mut self.buf)));
                }
                None => {
                    let len = available.len();
                    if self.buf.len() + len > self.max_line {
                        return Err(TransportError::FrameTooLarge {
                            limit: self.max_line,
                        });
                    }
                    self.buf.extend_from_slice(available);
                    self.reader.consume(len);
                }
            }
        }
    }
}

#[async_trait]
impl<R: AsyncRead + Unpin + Send + 'static> FrameStream for LineStream<R> {
    async fn recv(&mut self) -> Result<Option<Inbound>, TransportError> {
        loop {
            let Some(line) = self.read_line().await? else {
                return Ok(None);
            };
            // Tolerate CRLF and blank keep-alive lines.
            let trimmed = line.strip_suffix(b"\r").unwrap_or(&line);
            if trimmed.iter().all(u8::is_ascii_whitespace) {
                continue;
            }
            return Ok(Some(parse_frame_bytes(trimmed)));
        }
    }
}
