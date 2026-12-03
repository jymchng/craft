//! Inputs to the policy engine and the broker.

use chrono::Duration;
use craft_domain::entities::{ApprovalRule, FencingToken, PermissionCategory, RiskLevel};
use craft_domain::ids::{
    ProjectId, RuntimeId, SessionId, ToolExecutionId, TurnId, UserId, WorkspaceId,
};
use craft_domain::names::{AgentId, ToolId};
use serde::{Deserialize, Serialize};

use crate::matcher::PatternKind;

/// The thing an action operates on. Targets are **untrusted** model output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Target {
    /// No specific target; only category and tool identity apply.
    None,
    /// A full shell command line.
    Command(String),
    /// A filesystem path (absolute, or relative to the workspace root).
    Path(String),
    /// A URL or `host[:port]`.
    Network(String),
}

impl Target {
    /// The pattern kind that can constrain this target, if any.
    #[must_use]
    pub const fn kind(&self) -> Option<PatternKind> {
        match self {
            Self::None => None,
            Self::Command(_) => Some(PatternKind::Command),
            Self::Path(_) => Some(PatternKind::Path),
            Self::Network(_) => Some(PatternKind::Network),
        }
    }

    /// Raw text of the target (`""` for [`Target::None`]).
    #[must_use]
    pub fn raw(&self) -> &str {
        match self {
            Self::None => "",
            Self::Command(s) | Self::Path(s) | Self::Network(s) => s,
        }
    }

    pub(crate) const fn label(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Command(_) => "command",
            Self::Path(_) => "path",
            Self::Network(_) => "network",
        }
    }
}

/// Which policy scopes apply to a request.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct RequestScope {
    /// Session performing the action.
    pub session_id: SessionId,
    /// Owning project.
    pub project_id: ProjectId,
    /// Workspace the action runs in.
    pub workspace_id: WorkspaceId,
    /// Agent performing the action (recorded for audit; the domain has no
    /// agent-level policy scope).
    #[serde(default)]
    pub agent: Option<AgentId>,
}

/// The fact that an action stays inside the **calling session's own** scratch
/// directory (ADR 0030).
///
/// Built by the tool layer, and only after it resolved the target
/// canonically (symlinks expanded) and found it inside the directory; the
/// engine decides what the fact is worth. The paths here are absolute and
/// lexically normalised, in the spelling the session is told (`dir`) and the
/// call used (`cwd`), so that the engine can compare them with the target's
/// own text. A request for another session's scratch directory never carries
/// a scope.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ScratchScope {
    /// The [`Target::Path`] resolves to a path inside `dir`.
    Path {
        /// The session's scratch directory.
        dir: String,
    },
    /// The [`Target::Command`] runs with working directory `cwd`, which is
    /// `dir` or lies beneath it.
    Command {
        /// The session's scratch directory.
        dir: String,
        /// The command's working directory.
        cwd: String,
    },
}

impl ScratchScope {
    /// The session's scratch directory.
    #[must_use]
    pub fn dir(&self) -> &str {
        match self {
            Self::Path { dir } | Self::Command { dir, .. } => dir,
        }
    }
}

/// One action that needs authorization.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionRequest {
    /// Scopes the policies are resolved in.
    pub scope: RequestScope,
    /// Capability the action needs.
    pub category: PermissionCategory,
    /// Tool making the request.
    #[serde(default)]
    pub tool_id: Option<ToolId>,
    /// What the action operates on.
    pub target: Target,
    /// Risk assessed by the tool; never lowers the category baseline.
    #[serde(default)]
    pub risk: Option<RiskLevel>,
    /// Absolute workspace root, used to resolve relative paths and to detect
    /// paths that escape the workspace.
    #[serde(default)]
    pub workspace_root: Option<String>,
    /// Human-readable description shown to approvers (redacted before use).
    #[serde(default)]
    pub description: Option<String>,
    /// Set when the action stays inside the session's scratch directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch: Option<ScratchScope>,
}

impl PermissionRequest {
    /// A request with no target.
    #[must_use]
    pub fn new(scope: RequestScope, category: PermissionCategory) -> Self {
        Self {
            scope,
            category,
            tool_id: None,
            target: Target::None,
            risk: None,
            workspace_root: None,
            description: None,
            scratch: None,
        }
    }

    /// State that the action stays inside the session's scratch directory.
    #[must_use]
    pub fn with_scratch(mut self, scope: ScratchScope) -> Self {
        self.scratch = Some(scope);
        self
    }

    /// Set the tool.
    #[must_use]
    pub fn with_tool(mut self, tool: ToolId) -> Self {
        self.tool_id = Some(tool);
        self
    }

    /// Set the target.
    #[must_use]
    pub fn with_target(mut self, target: Target) -> Self {
        self.target = target;
        self
    }

    /// Set the tool-assessed risk.
    #[must_use]
    pub fn with_risk(mut self, risk: RiskLevel) -> Self {
        self.risk = Some(risk);
        self
    }

    /// Set the absolute workspace root.
    #[must_use]
    pub fn with_workspace_root(mut self, root: impl Into<String>) -> Self {
        self.workspace_root = Some(root.into());
        self
    }

    /// Set the approver-facing description.
    #[must_use]
    pub fn with_description(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }

    /// Risk before the engine adds hazards: the higher of the category
    /// baseline and the tool's own assessment.
    #[must_use]
    pub fn base_risk(&self) -> RiskLevel {
        let baseline = self.category.baseline_risk();
        self.risk.map_or(baseline, |r| r.max(baseline))
    }
}

/// Execution context for [`PermissionBroker::authorize`](crate::PermissionBroker::authorize):
/// everything the broker needs to create an approval request and attribute
/// the decision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthContext {
    /// Turn in which the action happens.
    pub turn_id: TurnId,
    /// Runtime executing the turn.
    pub runtime_id: RuntimeId,
    /// Tool execution this request belongs to. When present, the broker
    /// re-uses an existing matching approval instead of creating a second one
    /// after a retry or recovery.
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Agent that issued the request.
    pub requesting_agent: AgentId,
    /// User on whose behalf the session runs (audit only).
    pub actor: Option<UserId>,
    /// Who may resolve an approval created for this request.
    pub approval_rule: ApprovalRule,
    /// How long an approval stays open.
    pub approval_ttl: Duration,
    /// Fencing token of the worker making the call; stored with the approval
    /// so the sink implementation can reject stale workers.
    pub fencing: Option<FencingToken>,
}

impl AuthContext {
    /// A context with the "any approver" rule and a 10 minute approval TTL.
    #[must_use]
    pub fn new(turn_id: TurnId, runtime_id: RuntimeId, requesting_agent: AgentId) -> Self {
        Self {
            turn_id,
            runtime_id,
            tool_execution_id: None,
            requesting_agent,
            actor: None,
            approval_rule: ApprovalRule::AnyApprover,
            approval_ttl: Duration::minutes(10),
            fencing: None,
        }
    }
}
