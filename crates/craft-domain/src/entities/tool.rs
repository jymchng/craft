//! Tools and tool executions (PRD §13).
//!
//! A tool call is not necessarily an operating-system process: it may be an
//! in-process function, an MCP request or an agent delegation. Processes are
//! tracked separately as [`ProcessRecord`](super::ProcessRecord)s.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::{ErrorInfo, Metadata, validate_label};
use super::permission::PermissionCategory;
use crate::errors::{DomainResult, ValidationError};
use crate::ids::{ItemId, RuntimeId, SessionId, ToolExecutionId, TurnId};
use crate::names::ToolId;
use crate::state::{StateMachine, ToolExecutionStatus};

/// Tool category (PRD §13.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolCategory {
    /// File operations.
    Filesystem,
    /// Shell commands.
    Shell,
    /// Git operations.
    Git,
    /// Code/text search.
    Search,
    /// Browser automation.
    Browser,
    /// HTTP requests.
    Http,
    /// Provided by an MCP server.
    Mcp,
    /// Agent orchestration.
    Agent,
    /// User-defined.
    Custom,
}

/// How a tool runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolExecutionMode {
    /// Runs to completion within the turn.
    Inline,
    /// May outlive the call (e.g. starts a managed process) and report later.
    Background,
}

/// Registry description of a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolDefinition {
    /// Stable identity.
    pub id: ToolId,
    /// Display name.
    pub name: String,
    /// Description shown to the model.
    pub description: String,
    /// Category.
    pub category: ToolCategory,
    /// Version of the tool contract.
    pub version: String,
    /// JSON Schema of the input.
    pub input_schema: serde_json::Value,
    /// JSON Schema of the output.
    #[serde(default)]
    pub output_schema: Option<serde_json::Value>,
    /// Permission categories every invocation needs.
    pub required_permissions: Vec<PermissionCategory>,
    /// Execution mode.
    pub execution_mode: ToolExecutionMode,
    /// Timeout in seconds (> 0).
    pub timeout_secs: u64,
    /// Free-form metadata.
    #[serde(default)]
    pub metadata: Metadata,
}

impl ToolDefinition {
    /// Create a definition with version `"1"`, inline execution and no
    /// required permissions; set the public fields to refine it.
    pub fn new(
        id: ToolId,
        name: impl Into<String>,
        category: ToolCategory,
        input_schema: serde_json::Value,
        timeout_secs: u64,
    ) -> DomainResult<Self> {
        let name = name.into();
        validate_label("name", &name, 128)?;
        if timeout_secs == 0 {
            return Err(ValidationError::new("timeout_secs", "must be > 0").into());
        }
        Ok(Self {
            id,
            name,
            description: String::new(),
            category,
            version: "1".to_owned(),
            input_schema,
            output_schema: None,
            required_permissions: Vec::new(),
            execution_mode: ToolExecutionMode::Inline,
            timeout_secs,
            metadata: Metadata::new(),
        })
    }
}

/// One invocation of a tool, independently inspectable.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolExecution {
    /// Identity.
    pub id: ToolExecutionId,
    /// Session.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// Runtime executing it.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// Tool invoked.
    pub tool_id: ToolId,
    /// Item representing the call in the conversation.
    #[serde(default)]
    pub item_id: Option<ItemId>,
    /// Status.
    pub status: ToolExecutionStatus,
    /// Arguments as requested (untrusted; validated before execution).
    pub input: serde_json::Value,
    /// Failure or denial details.
    #[serde(default)]
    pub error: Option<ErrorInfo>,
    /// Creation (request) time.
    pub requested_at: DateTime<Utc>,
    /// When execution began.
    #[serde(default)]
    pub started_at: Option<DateTime<Utc>>,
    /// When it reached a terminal status.
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
}

impl ToolExecution {
    /// Record a tool request.
    #[must_use]
    pub fn request(
        session_id: SessionId,
        turn_id: TurnId,
        tool_id: ToolId,
        input: serde_json::Value,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: ToolExecutionId::new(),
            session_id,
            turn_id,
            runtime_id: None,
            tool_id,
            item_id: None,
            status: ToolExecutionStatus::INITIAL,
            input,
            error: None,
            requested_at: now,
            started_at: None,
            completed_at: None,
        }
    }

    fn apply(&mut self, to: ToolExecutionStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if self.status.is_terminal() {
            self.completed_at = Some(now);
        }
        Ok(())
    }

    /// Park until an approval is decided.
    pub fn await_approval(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::AwaitingApproval, now)
    }

    /// Begin execution on `runtime`.
    pub fn start(&mut self, runtime: RuntimeId, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Running, now)?;
        self.runtime_id = Some(runtime);
        self.started_at = Some(now);
        Ok(())
    }

    /// Finish successfully.
    pub fn complete(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Completed, now)
    }

    /// Finish with a failure.
    pub fn fail(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Failed, now)?;
        self.error = Some(error);
        Ok(())
    }

    /// Permission was denied by policy or by a rejected/expired approval.
    pub fn deny(&mut self, error: ErrorInfo, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Denied, now)?;
        self.error = Some(error);
        Ok(())
    }

    /// Cancel.
    pub fn cancel(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ToolExecutionStatus::Cancelled, now)
    }

    /// Whether recovery may safely re-run this execution without risking a
    /// duplicate side effect: only executions that **never started**.
    /// `Running` executions may have produced side effects and must not be
    /// re-executed automatically; `Completed` executions are never re-run.
    #[must_use]
    pub fn is_safe_to_rerun(&self) -> bool {
        matches!(
            self.status,
            ToolExecutionStatus::Requested | ToolExecutionStatus::AwaitingApproval
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn exec() -> ToolExecution {
        ToolExecution::request(
            SessionId::new(),
            TurnId::new(),
            ToolId::new("shell.exec").unwrap(),
            serde_json::json!({"cmd": "ls"}),
            test_epoch(),
        )
    }

    #[test]
    fn normal_flow_with_approval() {
        let mut t = exec();
        t.await_approval(test_epoch()).unwrap();
        t.start(RuntimeId::new(), test_epoch()).unwrap();
        assert!(t.started_at.is_some());
        t.complete(test_epoch()).unwrap();
        assert!(t.completed_at.is_some());
        assert!(!t.is_safe_to_rerun());
        assert!(t.start(RuntimeId::new(), test_epoch()).is_err());
    }

    #[test]
    fn denied_never_runs() {
        let mut t = exec();
        t.deny(ErrorInfo::new("permission.denied", "policy"), test_epoch())
            .unwrap();
        assert!(t.start(RuntimeId::new(), test_epoch()).is_err());
        assert!(t.error.is_some());
    }

    #[test]
    fn rerun_safety() {
        let mut t = exec();
        assert!(t.is_safe_to_rerun());
        t.start(RuntimeId::new(), test_epoch()).unwrap();
        assert!(!t.is_safe_to_rerun(), "running tools may have side effects");
        t.fail(ErrorInfo::new("x", "y"), test_epoch()).unwrap();
        assert!(!t.is_safe_to_rerun());
    }

    #[test]
    fn definition_validation() {
        let mk = |timeout| {
            ToolDefinition::new(
                ToolId::new("fs.read").unwrap(),
                "Read file",
                ToolCategory::Filesystem,
                serde_json::json!({"type": "object"}),
                timeout,
            )
        };
        assert!(mk(0).is_err());
        let d = mk(30).unwrap();
        assert_eq!(d.execution_mode, ToolExecutionMode::Inline);
        assert!(d.required_permissions.is_empty());
    }
}
