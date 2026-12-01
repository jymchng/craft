//! "Allow for session / workspace / project / command" grants created from an
//! approval decision (PRD §16.3).
//!
//! A grant is an ordinary [`PolicyRule`] with effect `Allow`, so it is
//! evaluated, explained, expired and audited exactly like configured policy.
//! Grants are deliberately hard to over-widen:
//!
//! * they are built from the **recorded approval subject**, never from fresh
//!   model input;
//! * an exact grant reproduces the approved target and nothing else (a
//!   compound command yields one exact rule per sub-command);
//! * a pattern grant must *cover the approved target* and must be anchored
//!   (a literal program name, a narrow path, a specific host);
//! * commands containing constructs the tokenizer refuses (so they could
//!   never be allowed anyway) cannot be granted;
//! * subjects whose raw target contained redacted material cannot be granted;
//! * risk above [`GrantLimits::max_risk`] (default `High`, i.e. no grants for
//!   `Critical` actions such as credential access) is refused.

use chrono::{DateTime, Duration, Utc};
use craft_domain::entities::{
    CategoryFilter, PermissionPolicy, PolicyEffect, PolicyScope, RiskLevel, TargetFilter,
};
use craft_domain::ids::{ApprovalId, PolicyId, UserId};
use serde::{Deserialize, Serialize};

use crate::engine::PolicyRule;
use crate::matcher::{
    CommandPattern, HostPattern, NetTarget, PathPattern, PatternError, TargetPattern, ToolPattern,
    canonical_command, normalize_path, parse_command,
};
use crate::request::Target;
use crate::sink::ApprovalSubject;

/// How widely a grant applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantScope {
    /// Only the approving session.
    Session,
    /// Every session in the workspace.
    Workspace,
    /// Every session in the project.
    Project,
}

/// What a grant allows.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "pattern", rename_all = "snake_case")]
pub enum GrantTarget {
    /// Exactly the approved target.
    Exact,
    /// Everything matching this pattern (must cover the approved target).
    Pattern(String),
}

/// An approver's request to remember a decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GrantSpec {
    /// Scope of the grant.
    pub scope: GrantScope,
    /// Target of the grant.
    pub target: GrantTarget,
    /// Lifetime; `None` means "until the scope ends or the policy is
    /// removed", subject to [`GrantLimits::max_ttl`].
    #[serde(default)]
    pub ttl_seconds: Option<i64>,
}

impl GrantSpec {
    /// Grant exactly the approved target for `scope`.
    #[must_use]
    pub fn exact(scope: GrantScope) -> Self {
        Self {
            scope,
            target: GrantTarget::Exact,
            ttl_seconds: None,
        }
    }

    /// Grant a pattern for `scope`.
    #[must_use]
    pub fn pattern(scope: GrantScope, pattern: impl Into<String>) -> Self {
        Self {
            scope,
            target: GrantTarget::Pattern(pattern.into()),
            ttl_seconds: None,
        }
    }

    /// Limit the grant's lifetime.
    #[must_use]
    pub fn with_ttl(mut self, ttl: Duration) -> Self {
        self.ttl_seconds = Some(ttl.num_seconds());
        self
    }
}

/// Operator limits on grants.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GrantLimits {
    /// Highest risk for which grants may be created.
    pub max_risk: RiskLevel,
    /// Longest allowed lifetime; also applied when the spec has none.
    pub max_ttl: Option<Duration>,
}

impl Default for GrantLimits {
    fn default() -> Self {
        Self {
            max_risk: RiskLevel::High,
            max_ttl: None,
        }
    }
}

/// Why a grant was refused. The approval decision itself still stands.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum GrantError {
    /// The action is too risky to remember.
    #[error("risk level {0:?} exceeds the grantable maximum")]
    RiskTooHigh(RiskLevel),
    /// The target cannot be turned into a safe rule.
    #[error("target cannot be granted: {0}")]
    NotGrantable(String),
    /// The pattern does not match the approved target.
    #[error("pattern does not cover the approved target")]
    PatternDoesNotCover,
    /// The pattern is unanchored or otherwise too broad.
    #[error("pattern is too broad to grant: {0}")]
    PatternTooBroad(String),
    /// The pattern is syntactically invalid.
    #[error(transparent)]
    InvalidPattern(#[from] PatternError),
    /// Requested lifetime is zero, negative or above the limit.
    #[error("invalid grant lifetime")]
    InvalidTtl,
}

fn not_grantable(msg: &str) -> GrantError {
    GrantError::NotGrantable(msg.to_owned())
}

/// Build the policies that implement `spec` for an approved `subject`.
pub fn build_grant_rules(
    subject: &ApprovalSubject,
    spec: &GrantSpec,
    approval_id: ApprovalId,
    approver: UserId,
    now: DateTime<Utc>,
    limits: &GrantLimits,
) -> Result<Vec<PolicyRule>, GrantError> {
    if subject.risk_level > limits.max_risk {
        return Err(GrantError::RiskTooHigh(subject.risk_level));
    }
    let ttl = match (spec.ttl_seconds, limits.max_ttl) {
        (Some(s), max) if s > 0 => {
            let d = Duration::seconds(s);
            if max.is_some_and(|m| d > m) {
                return Err(GrantError::InvalidTtl);
            }
            Some(d)
        }
        (Some(_), _) => return Err(GrantError::InvalidTtl),
        (None, max) => max,
    };
    let expires_at = ttl.map(|d| now + d);
    let target = subject.grantable_target.as_ref().ok_or_else(|| {
        not_grantable("approved target is not recorded (it contained sensitive data)")
    })?;
    let scope = match spec.scope {
        GrantScope::Session => PolicyScope::Session(subject.scope.session_id),
        GrantScope::Workspace => PolicyScope::Workspace(subject.scope.workspace_id),
        GrantScope::Project => PolicyScope::Project(subject.scope.project_id),
    };

    let make = |filter: TargetFilter, pattern: Option<TargetPattern>| PolicyRule {
        policy: PermissionPolicy {
            id: PolicyId::new(),
            scope,
            category: CategoryFilter::Only(subject.category),
            target: filter,
            effect: PolicyEffect::Allow,
            expires_at,
            reason: Some(format!("granted via approval {approval_id}")),
            created_by: approver,
            created_at: now,
        },
        pattern,
    };

    let mut rules = Vec::new();
    match (target, &spec.target) {
        // ---- no target: tool-level grants
        (Target::None, GrantTarget::Exact) => {
            let tool = subject
                .tool_id
                .clone()
                .ok_or_else(|| not_grantable("request has neither a target nor a tool"))?;
            rules.push(make(TargetFilter::Tool(tool), None));
        }
        (Target::None, GrantTarget::Pattern(src)) => {
            let p = ToolPattern::parse(src)?;
            if !p.is_narrow() {
                return Err(GrantError::PatternTooBroad("tool pattern `*`".into()));
            }
            let tool = subject
                .tool_id
                .as_ref()
                .ok_or_else(|| not_grantable("request has no tool"))?;
            if !p.matches(tool.as_str()) {
                return Err(GrantError::PatternDoesNotCover);
            }
            rules.push(make(TargetFilter::Any, Some(TargetPattern::Tool(p))));
        }
        // ---- commands
        (Target::Command(line), grant) => {
            let parsed = parse_command(line);
            if !parsed.is_clean() {
                return Err(not_grantable(
                    "command uses shell constructs that can never be auto-allowed",
                ));
            }
            let segments: Vec<_> = parsed.direct_segments().collect();
            if segments.is_empty() {
                return Err(not_grantable("no command"));
            }
            match grant {
                GrantTarget::Exact => {
                    let mut seen = Vec::new();
                    for seg in segments {
                        let c = canonical_command(&seg.argv);
                        if !seen.contains(&c) {
                            seen.push(c.clone());
                            rules.push(make(TargetFilter::Command(c), None));
                        }
                    }
                }
                GrantTarget::Pattern(src) => {
                    let p = CommandPattern::parse(src)?;
                    if !p.is_anchored() {
                        return Err(GrantError::PatternTooBroad(
                            "the first word must be a literal program name".into(),
                        ));
                    }
                    if !segments.iter().all(|s| p.matches(&s.argv)) {
                        return Err(GrantError::PatternDoesNotCover);
                    }
                    rules.push(make(TargetFilter::Any, Some(TargetPattern::Command(p))));
                }
            }
        }
        // ---- paths
        (Target::Path(raw), grant) => {
            let root = subject
                .workspace_root
                .as_deref()
                .and_then(|r| normalize_path(r, None).ok());
            let path = normalize_path(raw, root.as_ref())
                .map_err(|e| GrantError::NotGrantable(e.to_string()))?;
            if path.as_str() == "/" {
                return Err(not_grantable("the filesystem root cannot be granted"));
            }
            match grant {
                GrantTarget::Exact => {
                    if path.as_str().contains(['*', '?']) {
                        return Err(not_grantable("path contains glob characters"));
                    }
                    let p = PathPattern::parse(path.as_str())?;
                    rules.push(make(TargetFilter::Any, Some(TargetPattern::Path(p))));
                }
                GrantTarget::Pattern(src) => {
                    let p = PathPattern::parse(src)?;
                    if !p.is_narrow() {
                        return Err(GrantError::PatternTooBroad(
                            "path pattern must be anchored below a named directory".into(),
                        ));
                    }
                    if !p.matches(&path, root.as_ref()) {
                        return Err(GrantError::PatternDoesNotCover);
                    }
                    rules.push(make(TargetFilter::Any, Some(TargetPattern::Path(p))));
                }
            }
        }
        // ---- network
        (Target::Network(raw), grant) => {
            let t = NetTarget::parse(raw).map_err(|e| GrantError::NotGrantable(e.to_string()))?;
            match grant {
                GrantTarget::Exact => {
                    let p = HostPattern::parse(&t.display_origin())?;
                    rules.push(make(TargetFilter::Any, Some(TargetPattern::Network(p))));
                }
                GrantTarget::Pattern(src) => {
                    let p = HostPattern::parse(src)?;
                    if !p.is_host_specific() {
                        return Err(GrantError::PatternTooBroad(
                            "host pattern must name a host".into(),
                        ));
                    }
                    if !p.matches(&t) {
                        return Err(GrantError::PatternDoesNotCover);
                    }
                    rules.push(make(TargetFilter::Any, Some(TargetPattern::Network(p))));
                }
            }
        }
    }
    Ok(rules)
}
