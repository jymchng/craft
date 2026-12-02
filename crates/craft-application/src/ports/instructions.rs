//! Instruction memory ports (WP12 T2, `docs/architecture/memory.md`).
//!
//! * [`InstructionActivationRepo`]: the **durable** set of on-demand
//!   instruction activations of a session (migration 0022). A nested
//!   `CLAUDE.md` or a path-scoped rule that became active when the agent
//!   touched a file under it stays active for every later request of the
//!   session, including after compaction, a daemon restart and resume.
//! * [`InstructionResolver`]: resolves the instruction bundle of a
//!   workspace (implemented by the composition root over the workspace's
//!   executor). Used by `instructions.resolve`.
//!
//! Instruction files themselves are never stored: they stay files in the
//! workspace and are re-read on every request.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::Workspace;
use craft_domain::ids::{SessionId, TurnId};
use serde::{Deserialize, Serialize};

pub use craft_instructions::{Activation, ActivationKind, InstructionBundle};

use super::error::PortResult;

/// One durable activation of a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InstructionActivation {
    /// Session the activation belongs to.
    pub session_id: SessionId,
    /// The activated file (workspace-relative, or absolute for a user rule).
    pub path: String,
    /// Nested file or path-scoped rule.
    pub kind: ActivationKind,
    /// SHA-256 of the file when it was activated (lowercase hex).
    pub sha256: String,
    /// The touched path that triggered it.
    pub trigger: String,
    /// The tool whose call touched it.
    pub tool_name: Option<String>,
    /// Turn that activated it.
    pub turn_id: Option<TurnId>,
    /// Ordinal of the transcript item (the tool result) after which the file
    /// is active.
    pub activated_at_item: Option<u64>,
    /// When.
    pub activated_at: DateTime<Utc>,
}

impl InstructionActivation {
    /// The resolver's view of this record.
    #[must_use]
    pub fn to_activation(&self) -> Activation {
        Activation {
            path: self.path.clone(),
            kind: self.kind,
            sha256: self.sha256.clone(),
            trigger: self.trigger.clone(),
        }
    }
}

/// Durable on-demand activations (migration 0022).
#[async_trait]
pub trait InstructionActivationRepo: Send + Sync {
    /// Record `activation` unless the session already has one for the same
    /// path. Returns `true` when it was inserted. Idempotent.
    async fn record_activation(&self, activation: &InstructionActivation) -> PortResult<bool>;

    /// The session's activations in activation order.
    async fn list_activations(&self, session: &SessionId)
    -> PortResult<Vec<InstructionActivation>>;
}

/// Resolves the instruction bundle of a workspace (the `instructions.resolve`
/// read path). The composition root reads through the workspace's executor.
#[async_trait]
pub trait InstructionResolver: Send + Sync {
    /// The bundle `workspace` resolves to with the session's `activations`.
    async fn resolve(
        &self,
        workspace: &Workspace,
        activations: &[Activation],
    ) -> PortResult<InstructionBundle>;
}

/// An [`InstructionResolver`] for setups without file access: every call
/// answers `unsupported`.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoInstructionResolver;

#[async_trait]
impl InstructionResolver for NoInstructionResolver {
    async fn resolve(
        &self,
        _workspace: &Workspace,
        _activations: &[Activation],
    ) -> PortResult<InstructionBundle> {
        Err(super::error::PortError::Unsupported(
            "instruction resolution is not configured".to_owned(),
        ))
    }
}
