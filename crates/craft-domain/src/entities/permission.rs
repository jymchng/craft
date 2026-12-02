//! Permission categories, risk levels and policies (PRD §16.1-16.3).
//!
//! These are *data and pure matching*. Enforcement lives in the permission
//! broker (`craft-permissions`); no tool may bypass it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::ids::{PolicyId, ProjectId, SessionId, UserId, WorkspaceId};
use crate::names::ToolId;

/// Kind of capability a tool action needs (PRD §16.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionCategory {
    /// Read files.
    FilesystemRead,
    /// Create or modify files.
    FilesystemWrite,
    /// Run shell commands.
    ShellExecution,
    /// Access the network.
    NetworkAccess,
    /// Mutate Git state.
    GitMutation,
    /// Install packages.
    PackageInstallation,
    /// Start/stop managed processes.
    ProcessManagement,
    /// Manage containers.
    ContainerManagement,
    /// Execute on a remote host.
    RemoteExecution,
    /// Access credentials.
    CredentialAccess,
    /// Delegate to child agents.
    AgentDelegation,
    /// Read the agentic memory store (the `memory` tool's `list`, `view`,
    /// `search`, `verify`). Touches no workspace file.
    MemoryRead,
    /// Write the agentic memory store (the `memory` tool's `save`, `update`,
    /// `delete`, `link`, `verify` with a mark). Daemon-owned, revisioned,
    /// reversible; touches no workspace file.
    MemoryWrite,
}

impl PermissionCategory {
    /// Every category.
    pub const ALL: [PermissionCategory; 13] = [
        Self::FilesystemRead,
        Self::FilesystemWrite,
        Self::ShellExecution,
        Self::NetworkAccess,
        Self::GitMutation,
        Self::PackageInstallation,
        Self::ProcessManagement,
        Self::ContainerManagement,
        Self::RemoteExecution,
        Self::CredentialAccess,
        Self::AgentDelegation,
        Self::MemoryRead,
        Self::MemoryWrite,
    ];

    /// Baseline risk of the category, before considering the specific action.
    #[must_use]
    pub const fn baseline_risk(self) -> RiskLevel {
        match self {
            Self::FilesystemRead | Self::MemoryRead | Self::MemoryWrite => RiskLevel::Low,
            Self::FilesystemWrite | Self::ProcessManagement | Self::AgentDelegation => {
                RiskLevel::Medium
            }
            Self::ShellExecution
            | Self::NetworkAccess
            | Self::GitMutation
            | Self::PackageInstallation
            | Self::ContainerManagement => RiskLevel::High,
            Self::RemoteExecution | Self::CredentialAccess => RiskLevel::Critical,
        }
    }
}

/// Assessed risk of an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel {
    /// Read-only or trivially reversible.
    Low,
    /// Modifies local state.
    Medium,
    /// Potentially destructive or externally visible.
    High,
    /// Credential, remote or irreversible impact.
    Critical,
}

/// How widely an "allow for ..." grant created from an approval applies
/// (PRD §16.3). Ordered from narrowest to widest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    /// Only the approving session.
    Session,
    /// Every session in the workspace.
    Workspace,
    /// Every session in the project.
    Project,
}

impl GrantScope {
    /// Every grant scope, narrowest first.
    pub const ALL: [GrantScope; 3] = [Self::Session, Self::Workspace, Self::Project];

    /// Stable lowercase name (the serde name).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Session => "session",
            Self::Workspace => "workspace",
            Self::Project => "project",
        }
    }
}

/// The durable, per-session permission mode the daemon enforces in every
/// permission evaluation (Claude Code parity: default / accept-edits / plan /
/// bypass).
///
/// A mode can only **narrow** what policy allows, or **pre-approve** actions
/// within its documented set that policy would otherwise *ask* about. It can
/// never turn a policy `deny` into anything else.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PermissionMode {
    /// Policy alone decides.
    #[default]
    Default,
    /// File writes inside the workspace that policy would ask about are
    /// approved automatically; everything else (shell, git, network, writes
    /// outside the workspace, explicit `ask` rules) behaves as `Default`.
    AcceptEdits,
    /// Read-only: mutating categories (file writes, shell, git, packages,
    /// processes, containers, remote execution, delegation) are denied; the
    /// agent can still read and propose.
    Plan,
    /// Everything policy would ask about is approved automatically; policy
    /// `deny` still wins. Only selectable when the daemon configuration
    /// enables it (`permissions.allow_bypass_mode`, default off).
    Bypass,
}

impl PermissionMode {
    /// Every mode.
    pub const ALL: [PermissionMode; 4] =
        [Self::Default, Self::AcceptEdits, Self::Plan, Self::Bypass];

    /// Stable lowercase name (the serde name).
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::AcceptEdits => "accept_edits",
            Self::Plan => "plan",
            Self::Bypass => "bypass",
        }
    }

    /// Whether `category` is refused outright in this mode (only `Plan`
    /// refuses anything).
    #[must_use]
    pub const fn forbids(self, category: PermissionCategory) -> bool {
        matches!(self, Self::Plan) && category.is_mutating()
    }
}

impl std::fmt::Display for PermissionMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

impl PermissionCategory {
    /// Whether the category can change state outside the agent's own
    /// reasoning: everything except reading files, reading the network and
    /// reading credentials. `Plan` mode denies these.
    ///
    /// `NetworkAccess` is treated as a read (the built-in `http_fetch` is a
    /// GET with a recorded result); policy still applies to it in plan mode.
    ///
    /// `MemoryRead` and `MemoryWrite` are not mutating: the memory store is
    /// daemon-owned, revisioned and reversible, and saving a note is allowed
    /// in every mode (WP12, `docs/architecture/memory.md`); policy rules
    /// still apply to them.
    #[must_use]
    pub const fn is_mutating(self) -> bool {
        !matches!(
            self,
            Self::FilesystemRead
                | Self::NetworkAccess
                | Self::CredentialAccess
                | Self::MemoryRead
                | Self::MemoryWrite
        )
    }
}

/// Where a policy applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "id", rename_all = "snake_case")]
pub enum PolicyScope {
    /// Everywhere.
    Global,
    /// One project.
    Project(ProjectId),
    /// One workspace.
    Workspace(WorkspaceId),
    /// One session.
    Session(SessionId),
}

impl PolicyScope {
    /// Specificity rank: higher is more specific.
    #[must_use]
    pub const fn specificity(&self) -> u8 {
        match self {
            Self::Global => 0,
            Self::Project(_) => 1,
            Self::Workspace(_) => 2,
            Self::Session(_) => 3,
        }
    }
}

/// What a matching policy decides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicyEffect {
    /// Always allow.
    Allow,
    /// Always deny.
    Deny,
    /// Ask every time.
    Ask,
}

/// Which permission categories a policy covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "category", rename_all = "snake_case")]
pub enum CategoryFilter {
    /// Every category.
    Any,
    /// Exactly one category.
    Only(PermissionCategory),
}

/// Which concrete target a policy covers.
///
/// Command matching is **exact** string equality on the full command line.
/// Prefix or glob matching needs shell-aware parsing and belongs to the
/// permission broker, not the domain.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum TargetFilter {
    /// Any target.
    Any,
    /// A specific tool.
    Tool(ToolId),
    /// A specific full command line.
    Command(String),
}

impl TargetFilter {
    const fn specificity(&self) -> u8 {
        match self {
            Self::Any => 0,
            Self::Tool(_) => 1,
            Self::Command(_) => 2,
        }
    }
}

/// The facts about an action that policies are matched against.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionContext {
    /// Session performing the action.
    pub session_id: SessionId,
    /// Project of the session.
    pub project_id: ProjectId,
    /// Workspace of the session.
    pub workspace_id: WorkspaceId,
    /// Category being requested.
    pub category: PermissionCategory,
    /// Tool requesting the action, if any.
    #[serde(default)]
    pub tool_id: Option<ToolId>,
    /// Full command line, for shell-like actions.
    #[serde(default)]
    pub command: Option<String>,
}

/// An auditable permission rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PermissionPolicy {
    /// Identity.
    pub id: PolicyId,
    /// Scope of application.
    pub scope: PolicyScope,
    /// Category filter.
    pub category: CategoryFilter,
    /// Target filter.
    pub target: TargetFilter,
    /// Decision.
    pub effect: PolicyEffect,
    /// Optional expiry for time-limited approvals; expired policies never match.
    #[serde(default)]
    pub expires_at: Option<DateTime<Utc>>,
    /// Why the policy exists (shown in audit views).
    #[serde(default)]
    pub reason: Option<String>,
    /// Who created it.
    pub created_by: UserId,
    /// When it was created.
    pub created_at: DateTime<Utc>,
}

impl PermissionPolicy {
    /// Whether the policy has expired at `now` (`expires_at <= now`).
    #[must_use]
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        self.expires_at.is_some_and(|e| e <= now)
    }

    /// Whether the policy applies to `ctx` at `now`.
    #[must_use]
    pub fn applies_to(&self, ctx: &PermissionContext, now: DateTime<Utc>) -> bool {
        if self.is_expired(now) {
            return false;
        }
        let scope_ok = match self.scope {
            PolicyScope::Global => true,
            PolicyScope::Project(p) => p == ctx.project_id,
            PolicyScope::Workspace(w) => w == ctx.workspace_id,
            PolicyScope::Session(s) => s == ctx.session_id,
        };
        let category_ok = match self.category {
            CategoryFilter::Any => true,
            CategoryFilter::Only(c) => c == ctx.category,
        };
        let target_ok = match &self.target {
            TargetFilter::Any => true,
            TargetFilter::Tool(t) => ctx.tool_id.as_ref() == Some(t),
            TargetFilter::Command(c) => ctx.command.as_deref() == Some(c.as_str()),
        };
        scope_ok && category_ok && target_ok
    }

    fn specificity(&self) -> u16 {
        u16::from(self.scope.specificity()) * 10 + u16::from(self.target.specificity())
    }
}

/// Result of resolving policies against an action.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyResolution {
    /// Effective decision.
    pub effect: PolicyEffect,
    /// Policy that produced the decision; `None` means the default (`Ask`).
    pub matched: Option<PolicyId>,
}

/// Deterministic, auditable policy resolution.
///
/// 1. Expired or non-applicable policies are ignored.
/// 2. Any matching `Deny` wins.
/// 3. Otherwise the most specific matching policy wins (scope first, then
///    target: command > tool > any). On equal specificity `Ask` beats `Allow`.
/// 4. With no matching policy the result is `Ask`.
#[must_use]
pub fn resolve_policies(
    policies: &[PermissionPolicy],
    ctx: &PermissionContext,
    now: DateTime<Utc>,
) -> PolicyResolution {
    let applicable: Vec<&PermissionPolicy> =
        policies.iter().filter(|p| p.applies_to(ctx, now)).collect();
    if let Some(deny) = applicable.iter().find(|p| p.effect == PolicyEffect::Deny) {
        return PolicyResolution {
            effect: PolicyEffect::Deny,
            matched: Some(deny.id),
        };
    }
    let best = applicable.iter().copied().max_by_key(|p| {
        // Prefer higher specificity; on ties prefer Ask (1) over Allow (0).
        (p.specificity(), u8::from(p.effect == PolicyEffect::Ask))
    });
    match best {
        Some(p) => PolicyResolution {
            effect: p.effect,
            matched: Some(p.id),
        },
        None => PolicyResolution {
            effect: PolicyEffect::Ask,
            matched: None,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use chrono::Duration;

    fn ctx() -> PermissionContext {
        PermissionContext {
            session_id: SessionId::new(),
            project_id: ProjectId::new(),
            workspace_id: WorkspaceId::new(),
            category: PermissionCategory::ShellExecution,
            tool_id: Some(ToolId::new("shell.exec").unwrap()),
            command: Some("cargo test".into()),
        }
    }

    fn policy(
        scope: PolicyScope,
        category: CategoryFilter,
        target: TargetFilter,
        effect: PolicyEffect,
    ) -> PermissionPolicy {
        PermissionPolicy {
            id: PolicyId::new(),
            scope,
            category,
            target,
            effect,
            expires_at: None,
            reason: None,
            created_by: UserId::new(),
            created_at: test_epoch(),
        }
    }

    #[test]
    fn default_is_ask() {
        let r = resolve_policies(&[], &ctx(), test_epoch());
        assert_eq!(r.effect, PolicyEffect::Ask);
        assert!(r.matched.is_none());
    }

    #[test]
    fn deny_beats_everything() {
        let c = ctx();
        let allow = policy(
            PolicyScope::Session(c.session_id),
            CategoryFilter::Any,
            TargetFilter::Command("cargo test".into()),
            PolicyEffect::Allow,
        );
        let deny = policy(
            PolicyScope::Global,
            CategoryFilter::Only(PermissionCategory::ShellExecution),
            TargetFilter::Any,
            PolicyEffect::Deny,
        );
        let r = resolve_policies(&[allow, deny.clone()], &c, test_epoch());
        assert_eq!(r.effect, PolicyEffect::Deny);
        assert_eq!(r.matched, Some(deny.id));
    }

    #[test]
    fn most_specific_wins_and_ask_wins_ties() {
        let c = ctx();
        let global_ask = policy(
            PolicyScope::Global,
            CategoryFilter::Any,
            TargetFilter::Any,
            PolicyEffect::Ask,
        );
        let session_allow = policy(
            PolicyScope::Session(c.session_id),
            CategoryFilter::Only(PermissionCategory::ShellExecution),
            TargetFilter::Any,
            PolicyEffect::Allow,
        );
        let r = resolve_policies(
            &[global_ask.clone(), session_allow.clone()],
            &c,
            test_epoch(),
        );
        assert_eq!(r.effect, PolicyEffect::Allow);
        assert_eq!(r.matched, Some(session_allow.id));

        let tie_ask = policy(
            PolicyScope::Session(c.session_id),
            CategoryFilter::Any,
            TargetFilter::Any,
            PolicyEffect::Ask,
        );
        let r = resolve_policies(&[session_allow, tie_ask.clone()], &c, test_epoch());
        assert_eq!(r.effect, PolicyEffect::Ask);
        assert_eq!(r.matched, Some(tie_ask.id));
    }

    #[test]
    fn expired_policies_never_match() {
        let c = ctx();
        let mut p = policy(
            PolicyScope::Global,
            CategoryFilter::Any,
            TargetFilter::Any,
            PolicyEffect::Allow,
        );
        p.expires_at = Some(test_epoch() + Duration::minutes(5));
        assert!(p.applies_to(&c, test_epoch()));
        assert!(!p.applies_to(&c, test_epoch() + Duration::minutes(5)));
        assert!(!p.applies_to(&c, test_epoch() + Duration::hours(1)));
        let r = resolve_policies(&[p], &c, test_epoch() + Duration::hours(1));
        assert_eq!(r.effect, PolicyEffect::Ask);
    }

    #[test]
    fn scope_and_target_must_match() {
        let c = ctx();
        let other_session = policy(
            PolicyScope::Session(SessionId::new()),
            CategoryFilter::Any,
            TargetFilter::Any,
            PolicyEffect::Allow,
        );
        assert!(!other_session.applies_to(&c, test_epoch()));
        let wrong_cmd = policy(
            PolicyScope::Global,
            CategoryFilter::Any,
            TargetFilter::Command("cargo test --release".into()),
            PolicyEffect::Allow,
        );
        assert!(!wrong_cmd.applies_to(&c, test_epoch()));
        let wrong_cat = policy(
            PolicyScope::Global,
            CategoryFilter::Only(PermissionCategory::NetworkAccess),
            TargetFilter::Any,
            PolicyEffect::Allow,
        );
        assert!(!wrong_cat.applies_to(&c, test_epoch()));
        let tool = policy(
            PolicyScope::Project(c.project_id),
            CategoryFilter::Any,
            TargetFilter::Tool(ToolId::new("shell.exec").unwrap()),
            PolicyEffect::Allow,
        );
        assert!(tool.applies_to(&c, test_epoch()));
    }

    #[test]
    fn baseline_risk_is_defined_for_all() {
        for c in PermissionCategory::ALL {
            let _ = c.baseline_risk();
        }
        assert!(PermissionCategory::CredentialAccess.baseline_risk() > RiskLevel::High);
        assert_eq!(
            PermissionCategory::FilesystemRead.baseline_risk(),
            RiskLevel::Low
        );
    }

    #[test]
    fn policy_serde_roundtrip() {
        let p = policy(
            PolicyScope::Workspace(WorkspaceId::new()),
            CategoryFilter::Only(PermissionCategory::GitMutation),
            TargetFilter::Command("git push".into()),
            PolicyEffect::Ask,
        );
        let j = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<PermissionPolicy>(&j).unwrap(), p);
    }
}
