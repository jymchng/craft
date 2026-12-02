//! Mapping `tools/call` results to [`ToolOutput`].
//!
//! The result is **untrusted data**: text is stripped of control characters
//! and bounded; binary content (images, audio, blobs) is never put inline but
//! summarised with its type and size; resource links are rendered as
//! references; `structuredContent` becomes the structured output when it is
//! small enough. `isError: true` becomes a failed outcome.

use craft_tools::ToolOutput;
use serde_json::Value;

use crate::protocol::{CallToolResult, McpContent, base64_decoded_len};
use crate::sanitize::{one_line, strip_controls, truncate_bytes};

/// Render a result for the model, bounded by `max_bytes`.
#[must_use]
pub fn to_output(result: &CallToolResult, max_bytes: usize) -> ToolOutput {
    let mut parts: Vec<String> = Vec::new();
    for block in &result.content {
        parts.push(match McpContent::parse(block) {
            McpContent::Text(t) => strip_controls(&t),
            McpContent::Image {
                mime_type,
                data_len,
            } => format!(
                "[image omitted: {}, about {} bytes]",
                one_line(&mime_type, 64),
                base64_decoded_len(data_len)
            ),
            McpContent::Audio {
                mime_type,
                data_len,
            } => format!(
                "[audio omitted: {}, about {} bytes]",
                one_line(&mime_type, 64),
                base64_decoded_len(data_len)
            ),
            McpContent::ResourceLink {
                uri,
                name,
                mime_type,
            } => format!(
                "[resource link: {} <{}>{}]",
                one_line(&name, 128),
                one_line(&uri, 512),
                mime_type
                    .map(|m| format!(" ({})", one_line(&m, 64)))
                    .unwrap_or_default()
            ),
            McpContent::Resource(r) => match (r.text, r.blob) {
                (Some(text), _) => format!(
                    "[resource {}]\n{}",
                    one_line(&r.uri, 512),
                    strip_controls(&text)
                ),
                (None, Some(blob)) => format!(
                    "[binary resource omitted: {} ({}), about {} bytes]",
                    one_line(&r.uri, 512),
                    one_line(
                        r.mime_type.as_deref().unwrap_or("application/octet-stream"),
                        64
                    ),
                    base64_decoded_len(blob.len())
                ),
                (None, None) => format!("[empty resource {}]", one_line(&r.uri, 512)),
            },
            McpContent::Unknown(kind) => {
                format!(
                    "[unsupported content of type `{}` omitted]",
                    one_line(&kind, 64)
                )
            }
        });
    }
    let mut data = result.structured_content.clone();
    let mut truncated = false;
    if let Some(d) = &data {
        let size = serde_json::to_vec(d).map_or(usize::MAX, |v| v.len());
        if size > max_bytes {
            parts.push(format!(
                "[structured content of {size} bytes omitted: larger than {max_bytes} bytes]"
            ));
            data = None;
            truncated = true;
        } else if parts.is_empty() {
            // No text blocks: show the structured result as text too.
            parts.push(d.to_string());
        }
    }
    let mut text = parts.join("\n");
    if text.is_empty() {
        text = if result.is_error {
            "the tool reported an error without details".to_owned()
        } else {
            "(no output)".to_owned()
        };
    }
    if truncate_bytes(&mut text, max_bytes) {
        truncated = true;
        text.push_str("\n[output truncated]");
    }
    let mut out = if result.is_error {
        ToolOutput::error(text)
    } else {
        ToolOutput::text(text)
    };
    if let Some(d) = data.filter(|d| !d.is_null()).filter(Value::is_object) {
        out = out.with_data(d);
    }
    out.truncated(truncated)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    fn result(v: Value) -> CallToolResult {
        serde_json::from_value(v).unwrap()
    }

    #[test]
    fn text_structured_and_errors() {
        let out = to_output(
            &result(
                json!({"content": [{"type": "text", "text": "a\u{1b}[31m"}, {"type": "text", "text": "b"}]}),
            ),
            1024,
        );
        assert_eq!(out.text, "a[31m\nb");
        assert!(!out.is_error);
        let out = to_output(
            &result(json!({"content": [], "structuredContent": {"sum": 3}})),
            1024,
        );
        assert_eq!(out.text, r#"{"sum":3}"#);
        assert_eq!(out.data, Some(json!({"sum": 3})));
        let out = to_output(
            &result(json!({"content": [{"type": "text", "text": "boom"}], "isError": true})),
            1024,
        );
        assert!(out.is_error);
        assert_eq!(out.text, "boom");
        let out = to_output(&result(json!({"isError": true})), 1024);
        assert!(out.is_error);
        assert!(!out.text.is_empty());
    }

    #[test]
    fn binary_is_summarised_never_inlined() {
        let data = "QUFB".repeat(1000);
        let out = to_output(
            &result(json!({"content": [
                {"type": "image", "data": data, "mimeType": "image/png"},
                {"type": "audio", "data": "AAAA", "mimeType": "audio/wav"},
                {"type": "resource", "resource": {"uri": "file:///x.bin", "blob": data}},
                {"type": "resource_link", "uri": "file:///r", "name": "r", "mimeType": "text/plain"},
                {"type": "hologram"}
            ]})),
            1 << 20,
        );
        assert!(!out.text.contains("QUFB"), "{}", out.text);
        assert!(
            out.text
                .contains("image omitted: image/png, about 3000 bytes")
        );
        assert!(out.text.contains("binary resource omitted"));
        assert!(
            out.text
                .contains("[resource link: r <file:///r> (text/plain)]")
        );
        assert!(out.text.contains("`hologram`"));
    }

    #[test]
    fn bounded() {
        let out = to_output(
            &result(
                json!({"content": [{"type": "text", "text": "x".repeat(5000)}], "structuredContent": {"big": "y".repeat(5000)}}),
            ),
            1000,
        );
        assert!(out.text.len() < 1100);
        assert!(out.truncated);
        assert!(out.data.is_none());
    }
}
