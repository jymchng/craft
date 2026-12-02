//! # craft-mcp
//!
//! The Model Context Protocol client of craft (PRD section 13.4).
//!
//! | Module | Contents |
//! |---|---|
//! | [`client`] | [`McpClient`]: one initialized connection (handshake, requests, timeouts, cancellation, progress, pagination) |
//! | [`transport`] | stdio (child process) and Streamable HTTP transports |
//! | [`manager`] | [`McpManager`]: configured servers, supervised connections, health, tool registration |
//! | [`bridge`] | [`McpTool`]: an MCP tool as a [`craft_tools::Tool`] |
//! | [`jsonrpc`], [`protocol`] | wire format and the MCP types this client speaks |
//! | [`naming`], [`sanitize`], [`content`] | untrusted names, text and results |
//!
//! Protocol revision: **2025-11-25** (handshake era), negotiating down to
//! 2025-06-18, 2025-03-26 and 2024-11-05. See ADR 0017 for the decision to
//! implement the client in-crate rather than on the `rmcp` SDK.
//!
//! ## Guarantees
//!
//! * **MCP tools use the same lifecycle as built-in tools**: they are
//!   registered in the [`craft_tools::ToolRegistry`] and run through
//!   [`craft_tools::ToolRuntime`] (validate, permission broker, durable record,
//!   execute, persist, events). Nothing an MCP server says can change a
//!   permission.
//! * **Servers are untrusted**: every message is size- and depth-bounded
//!   before parsing, parsing never panics, descriptions/schemas/results are
//!   sanitized and bounded, binary results are summarised, never inlined.
//! * **Servers come only from configuration the user controls**; repository
//!   configuration layers cannot add or alter them (see `craft-config`).
//! * **Failure isolation**: one server per supervised task; a crashing,
//!   hanging or misbehaving server never blocks another server, the tool
//!   registry or daemon shutdown. Every task is owned and cancellable; shutdown
//!   kills stdio process groups.
//!
//! See `docs/extensions/mcp.md` for configuration and behaviour.
#![warn(missing_docs)]

pub mod bridge;
pub mod client;
pub mod content;
pub mod error;
pub mod jsonrpc;
pub mod limits;
pub mod log;
pub mod manager;
pub mod naming;
pub mod protocol;
pub mod sanitize;
pub mod spec;
#[cfg(feature = "testing")]
pub mod testing;
pub mod transport;

pub use bridge::McpTool;
pub use client::{CallOptions, ClientOptions, McpClient, McpProgress, ServerNotice};
pub use error::McpError;
pub use limits::McpLimits;
pub use log::LogRing;
pub use manager::{
    McpDeps, McpFinding, McpManager, McpServerState, McpServerStatus, McpShutdownReport,
};
pub use spec::{CredentialSource, NoCredentials, ServerSpec};
pub use transport::{HttpSpec, NamedValue, StdioSpec, TransportSpec};
