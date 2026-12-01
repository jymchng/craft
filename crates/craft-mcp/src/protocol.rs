//! The subset of the Model Context Protocol this client speaks.
//!
//! Revision implemented: **2025-11-25** (the last handshake-based revision;
//! see ADR 0017 for why the stateless 2026-07-28 revision is not implemented
//! yet). Older handshake revisions are negotiated down to.
//!
//! Every type here is parsed leniently from server-controlled JSON: unknown
//! fields are ignored, optional fields default, and nothing is trusted. Text
//! fields are returned verbatim; callers that show them to a model or a user
//! sanitize them first (see [`crate::sanitize`]).

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// The revision this client prefers.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// Revisions this client can speak, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// Whether `version` is one this client can speak.
#[must_use]
pub fn is_supported_version(version: &str) -> bool {
    SUPPORTED_PROTOCOL_VERSIONS.contains(&version)
}

/// Method names.
pub mod methods {
    /// Handshake request.
    pub const INITIALIZE: &str = "initialize";
    /// Handshake completion notification.
    pub const INITIALIZED: &str = "notifications/initialized";
    /// Liveness check (both directions).
    pub const PING: &str = "ping";
    /// List tools.
    pub const TOOLS_LIST: &str = "tools/list";
    /// Call a tool.
    pub const TOOLS_CALL: &str = "tools/call";
    /// List resources.
    pub const RESOURCES_LIST: &str = "resources/list";
    /// Read a resource.
    pub const RESOURCES_READ: &str = "resources/read";
    /// List prompts.
    pub const PROMPTS_LIST: &str = "prompts/list";
    /// Get a prompt.
    pub const PROMPTS_GET: &str = "prompts/get";
    /// Cancellation notification.
    pub const CANCELLED: &str = "notifications/cancelled";
    /// Progress notification.
    pub const PROGRESS: &str = "notifications/progress";
    /// Server log message notification.
    pub const MESSAGE: &str = "notifications/message";
    /// The server's tool list changed.
    pub const TOOLS_LIST_CHANGED: &str = "notifications/tools/list_changed";
    /// The server's resource list changed.
    pub const RESOURCES_LIST_CHANGED: &str = "notifications/resources/list_changed";
    /// The server's prompt list changed.
    pub const PROMPTS_LIST_CHANGED: &str = "notifications/prompts/list_changed";
}

/// Name and version of an implementation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Implementation {
    /// Name.
    #[serde(default)]
    pub name: String,
    /// Version.
    #[serde(default)]
    pub version: String,
    /// Display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// A capability with an optional `listChanged` flag.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListCapability {
    /// The server sends `list_changed` notifications.
    #[serde(default)]
    pub list_changed: bool,
    /// Resources only: subscriptions are supported.
    #[serde(default)]
    pub subscribe: bool,
}

/// What a server can do.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    /// Tools.
    #[serde(default, deserialize_with = "lenient_capability")]
    pub tools: Option<ListCapability>,
    /// Resources.
    #[serde(default, deserialize_with = "lenient_capability")]
    pub resources: Option<ListCapability>,
    /// Prompts.
    #[serde(default, deserialize_with = "lenient_capability")]
    pub prompts: Option<ListCapability>,
    /// Logging.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub logging: Option<Value>,
}

fn lenient_capability<'de, D>(d: D) -> Result<Option<ListCapability>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let v = Option::<Value>::deserialize(d)?;
    Ok(match v {
        Some(Value::Object(m)) => Some(ListCapability {
            list_changed: m.get("listChanged").and_then(Value::as_bool) == Some(true),
            subscribe: m.get("subscribe").and_then(Value::as_bool) == Some(true),
        }),
        Some(Value::Bool(true)) => Some(ListCapability::default()),
        _ => None,
    })
}

/// Result of `initialize`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    /// Revision the server chose.
    #[serde(default)]
    pub protocol_version: String,
    /// Server capabilities.
    #[serde(default)]
    pub capabilities: ServerCapabilities,
    /// Server identity (untrusted).
    #[serde(default)]
    pub server_info: Implementation,
    /// Usage instructions (untrusted; never injected into model context).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// Behavioural hints of a tool. **Untrusted**: only honoured for servers the
/// user marked as trusted, and never for permissions.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    /// Display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The tool does not modify its environment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_only_hint: Option<bool>,
    /// The tool may perform destructive updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub destructive_hint: Option<bool>,
    /// Repeated calls with the same arguments have no additional effect.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotent_hint: Option<bool>,
    /// The tool interacts with an open world of external entities.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub open_world_hint: Option<bool>,
}

/// A tool as advertised by a server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpToolInfo {
    /// Name the server knows it by.
    pub name: String,
    /// Display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Description (untrusted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// JSON Schema of the arguments (untrusted).
    #[serde(default = "empty_object")]
    pub input_schema: Value,
    /// JSON Schema of the structured result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_schema: Option<Value>,
    /// Hints.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annotations: Option<ToolAnnotations>,
}

fn empty_object() -> Value {
    Value::Object(Map::new())
}

/// A resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResource {
    /// URI.
    pub uri: String,
    /// Name.
    #[serde(default)]
    pub name: String,
    /// Display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// MIME type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Size in bytes, if known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

/// The contents of a read resource.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpResourceContents {
    /// URI.
    #[serde(default)]
    pub uri: String,
    /// MIME type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime_type: Option<String>,
    /// Text contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Base64 binary contents.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blob: Option<String>,
}

/// An argument of a prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPromptArgument {
    /// Name.
    pub name: String,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Whether it must be given.
    #[serde(default)]
    pub required: bool,
}

/// A prompt template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpPrompt {
    /// Name.
    pub name: String,
    /// Display title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Arguments.
    #[serde(default)]
    pub arguments: Vec<McpPromptArgument>,
}

/// One message of a rendered prompt.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct McpPromptMessage {
    /// `user` or `assistant`.
    #[serde(default)]
    pub role: String,
    /// Content block (kept raw; see [`McpContent::parse`]).
    #[serde(default)]
    pub content: Value,
}

/// Result of `prompts/get`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct McpPromptResult {
    /// Description.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// Messages.
    #[serde(default)]
    pub messages: Vec<McpPromptMessage>,
}

/// Result of `tools/call`.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    /// Content blocks (raw; parsed with [`McpContent::parse`]).
    #[serde(default)]
    pub content: Vec<Value>,
    /// Structured result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured_content: Option<Value>,
    /// The tool reported an error.
    #[serde(default)]
    pub is_error: bool,
}

/// A content block, parsed leniently.
#[derive(Debug, Clone, PartialEq)]
pub enum McpContent {
    /// Text.
    Text(String),
    /// Base64 image.
    Image {
        /// MIME type.
        mime_type: String,
        /// Base64 data (not decoded).
        data_len: usize,
    },
    /// Base64 audio.
    Audio {
        /// MIME type.
        mime_type: String,
        /// Base64 data length.
        data_len: usize,
    },
    /// A link to a resource.
    ResourceLink {
        /// URI.
        uri: String,
        /// Name.
        name: String,
        /// MIME type.
        mime_type: Option<String>,
    },
    /// An embedded resource.
    Resource(McpResourceContents),
    /// A block of a type this client does not know.
    Unknown(String),
}

fn str_field(m: &Map<String, Value>, key: &str) -> Option<String> {
    m.get(key).and_then(Value::as_str).map(str::to_owned)
}

impl McpContent {
    /// Parse one content block. Never fails: anything unrecognisable becomes
    /// [`McpContent::Unknown`].
    #[must_use]
    pub fn parse(v: &Value) -> Self {
        let Value::Object(m) = v else {
            return Self::Unknown("non-object".to_owned());
        };
        let kind = m.get("type").and_then(Value::as_str).unwrap_or_default();
        match kind {
            "text" => Self::Text(str_field(m, "text").unwrap_or_default()),
            "image" | "audio" => {
                let mime_type =
                    str_field(m, "mimeType").unwrap_or_else(|| "application/octet-stream".into());
                let data_len = m.get("data").and_then(Value::as_str).map_or(0, str::len);
                if kind == "image" {
                    Self::Image {
                        mime_type,
                        data_len,
                    }
                } else {
                    Self::Audio {
                        mime_type,
                        data_len,
                    }
                }
            }
            "resource_link" => Self::ResourceLink {
                uri: str_field(m, "uri").unwrap_or_default(),
                name: str_field(m, "name").unwrap_or_default(),
                mime_type: str_field(m, "mimeType"),
            },
            "resource" => match m.get("resource").cloned().map(serde_json::from_value) {
                Some(Ok(r)) => Self::Resource(r),
                _ => Self::Unknown("resource".to_owned()),
            },
            other => Self::Unknown(other.chars().take(64).collect()),
        }
    }
}

/// Decoded size of base64 text of `len` characters (approximate upper bound).
#[must_use]
pub const fn base64_decoded_len(len: usize) -> usize {
    len / 4 * 3
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_initialize_leniently() {
        let r: InitializeResult = serde_json::from_value(json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {"tools": {"listChanged": true}, "prompts": {}, "resources": "weird", "x": 1},
            "serverInfo": {"name": "s", "version": "1"},
            "extra": [1, 2, 3]
        }))
        .unwrap();
        assert_eq!(r.capabilities.tools.unwrap().list_changed, true);
        assert!(r.capabilities.prompts.is_some());
        assert!(r.capabilities.resources.is_none());
        assert_eq!(r.server_info.name, "s");
    }

    #[test]
    fn content_blocks() {
        assert_eq!(
            McpContent::parse(&json!({"type": "text", "text": "hi"})),
            McpContent::Text("hi".into())
        );
        assert!(matches!(
            McpContent::parse(&json!({"type": "image", "data": "AAAA", "mimeType": "image/png"})),
            McpContent::Image { data_len: 4, .. }
        ));
        assert!(matches!(
            McpContent::parse(&json!({"type": "resource_link", "uri": "file:///a", "name": "a"})),
            McpContent::ResourceLink { .. }
        ));
        assert!(matches!(
            McpContent::parse(&json!({"type": "resource", "resource": {"uri": "x", "text": "t"}})),
            McpContent::Resource(_)
        ));
        assert!(matches!(
            McpContent::parse(&json!({"type": "video"})),
            McpContent::Unknown(_)
        ));
        assert!(matches!(
            McpContent::parse(&json!(3)),
            McpContent::Unknown(_)
        ));
    }

    #[test]
    fn versions() {
        assert!(is_supported_version(LATEST_PROTOCOL_VERSION));
        assert!(!is_supported_version("2026-07-28"));
        assert!(!is_supported_version("1999-01-01"));
    }
}
