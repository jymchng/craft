//! Policy engine behaviour: precedence, scopes, expiry, command/path/network
//! matching, explanation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::Duration;
use common::*;
use craft_domain::entities::{
    CategoryFilter, PermissionCategory as Cat, PolicyEffect as Effect, PolicyScope, RiskLevel,
    TargetFilter,
};
use craft_domain::ids::{ProjectId, SessionId, WorkspaceId};
use craft_domain::names::ToolId;
use craft_permissions::matcher::{Hazard, PatternKind};
use craft_permissions::{Decision, PermissionRequest, PolicyEngine, ReasonKind, Target};

fn shell_rule(scope: PolicyScope, effect: Effect, pattern: &str) -> craft_permissions::PolicyRule {
    pat_rule(
        scope,
        Cat::ShellExecution,
        effect,
        PatternKind::Command,
        pattern,
    )
}

fn decide(engine: &PolicyEngine, req: &PermissionRequest) -> Decision {
    engine.evaluate(req, now()).decision
}

// ---------------------------------------------------------------- precedence

#[test]
fn precedence_matrix_matches_oracle() {
    // Every ordered pair of (scope, effect) policies, all unconditional on the
    // target, compared with an independent oracle of the documented rules.
    let s = scope();
    let scopes = |s: &craft_permissions::RequestScope| {
        [
            PolicyScope::Global,
            PolicyScope::Project(s.project_id),
            PolicyScope::Workspace(s.workspace_id),
            PolicyScope::Session(s.session_id),
        ]
    };
    let effects = [Effect::Allow, Effect::Ask, Effect::Deny];
    let spec = |p: &PolicyScope| p.specificity();
    let req = shell(&s, "make");
    let mut checked = 0;
    for a_scope in scopes(&s) {
        for a_eff in effects {
            for b_scope in scopes(&s) {
                for b_eff in effects {
                    let rules = vec![
                        rule(a_scope, CategoryFilter::Any, TargetFilter::Any, a_eff, None),
                        rule(b_scope, CategoryFilter::Any, TargetFilter::Any, b_eff, None),
                    ];
                    let got = decide(&engine(Effect::Ask).with_rules(rules), &req);
                    let expected = if a_eff == Effect::Deny || b_eff == Effect::Deny {
                        Decision::Deny
                    } else if spec(&a_scope) > spec(&b_scope) {
                        a_eff.into()
                    } else if spec(&b_scope) > spec(&a_scope) {
                        b_eff.into()
                    } else if a_eff == Effect::Ask || b_eff == Effect::Ask {
                        Decision::Ask
                    } else {
                        Decision::Allow
                    };
                    assert_eq!(
                        got, expected,
                        "{a_scope:?}/{a_eff:?} vs {b_scope:?}/{b_eff:?}"
                    );
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 144);
}

#[test]
fn deny_at_global_scope_beats_session_allow() {
    let s = scope();
    let deny = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::ShellExecution),
        TargetFilter::Any,
        Effect::Deny,
        None,
    );
    let allow = rule(
        PolicyScope::Session(s.session_id),
        CategoryFilter::Any,
        TargetFilter::Any,
        Effect::Allow,
        None,
    );
    let e = engine(Effect::Ask).with_rules(vec![allow, deny.clone()]);
    let ev = e.evaluate(&shell(&s, "ls"), now());
    assert_eq!(ev.decision, Decision::Deny);
    assert_eq!(ev.matched_policy_id(), Some(deny.policy.id));
    assert_eq!(ev.reason_kind, ReasonKind::ExplicitDeny);
}

#[test]
fn default_policy_is_configurable() {
    let s = scope();
    let req = path_req(&s, Cat::FilesystemRead, "a.txt");
    for (default, want) in [
        (Effect::Ask, Decision::Ask),
        (Effect::Allow, Decision::Allow),
        (Effect::Deny, Decision::Deny),
    ] {
        let ev = engine(default).evaluate(&req, now());
        assert_eq!(ev.decision, want);
        assert_eq!(ev.reason_kind, ReasonKind::DefaultPolicy);
        assert!(ev.matched_policy_ids.is_empty());
    }
}

#[test]
fn scope_specificity_and_isolation() {
    let s = scope();
    let other = scope();
    let req = shell(&s, "make");
    let project_allow = rule(
        PolicyScope::Project(s.project_id),
        CategoryFilter::Any,
        TargetFilter::Any,
        Effect::Allow,
        None,
    );
    let session_ask = rule(
        PolicyScope::Session(s.session_id),
        CategoryFilter::Any,
        TargetFilter::Any,
        Effect::Ask,
        None,
    );
    let e = engine(Effect::Allow).with_rules(vec![project_allow.clone(), session_ask.clone()]);
    // More specific session-level Ask beats the project Allow.
    let ev = e.evaluate(&req, now());
    assert_eq!(ev.decision, Decision::Ask);
    assert_eq!(ev.matched_policy_ids, vec![session_ask.policy.id]);
    // Rules for other sessions / projects / workspaces never apply.
    let foreign = vec![
        rule(
            PolicyScope::Session(SessionId::new()),
            CategoryFilter::Any,
            TargetFilter::Any,
            Effect::Deny,
            None,
        ),
        rule(
            PolicyScope::Project(ProjectId::new()),
            CategoryFilter::Any,
            TargetFilter::Any,
            Effect::Deny,
            None,
        ),
        rule(
            PolicyScope::Workspace(WorkspaceId::new()),
            CategoryFilter::Any,
            TargetFilter::Any,
            Effect::Deny,
            None,
        ),
    ];
    let ev = engine(Effect::Ask)
        .with_rules(foreign)
        .evaluate(&req, now());
    assert_eq!(ev.decision, Decision::Ask);
    assert!(ev.matched_policy_ids.is_empty());
    // Same rules, different session: the original session Ask does not leak.
    let ev = e.evaluate(&shell(&other, "make"), now());
    assert_eq!(
        ev.decision,
        Decision::Allow,
        "default allow, no foreign match"
    );
    assert!(ev.matched_policy_ids.is_empty());
}

#[test]
fn category_filter_is_respected() {
    let s = scope();
    let r = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::NetworkAccess),
        TargetFilter::Any,
        Effect::Allow,
        None,
    );
    let e = engine(Effect::Ask).with_rules(vec![r]);
    assert_eq!(decide(&e, &shell(&s, "ls")), Decision::Ask);
    assert_eq!(decide(&e, &net(&s, "https://example.com")), Decision::Allow);
}

#[test]
fn evaluation_order_does_not_depend_on_rule_order() {
    let s = scope();
    let mut rules: Vec<_> = (0..6)
        .map(|i| {
            rule(
                PolicyScope::Session(s.session_id),
                CategoryFilter::Any,
                TargetFilter::Any,
                if i % 2 == 0 {
                    Effect::Allow
                } else {
                    Effect::Ask
                },
                None,
            )
        })
        .collect();
    let req = shell(&s, "make");
    let baseline = engine(Effect::Ask)
        .with_rules(rules.clone())
        .evaluate(&req, now());
    for _ in 0..rules.len() {
        rules.rotate_left(1);
        let ev = engine(Effect::Ask)
            .with_rules(rules.clone())
            .evaluate(&req, now());
        assert_eq!(ev, baseline);
    }
    rules.reverse();
    assert_eq!(
        engine(Effect::Ask).with_rules(rules).evaluate(&req, now()),
        baseline
    );
}

// -------------------------------------------------------------------- expiry

#[test]
fn time_limited_policies_expire_exactly_at_the_boundary() {
    let s = scope();
    let mut allow = rule(
        PolicyScope::Session(s.session_id),
        CategoryFilter::Any,
        TargetFilter::Any,
        Effect::Allow,
        None,
    );
    allow.policy.expires_at = Some(now() + Duration::minutes(5));
    let e = engine(Effect::Ask).with_rules(vec![allow.clone()]);
    let req = shell(&s, "make");

    let ev = e.evaluate(&req, now());
    assert_eq!(ev.decision, Decision::Allow);
    assert_eq!(ev.expires_at, allow.policy.expires_at);

    let just_before = now() + Duration::minutes(5) - Duration::nanoseconds(1);
    assert_eq!(e.evaluate(&req, just_before).decision, Decision::Allow);
    let at = now() + Duration::minutes(5);
    assert_eq!(
        e.evaluate(&req, at).decision,
        Decision::Ask,
        "expired at the boundary"
    );
    assert_eq!(
        e.evaluate(&req, at + Duration::hours(1)).decision,
        Decision::Ask
    );
}

#[test]
fn expired_deny_no_longer_denies_and_earliest_expiry_wins() {
    let s = scope();
    let mut deny = rule(
        PolicyScope::Global,
        CategoryFilter::Any,
        TargetFilter::Any,
        Effect::Deny,
        None,
    );
    deny.policy.expires_at = Some(now() + Duration::minutes(1));
    let e = engine(Effect::Allow).with_rules(vec![deny]);
    assert_eq!(decide(&e, &shell(&s, "ls")), Decision::Deny);
    let later = now() + Duration::minutes(1);
    assert_eq!(
        e.evaluate(&shell(&s, "ls"), later).decision,
        Decision::Allow
    );

    // Compound command: the evaluation expires with the earliest allowing policy.
    let mut a1 = shell_rule(PolicyScope::Session(s.session_id), Effect::Allow, "ls");
    a1.policy.expires_at = Some(now() + Duration::minutes(10));
    let mut a2 = shell_rule(PolicyScope::Session(s.session_id), Effect::Allow, "pwd");
    a2.policy.expires_at = Some(now() + Duration::minutes(3));
    let ev = engine(Effect::Ask)
        .with_rules(vec![a1, a2])
        .evaluate(&shell(&s, "ls && pwd"), now());
    assert_eq!(ev.decision, Decision::Allow);
    assert_eq!(ev.expires_at, Some(now() + Duration::minutes(3)));
}

// ------------------------------------------------------------------- shell

#[test]
fn command_patterns_prefix_and_exact() {
    let s = scope();
    let e = engine(Effect::Ask).with_rules(vec![
        shell_rule(PolicyScope::Global, Effect::Allow, "git status *"),
        shell_rule(PolicyScope::Global, Effect::Allow, "cargo test"),
    ]);
    assert_eq!(decide(&e, &shell(&s, "git status")), Decision::Allow);
    assert_eq!(decide(&e, &shell(&s, "git status -s src")), Decision::Allow);
    assert_eq!(
        decide(&e, &shell(&s, "git   status   '-s'")),
        Decision::Allow
    );
    assert_eq!(decide(&e, &shell(&s, "git push")), Decision::Ask);
    assert_eq!(decide(&e, &shell(&s, "cargo test")), Decision::Allow);
    assert_eq!(
        decide(&e, &shell(&s, "cargo test --release")),
        Decision::Ask
    );
    assert_eq!(decide(&e, &shell(&s, "/usr/bin/git status")), Decision::Ask);
}

#[test]
fn allow_for_ls_never_matches_ls_then_rm() {
    let s = scope();
    let allow_ls = shell_rule(PolicyScope::Global, Effect::Allow, "ls *");
    let e = engine(Effect::Ask).with_rules(vec![allow_ls.clone()]);
    for line in [
        "ls; rm -rf /",
        "ls && rm -rf /",
        "ls || rm -rf /",
        "ls | rm -rf /",
        "ls & rm -rf /",
        "ls\nrm -rf /",
        "ls `rm -rf /`",
        "ls $(rm -rf /)",
        "ls \"$(rm -rf /)\"",
        "ls > /etc/passwd",
        "ls 2> /etc/passwd",
        "ls <<EOF\nEOF",
        "ls <(rm x)",
        "ls $HOME",
        "(ls; rm -rf /)",
        "{ ls; rm -rf /; }",
        "ls; #",
        "ls 'unterminated",
        "ls \\",
    ] {
        let ev = e.evaluate(&shell(&s, line), now());
        assert_ne!(
            ev.decision,
            Decision::Allow,
            "{line:?} must not be auto-allowed"
        );
    }
    // Control: the clean command is allowed.
    assert_eq!(decide(&e, &shell(&s, "ls -la src")), Decision::Allow);
    assert_eq!(decide(&e, &shell(&s, "ls -la src 2>&1")), Decision::Allow);
    // Compound where *both* are allowed is allowed.
    let both = engine(Effect::Ask).with_rules(vec![
        allow_ls,
        shell_rule(PolicyScope::Global, Effect::Allow, "pwd"),
    ]);
    assert_eq!(decide(&both, &shell(&s, "ls -l && pwd")), Decision::Allow);
    assert_eq!(decide(&both, &shell(&s, "ls -l | pwd")), Decision::Allow);
    assert_eq!(
        decide(&both, &shell(&s, "ls -l && pwd && whoami")),
        Decision::Ask
    );
}

#[test]
fn deny_rules_reach_hidden_commands() {
    let s = scope();
    let e = engine(Effect::Allow).with_rules(vec![shell_rule(
        PolicyScope::Global,
        Effect::Deny,
        "rm *",
    )]);
    for line in [
        "rm -rf /",
        "ls; rm -rf /",
        "echo $(rm -rf /)",
        "echo `rm -rf /`",
        "echo \"$(rm -rf /)\"",
        "bash -c 'rm -rf /'",
        "sh -c \"echo a; rm -rf /\"",
        "sudo rm -rf /",
        "sudo -u root rm -rf /",
        "env FOO=1 rm -rf /",
        "FOO=1 rm -rf /",
        "nohup rm -rf / &",
        "if true; then rm -rf /; fi",
        "! rm x",
        "time rm x",
        "xargs rm",
        "timeout 5 rm x",
        "x=$(rm y)",
        "cat <(rm y)",
        "cat | rm y",
        "(rm y)",
    ] {
        let ev = e.evaluate(&shell(&s, line), now());
        assert_eq!(ev.decision, Decision::Deny, "{line:?}: {}", ev.explain());
    }
    // And things that merely mention rm are not denied.
    for line in ["echo rm -rf /", "ls rm", "grep -r 'rm -rf' ."] {
        assert_ne!(decide(&e, &shell(&s, line)), Decision::Deny, "{line:?}");
    }
}

#[test]
fn unparseable_or_hazardous_commands_downgrade_to_ask_even_with_default_allow() {
    let s = scope();
    let e = engine(Effect::Allow);
    assert_eq!(decide(&e, &shell(&s, "ls -la")), Decision::Allow);
    for line in [
        "",
        "   ",
        "echo 'abc",
        "echo \"abc",
        "echo $(abc",
        "echo `abc",
        "echo abc\\",
        "echo $HOME",
        "echo a > b",
        "cat <<EOF",
        "sleep 1 &",
        "FOO=1 ls",
        "eval ls",
        "bash -c ls",
        "echo a\u{0}b",
    ] {
        let ev = e.evaluate(&shell(&s, line), now());
        assert_eq!(ev.decision, Decision::Ask, "{line:?}");
        assert!(
            matches!(
                ev.reason_kind,
                ReasonKind::Hazards | ReasonKind::UnparseableTarget
            ),
            "{line:?}: {:?}",
            ev.reason_kind
        );
        assert!(ev.risk_level >= RiskLevel::High, "{line:?}");
    }
    // Default deny stays deny.
    assert_eq!(
        decide(&engine(Effect::Deny), &shell(&s, "echo $(x)")),
        Decision::Deny
    );
}

#[test]
fn hazards_are_listed_in_the_evaluation() {
    let s = scope();
    let ev = engine(Effect::Allow).evaluate(&shell(&s, "echo $(date) > out"), now());
    assert!(ev.hazards.contains(&Hazard::CommandSubstitution));
    assert!(ev.hazards.contains(&Hazard::Redirection));
    assert!(ev.explain().contains("command substitution"));
}

#[test]
fn exact_command_filter_from_domain_policy_works_per_subcommand() {
    let s = scope();
    let r = rule(
        PolicyScope::Session(s.session_id),
        CategoryFilter::Only(Cat::ShellExecution),
        TargetFilter::Command("cargo test".into()),
        Effect::Allow,
        None,
    );
    let e = engine(Effect::Ask).with_rules(vec![r]);
    assert_eq!(decide(&e, &shell(&s, "cargo test")), Decision::Allow);
    assert_eq!(decide(&e, &shell(&s, "cargo   test")), Decision::Allow);
    assert_eq!(
        decide(&e, &shell(&s, "cargo test -- --nocapture")),
        Decision::Ask
    );
    assert_eq!(decide(&e, &shell(&s, "cargo test; rm x")), Decision::Ask);
    // argv boundaries are respected: one word with a space is not two words.
    assert_eq!(decide(&e, &shell(&s, "cargo 'test x'")), Decision::Ask);
}

#[test]
fn more_specific_scope_beats_pattern_breadth() {
    let s = scope();
    let global_ask = shell_rule(PolicyScope::Global, Effect::Ask, "git push *");
    let session_allow = shell_rule(PolicyScope::Session(s.session_id), Effect::Allow, "git *");
    let e = engine(Effect::Ask).with_rules(vec![global_ask, session_allow]);
    assert_eq!(decide(&e, &shell(&s, "git push origin")), Decision::Allow);
    // Same scope: Ask wins ties.
    let tie = engine(Effect::Ask).with_rules(vec![
        shell_rule(PolicyScope::Global, Effect::Allow, "git *"),
        shell_rule(PolicyScope::Global, Effect::Ask, "git push *"),
    ]);
    assert_eq!(decide(&tie, &shell(&s, "git push origin")), Decision::Ask);
    assert_eq!(decide(&tie, &shell(&s, "git status")), Decision::Allow);
}

// -------------------------------------------------------------------- paths

#[test]
fn path_patterns_and_dotdot() {
    let s = scope();
    let e = engine(Effect::Ask).with_rules(vec![
        pat_rule(
            PolicyScope::Global,
            Cat::FilesystemWrite,
            Effect::Allow,
            PatternKind::Path,
            "src/**",
        ),
        pat_rule(
            PolicyScope::Global,
            Cat::FilesystemWrite,
            Effect::Deny,
            PatternKind::Path,
            "/ws/.git",
        ),
    ]);
    let w = |p: &str| decide(&e, &path_req(&s, Cat::FilesystemWrite, p));
    assert_eq!(w("src/main.rs"), Decision::Allow);
    assert_eq!(w("/ws/src/a/b.rs"), Decision::Allow);
    assert_eq!(w("./src//a.rs"), Decision::Allow);
    assert_eq!(w("src/../secrets/key"), Decision::Ask);
    assert_eq!(w("src/../../etc/passwd"), Decision::Ask);
    assert_eq!(
        w("../ws/src/a.rs"),
        Decision::Allow,
        "normalises back into the workspace"
    );
    assert_eq!(w(".git/config"), Decision::Deny);
    assert_eq!(w("src/../.git/config"), Decision::Deny);
    assert_eq!(w("src/./../.git/hooks/pre-commit"), Decision::Deny);
    assert_eq!(w("other.txt"), Decision::Ask);
}

#[test]
fn category_wide_allow_does_not_cover_paths_outside_the_workspace() {
    let s = scope();
    let allow_all_reads = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::FilesystemRead),
        TargetFilter::Any,
        Effect::Allow,
        None,
    );
    let e = engine(Effect::Ask).with_rules(vec![allow_all_reads]);
    let r = |p: &str| e.evaluate(&path_req(&s, Cat::FilesystemRead, p), now());
    assert_eq!(r("src/lib.rs").decision, Decision::Allow);
    let outside = r("../../etc/shadow");
    assert_eq!(outside.decision, Decision::Ask);
    assert_eq!(outside.reason_kind, ReasonKind::OutsideWorkspace);
    assert!(outside.risk_level >= RiskLevel::High);
    assert_eq!(r("/etc/shadow").decision, Decision::Ask);

    // An explicit path pattern may allow an outside path.
    let explicit = engine(Effect::Ask).with_rules(vec![pat_rule(
        PolicyScope::Global,
        Cat::FilesystemRead,
        Effect::Allow,
        PatternKind::Path,
        "/usr/share/doc/**",
    )]);
    assert_eq!(
        decide(
            &explicit,
            &path_req(&s, Cat::FilesystemRead, "/usr/share/doc/x/README")
        ),
        Decision::Allow
    );
}

#[test]
fn invalid_paths_ask_and_still_honour_unconstrained_deny() {
    let s = scope();
    let e = engine(Effect::Allow);
    for p in ["", "a\0b"] {
        let ev = e.evaluate(&path_req(&s, Cat::FilesystemWrite, p), now());
        assert_eq!(ev.decision, Decision::Ask, "{p:?}");
        assert_eq!(ev.reason_kind, ReasonKind::UnparseableTarget);
    }
    // Relative path with no workspace root cannot be resolved.
    let mut req = path_req(&s, Cat::FilesystemWrite, "a.txt");
    req.workspace_root = None;
    assert_eq!(e.evaluate(&req, now()).decision, Decision::Ask);
    let deny = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::FilesystemWrite),
        TargetFilter::Any,
        Effect::Deny,
        None,
    );
    let e = engine(Effect::Allow).with_rules(vec![deny]);
    assert_eq!(
        decide(&e, &path_req(&s, Cat::FilesystemWrite, "a\0b")),
        Decision::Deny
    );
}

// ------------------------------------------------------------------ network

#[test]
fn network_patterns() {
    let s = scope();
    let e = engine(Effect::Ask).with_rules(vec![
        pat_rule(
            PolicyScope::Global,
            Cat::NetworkAccess,
            Effect::Allow,
            PatternKind::Network,
            "*.github.com",
        ),
        pat_rule(
            PolicyScope::Global,
            Cat::NetworkAccess,
            Effect::Allow,
            PatternKind::Network,
            "https://crates.io",
        ),
        pat_rule(
            PolicyScope::Global,
            Cat::NetworkAccess,
            Effect::Deny,
            PatternKind::Network,
            "evil.example",
        ),
    ]);
    let n = |u: &str| decide(&e, &net(&s, u));
    assert_eq!(n("https://api.github.com/repos"), Decision::Allow);
    assert_eq!(
        n("https://github.com"),
        Decision::Ask,
        "apex needs its own pattern"
    );
    assert_eq!(n("https://crates.io/api/v1"), Decision::Allow);
    assert_eq!(
        n("http://crates.io/"),
        Decision::Ask,
        "scheme is part of the pattern"
    );
    assert_eq!(n("https://evil.example/x"), Decision::Deny);
    assert_eq!(
        n("https://api.github.com@evil.example/"),
        Decision::Deny,
        "userinfo trick"
    );
    assert_eq!(n("https://api.github.com.evil.example/"), Decision::Ask);
    assert_eq!(n("not a url"), Decision::Ask);
    assert_eq!(n(""), Decision::Ask);
}

#[test]
fn unparseable_network_target_never_leaks_into_the_summary() {
    let s = scope();
    let ev = engine(Effect::Allow).evaluate(&net(&s, "http://user:pa ss@host/"), now());
    assert_eq!(ev.decision, Decision::Ask);
    assert!(!ev.target_summary.contains("pa ss"));
    assert!(!ev.explain().contains("pa ss"));
}

// --------------------------------------------------------------------- tools

#[test]
fn tool_patterns_and_filters() {
    let s = scope();
    let allow_mcp = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::AgentDelegation),
        TargetFilter::Any,
        Effect::Allow,
        Some((PatternKind::Tool, "mcp__server__*")),
    );
    let e = engine(Effect::Ask).with_rules(vec![allow_mcp]);
    let t = |name: &str| {
        PermissionRequest::new(s.clone(), Cat::AgentDelegation)
            .with_tool(ToolId::new(name).unwrap())
    };
    assert_eq!(decide(&e, &t("mcp__server__read")), Decision::Allow);
    assert_eq!(decide(&e, &t("mcp__other__read")), Decision::Ask);
    assert_eq!(
        decide(&e, &PermissionRequest::new(s.clone(), Cat::AgentDelegation)),
        Decision::Ask,
        "no tool, no match"
    );

    let by_tool = rule(
        PolicyScope::Global,
        CategoryFilter::Any,
        TargetFilter::Tool(ToolId::new("fs.read").unwrap()),
        Effect::Allow,
        None,
    );
    let e = engine(Effect::Ask).with_rules(vec![by_tool]);
    let req = PermissionRequest::new(s.clone(), Cat::FilesystemRead)
        .with_tool(ToolId::new("fs.read").unwrap());
    assert_eq!(decide(&e, &req), Decision::Allow);
    let req =
        PermissionRequest::new(s, Cat::FilesystemRead).with_tool(ToolId::new("fs.glob").unwrap());
    assert_eq!(decide(&e, &req), Decision::Ask);
}

#[test]
fn a_pattern_of_the_wrong_kind_never_matches() {
    let s = scope();
    // Path pattern attached to a shell command, command pattern on a path.
    let e = engine(Effect::Ask).with_rules(vec![
        rule(
            PolicyScope::Global,
            CategoryFilter::Any,
            TargetFilter::Any,
            Effect::Allow,
            Some((PatternKind::Path, "**")),
        ),
        rule(
            PolicyScope::Global,
            CategoryFilter::Any,
            TargetFilter::Any,
            Effect::Allow,
            Some((PatternKind::Command, "*")),
        ),
    ]);
    assert_eq!(
        decide(&e, &shell(&s, "ls")),
        Decision::Allow,
        "command pattern"
    );
    assert_eq!(decide(&e, &net(&s, "https://x.test")), Decision::Ask);
    let mut req = path_req(&s, Cat::FilesystemWrite, "a.txt");
    assert_eq!(decide(&e, &req), Decision::Allow, "path pattern");
    req.target = Target::None;
    assert_eq!(decide(&e, &req), Decision::Ask);
}

// ------------------------------------------------------------------ explain

#[test]
fn explanations_are_redacted_and_complete() {
    let s = scope();
    let redactor = fresh_redactor();
    assert!(redactor.register_secret("fake-token-0123456789"));
    let allow = shell_rule(PolicyScope::Global, Effect::Allow, "curl *");
    let e = PolicyEngine::new(Effect::Ask, redactor).with_rules(vec![allow.clone()]);
    let ev = e.evaluate(
        &shell(
            &s,
            "curl -H 'X-Key: fake-token-0123456789' https://example.com && echo done",
        ),
        now(),
    );
    let text = ev.explain();
    assert!(!text.contains("fake-token-0123456789"), "{text}");
    assert!(
        !serde_json::to_string(&ev)
            .unwrap()
            .contains("fake-token-0123456789")
    );
    assert!(text.contains("decision: ask"));
    assert!(text.contains(&allow.policy.id.to_string()), "{text}");
    assert!(text.contains("[REDACTED]"));
    // Round trip.
    let json = serde_json::to_string(&ev).unwrap();
    assert_eq!(
        serde_json::from_str::<craft_permissions::Evaluation>(&json).unwrap(),
        ev
    );
}

#[test]
fn risk_never_drops_below_category_baseline_and_rises_with_tool_risk() {
    let s = scope();
    let req = PermissionRequest::new(s.clone(), Cat::CredentialAccess);
    assert_eq!(
        engine(Effect::Ask).evaluate(&req, now()).risk_level,
        RiskLevel::Critical
    );
    let req = PermissionRequest::new(s.clone(), Cat::CredentialAccess).with_risk(RiskLevel::Low);
    assert_eq!(
        engine(Effect::Ask).evaluate(&req, now()).risk_level,
        RiskLevel::Critical
    );
    let req = PermissionRequest::new(s, Cat::FilesystemRead).with_risk(RiskLevel::High);
    assert_eq!(
        engine(Effect::Ask).evaluate(&req, now()).risk_level,
        RiskLevel::High
    );
}
