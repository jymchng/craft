//! `checkpoint.*` methods (PRD 04 section 10).

use serde::{Deserialize, Serialize};

use crate::dto::Checkpoint;
use crate::ids::{CheckpointId, ExecutionId, SessionId};
use crate::pagination::{PageInfo, PageRequest};

/// Params of `checkpoint.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointListParams {
    /// Session.
    pub session_id: SessionId,
    /// Only this execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Pagination (newest first).
    #[serde(flatten)]
    pub page: PageRequest,
}

/// Result of `checkpoint.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointListResult {
    /// Checkpoints.
    pub items: Vec<Checkpoint>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `checkpoint.get`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointGetParams {
    /// Checkpoint.
    pub checkpoint_id: CheckpointId,
}

/// Params of `checkpoint.create`: an explicit, user-requested checkpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointCreateParams {
    /// Session.
    pub session_id: SessionId,
    /// Execution to checkpoint; defaults to the active one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

/// Result of `checkpoint.get` and `checkpoint.create`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CheckpointResult {
    /// The checkpoint.
    pub checkpoint: Checkpoint,
}
