//! Redaction before storage.
//!
//! Capture policy (PRD04 §14.2) decides *whether* secrets must be scrubbed
//! from an artifact; this module does the scrubbing for text content. The
//! scrubbed bytes are what gets hashed and stored, so the secret never
//! reaches the object store, and identical redacted content deduplicates.
//!
//! Redaction is **whole-payload**: secrets (PEM blocks, multi-line values) can
//! straddle any chunk boundary, so the writer buffers the payload, bounded by
//! `max_bytes`, and redacts once at [`RedactingWriter::finish`]. A payload
//! above the bound is rejected with [`ArtifactError::TooLarge`] rather than
//! stored unredacted: the caller decides whether to truncate, summarise or
//! drop it.

use std::sync::Arc;

use craft_observability::Redactor;
use tokio::io::{AsyncRead, AsyncReadExt};

use crate::types::{ArtifactRef, PutMeta};
use crate::{ArtifactBackend, ArtifactError};

/// Default bound for text redaction: 16 MiB.
pub const DEFAULT_MAX_REDACT_BYTES: usize = 16 * 1024 * 1024;

/// Whether a media type is text the redactor can process.
#[must_use]
pub fn is_text_content_type(ct: &str) -> bool {
    let base = ct.split(';').next().unwrap_or(ct).trim();
    base.starts_with("text/")
        || matches!(
            base,
            "application/json"
                | "application/x-ndjson"
                | "application/xml"
                | "application/yaml"
                | "application/x-yaml"
                | "application/toml"
        )
        || base.ends_with("+json")
        || base.ends_with("+xml")
}

/// What to do about secrets when storing an artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedactionPolicy {
    /// Store as is (capture policy says the content is not sensitive or the
    /// operator accepted the risk).
    Disabled,
    /// Redact text content types; store anything else unchanged.
    TextOnly,
    /// Redact text; **refuse** non-text content ([`ArtifactError::NotText`]).
    RequireText,
}

/// Buffers a text payload and redacts it once complete.
#[derive(Debug)]
pub struct RedactingWriter {
    redactor: Arc<Redactor>,
    max_bytes: usize,
    buf: Vec<u8>,
}

/// Output of [`RedactingWriter::finish`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Redacted {
    /// The scrubbed bytes.
    pub bytes: Vec<u8>,
    /// Whether anything was replaced.
    pub changed: bool,
}

impl RedactingWriter {
    /// A writer that accepts up to `max_bytes`.
    #[must_use]
    pub fn new(redactor: Arc<Redactor>, max_bytes: usize) -> Self {
        Self {
            redactor,
            max_bytes,
            buf: Vec::new(),
        }
    }

    /// Append a chunk.
    pub fn write(&mut self, chunk: &[u8]) -> Result<(), ArtifactError> {
        if self.buf.len().saturating_add(chunk.len()) > self.max_bytes {
            return Err(ArtifactError::TooLarge {
                limit: self.max_bytes as u64,
            });
        }
        self.buf.extend_from_slice(chunk);
        Ok(())
    }

    /// Redact everything written so far.
    ///
    /// # Errors
    ///
    /// [`ArtifactError::NotText`] if the payload is not valid UTF-8.
    pub fn finish(self) -> Result<Redacted, ArtifactError> {
        let text = std::str::from_utf8(&self.buf).map_err(|_| ArtifactError::NotText)?;
        let out = self.redactor.redact_str(text);
        let changed = matches!(out, std::borrow::Cow::Owned(_));
        Ok(Redacted {
            bytes: out.into_owned().into_bytes(),
            changed,
        })
    }
}

/// Store a payload, applying `policy` first.
///
/// Returns the reference and whether redaction changed the content.
pub async fn put_with_policy(
    backend: &dyn ArtifactBackend,
    redactor: &Arc<Redactor>,
    policy: RedactionPolicy,
    meta: PutMeta,
    reader: &mut (dyn AsyncRead + Send + Unpin),
) -> Result<(ArtifactRef, bool), ArtifactError> {
    let text = is_text_content_type(&meta.content_type);
    match policy {
        RedactionPolicy::Disabled => Ok((backend.put(meta, reader).await?, false)),
        RedactionPolicy::TextOnly if !text => Ok((backend.put(meta, reader).await?, false)),
        RedactionPolicy::RequireText if !text => Err(ArtifactError::NotText),
        RedactionPolicy::TextOnly | RedactionPolicy::RequireText => {
            let mut w = RedactingWriter::new(redactor.clone(), DEFAULT_MAX_REDACT_BYTES);
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                let n = reader.read(&mut chunk).await?;
                if n == 0 {
                    break;
                }
                w.write(&chunk[..n])?;
            }
            let redacted = w.finish()?;
            let changed = redacted.changed;
            let r = backend.put_bytes(meta, &redacted.bytes).await?;
            Ok((r, changed))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor() -> Arc<Redactor> {
        Arc::new(Redactor::new().unwrap())
    }

    #[test]
    fn text_detection() {
        for t in [
            "text/plain",
            "text/x-diff; charset=utf-8",
            "application/json",
            "application/vnd.api+json",
        ] {
            assert!(is_text_content_type(t), "{t}");
        }
        for t in ["image/png", "application/octet-stream", "application/pdf"] {
            assert!(!is_text_content_type(t), "{t}");
        }
    }

    #[test]
    fn writer_redacts_across_chunk_boundaries() {
        let r = redactor();
        assert!(r.register_secret("fake-secret-value-123"));
        let mut w = RedactingWriter::new(r, 1024);
        // The secret is split between two chunks.
        w.write(b"token=fake-secret-").unwrap();
        w.write(b"value-123 end").unwrap();
        let out = w.finish().unwrap();
        let s = String::from_utf8(out.bytes).unwrap();
        assert!(out.changed);
        assert!(!s.contains("fake-secret-value-123"), "{s}");
        assert!(s.contains("[REDACTED]"));
    }

    #[test]
    fn writer_is_bounded_and_text_only() {
        let mut w = RedactingWriter::new(redactor(), 4);
        w.write(b"abcd").unwrap();
        assert!(matches!(
            w.write(b"e"),
            Err(ArtifactError::TooLarge { limit: 4 })
        ));
        let mut w = RedactingWriter::new(redactor(), 16);
        w.write(&[0xff, 0xfe]).unwrap();
        assert!(matches!(w.finish(), Err(ArtifactError::NotText)));
        let mut w = RedactingWriter::new(redactor(), 16);
        w.write(b"plain").unwrap();
        assert!(!w.finish().unwrap().changed);
    }
}
