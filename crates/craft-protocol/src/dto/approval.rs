use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::default_schema_version;
use crate::ids::{
    AgentId, ApprovalId, ClientId, PolicyId, RuntimeId, SessionId, ToolExecutionId, TurnId, UserId,
};

wire_enum!(
    /// Permission categories (PRD §16.2).
    PermissionCategory {
        /// Read files.
        FilesystemRead => "filesystem_read",
        /// Write files.
        FilesystemWrite => "filesystem_write",
        /// Execute shell commands.
        ShellExecution => "shell_execution",
        /// Network access.
        NetworkAccess => "network_access",
        /// Mutate Git state.
        GitMutation => "git_mutation",
        /// Install packages.
        PackageInstallation => "package_installation",
        /// Manage processes.
        ProcessManagement => "process_management",
        /// Manage containers.
        ContainerManagement => "container_management",
        /// Execute remotely.
        RemoteExecution => "remote_execution",
        /// Access credentials.
        CredentialAccess => "credential_access",
        /// Delegate to other agents.
        AgentDelegation => "agent_delegation",
    }
);

wire_enum!(
    /// Assessed risk of a requested action.
    RiskLevel {
        /// Low risk.
        Low => "low",
        /// Medium risk.
        Medium => "medium",
        /// High risk.
        High => "high",
        /// Critical risk.
        Critical => "critical",
    }
);

wire_enum!(
    /// State of an approval request. `expired` never silently becomes `approved`.
    ApprovalStatus {
        /// Awaiting a decision.
        Pending => "pending",
        /// Approved.
        Approved => "approved",
        /// Rejected.
        Rejected => "rejected",
        /// Expired without a decision.
        Expired => "expired",
        /// Withdrawn because the turn or session ended.
        Cancelled => "cancelled",
    }
);

wire_enum!(
    /// A decision on an approval request.
    DecisionKind {
        /// Allow the action.
        Approve => "approve",
        /// Deny the action.
        Reject => "reject",
    }
);

wire_enum!(
    /// How long an approval applies (PRD §16.3).
    ApprovalScope {
        /// This single action.
        Once => "once",
        /// The rest of the session.
        Session => "session",
        /// The whole workspace.
        Workspace => "workspace",
        /// The whole project.
        Project => "project",
    }
);

/// A recorded decision.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalDecision {
    /// Approve or reject.
    pub decision: DecisionKind,
    /// How long the decision applies.
    pub scope: ApprovalScope,
    /// Deciding user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<UserId>,
    /// Client the decision came from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_id: Option<ClientId>,
    /// Optional free-text justification.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub comment: Option<String>,
    /// Decision time.
    pub decided_at: DateTime<Utc>,
}

/// A pending or decided permission request (PRD §16.4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ApprovalRequest {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Approval id (`apr_...`).
    pub id: ApprovalId,
    /// Session the request belongs to.
    pub session_id: SessionId,
    /// Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Runtime that requested it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_id: Option<RuntimeId>,
    /// Tool execution blocked on this approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Agent that is asking.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requesting_agent: Option<AgentId>,
    /// Human-readable description of the action.
    pub action_description: String,
    /// Risk assessment.
    pub risk_level: RiskLevel,
    /// Permissions the action needs.
    #[serde(default)]
    pub requested_permissions: Vec<PermissionCategory>,
    /// Redacted summary of the request payload (for example the command line).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_payload_summary: Option<Value>,
    /// Expiry; after this time the request becomes `expired`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
    /// State.
    pub status: ApprovalStatus,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// The decision, once made.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<ApprovalDecision>,
}

wire_enum!(
    /// Effect of a permission policy rule.
    PolicyEffect {
        /// Always allow.
        Allow => "allow",
        /// Always deny.
        Deny => "deny",
        /// Ask every time.
        Ask => "ask",
    }
);

wire_enum!(
    /// Where a policy rule applies.
    PolicyScope {
        /// One session.
        Session => "session",
        /// One workspace.
        Workspace => "workspace",
        /// One project.
        Project => "project",
        /// The acting user everywhere.
        User => "user",
    }
);

/// An explicit, auditable permission policy rule (PRD §16.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PolicyRule {
    /// Rule id, assigned by the server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<PolicyId>,
    /// Permission category the rule covers.
    pub category: PermissionCategory,
    /// Effect.
    pub effect: PolicyEffect,
    /// Optional matcher restricting the rule to a specific tool name or command
    /// pattern.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub matcher: Option<String>,
    /// Expiry for time-limited rules.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<DateTime<Utc>>,
}
