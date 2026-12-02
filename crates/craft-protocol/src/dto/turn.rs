use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::default_schema_version;
use crate::error::ErrorKind;
use crate::ids::{ItemId, RuntimeId, SessionId, TurnId};

wire_enum!(
    /// State of a turn (PRD §5.6).
    TurnStatus {
        /// Created, not yet queued.
        Pending => "pending",
        /// Waiting for the runtime.
        Queued => "queued",
        /// Executing.
        Running => "running",
        /// Blocked on a permission decision.
        WaitingForApproval => "waiting_for_approval",
        /// Blocked on user input.
        WaitingForInput => "waiting_for_input",
        /// Finished successfully.
        Completed => "completed",
        /// Stopped by an interrupt.
        Interrupted => "interrupted",
        /// Finished with an error.
        Failed => "failed",
        /// Cancelled before or during execution.
        Cancelled => "cancelled",
    }
);

impl TurnStatus {
    /// Whether the status is terminal (no further transitions).
    #[must_use]
    pub const fn is_terminal(self) -> bool {
        matches!(
            self,
            Self::Completed | Self::Interrupted | Self::Failed | Self::Cancelled
        )
    }
}

/// Token accounting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenUsage {
    /// Prompt tokens.
    #[serde(default)]
    pub input_tokens: u64,
    /// Completion tokens.
    #[serde(default)]
    pub output_tokens: u64,
    /// Tokens served from a provider cache.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cached_tokens: Option<u64>,
    /// Reasoning tokens, where reported.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reasoning_tokens: Option<u64>,
}

/// Monetary cost in micro-units of `currency`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CostUsage {
    /// ISO 4217 currency code, normally `USD`.
    pub currency: String,
    /// Cost in millionths of the currency unit.
    pub micros: u64,
}

/// Failure summary attached to failed turns and items.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorSummary {
    /// Taxonomy kind.
    pub kind: ErrorKind,
    /// Human-readable message (already redacted).
    pub message: String,
    /// Whether retrying the turn may succeed.
    #[serde(default)]
    pub retryable: bool,
    /// Kind-specific details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// One unit of agent work within a session.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Turn {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Turn id (`trn_...`).
    pub id: TurnId,
    /// Owning session.
    pub session_id: SessionId,
    /// 1-based ordinal of the turn within the session.
    pub sequence: u64,
    /// State.
    pub status: TurnStatus,
    /// The user message item that started the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub input_message_id: Option<ItemId>,
    /// Runtime executing the turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<RuntimeId>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Start of execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    /// End of execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    /// Token usage so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token_usage: Option<TokenUsage>,
    /// Cost so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usage: Option<CostUsage>,
    /// Failure details for failed turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
}
