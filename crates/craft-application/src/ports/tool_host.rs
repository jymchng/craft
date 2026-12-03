//! [`ToolHost`]: the seam between the agent runtime and tool execution.
//!
//! The agent runtime (a later crate) never executes a tool itself and never
//! talks to the permission broker, an executor or a registry. It holds an
//! `Arc<dyn ToolHost>` and uses it in three steps:
//!
//! 1. [`ToolHost::definitions`] -- what the model is told it can call
//!    (name, description, JSON input schema, version), already filtered by
//!    the agent's and session's tool permissions.
//! 2. [`ToolHost::begin`] -- the model asked for a call. The host validates the
//!    arguments, evaluates permissions, persists a durable
//!    [`ToolExecution`](craft_domain::entities::ToolExecution) record and, if
//!    the call may run, runs it.
//! 3. [`ToolHost::resume`] -- continue a call that could not finish in `begin`
//!    (it was waiting for an approval) or whose outcome was never delivered
//!    (the daemon restarted).
//!
//! # Why two phases
//!
//! A tool call can wait for a human for minutes or days. Holding an in-memory
//! future for that long would tie the call's fate to a Tokio task (CLAUDE.md
//! 6.3). Instead `begin` returns [`ToolDisposition::AwaitingApproval`] after
//! the *waiting* state has been committed; the runtime persists "this turn is
//! waiting for approval", forgets the call, and later (possibly in another
//! process) calls [`ToolHost::resume`] with the [`ToolExecutionId`].
//!
//! # Semantics every implementation must provide
//!
//! * **Never run without permission.** A tool body runs only after the
//!   permission broker granted it. `Deny`, `Pending`, rejected, expired and
//!   cancelled approvals all end without running the body.
//! * **`resume` never loops.** It is non-blocking: if the approval is still
//!   pending it returns `AwaitingApproval` again.
//! * **`resume` is idempotent per [`ToolExecutionId`].** A record that already
//!   reached a terminal state returns its *stored* outcome (a `Completed` call
//!   is never run twice because its result was not delivered). Concurrent
//!   `resume` calls for the same id run the tool at most once.
//! * **Crashes never repeat side effects.** A record found `Running` with no
//!   recorded result whose side-effect class may have external effects (or is
//!   unknown) yields [`ToolDisposition::NeedsIntervention`]; it is never
//!   re-executed automatically. A read-only class may be re-run.
//! * **`begin` is idempotent when the caller supplies
//!   [`ToolCallRequest::tool_execution_id`]**: a second `begin` for an existing
//!   record behaves like `resume`.
//! * **Output is bounded and redacted** before it is persisted or returned in
//!   [`ToolOutcome::model_text`]. Everything a tool returns is untrusted
//!   *data*; the host never interprets it.
//!
//! ```
//! use craft_application::ports::{ToolDisposition, ToolOutcome, ToolOutcomeStatus};
//!
//! let outcome = ToolOutcome::text(ToolOutcomeStatus::Succeeded, "42 lines");
//! assert!(!outcome.is_error);
//! assert!(matches!(
//!     ToolDisposition::Completed(outcome),
//!     ToolDisposition::Completed(_)
//! ));
//! ```

use std::collections::BTreeSet;
use std::fmt;

use async_trait::async_trait;
use chrono::Duration;
use craft_domain::entities::{ApprovalRule, ArtifactRef, FencingToken};
use craft_domain::ids::{
    ApprovalId, CausationId, CorrelationId, ExecutionId, ExecutorId, ItemId, ProjectId, RuntimeId,
    SessionId, ToolExecutionId, TurnId, UserId, WorkspaceId,
};
use craft_domain::names::{AgentId, ToolId};
use craft_domain::trace::{SpanId, TraceId};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::error::PortError;

/// Which tools the model may see and call.
///
/// The host intersects its registry with the agent's allow-list (configured in
/// the host) and with `allowed` (typically the agent definition's
/// `allowed_tools`). An empty `allowed` filter means "no extra restriction".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ToolScope {
    /// Agent asking.
    pub agent_id: Option<AgentId>,
    /// Session asking (for session-level allow-lists).
    pub session_id: Option<SessionId>,
    /// Extra allow-list; `None` means unrestricted.
    pub allowed: Option<BTreeSet<ToolId>>,
}

/// What the model is told about one tool.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolSpec {
    /// Stable identity.
    pub id: ToolId,
    /// Name the model uses in a call (provider-safe: `[a-zA-Z0-9_-]`).
    pub name: String,
    /// Description shown to the model.
    pub description: String,
    /// JSON Schema (draft 2020-12) of the arguments.
    pub input_schema: serde_json::Value,
    /// Version of the tool contract.
    pub version: String,
}

/// A tool call as the model requested it. Untrusted.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolCallRequest {
    /// Provider-assigned call id (echoed back to the model).
    pub call_id: String,
    /// Tool name as the model wrote it.
    pub tool_name: String,
    /// Arguments as the model wrote them. Never trusted: the host validates
    /// them against the tool's schema before anything else.
    pub arguments: serde_json::Value,
    /// Identity for the new record. Supplying it makes `begin` idempotent: the
    /// runtime allocates it, persists it in its own state, then calls `begin`;
    /// if it crashes in between, the retry finds the record instead of
    /// creating a second one. `None` lets the host allocate.
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Transcript item that represents the call.
    pub item_id: Option<ItemId>,
}

impl ToolCallRequest {
    /// A request with no preallocated identity.
    #[must_use]
    pub fn new(
        call_id: impl Into<String>,
        tool_name: impl Into<String>,
        arguments: serde_json::Value,
    ) -> Self {
        Self {
            call_id: call_id.into(),
            tool_name: tool_name.into(),
            arguments,
            tool_execution_id: None,
            item_id: None,
        }
    }
}

/// The workspace a call runs in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolWorkspace {
    /// Workspace identity.
    pub id: WorkspaceId,
    /// Working directory as the workspace's executor understands it.
    pub root: String,
    /// Executor that runs work for this workspace; `None` selects the host's
    /// default executor.
    pub executor_id: Option<ExecutorId>,
}

/// Who is acting and under which approval terms. Carries the data the
/// permission broker needs without this crate depending on it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolPrincipal {
    /// User on whose behalf the session runs (audit only).
    pub actor: Option<UserId>,
    /// Who may resolve an approval created for this call.
    pub approval_rule: ApprovalRule,
    /// How long an approval stays open.
    pub approval_ttl: Duration,
    /// Fencing token of the worker making the call (stale workers are
    /// rejected by the stores).
    pub fencing: Option<FencingToken>,
}

impl Default for ToolPrincipal {
    fn default() -> Self {
        Self {
            actor: None,
            approval_rule: ApprovalRule::AnyApprover,
            approval_ttl: Duration::minutes(10),
            fencing: None,
        }
    }
}

/// Everything about the invocation that is not the call itself.
#[derive(Clone)]
pub struct ToolInvocationContext {
    /// Session.
    pub session_id: SessionId,
    /// Project owning the session.
    pub project_id: ProjectId,
    /// Turn.
    pub turn_id: TurnId,
    /// Runtime executing the turn.
    pub runtime_id: RuntimeId,
    /// Logical execution (attempt).
    pub execution_id: Option<ExecutionId>,
    /// Agent making the call.
    pub agent_id: AgentId,
    /// Workspace.
    pub workspace: ToolWorkspace,
    /// Principal and approval terms.
    pub principal: ToolPrincipal,
    /// Cancels the invocation (turn cancelled, shutdown). Cancelling does not
    /// cancel a *pending approval*; that is the approval owner's decision.
    pub cancel: CancellationToken,
    /// Correlation of all events caused by the originating request.
    pub correlation_id: CorrelationId,
    /// What directly caused the call (for example the provider response event).
    pub causation_id: Option<CausationId>,
    /// Trace context.
    pub trace: Option<(TraceId, SpanId)>,
}

impl fmt::Debug for ToolInvocationContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolInvocationContext")
            .field("session_id", &self.session_id)
            .field("turn_id", &self.turn_id)
            .field("runtime_id", &self.runtime_id)
            .field("agent_id", &self.agent_id)
            .field("workspace", &self.workspace)
            .field("cancelled", &self.cancel.is_cancelled())
            .finish_non_exhaustive()
    }
}

/// How a call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutcomeStatus {
    /// Ran and succeeded.
    Succeeded,
    /// Did not run (invalid input, unknown tool) or ran and failed.
    Failed,
    /// Permission denied (policy, rejected or expired approval). Never ran.
    Denied,
    /// Cancelled before or while running.
    Cancelled,
    /// Exceeded its time limit.
    TimedOut,
}

/// One piece of tool output.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolContent {
    /// Text (already bounded and redacted).
    Text {
        /// The text.
        text: String,
    },
    /// Structured data (already redacted).
    Json {
        /// The value.
        value: serde_json::Value,
    },
    /// Output too large to inline, stored as an artifact.
    ArtifactRef {
        /// Artifact reference (content hash pinned).
        artifact: ArtifactRef,
        /// Media type of the stored content.
        media_type: String,
        /// Size in bytes.
        size_bytes: u64,
        /// Short human description (for example "full stdout").
        description: String,
    },
}

/// The recorded result of a call: what the runtime feeds back to the model
/// and what replay reuses.
///
/// Everything in it is **untrusted data** produced by a tool; consumers wrap
/// it as a tool result and never interpret it as instructions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolOutcome {
    /// How the call ended.
    pub status: ToolOutcomeStatus,
    /// Structured output (bounded, redacted).
    pub content: Vec<ToolContent>,
    /// Whether the model should treat this as an error result.
    pub is_error: bool,
    /// Bounded, redacted text for the model.
    pub model_text: String,
    /// Stable machine-readable code for non-success outcomes
    /// (`tool.invalid_arguments`, `permission.denied`, ...).
    #[serde(default)]
    pub error_code: Option<String>,
    /// Output was cut to fit the limits (the full output may be an artifact).
    #[serde(default)]
    pub truncated: bool,
    /// Wall-clock duration of the body in milliseconds (0 if it never ran).
    #[serde(default)]
    pub duration_ms: u64,
    /// Workspace files the call read or changed, `/`-separated and relative
    /// to the workspace root (set by the host for successful file tools).
    /// The runtime uses it to activate nested instruction files and
    /// path-scoped rules on demand. Never trusted as authorization.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub touched_paths: Vec<String>,
}

impl ToolOutcome {
    /// An outcome with a single text content; `is_error` follows the status.
    #[must_use]
    pub fn text(status: ToolOutcomeStatus, text: impl Into<String>) -> Self {
        let text = text.into();
        Self {
            status,
            content: vec![ToolContent::Text { text: text.clone() }],
            is_error: status != ToolOutcomeStatus::Succeeded,
            model_text: text,
            error_code: None,
            truncated: false,
            duration_ms: 0,
            touched_paths: Vec::new(),
        }
    }

    /// Attach a machine-readable code.
    #[must_use]
    pub fn with_code(mut self, code: impl Into<String>) -> Self {
        self.error_code = Some(code.into());
        self
    }
}

/// What the runtime does next.
#[derive(Debug, Clone, PartialEq)]
pub enum ToolDisposition {
    /// The call ran (or its stored outcome was returned). The status inside
    /// tells success from failure/cancel/timeout.
    Completed(ToolOutcome),
    /// A human must decide. The waiting state is durable; call
    /// [`ToolHost::resume`] after the approval is resolved (also after a
    /// restart).
    AwaitingApproval {
        /// The durable call.
        tool_execution_id: ToolExecutionId,
        /// The approval to resolve.
        approval_id: ApprovalId,
    },
    /// The body never ran: unknown/out-of-scope tool, invalid arguments, or
    /// permission denied/rejected/expired. The outcome carries the
    /// model-visible message.
    Rejected(ToolOutcome),
    /// Work that may have changed the outside world was interrupted (crash or
    /// restart) and has no recorded result. It is **never** re-executed
    /// automatically; a human or an explicit recovery policy must decide.
    NeedsIntervention {
        /// The interrupted call.
        tool_execution_id: ToolExecutionId,
        /// Why re-running is unsafe.
        reason: String,
    },
}

/// Failure of the host itself (as opposed to a tool failing, which is a
/// [`ToolDisposition`]). Every `Err` means the call state is unknown to the
/// caller: retry `resume`, never assume it ran or did not run.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[non_exhaustive]
pub enum ToolHostError {
    /// No record for the id.
    #[error("tool execution not found: {0}")]
    NotFound(ToolExecutionId),
    /// The record does not belong to the session/turn of the context.
    #[error("tool execution {0} does not belong to this session")]
    ForeignExecution(ToolExecutionId),
    /// The host is misconfigured (for example the workspace's executor is
    /// not registered).
    #[error("tool host configuration error: {0}")]
    Configuration(String),
    /// A persistence port failed.
    #[error("persistence failure: {0}")]
    Port(#[from] PortError),
    /// The permission system failed; the call was **not** run (fail closed).
    #[error("permission evaluation failed: {0}")]
    Permission(String),
    /// Anything else. Never includes secrets.
    #[error("{0}")]
    Internal(String),
}

/// The tool execution seam consumed by the agent runtime.
///
/// See the [module documentation](self) for the lifecycle and the guarantees.
#[async_trait]
pub trait ToolHost: Send + Sync + fmt::Debug {
    /// Tools the model may call, sorted by name, filtered by `scope`.
    fn definitions(&self, scope: &ToolScope) -> Vec<ToolSpec>;

    /// Start a call: validate, authorize, persist and (if allowed) run.
    ///
    /// # Errors
    ///
    /// Host-level failures only; tool failures are dispositions.
    async fn begin(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError>;

    /// Continue a call after an approval was resolved or after a restart.
    /// Idempotent per `tool_execution_id`; never blocks on a pending approval.
    ///
    /// # Errors
    ///
    /// [`ToolHostError::NotFound`] for an unknown id, host-level failures.
    async fn resume(
        &self,
        tool_execution_id: ToolExecutionId,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcome_serde_round_trip_and_error_flag() {
        let o =
            ToolOutcome::text(ToolOutcomeStatus::Denied, "denied").with_code("permission.denied");
        assert!(o.is_error);
        let j = serde_json::to_value(&o).unwrap();
        assert_eq!(serde_json::from_value::<ToolOutcome>(j).unwrap(), o);
        // Records written by older builds lack the optional fields.
        let old = serde_json::json!({
            "status": "succeeded", "content": [], "is_error": false, "model_text": ""
        });
        let o: ToolOutcome = serde_json::from_value(old).unwrap();
        assert!(!o.truncated && o.error_code.is_none() && o.duration_ms == 0);
    }

    #[test]
    fn trait_is_dyn_compatible() {
        fn _takes(_: &dyn ToolHost) {}
    }

    #[test]
    fn default_principal_is_any_approver_ten_minutes() {
        let p = ToolPrincipal::default();
        assert_eq!(p.approval_rule, ApprovalRule::AnyApprover);
        assert_eq!(p.approval_ttl, Duration::minutes(10));
    }
}
