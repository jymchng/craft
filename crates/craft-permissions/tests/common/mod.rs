//! Shared fixtures for the integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, OnceLock};

use chrono::{DateTime, Duration, Utc};
use craft_domain::authz::AccessLevel;
use craft_domain::clock::{ManualClock, test_epoch};
use craft_domain::entities::{
    ApprovalRule, Approver, CategoryFilter, PermissionCategory, PermissionPolicy, PolicyEffect,
    PolicyScope, TargetFilter,
};
use craft_domain::ids::{
    PolicyId, ProjectId, RuntimeId, SessionId, ToolExecutionId, TurnId, UserId, WorkspaceId,
};
use craft_domain::names::{AgentId, ToolId};
use craft_observability::Redactor;
use craft_permissions::matcher::{PatternKind, TargetPattern};
use craft_permissions::{
    AuthContext, BrokerConfig, InMemoryApprovalSink, InMemoryAuditSink, InMemoryPolicyStore,
    PermissionBroker, PermissionRequest, PolicyEngine, PolicyRule, RequestScope, Target,
};

pub fn now() -> DateTime<Utc> {
    test_epoch()
}

pub fn scope() -> RequestScope {
    RequestScope {
        session_id: SessionId::new(),
        project_id: ProjectId::new(),
        workspace_id: WorkspaceId::new(),
        agent: Some(AgentId::new("coder").unwrap()),
    }
}

static SHARED_REDACTOR: OnceLock<Arc<Redactor>> = OnceLock::new();

/// A process-wide redactor (building one compiles many regexes, which is slow
/// in debug builds). Do not register secrets on it; use [`fresh_redactor`].
pub fn redactor() -> Arc<Redactor> {
    SHARED_REDACTOR
        .get_or_init(|| Arc::new(Redactor::new().unwrap()))
        .clone()
}

/// A private redactor, for tests that register literal secrets.
pub fn fresh_redactor() -> Arc<Redactor> {
    Arc::new(Redactor::new().unwrap())
}

pub fn engine(default: PolicyEffect) -> PolicyEngine {
    PolicyEngine::new(default, redactor())
}

pub fn rule(
    scope: PolicyScope,
    category: CategoryFilter,
    target: TargetFilter,
    effect: PolicyEffect,
    pattern: Option<(PatternKind, &str)>,
) -> PolicyRule {
    PolicyRule {
        policy: PermissionPolicy {
            id: PolicyId::new(),
            scope,
            category,
            target,
            effect,
            expires_at: None,
            reason: None,
            created_by: UserId::new(),
            created_at: now(),
        },
        pattern: pattern.map(|(k, s)| TargetPattern::parse(k, s).unwrap()),
    }
}

/// A rule for `category` at `scope` with a pattern.
pub fn pat_rule(
    scope: PolicyScope,
    category: PermissionCategory,
    effect: PolicyEffect,
    kind: PatternKind,
    pattern: &str,
) -> PolicyRule {
    rule(
        scope,
        CategoryFilter::Only(category),
        TargetFilter::Any,
        effect,
        Some((kind, pattern)),
    )
}

pub fn shell(scope: &RequestScope, line: &str) -> PermissionRequest {
    PermissionRequest::new(scope.clone(), PermissionCategory::ShellExecution)
        .with_tool(ToolId::new("shell.exec").unwrap())
        .with_target(Target::Command(line.to_owned()))
}

pub fn path_req(
    scope: &RequestScope,
    category: PermissionCategory,
    path: &str,
) -> PermissionRequest {
    PermissionRequest::new(scope.clone(), category)
        .with_tool(ToolId::new("fs.write").unwrap())
        .with_target(Target::Path(path.to_owned()))
        .with_workspace_root("/ws")
}

pub fn net(scope: &RequestScope, url: &str) -> PermissionRequest {
    PermissionRequest::new(scope.clone(), PermissionCategory::NetworkAccess)
        .with_tool(ToolId::new("http.fetch").unwrap())
        .with_target(Target::Network(url.to_owned()))
}

pub fn ctx() -> AuthContext {
    AuthContext::new(
        TurnId::new(),
        RuntimeId::new(),
        AgentId::new("coder").unwrap(),
    )
}

pub fn ctx_with_execution() -> AuthContext {
    let mut c = ctx();
    c.tool_execution_id = Some(ToolExecutionId::new());
    c
}

pub fn ctx_with_rule(rule: ApprovalRule) -> AuthContext {
    let mut c = ctx();
    c.approval_rule = rule;
    c
}

pub fn approver(level: AccessLevel) -> Approver {
    Approver {
        user_id: UserId::new(),
        access_level: level,
        client_id: None,
    }
}

pub struct Harness {
    pub broker: Arc<PermissionBroker>,
    pub sink: Arc<InMemoryApprovalSink>,
    pub policies: Arc<InMemoryPolicyStore>,
    pub audit: Arc<InMemoryAuditSink>,
    pub clock: Arc<ManualClock>,
}

pub fn harness(rules: Vec<PolicyRule>) -> Harness {
    harness_with(
        rules,
        BrokerConfig {
            poll_interval: std::time::Duration::from_millis(10),
            ..BrokerConfig::default()
        },
    )
}

pub fn harness_with(rules: Vec<PolicyRule>, config: BrokerConfig) -> Harness {
    let sink = Arc::new(InMemoryApprovalSink::new());
    let policies = Arc::new(InMemoryPolicyStore::with_rules(rules));
    let audit = Arc::new(InMemoryAuditSink::new());
    let clock = Arc::new(ManualClock::at_epoch());
    let broker = Arc::new(PermissionBroker::new(
        sink.clone(),
        policies.clone(),
        audit.clone(),
        clock.clone(),
        redactor(),
        config,
    ));
    Harness {
        broker,
        sink,
        policies,
        audit,
        clock,
    }
}

pub fn minutes(n: i64) -> Duration {
    Duration::minutes(n)
}
