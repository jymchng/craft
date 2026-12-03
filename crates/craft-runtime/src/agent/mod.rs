//! The agent loop (PRD 01 §11): [`AgentRunner`] implements
//! [`TurnRunner`](crate::seam::TurnRunner).
//!
//! The loop is provider-agnostic (`dyn Provider`), tool-agnostic
//! (`dyn ToolHost`) and client-agnostic: it reads the durable session through
//! a [`ConversationSource`](crate::context::ConversationSource) and writes
//! **only** through the fenced
//! [`WorkerGateway`](craft_application::ports::WorkerGateway). It never owns
//! durable state and spawns no tasks of its own.
//!
//! See `docs/architecture/agent-runtime.md` for the design: loop, resume
//! matrix, attempt records, checkpoints, cancellation and fencing.

mod assistant;
mod checkpoint;
mod compact;
mod config;
mod hooks;
mod instructions;
mod io;
mod model;
mod profile;
mod resume;
mod runner;
mod steer;
mod stop;
mod tools;
mod turn;

pub use config::{CheckpointPolicy, FlushPolicy, RunnerConfig};
pub use hooks::{CaptureKind, CostEstimator, PayloadCapture, Price};
pub use profile::{AgentProfile, AgentRegistry, READ_ONLY_TOOLS};
pub use runner::{AgentRunner, AgentRunnerBuilder, BuildError};
