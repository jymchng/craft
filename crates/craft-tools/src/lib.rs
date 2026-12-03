//! # craft-tools
//!
//! The tool layer of craft: a [`ToolRegistry`], the permission-gated durable
//! tool lifecycle ([`ToolRuntime`], an implementation of
//! [`craft_application::ports::ToolHost`]) and the [built-in tools](builtin).
//!
//! | Module | Contents |
//! |---|---|
//! | [`tool`] | the [`Tool`] trait, [`ToolMeta`], [`ToolExecContext`], [`ToolOutput`] |
//! | [`registry`] | [`ToolRegistry`]: unique names, deterministic order, per-agent/session allow-lists |
//! | [`schema`] | argument validation (JSON Schema, size and depth limits) |
//! | [`runtime`] | [`ToolRuntime`]: validate, authorize, persist, run, bound, record |
//! | [`builtin`] | `fs_*`, `shell_*`, `git_*`, `http_fetch` |
//!
//! See `docs/extensions/tools.md` (how to add a tool) and
//! `docs/architecture/tool-execution.md` (lifecycle, crash semantics).
//!
//! ## Guarantees
//!
//! * **No tool body runs without a permit** from
//!   [`PermissionBroker`](craft_permissions::PermissionBroker). A denied,
//!   pending, rejected or expired request never reaches the body.
//! * **Model-generated arguments are never trusted**: they are size-limited,
//!   schema-validated (unknown fields rejected) and only then mapped to a
//!   permission target by the tool.
//! * **A completed call is never executed twice**, and interrupted calls that
//!   may have side effects are *never* re-executed automatically; they are
//!   reported as
//!   [`ToolDisposition::NeedsIntervention`](craft_application::ports::ToolDisposition::NeedsIntervention).
//! * **Output is data**: redacted, bounded, spilled to artifacts when large,
//!   and handed to the model as a tool result, never interpreted.
//! * **Tools use only the [`Executor`](craft_execution::Executor)** for files
//!   and processes, so a custom executor works with every tool unchanged.
//!
//! ## Example: a custom tool through the registry
//!
//! ```
//! use std::sync::Arc;
//! use async_trait::async_trait;
//! use craft_domain::entities::{PermissionCategory, SideEffectClass, ToolCategory};
//! use craft_permissions::Target;
//! use craft_tools::{
//!     PermissionEnv, Tool, ToolError, ToolExecContext, ToolMeta, ToolOutput, ToolPermission,
//!     ToolRegistry,
//! };
//! use serde_json::{json, Value};
//!
//! #[derive(Debug)]
//! struct Echo(ToolMeta);
//!
//! #[async_trait]
//! impl Tool for Echo {
//!     fn meta(&self) -> &ToolMeta { &self.0 }
//!
//!     // Derive the permission request from the *validated* arguments.
//!     fn permission(&self, _args: &Value, _env: &PermissionEnv<'_>)
//!         -> Result<ToolPermission, ToolError>
//!     {
//!         Ok(ToolPermission::new(PermissionCategory::FilesystemRead, Target::None))
//!     }
//!
//!     async fn execute(&self, args: Value, _ctx: &ToolExecContext)
//!         -> Result<ToolOutput, ToolError>
//!     {
//!         Ok(ToolOutput::text(args["text"].as_str().unwrap_or_default()))
//!     }
//! }
//!
//! # fn main() -> Result<(), Box<dyn std::error::Error>> {
//! let meta = ToolMeta::new(
//!     "echo",
//!     ToolCategory::Custom,
//!     "Echo the given text.",
//!     json!({"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]}),
//! )?
//! .permissions([PermissionCategory::FilesystemRead])
//! .side_effect(SideEffectClass::PureReadOnly);
//!
//! let registry = ToolRegistry::new();
//! registry.register(Arc::new(Echo(meta)))?;
//! assert_eq!(registry.names(), ["echo"]);
//! // Registering the same name again is an error: tools never shadow each other.
//! # Ok(())
//! # }
//! ```
#![warn(missing_docs)]

pub mod background;
pub mod builtin;
pub mod delegation;
pub mod error;
pub mod messaging;
pub mod registry;
pub mod runtime;
pub mod schema;
pub mod scratch;
pub mod tool;

pub use background::{
    AdoptShell, BackgroundHost, OutputView, PromoteAsk, PromoteError, PromotionRegistry,
    PromotionSlot, ReadOutput, StartMonitor,
};
pub use builtin::{BuiltinConfig, builtin_tools, register_builtins};
pub use delegation::{DelegationBackend, register_delegation_tools};
pub use error::{RegistryError, ToolError};
pub use messaging::{MessagingBackend, register_messaging_tools};
pub use registry::{RegisteredTool, ToolRegistry};
pub use runtime::{
    ArgumentRecording, ToolRuntime, ToolRuntimeBuilder, ToolRuntimeConfig, ToolRuntimeDeps,
};
pub use scratch::ScratchDirs;
pub use tool::{
    ExecutionMode, OutputSink, PermissionEnv, TimeoutPolicy, Tool, ToolExecContext, ToolLimits,
    ToolMeta, ToolOutput, ToolPermission, parse_args, resolve_in_workspace, shell_effect,
    single_path_effect,
};
