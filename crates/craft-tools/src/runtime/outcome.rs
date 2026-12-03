//! Turning raw tool output into a bounded, redacted [`ToolOutcome`].
//!
//! Rules (PRD 04 section 8, CLAUDE.md section 12):
//!
//! * Output is **redacted first** and bounded second, so a secret can never
//!   survive by being split across a truncation boundary.
//! * Text beyond `inline_output_bytes` is stored in the artifact store as a
//!   whole (redacted) blob; the outcome keeps a head/tail preview plus an
//!   [`ToolContent::ArtifactRef`] to it.
//! * Everything stays *data*: the outcome is a plain record the runtime hands
//!   to the model as a tool result. Nothing in it is parsed or acted upon.

use std::sync::Arc;

use bytes::Bytes;
use craft_application::ports::{ArtifactStore, ToolContent, ToolOutcome, ToolOutcomeStatus};
use craft_domain::entities::ArtifactRef;
use craft_domain::ids::ArtifactId;
use craft_observability::Redactor;
use serde_json::Value;

use crate::tool::ToolOutput;

/// Largest preview kept in `model_text` when output is spilled.
const PREVIEW_BYTES_MIN: usize = 1024;

/// Builds outcomes. Cheap to construct per call.
pub(crate) struct OutcomeBuilder<'a> {
    pub redactor: &'a Redactor,
    pub artifacts: &'a Arc<dyn ArtifactStore>,
    pub inline_bytes: usize,
    pub now: chrono::DateTime<chrono::Utc>,
}

/// Cut `s` to at most `max` bytes on a character boundary.
pub(crate) fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// First `head` and last `tail` bytes of `s` with an omission marker between.
fn head_tail(s: &str, budget: usize) -> String {
    let head_len = budget * 3 / 5;
    let tail_len = budget - head_len;
    let head = truncate_utf8(s, head_len);
    let mut start = s.len().saturating_sub(tail_len);
    while start < s.len() && !s.is_char_boundary(start) {
        start += 1;
    }
    let tail = &s[start..];
    let omitted = s.len() - head.len() - tail.len();
    format!("{head}\n[... {omitted} bytes omitted ...]\n{tail}")
}

impl OutcomeBuilder<'_> {
    /// Outcome of a body that returned normally (success, or a tool-level
    /// error such as a non-zero exit).
    pub(crate) async fn output_outcome(
        &self,
        out: ToolOutput,
        status: ToolOutcomeStatus,
        code: Option<String>,
        duration_ms: u64,
    ) -> ToolOutcome {
        let redacted = self.redactor.redact_str(&out.text).into_owned();
        let mut truncated = out.truncated;
        let mut content = Vec::new();
        let model_text;
        if redacted.len() > self.inline_bytes {
            truncated = true;
            let preview = head_tail(&redacted, self.inline_bytes.max(PREVIEW_BYTES_MIN));
            let stored = self
                .artifacts
                .put(
                    Bytes::from(redacted.clone().into_bytes()),
                    "text/plain",
                    self.now,
                )
                .await;
            match stored.ok().and_then(|o| {
                ArtifactRef::with_hash(ArtifactId::new(), o.info.hash.as_str())
                    .ok()
                    .map(|r| (r, o.info.size_bytes))
            }) {
                Some((artifact, size_bytes)) => {
                    content.push(ToolContent::Text {
                        text: preview.clone(),
                    });
                    content.push(ToolContent::ArtifactRef {
                        artifact,
                        media_type: "text/plain".to_owned(),
                        size_bytes,
                        description: "full output".to_owned(),
                    });
                    model_text = format!(
                        "{preview}\n[output truncated: {} bytes total; the full output is stored as an artifact]",
                        redacted.len()
                    );
                }
                None => {
                    tracing::warn!("could not store the full tool output; keeping a preview only");
                    content.push(ToolContent::Text {
                        text: preview.clone(),
                    });
                    model_text = format!(
                        "{preview}\n[output truncated: {} bytes total]",
                        redacted.len()
                    );
                }
            }
        } else {
            if !redacted.is_empty() {
                content.push(ToolContent::Text {
                    text: redacted.clone(),
                });
            }
            model_text = redacted;
        }
        if let Some(data) = out.data {
            let data = self.redactor.redact_value(&data);
            let size = serde_json::to_vec(&data).map_or(usize::MAX, |v| v.len());
            if size <= self.inline_bytes {
                content.push(ToolContent::Json { value: data });
            } else {
                truncated = true;
                content.push(ToolContent::Json {
                    value: Value::String(format!("[structured output omitted: {size} bytes]")),
                });
            }
        }
        ToolOutcome {
            status,
            content,
            is_error: status != ToolOutcomeStatus::Succeeded || out.is_error,
            model_text,
            error_code: code,
            truncated,
            duration_ms,
            touched_paths: Vec::new(),
        }
    }

    /// Outcome for a call that did not produce output (denied, invalid,
    /// failed, cancelled): a short, redacted, bounded message.
    pub(crate) fn message_outcome(
        &self,
        status: ToolOutcomeStatus,
        code: &str,
        message: &str,
        duration_ms: u64,
    ) -> ToolOutcome {
        let text = self.redactor.redact_str(message).into_owned();
        let text = truncate_utf8(&text, self.inline_bytes.min(4096)).to_owned();
        ToolOutcome {
            status,
            content: vec![ToolContent::Text { text: text.clone() }],
            is_error: true,
            model_text: text,
            error_code: Some(code.to_owned()),
            truncated: false,
            duration_ms,
            touched_paths: Vec::new(),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn truncation_respects_char_boundaries() {
        let s = "aé".repeat(10);
        for n in 0..s.len() {
            let t = truncate_utf8(&s, n);
            assert!(t.len() <= n && s.starts_with(t));
        }
    }

    #[test]
    fn head_tail_keeps_both_ends_and_counts_omission() {
        let s = format!("{}{}{}", "H".repeat(100), "m".repeat(1000), "T".repeat(100));
        let p = head_tail(&s, 100);
        assert!(p.starts_with('H') && p.ends_with('T'));
        assert!(p.contains("bytes omitted"));
        assert!(p.len() < 200);
    }
}
