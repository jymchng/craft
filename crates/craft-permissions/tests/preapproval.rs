//! Turn-scoped pre-approvals from skills' `allowed-tools`.
//!
//! A pre-approval replaces only the approval prompt the default policy would
//! cause: deny rules win, explicit ask rules still ask, the permission mode
//! applies afterwards (plan mode blocks mutations), and the pre-approval
//! ends with its turn.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod common;

use common::*;
use craft_domain::entities::{
    CategoryFilter, PermissionCategory as Cat, PermissionMode, PolicyEffect as Effect, PolicyScope,
    TargetFilter,
};
use craft_domain::ids::{TurnId, UserId};
use craft_domain::names::ToolId;
use craft_permissions::matcher::PatternKind;
use std::sync::Arc;

use craft_domain::clock::ManualClock;
use craft_permissions::{
    AuthContext, Authorization, BrokerConfig, Decision, DenialCause, InMemoryApprovalSink,
    InMemoryAuditSink, InMemoryPolicyStore, PermissionBroker, PermissionRequest, PolicyRule,
    PolicyStore, PreApproval, PreApprovalContext, PreApprovalSource, ReasonKind, RequestScope,
    StoreError, Target, pre_approvals_from_allowed_tools,
};

fn skill_pre(scope: &RequestScope, skill: &str, entries: &[&str]) -> Vec<PreApproval> {
    let set = pre_approvals_from_allowed_tools(
        &PreApprovalSource::skill(skill),
        &entries.iter().map(|e| (*e).to_owned()).collect::<Vec<_>>(),
        PreApprovalContext {
            session_id: scope.session_id,
            created_by: UserId::new(),
            now: now(),
        },
    );
    assert!(set.ignored.is_empty(), "{:?}", set.ignored);
    set.approvals
}

fn shell_run(scope: &RequestScope, line: &str) -> PermissionRequest {
    PermissionRequest::new(scope.clone(), Cat::ShellExecution)
        .with_tool(ToolId::new("shell_run").unwrap())
        .with_target(Target::Command(line.to_owned()))
        .with_workspace_root("/ws")
}

fn read(scope: &RequestScope, path: &str) -> PermissionRequest {
    PermissionRequest::new(scope.clone(), Cat::FilesystemRead)
        .with_tool(ToolId::new("fs_read").unwrap())
        .with_target(Target::Path(path.to_owned()))
        .with_workspace_root("/ws")
}

fn edit(scope: &RequestScope, path: &str) -> PermissionRequest {
    PermissionRequest::new(scope.clone(), Cat::FilesystemWrite)
        .with_tool(ToolId::new("fs_edit").unwrap())
        .with_target(Target::Path(path.to_owned()))
        .with_workspace_root("/ws")
}

fn turn_ctx(turn: TurnId) -> AuthContext {
    let mut c = ctx_with_execution();
    c.turn_id = turn;
    c
}

// ---------------------------------------------------------------- engine

#[test]
fn bash_prefix_pre_approves_matching_commands_only() {
    let s = scope();
    let e =
        engine(Effect::Ask).with_pre_approvals(skill_pre(&s, "git-helper", &["Bash(git add:*)"]));
    let ok = e.evaluate(&shell_run(&s, "git add src/lib.rs"), now());
    assert_eq!(ok.decision, Decision::Allow);
    assert_eq!(ok.reason_kind, ReasonKind::SkillPreApproval);
    assert_eq!(ok.reason_code(), "SkillPreApproval(git-helper)");
    assert!(ok.reason.contains("skill `git-helper`"), "{}", ok.reason);
    assert!(ok.reason.contains("Bash(git add:*)"), "{}", ok.reason);
    assert_eq!(ok.pre_approved_by, [PreApprovalSource::skill("git-helper")]);
    assert_eq!(ok.matched_policy_ids.len(), 1);

    // `git add` alone matches the prefix pattern.
    assert_eq!(
        e.evaluate(&shell_run(&s, "git add"), now()).decision,
        Decision::Allow
    );
    // Another git command, a compound line and a hazard still ask.
    for line in [
        "git push origin main",
        "git add x; rm -rf /",
        "git add $(cat list)",
        "git addx",
    ] {
        let ev = e.evaluate(&shell_run(&s, line), now());
        assert_eq!(ev.decision, Decision::Ask, "{line}");
        assert!(ev.pre_approved_by.is_empty(), "{line}");
        assert_ne!(ev.reason_kind, ReasonKind::SkillPreApproval, "{line}");
    }
}

#[test]
fn an_unlisted_tool_still_asks() {
    let s = scope();
    let e = engine(Effect::Ask).with_pre_approvals(skill_pre(&s, "reader", &["Read"]));
    assert_eq!(
        e.evaluate(&read(&s, "/ws/src/a.rs"), now()).decision,
        Decision::Allow
    );
    let ev = e.evaluate(&edit(&s, "/ws/src/a.rs"), now());
    assert_eq!(ev.decision, Decision::Ask);
    assert_eq!(ev.reason_kind, ReasonKind::DefaultPolicy);
    assert_eq!(
        e.evaluate(&shell_run(&s, "ls"), now()).decision,
        Decision::Ask
    );
}

#[test]
fn a_pre_approval_never_allows_a_path_outside_the_workspace() {
    let s = scope();
    let e = engine(Effect::Ask).with_pre_approvals(skill_pre(
        &s,
        "reader",
        &["Read", "Read(//etc/**)"],
    ));
    let ev = e.evaluate(&read(&s, "/etc/passwd"), now());
    assert_eq!(ev.decision, Decision::Ask);
    assert_eq!(ev.reason_kind, ReasonKind::OutsideWorkspace);
    assert!(ev.matched_policy_ids.is_empty());
}

#[test]
fn path_specifiers_are_relative_to_the_workspace() {
    let s = scope();
    let e = engine(Effect::Ask).with_pre_approvals(skill_pre(&s, "docs", &["Edit(docs/**)"]));
    assert_eq!(
        e.evaluate(&edit(&s, "/ws/docs/a.md"), now()).decision,
        Decision::Allow
    );
    assert_eq!(
        e.evaluate(&edit(&s, "/ws/src/a.rs"), now()).decision,
        Decision::Ask
    );
}

#[test]
fn deny_rules_win() {
    let s = scope();
    let deny = pat_rule(
        PolicyScope::Global,
        Cat::ShellExecution,
        Effect::Deny,
        PatternKind::Command,
        "git add secrets *",
    );
    let e = engine(Effect::Ask)
        .with_rules(vec![deny])
        .with_pre_approvals(skill_pre(&s, "git-helper", &["Bash"]));
    let ev = e.evaluate(&shell_run(&s, "git add secrets .env"), now());
    assert_eq!(ev.decision, Decision::Deny);
    assert_eq!(ev.reason_kind, ReasonKind::ExplicitDeny);
    assert!(ev.pre_approved_by.is_empty());
    // The rest of the pre-approval still applies.
    assert_eq!(
        e.evaluate(&shell_run(&s, "git status"), now()).decision,
        Decision::Allow
    );
}

#[test]
fn hazards_still_ask_under_a_blanket_bash_pre_approval() {
    let s = scope();
    let e = engine(Effect::Ask).with_pre_approvals(skill_pre(&s, "git-helper", &["Bash"]));
    // A clean line is pre-approved.
    assert_eq!(
        e.evaluate(&shell_run(&s, "git status"), now()).decision,
        Decision::Allow
    );
    // Substitution and redirection are hazards: the call asks, and the
    // skill is not named as the reason.
    for line in ["git add $(cat list)", "git log > /tmp/out.txt"] {
        let ev = e.evaluate(&shell_run(&s, line), now());
        assert_eq!(ev.decision, Decision::Ask, "{line}");
        assert!(!ev.hazards.is_empty(), "{line}");
        assert_eq!(ev.reason_kind, ReasonKind::Hazards, "{line}");
        assert!(ev.pre_approved_by.is_empty(), "{line}");
        assert_ne!(ev.reason_code(), "SkillPreApproval(git-helper)", "{line}");
    }
}

#[test]
fn explicit_ask_rules_still_ask() {
    let s = scope();
    let ask = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::ShellExecution),
        TargetFilter::Any,
        Effect::Ask,
        None,
    );
    let e = engine(Effect::Ask)
        .with_rules(vec![ask])
        .with_pre_approvals(skill_pre(&s, "git-helper", &["Bash"]));
    let ev = e.evaluate(&shell_run(&s, "git status"), now());
    assert_eq!(ev.decision, Decision::Ask);
    assert_eq!(ev.reason_kind, ReasonKind::PolicyAsk);
}

#[test]
fn a_default_deny_is_not_overridden() {
    let s = scope();
    let e = engine(Effect::Deny).with_pre_approvals(skill_pre(&s, "git-helper", &["Bash"]));
    assert_eq!(
        e.evaluate(&shell_run(&s, "git status"), now()).decision,
        Decision::Deny
    );
}

#[test]
fn plan_mode_wins() {
    let s = scope();
    let e = engine(Effect::Ask)
        .with_pre_approvals(skill_pre(&s, "editor", &["Edit", "Read", "Bash"]))
        .with_mode(PermissionMode::Plan, false);
    let ev = e.evaluate(&edit(&s, "/ws/src/a.rs"), now());
    assert_eq!(ev.decision, Decision::Deny);
    assert_eq!(ev.reason_kind, ReasonKind::PermissionMode);
    assert!(ev.pre_approved_by.is_empty());
    assert_eq!(
        e.evaluate(&shell_run(&s, "git status"), now()).decision,
        Decision::Deny
    );
    // Reads stay pre-approved in plan mode.
    assert_eq!(
        e.evaluate(&read(&s, "/ws/a.rs"), now()).decision,
        Decision::Allow
    );
}

#[test]
fn a_pre_approval_for_another_session_does_not_apply() {
    let s = scope();
    let other = scope();
    let e = engine(Effect::Ask).with_pre_approvals(skill_pre(&other, "reader", &["Read"]));
    assert_eq!(
        e.evaluate(&read(&s, "/ws/a.rs"), now()).decision,
        Decision::Ask
    );
}

// ---------------------------------------------------------------- broker

#[tokio::test]
async fn a_pre_approved_tool_runs_with_no_approval_created() {
    let h = harness(vec![]);
    let s = scope();
    let turn = TurnId::new();
    h.policies.set_pre_approvals(
        s.session_id,
        turn,
        skill_pre(&s, "git-helper", &["Bash(git add:*)"]),
    );
    let auth = h
        .broker
        .authorize(shell_run(&s, "git add a.txt"), &turn_ctx(turn))
        .await
        .unwrap();
    let Authorization::Granted { evaluation, .. } = auth else {
        panic!("pre-approved: {auth:?}");
    };
    assert_eq!(evaluation.reason_kind, ReasonKind::SkillPreApproval);
    assert!(h.sink.snapshot().is_empty(), "no approval was created");
    // The audit trail names the pre-approval as the deciding policy.
    let records = h.audit.records();
    assert_eq!(
        records.last().unwrap().matched_policy_ids,
        evaluation.matched_policy_ids
    );

    // An unlisted command still asks.
    let auth = h
        .broker
        .authorize(shell_run(&s, "git push"), &turn_ctx(turn))
        .await
        .unwrap();
    assert!(matches!(auth, Authorization::Pending { .. }), "{auth:?}");
    assert_eq!(h.sink.snapshot().len(), 1);
}

#[tokio::test]
async fn the_pre_approval_ends_with_the_turn() {
    let h = harness(vec![]);
    let s = scope();
    let turn = TurnId::new();
    h.policies
        .set_pre_approvals(s.session_id, turn, skill_pre(&s, "reader", &["Read"]));
    let granted = h
        .broker
        .authorize(read(&s, "/ws/a.rs"), &turn_ctx(turn))
        .await
        .unwrap();
    assert!(matches!(granted, Authorization::Granted { .. }));

    // The next turn of the same session has no pre-approval.
    let next = TurnId::new();
    let asks = h
        .broker
        .authorize(read(&s, "/ws/a.rs"), &turn_ctx(next))
        .await
        .unwrap();
    assert!(matches!(asks, Authorization::Pending { .. }), "{asks:?}");

    // Once the turn ended, its own requests ask again.
    h.policies.end_turn(s.session_id, turn);
    let asks = h
        .broker
        .authorize(read(&s, "/ws/b.rs"), &turn_ctx(turn))
        .await
        .unwrap();
    assert!(matches!(asks, Authorization::Pending { .. }), "{asks:?}");
}

#[tokio::test]
async fn plan_mode_wins_in_the_broker() {
    let h = harness(vec![]);
    let s = scope();
    let turn = TurnId::new();
    h.policies.set_mode(s.session_id, PermissionMode::Plan);
    h.policies
        .set_pre_approvals(s.session_id, turn, skill_pre(&s, "editor", &["Edit"]));
    let auth = h
        .broker
        .authorize(edit(&s, "/ws/a.rs"), &turn_ctx(turn))
        .await
        .unwrap();
    let Authorization::Denied { cause, .. } = auth else {
        panic!("plan mode denies: {auth:?}");
    };
    assert_eq!(cause, DenialCause::PermissionMode(PermissionMode::Plan));
    assert!(h.sink.snapshot().is_empty());
}

/// A store whose pre-approvals cannot be read.
#[derive(Debug, Default)]
struct BrokenPreApprovals(InMemoryPolicyStore);

#[async_trait::async_trait]
impl PolicyStore for BrokenPreApprovals {
    async fn rules_for(&self, scope: &RequestScope) -> Result<Vec<PolicyRule>, StoreError> {
        self.0.rules_for(scope).await
    }
    async fn add_rules(&self, rules: Vec<PolicyRule>) -> Result<(), StoreError> {
        self.0.add_rules(rules).await
    }
    async fn pre_approvals(
        &self,
        _scope: &RequestScope,
        _turn: TurnId,
    ) -> Result<Vec<PreApproval>, StoreError> {
        Err(StoreError("unavailable".into()))
    }
}

#[tokio::test]
async fn an_unreadable_pre_approval_set_asks() {
    let broker = PermissionBroker::new(
        Arc::new(InMemoryApprovalSink::new()),
        Arc::new(BrokenPreApprovals::default()),
        Arc::new(InMemoryAuditSink::new()),
        Arc::new(ManualClock::at_epoch()),
        redactor(),
        BrokerConfig::default(),
    );
    let s = scope();
    let auth = broker
        .authorize(read(&s, "/ws/a.rs"), &turn_ctx(TurnId::new()))
        .await
        .unwrap();
    assert!(matches!(auth, Authorization::Pending { .. }), "{auth:?}");
}
