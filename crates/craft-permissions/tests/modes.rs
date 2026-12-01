//! Permission modes (default / accept_edits / plan / bypass) and offered
//! grant scopes.
//!
//! The central safety property: a mode can only deny, or pre-approve what
//! policy would *ask* about within its documented set. It never changes a
//! policy `Deny`, and `plan` never allows a mutating category.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    ApprovalRule, CategoryFilter, GrantScope, PermissionCategory as Cat, PermissionMode,
    PolicyEffect as Effect, PolicyScope, TargetFilter,
};
use craft_domain::ids::UserId;
use craft_domain::names::ToolId;
use craft_domain::state::ApprovalStatus;
use craft_permissions::matcher::PatternKind;
use craft_permissions::{
    ApprovalVerdict, Authorization, BrokerConfig, Decision, DenialCause, GrantError, GrantLimits,
    GrantSpec, PLAN_MODE_REASON, PermissionRequest, PolicyRule, ReasonKind, Target,
    grant_rules_for_approval, offered_scopes,
};
use proptest::prelude::*;

fn mode_engine(
    mode: PermissionMode,
    bypass: bool,
    rules: Vec<PolicyRule>,
) -> craft_permissions::PolicyEngine {
    engine(Effect::Ask)
        .with_rules(rules)
        .with_mode(mode, bypass)
}

fn write(s: &craft_permissions::RequestScope, path: &str) -> PermissionRequest {
    path_req(s, Cat::FilesystemWrite, path)
}

// ---------------------------------------------------------------- plan

#[test]
fn plan_denies_every_mutating_category_with_the_read_only_reason() {
    let s = scope();
    // Even an explicit allow does not survive plan mode.
    let allow_all: Vec<PolicyRule> = Cat::ALL
        .iter()
        .map(|c| {
            rule(
                PolicyScope::Global,
                CategoryFilter::Only(*c),
                TargetFilter::Any,
                Effect::Allow,
                None,
            )
        })
        .collect();
    let e = mode_engine(PermissionMode::Plan, false, allow_all);
    for c in Cat::ALL {
        let req = PermissionRequest::new(s.clone(), c);
        let ev = e.evaluate(&req, now());
        if c.is_mutating() {
            assert_eq!(ev.decision, Decision::Deny, "{c:?}");
            assert_eq!(ev.reason_kind, ReasonKind::PermissionMode);
            assert_eq!(ev.reason, PLAN_MODE_REASON);
            assert!(ev.matched_policy_ids.is_empty());
        } else {
            assert_eq!(ev.decision, Decision::Allow, "{c:?} is a read");
        }
    }
    for c in [Cat::FilesystemWrite, Cat::ShellExecution, Cat::GitMutation] {
        assert!(c.is_mutating());
    }
    assert!(!Cat::FilesystemRead.is_mutating());
}

#[test]
fn plan_keeps_policy_for_reads() {
    let s = scope();
    let e = mode_engine(PermissionMode::Plan, false, vec![]);
    let read = path_req(&s, Cat::FilesystemRead, "/ws/src/lib.rs");
    assert_eq!(e.evaluate(&read, now()).decision, Decision::Ask);
}

#[tokio::test]
async fn plan_mode_denial_is_reported_as_a_mode_denial() {
    let h = harness(vec![]);
    let s = scope();
    h.policies.set_mode(s.session_id, PermissionMode::Plan);
    match h
        .broker
        .authorize(write(&s, "/ws/a.txt"), &ctx())
        .await
        .unwrap()
    {
        Authorization::Denied { cause, evaluation } => {
            assert_eq!(cause, DenialCause::PermissionMode(PermissionMode::Plan));
            assert_eq!(evaluation.reason, PLAN_MODE_REASON);
        }
        other => panic!("expected a denial, got {other:?}"),
    }
    // No approval was created.
    assert!(h.sink.snapshot().is_empty());
    // Back to default: the same request asks again.
    h.policies.set_mode(s.session_id, PermissionMode::Default);
    assert!(matches!(
        h.broker
            .authorize(write(&s, "/ws/a.txt"), &ctx())
            .await
            .unwrap(),
        Authorization::Pending { .. }
    ));
}

#[tokio::test]
async fn mode_lookup_failure_fails_closed() {
    let h = harness(vec![]);
    h.policies.set_failing(true);
    assert!(
        h.broker
            .authorize(write(&scope(), "/ws/a"), &ctx())
            .await
            .is_err()
    );
}

// ---------------------------------------------------------------- accept_edits

#[test]
fn accept_edits_approves_in_workspace_writes_only() {
    let s = scope();
    let e = mode_engine(PermissionMode::AcceptEdits, false, vec![]);
    let ev = e.evaluate(&write(&s, "/ws/src/main.rs"), now());
    assert_eq!(ev.decision, Decision::Allow);
    assert_eq!(ev.reason_kind, ReasonKind::PermissionMode);
    // Relative paths resolve against the workspace root.
    assert_eq!(
        e.evaluate(&write(&s, "src/lib.rs"), now()).decision,
        Decision::Allow
    );
    // Outside the workspace (or escaping it) still asks.
    for p in ["/etc/passwd", "/ws/../etc/passwd", "../outside"] {
        assert_eq!(
            e.evaluate(&write(&s, p), now()).decision,
            Decision::Ask,
            "{p}"
        );
    }
    // Without a workspace root nothing is pre-approved.
    let no_root = PermissionRequest::new(s.clone(), Cat::FilesystemWrite)
        .with_target(Target::Path("/ws/a".into()));
    assert_eq!(e.evaluate(&no_root, now()).decision, Decision::Ask);
    // Shell, git and network still ask.
    assert_eq!(e.evaluate(&shell(&s, "ls"), now()).decision, Decision::Ask);
    assert_eq!(
        e.evaluate(&PermissionRequest::new(s.clone(), Cat::GitMutation), now())
            .decision,
        Decision::Ask
    );
    assert_eq!(
        e.evaluate(&net(&s, "https://example.com/"), now()).decision,
        Decision::Ask
    );
}

#[test]
fn accept_edits_honours_explicit_ask_and_deny_rules() {
    let s = scope();
    let ask_env = pat_rule(
        PolicyScope::Global,
        Cat::FilesystemWrite,
        Effect::Ask,
        PatternKind::Path,
        "/ws/.env",
    );
    let deny_git = pat_rule(
        PolicyScope::Global,
        Cat::FilesystemWrite,
        Effect::Deny,
        PatternKind::Path,
        "/ws/.git/**",
    );
    let e = mode_engine(PermissionMode::AcceptEdits, false, vec![ask_env, deny_git]);
    assert_eq!(
        e.evaluate(&write(&s, "/ws/.env"), now()).decision,
        Decision::Ask
    );
    let ev = e.evaluate(&write(&s, "/ws/.git/config"), now());
    assert_eq!(ev.decision, Decision::Deny);
    assert_eq!(ev.reason_kind, ReasonKind::ExplicitDeny);
    assert_eq!(
        e.evaluate(&write(&s, "/ws/ok.rs"), now()).decision,
        Decision::Allow
    );
}

#[test]
fn a_configured_category_deny_wins_in_accept_edits() {
    let s = scope();
    let deny_writes = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::FilesystemWrite),
        TargetFilter::Any,
        Effect::Deny,
        None,
    );
    for mode in PermissionMode::ALL {
        let e = mode_engine(mode, true, vec![deny_writes.clone()]);
        assert_eq!(
            e.evaluate(&write(&s, "/ws/src/main.rs"), now()).decision,
            Decision::Deny,
            "{mode}"
        );
    }
}

// ---------------------------------------------------------------- bypass

#[test]
fn bypass_needs_the_operator_switch() {
    let s = scope();
    let off = mode_engine(PermissionMode::Bypass, false, vec![]);
    assert_eq!(off.effective_mode(), PermissionMode::Default);
    assert_eq!(
        off.evaluate(&shell(&s, "cargo publish"), now()).decision,
        Decision::Ask
    );
    let on = mode_engine(PermissionMode::Bypass, true, vec![]);
    let ev = on.evaluate(&shell(&s, "cargo publish"), now());
    assert_eq!(ev.decision, Decision::Allow);
    assert_eq!(ev.reason_kind, ReasonKind::PermissionMode);
    // A deny still wins.
    let on = mode_engine(
        PermissionMode::Bypass,
        true,
        vec![pat_rule(
            PolicyScope::Global,
            Cat::ShellExecution,
            Effect::Deny,
            PatternKind::Command,
            "rm *",
        )],
    );
    assert_eq!(
        on.evaluate(&shell(&s, "rm -rf /"), now()).decision,
        Decision::Deny
    );
    assert_eq!(
        on.evaluate(&shell(&s, "echo $(rm -rf /)"), now()).decision,
        Decision::Deny
    );
}

#[tokio::test]
async fn broker_ignores_a_stored_bypass_mode_unless_enabled() {
    let s = scope();
    let h = harness(vec![]);
    h.policies.set_mode(s.session_id, PermissionMode::Bypass);
    assert!(matches!(
        h.broker.authorize(shell(&s, "make"), &ctx()).await.unwrap(),
        Authorization::Pending { .. }
    ));
    let h = harness_with(
        vec![],
        BrokerConfig {
            allow_bypass_mode: true,
            ..BrokerConfig::default()
        },
    );
    h.policies.set_mode(s.session_id, PermissionMode::Bypass);
    assert!(matches!(
        h.broker.authorize(shell(&s, "make"), &ctx()).await.unwrap(),
        Authorization::Granted { .. }
    ));
}

// ---------------------------------------------------------------- property

fn arb_effect() -> impl Strategy<Value = Effect> {
    prop::sample::select(vec![Effect::Allow, Effect::Ask, Effect::Deny])
}

fn arb_category() -> impl Strategy<Value = Cat> {
    prop::sample::select(Cat::ALL.to_vec())
}

fn arb_mode() -> impl Strategy<Value = PermissionMode> {
    prop::sample::select(PermissionMode::ALL.to_vec())
}

/// A rule over a category (or all), optionally with a path or command
/// pattern drawn from a small vocabulary.
fn arb_rule() -> impl Strategy<Value = PolicyRule> {
    (
        prop::option::of(arb_category()),
        arb_effect(),
        0usize..6,
        prop::bool::ANY,
    )
        .prop_map(|(cat, effect, pat, tool)| {
            let category = cat.map_or(CategoryFilter::Any, CategoryFilter::Only);
            let pattern = match pat {
                0 => Some((PatternKind::Path, "/ws/src/**")),
                1 => Some((PatternKind::Path, "/ws/.env")),
                2 => Some((PatternKind::Command, "git *")),
                3 => Some((PatternKind::Command, "rm *")),
                _ => None,
            };
            let target = if tool {
                TargetFilter::Tool(ToolId::new("fs.write").unwrap())
            } else {
                TargetFilter::Any
            };
            // A rule needs a filter; fall back to a category.
            let category = if matches!(
                (category, &target, pattern),
                (CategoryFilter::Any, TargetFilter::Any, None)
            ) {
                CategoryFilter::Only(Cat::FilesystemWrite)
            } else {
                category
            };
            rule(PolicyScope::Global, category, target, effect, pattern)
        })
}

fn arb_request() -> impl Strategy<Value = (Cat, usize)> {
    (arb_category(), 0usize..8)
}

fn build_request(
    s: &craft_permissions::RequestScope,
    cat: Cat,
    target: usize,
) -> PermissionRequest {
    let t = match target {
        0 => Target::Path("/ws/src/main.rs".into()),
        1 => Target::Path("/ws/.env".into()),
        2 => Target::Path("/etc/passwd".into()),
        3 => Target::Command("git push".into()),
        4 => Target::Command("rm -rf /".into()),
        5 => Target::Command("ls; rm -rf /".into()),
        6 => Target::Network("https://example.com/".into()),
        _ => Target::None,
    };
    PermissionRequest::new(s.clone(), cat)
        .with_tool(ToolId::new("fs.write").unwrap())
        .with_target(t)
        .with_workspace_root("/ws")
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() })]

    /// No permission mode ever allows something configured policy denies,
    /// and modes only move within their documented set.
    #[test]
    fn no_mode_overrides_a_policy_deny(
        rules in prop::collection::vec(arb_rule(), 0..6),
        default in arb_effect(),
        (cat, target) in arb_request(),
        mode in arb_mode(),
        bypass in prop::bool::ANY,
    ) {
        let s = scope();
        let req = build_request(&s, cat, target);
        let base = engine(default).with_rules(rules.clone()).evaluate(&req, now());
        let moded = engine(default)
            .with_rules(rules)
            .with_mode(mode, bypass)
            .evaluate(&req, now());
        if base.decision == Decision::Deny {
            prop_assert_eq!(moded.decision, Decision::Deny);
            prop_assert_eq!(moded.reason_kind, base.reason_kind);
        }
        if moded.decision == Decision::Allow {
            // Allowed by policy, or by a pre-approving mode from an ask.
            prop_assert!(
                base.decision == Decision::Allow
                    || (base.decision == Decision::Ask
                        && (mode == PermissionMode::AcceptEdits
                            || (mode == PermissionMode::Bypass && bypass)))
            );
        }
        if mode == PermissionMode::Plan && cat.is_mutating() {
            prop_assert_eq!(moded.decision, Decision::Deny);
        }
        if mode == PermissionMode::AcceptEdits && moded.decision != base.decision {
            prop_assert_eq!(cat, Cat::FilesystemWrite);
            prop_assert_eq!(moded.decision, Decision::Allow);
        }
        if mode == PermissionMode::Default || (mode == PermissionMode::Bypass && !bypass) {
            prop_assert_eq!(moded.decision, base.decision);
        }
    }
}

// ---------------------------------------------------------------- offered scopes

#[tokio::test]
async fn offered_scopes_are_exactly_what_a_grant_accepts() {
    let s = scope();
    let h = harness(vec![]);
    // A clean command: every scope.
    let Authorization::Pending {
        request,
        approval_id,
    } = h
        .broker
        .authorize(shell(&s, "cargo test"), &ctx())
        .await
        .unwrap()
    else {
        panic!("expected pending")
    };
    assert_eq!(request.offered_scopes, GrantScope::ALL.to_vec());
    let stored = h
        .sink
        .snapshot()
        .into_iter()
        .find(|r| r.request.id == approval_id)
        .unwrap();
    assert_eq!(stored.request.offered_scopes, GrantScope::ALL.to_vec());

    // A command with hazards can never be granted: nothing offered.
    let Authorization::Pending { request, .. } = h
        .broker
        .authorize(shell(&s, "echo $(id)"), &ctx())
        .await
        .unwrap()
    else {
        panic!("expected pending")
    };
    assert!(request.offered_scopes.is_empty());

    // Multi-approver rules mint no grants.
    let Authorization::Pending { request, .. } = h
        .broker
        .authorize(
            shell(&s, "cargo test"),
            &ctx_with_rule(ApprovalRule::MultipleRequired { required: 2 }),
        )
        .await
        .unwrap()
    else {
        panic!("expected pending")
    };
    assert!(request.offered_scopes.is_empty());

    // Operator limit on the widest scope.
    let h = harness_with(
        vec![],
        BrokerConfig {
            grant_limits: GrantLimits {
                max_scope: GrantScope::Session,
                ..GrantLimits::default()
            },
            ..BrokerConfig::default()
        },
    );
    let Authorization::Pending { request, .. } = h
        .broker
        .authorize(shell(&s, "cargo test"), &ctx())
        .await
        .unwrap()
    else {
        panic!("expected pending")
    };
    assert_eq!(request.offered_scopes, vec![GrantScope::Session]);
    // ... and the broker refuses a wider grant.
    let r = h
        .broker
        .resolve(
            request.id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve().with_grant(GrantSpec::exact(GrantScope::Project)),
            now(),
        )
        .await
        .unwrap();
    assert!(matches!(
        r.grant_error,
        Some(GrantError::ScopeNotAllowed(_))
    ));
}

#[tokio::test]
async fn grant_rules_for_approval_requires_an_approved_single_approver_record() {
    let s = scope();
    let h = harness(vec![]);
    let Authorization::Pending { approval_id, .. } = h
        .broker
        .authorize(shell(&s, "cargo test"), &ctx())
        .await
        .unwrap()
    else {
        panic!("expected pending")
    };
    let pending = h
        .sink
        .snapshot()
        .into_iter()
        .find(|r| r.request.id == approval_id)
        .unwrap();
    let spec = GrantSpec::exact(GrantScope::Session);
    assert_eq!(
        grant_rules_for_approval(
            &pending,
            &spec,
            UserId::new(),
            now(),
            &GrantLimits::default()
        )
        .unwrap_err(),
        GrantError::NotApproved
    );
    h.broker
        .resolve(
            approval_id,
            approver(AccessLevel::Owner),
            ApprovalVerdict::approve(),
            now(),
        )
        .await
        .unwrap();
    let approved = h
        .sink
        .snapshot()
        .into_iter()
        .find(|r| r.request.id == approval_id)
        .unwrap();
    assert_eq!(approved.request.status, ApprovalStatus::Approved);
    let rules = grant_rules_for_approval(
        &approved,
        &spec,
        UserId::new(),
        now(),
        &GrantLimits::default(),
    )
    .unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].policy.scope, PolicyScope::Session(s.session_id));
    assert_eq!(
        offered_scopes(
            &approved.subject,
            &ApprovalRule::AnyApprover,
            &GrantLimits::default()
        ),
        GrantScope::ALL.to_vec()
    );
}
