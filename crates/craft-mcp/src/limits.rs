//! Bounds applied to everything an MCP server sends.
//!
//! An MCP server is an external program or endpoint. Its messages, tool
//! descriptions, schemas, results and log lines are untrusted input: every
//! buffer and every list the client keeps on its behalf is bounded here.

use std::time::Duration;

/// Limits of the MCP client. The defaults are suitable for production; tests
/// lower them to exercise the bounds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpLimits {
    /// Largest single JSON-RPC message (stdio line, HTTP body, SSE event).
    /// A larger message is a protocol violation and closes the connection.
    pub max_message_bytes: usize,
    /// Deepest JSON nesting accepted in a message. Deeper messages are a
    /// protocol violation and close the connection.
    pub max_json_depth: usize,
    /// Pages fetched by one paginated list call.
    pub max_pages: usize,
    /// Tools accepted from one server (the rest are ignored with a finding).
    pub max_tools: usize,
    /// Resources or prompts returned by one list call.
    pub max_list_items: usize,
    /// Characters of a tool description shown to the model.
    pub max_description_chars: usize,
    /// Serialized size of a tool input schema.
    pub max_schema_bytes: usize,
    /// Text of one tool result handed to the tool runtime (which applies its
    /// own, independent bound and spills large output to an artifact).
    pub max_result_bytes: usize,
    /// Lines kept in a server's log ring (stderr and `notifications/message`).
    pub log_ring_lines: usize,
    /// Bytes of one log line (longer lines are cut).
    pub log_line_bytes: usize,
    /// Non-JSON lines tolerated on a stdio server's stdout before the
    /// connection is considered broken.
    pub max_garbage_lines: usize,
    /// Requests in flight on one connection.
    pub max_pending_requests: usize,
    /// `list_changed` notifications are coalesced: at most one re-list per
    /// this interval.
    pub list_changed_debounce: Duration,
    /// Grace given to a stdio server to exit after its stdin is closed, and
    /// again after `SIGTERM`, before it is killed.
    pub close_grace: Duration,
}

impl Default for McpLimits {
    fn default() -> Self {
        Self {
            max_message_bytes: 4 * 1024 * 1024,
            max_json_depth: 64,
            max_pages: 32,
            max_tools: 512,
            max_list_items: 2048,
            max_description_chars: 2048,
            max_schema_bytes: 64 * 1024,
            max_result_bytes: 1024 * 1024,
            log_ring_lines: 200,
            log_line_bytes: 2048,
            max_garbage_lines: 64,
            max_pending_requests: 64,
            list_changed_debounce: Duration::from_millis(500),
            close_grace: Duration::from_secs(2),
        }
    }
}
