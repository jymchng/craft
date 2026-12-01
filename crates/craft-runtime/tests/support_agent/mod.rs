//! Shared test world for the agent-loop tests.
//!
//! * [`TestGateway`]: a `WorkerGateway` over `MemoryStore` that **validates
//!   fencing on every call** (stale lease or generation => `Conflict`).
//! * [`StoreSource`]: a `ConversationSource` reading the same `MemoryStore`.
//! * [`ScriptedToolHost`]: a `ToolHost` fake with the documented semantics
//!   (two-phase begin/resume, idempotent resume, no re-execution of
//!   interrupted side effects).
//! * [`World`]: wires them with a `MockedProvider` into an `AgentRunner`.
#![allow(
    dead_code,
    unused_imports,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::unwrap_or_default
)]

mod gateway;
mod host;
mod source;
mod world;

pub use gateway::TestGateway;
pub use host::{Behavior, ScriptedToolHost, tool_spec};
pub use source::StoreSource;
pub use world::{World, WorldOptions};
