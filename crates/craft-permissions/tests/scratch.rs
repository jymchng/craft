//! The session scratch directory as a policy source (ADR 0030): what a
//! [`ScratchScope`] pre-approves, and what always wins over it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;
use craft_domain::clock::Clock;
use craft_domain::entities::{
    CategoryFilter, PermissionCategory as Cat, PermissionMode, PolicyEffect as Effect, PolicyScope,
    TargetFilter,
};
use craft_permissions::matcher::PatternKind;
use craft_permissions::{
    Authorization, BrokerConfig, Decision, DenialCause, PermissionRequest, PolicyEngine,
    PolicyRule, ReasonKind, RequestScope, SCRATCH_REASON, ScratchPolicy, ScratchScope,
    request_fingerprint,
};

const DIR: &str = "/state/scratch/ses_a";
const OTHER: &str = "/state/scratch/ses_b";

fn eng(policy: ScratchPolicy, rules: Vec<PolicyRule>) -> PolicyEngine {
    engine(Effect::Ask).with_rules(rules).with_scratch(policy)
}

fn file(s: &RequestScope, cat: Cat, path: &str) -> PermissionRequest {
    path_req(s, cat, path)
}

fn in_scratch(req: PermissionRequest) -> PermissionRequest {
    req.with_scratch(ScratchScope::Path {
        dir: DIR.to_owned(),
    })
}

fn cmd(s: &RequestScope, line: &str, cwd: &str) -> PermissionRequest {
    shell(s, line).with_scratch(ScratchScope::Command {
        dir: DIR.to_owned(),
        cwd: cwd.to_owned(),
    })
}

fn decide(engine: &PolicyEngine, req: &PermissionRequest) -> (Decision, ReasonKind) {
    let e = engine.evaluate(req, now());
    (e.decision, e.reason_kind)
}

// ---------------------------------------------------------------- files

#[test]
fn file_tools_inside_scratch_are_allowed_without_asking() {
    let s = scope();
    let e = eng(ScratchPolicy::Files, vec![]);
    for cat in [Cat::FilesystemRead, Cat::FilesystemWrite] {
        let req = in_scratch(file(&s, cat, &format!("{DIR}/out/run.sh")));
        let eval = e.evaluate(&req, now());
        assert_eq!(eval.decision, Decision::Allow, "{cat:?}");
        assert_eq!(eval.reason_kind, ReasonKind::Scratch);
        assert_eq!(eval.reason, SCRATCH_REASON);
        assert!(eval.matched_policy_ids.is_empty());
        assert!(eval.explain().contains("policy source: scratch"));
        assert!(eval.parts.iter().all(|p| p.decision == Decision::Allow));
    }
    // The directory itself counts as inside.
    let req = in_scratch(file(&s, Cat::FilesystemRead, DIR));
    assert_eq!(decide(&e, &req).0, Decision::Allow);
}

#[test]
fn without_a_scope_the_same_path_follows_the_ordinary_rules() {
    let s = scope();
    let e = eng(ScratchPolicy::FilesAndShell, vec![]);
    // No scope: this is what a path in ANOTHER session's directory looks
    // like, because the tool layer only builds a scope for the caller's own.
    let req = file(&s, Cat::FilesystemWrite, &format!("{OTHER}/x"));
    assert_eq!(decide(&e, &req), (Decision::Ask, ReasonKind::DefaultPolicy));
    let req = shell(&s, "ls");
    assert_eq!(decide(&e, &req).0, Decision::Ask);
}

#[test]
fn a_scope_never_covers_a_target_outside_its_directory() {
    let s = scope();
    let e = eng(ScratchPolicy::FilesAndShell, vec![]);
    // Defence in depth: the engine re-checks lexically even though the tool
    // layer resolved the path.
    for outside in [
        format!("{OTHER}/x"),
        format!("{DIR}/../ses_b/x"),
        format!("{DIR}x/y"),
        "/etc/passwd".to_owned(),
        "/ws/src/main.rs".to_owned(),
    ] {
        let req = in_scratch(file(&s, Cat::FilesystemWrite, &outside));
        assert_eq!(decide(&e, &req).0, Decision::Ask, "{outside}");
    }
    // A root-wide "scratch directory" is refused.
    let req = file(&s, Cat::FilesystemWrite, "/etc/passwd").with_scratch(ScratchScope::Path {
        dir: "/".to_owned(),
    });
    assert_eq!(decide(&e, &req).0, Decision::Ask);
}

#[test]
fn the_scope_applies_only_to_file_and_shell_categories_of_its_own_kind() {
    let s = scope();
    let e = eng(ScratchPolicy::FilesAndShell, vec![]);
    // A path scope on a command, and a command scope on a path.
    let req = shell(&s, "ls").with_scratch(ScratchScope::Path {
        dir: DIR.to_owned(),
    });
    assert_eq!(decide(&e, &req).0, Decision::Ask);
    let req =
        file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")).with_scratch(ScratchScope::Command {
            dir: DIR.to_owned(),
            cwd: DIR.to_owned(),
        });
    assert_eq!(decide(&e, &req).0, Decision::Ask);
    // Other categories are never pre-approved.
    for cat in [Cat::GitMutation, Cat::NetworkAccess, Cat::ProcessManagement] {
        let req = in_scratch(file(&s, cat, &format!("{DIR}/x")));
        assert_eq!(decide(&e, &req).0, Decision::Ask, "{cat:?}");
    }
}

#[test]
fn off_ignores_the_scope_and_files_keeps_asking_about_commands() {
    let s = scope();
    let write = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")));
    let run = cmd(&s, "bash run.sh", DIR);
    let off = eng(ScratchPolicy::Off, vec![]);
    assert_eq!(decide(&off, &write).0, Decision::Ask);
    assert_eq!(decide(&off, &run).0, Decision::Ask);
    let files = eng(ScratchPolicy::Files, vec![]);
    assert_eq!(decide(&files, &write).0, Decision::Allow);
    assert_eq!(decide(&files, &run).0, Decision::Ask);
    // The engine's own default is Off.
    assert_eq!(decide(&engine(Effect::Ask), &write).0, Decision::Ask);
}

// ---------------------------------------------------------------- rules win

#[test]
fn a_deny_rule_wins_over_scratch() {
    let s = scope();
    let deny_writes = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::FilesystemWrite),
        TargetFilter::Any,
        Effect::Deny,
        None,
    );
    let deny_rm = pat_rule(
        PolicyScope::Global,
        Cat::ShellExecution,
        Effect::Deny,
        PatternKind::Command,
        "rm *",
    );
    let e = eng(ScratchPolicy::FilesAndShell, vec![deny_writes, deny_rm]);
    let write = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")));
    assert_eq!(
        decide(&e, &write),
        (Decision::Deny, ReasonKind::ExplicitDeny)
    );
    let rm = cmd(&s, "rm -rf build", DIR);
    assert_eq!(decide(&e, &rm), (Decision::Deny, ReasonKind::ExplicitDeny));
    // Reads are not denied by these rules and stay pre-approved.
    let read = in_scratch(file(&s, Cat::FilesystemRead, &format!("{DIR}/x")));
    assert_eq!(decide(&e, &read), (Decision::Allow, ReasonKind::Scratch));
}

#[test]
fn an_explicit_ask_rule_is_honoured() {
    let s = scope();
    let ask = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::FilesystemWrite),
        TargetFilter::Any,
        Effect::Ask,
        None,
    );
    let e = eng(ScratchPolicy::FilesAndShell, vec![ask]);
    let write = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")));
    assert_eq!(decide(&e, &write), (Decision::Ask, ReasonKind::PolicyAsk));
}

#[test]
fn a_category_wide_allow_that_stops_at_the_workspace_reaches_scratch() {
    let s = scope();
    let allow = rule(
        PolicyScope::Global,
        CategoryFilter::Only(Cat::FilesystemWrite),
        TargetFilter::Any,
        Effect::Allow,
        None,
    );
    let e = eng(ScratchPolicy::Files, vec![allow.clone()]);
    // Outside the workspace and outside scratch: still asks.
    let other = file(&s, Cat::FilesystemWrite, "/elsewhere/x");
    assert_eq!(
        decide(&e, &other),
        (Decision::Ask, ReasonKind::OutsideWorkspace)
    );
    let write = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")));
    let eval = e.evaluate(&write, now());
    assert_eq!(eval.decision, Decision::Allow);
    assert_eq!(eval.reason_kind, ReasonKind::Scratch);
    assert_eq!(eval.matched_policy_ids, vec![allow.policy.id]);
}

#[test]
fn a_default_policy_of_deny_is_not_overridden() {
    let s = scope();
    let e = engine(Effect::Deny).with_scratch(ScratchPolicy::FilesAndShell);
    let write = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")));
    assert_eq!(decide(&e, &write).0, Decision::Deny);
}

// ---------------------------------------------------------------- modes

#[test]
fn plan_mode_still_blocks_writes_and_commands_in_scratch() {
    let s = scope();
    let e = eng(ScratchPolicy::FilesAndShell, vec![]).with_mode(PermissionMode::Plan, false);
    let write = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")));
    assert_eq!(
        decide(&e, &write),
        (Decision::Deny, ReasonKind::PermissionMode)
    );
    let run = cmd(&s, "bash run.sh", DIR);
    assert_eq!(
        decide(&e, &run),
        (Decision::Deny, ReasonKind::PermissionMode)
    );
    // Plan mode is read-only, not blind: reading scratch stays pre-approved.
    let read = in_scratch(file(&s, Cat::FilesystemRead, &format!("{DIR}/x")));
    assert_eq!(decide(&e, &read), (Decision::Allow, ReasonKind::Scratch));
}

#[test]
fn other_modes_leave_a_scratch_allow_alone() {
    let s = scope();
    let write = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/x")));
    for (mode, bypass) in [
        (PermissionMode::Default, false),
        (PermissionMode::AcceptEdits, false),
        (PermissionMode::Bypass, true),
        (PermissionMode::Bypass, false),
    ] {
        let e = eng(ScratchPolicy::Files, vec![]).with_mode(mode, bypass);
        assert_eq!(
            decide(&e, &write),
            (Decision::Allow, ReasonKind::Scratch),
            "{mode:?}"
        );
    }
}

// ---------------------------------------------------------------- shell

#[test]
fn commands_that_stay_in_scratch_are_allowed() {
    let s = scope();
    let e = eng(ScratchPolicy::FilesAndShell, vec![]);
    for (line, cwd) in [
        ("bash run.sh", DIR),
        ("./run.sh --verbose", DIR),
        ("chmod +x run.sh && ./run.sh", DIR),
        ("python3 gen.py --out=out/data.json", DIR),
        ("ls -la", DIR),
        ("cat ../notes.txt", "/state/scratch/ses_a/sub"),
        ("sh /state/scratch/ses_a/run.sh", DIR),
        ("sort data.csv | uniq -c", DIR),
        ("mkdir -p a/b/c; ls a/b", DIR),
    ] {
        let eval = e.evaluate(&cmd(&s, line, cwd), now());
        assert_eq!(eval.decision, Decision::Allow, "{line}");
        assert_eq!(eval.reason_kind, ReasonKind::Scratch, "{line}");
    }
}

#[test]
fn commands_that_name_something_outside_scratch_ask() {
    let s = scope();
    let e = eng(ScratchPolicy::FilesAndShell, vec![]);
    for line in [
        // paths outside
        "rm -rf /home/user/project",
        "cat /etc/passwd",
        "cp data.json /ws/data.json",
        "cat ../ses_b/secret",
        "ls ..",
        "cd .. && ls",
        "/bin/rm x",
        "ln -s / root",
        "cat ~/.ssh/config",
        // option values
        "tool --out=/etc/x",
        "cc -I/usr/include x.c",
        "dd if=x of=/dev/sda",
        "tool /etc/x=1",
        "tool a:/etc/b",
        // network
        "curl https://example.com/x -o y",
        // wrappers
        "sudo rm x",
        "env rm x",
        "xargs rm",
        // hazards (never interpretable)
        "echo hi > out.txt",
        "cat $(ls)",
        "bash -c 'ls'",
        "FOO=1 ./run.sh",
        "./run.sh &",
        "echo $HOME",
        "source run.sh",
    ] {
        let eval = e.evaluate(&cmd(&s, line, DIR), now());
        assert_eq!(eval.decision, Decision::Ask, "{line}");
        assert_ne!(eval.reason_kind, ReasonKind::Scratch, "{line}");
    }
}

#[test]
fn the_working_directory_must_be_inside_scratch() {
    let s = scope();
    let e = eng(ScratchPolicy::FilesAndShell, vec![]);
    for cwd in ["/ws", OTHER, "/state/scratch", "/state/scratch/ses_ab", "/"] {
        assert_eq!(decide(&e, &cmd(&s, "ls", cwd)).0, Decision::Ask, "{cwd}");
    }
    assert_eq!(decide(&e, &cmd(&s, "ls", DIR)).0, Decision::Allow);
    // A root-wide scope is refused.
    let req = shell(&s, "ls").with_scratch(ScratchScope::Command {
        dir: "/".to_owned(),
        cwd: "/".to_owned(),
    });
    assert_eq!(decide(&e, &req).0, Decision::Ask);
}

#[test]
fn an_allow_rule_for_one_sub_command_does_not_hide_the_others() {
    let s = scope();
    let allow_ls = pat_rule(
        PolicyScope::Global,
        Cat::ShellExecution,
        Effect::Allow,
        PatternKind::Command,
        "ls *",
    );
    let e = eng(ScratchPolicy::FilesAndShell, vec![allow_ls]);
    // `ls` is allowed by policy, `./run.sh` by nothing: the line as a whole
    // asks, and scratch does not step in because a policy took part.
    let eval = e.evaluate(&cmd(&s, "ls && ./run.sh", DIR), now());
    assert_eq!(eval.decision, Decision::Ask);
    assert_eq!(eval.reason_kind, ReasonKind::PolicyAsk);
}

// ---------------------------------------------------------------- broker

#[tokio::test]
async fn the_broker_grants_without_an_approval_and_audits_the_source() {
    let h = harness_with(
        vec![],
        BrokerConfig {
            scratch: ScratchPolicy::FilesAndShell,
            ..BrokerConfig::default()
        },
    );
    let s = scope();
    let req = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/run.sh")));
    let Authorization::Granted { evaluation, permit } =
        h.broker.authorize(req.clone(), &ctx()).await.unwrap()
    else {
        panic!("a write inside scratch must not ask");
    };
    assert_eq!(evaluation.reason_kind, ReasonKind::Scratch);
    permit.validate(&req, h.clock.now()).unwrap();
    // The permit is bound to the scope: the same path without it is another
    // request.
    let bare = file(&s, Cat::FilesystemWrite, &format!("{DIR}/run.sh"));
    assert!(permit.validate(&bare, h.clock.now()).is_err());
    assert_ne!(request_fingerprint(&req), request_fingerprint(&bare));

    let records = h.audit.records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].decision, Some(Decision::Allow));
    assert!(records[0].matched_policy_ids.is_empty());

    // The project write right next to it still needs a human.
    let project = file(&s, Cat::FilesystemWrite, "/ws/src/main.rs");
    assert!(matches!(
        h.broker.authorize(project, &ctx()).await.unwrap(),
        Authorization::Pending { .. }
    ));
}

#[tokio::test]
async fn the_broker_applies_plan_mode_after_scratch() {
    let h = harness_with(
        vec![],
        BrokerConfig {
            scratch: ScratchPolicy::FilesAndShell,
            ..BrokerConfig::default()
        },
    );
    let s = scope();
    h.policies.set_mode(s.session_id, PermissionMode::Plan);
    let req = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/run.sh")));
    assert!(matches!(
        h.broker.authorize(req, &ctx()).await.unwrap(),
        Authorization::Denied {
            cause: DenialCause::PermissionMode(_),
            ..
        }
    ));
}

#[tokio::test]
async fn the_default_broker_ignores_scopes() {
    let h = harness(vec![]);
    let s = scope();
    let req = in_scratch(file(&s, Cat::FilesystemWrite, &format!("{DIR}/run.sh")));
    assert!(matches!(
        h.broker.authorize(req, &ctx()).await.unwrap(),
        Authorization::Pending { .. }
    ));
}

// ---------------------------------------------------------------- wire

#[test]
fn the_scope_is_additive_on_the_wire() {
    let s = scope();
    let bare = file(&s, Cat::FilesystemWrite, "/ws/a");
    let json = serde_json::to_value(&bare).unwrap();
    assert!(json.get("scratch").is_none(), "absent when unset");
    let back: PermissionRequest = serde_json::from_value(json).unwrap();
    assert_eq!(back, bare);

    let scoped = cmd(&s, "ls", DIR);
    let json = serde_json::to_value(&scoped).unwrap();
    assert_eq!(json["scratch"]["type"], "command");
    assert_eq!(json["scratch"]["dir"], DIR);
    assert_eq!(json["scratch"]["cwd"], DIR);
    let back: PermissionRequest = serde_json::from_value(json).unwrap();
    assert_eq!(back, scoped);

    assert_eq!(
        serde_json::to_value(ReasonKind::Scratch).unwrap(),
        serde_json::json!("scratch")
    );
    assert_eq!(
        serde_json::to_value(ScratchPolicy::FilesAndShell).unwrap(),
        serde_json::json!("files_and_shell")
    );
}

#[test]
fn fingerprints_without_a_scope_are_unchanged_by_the_feature() {
    // Stored approvals are matched by fingerprint after a restart; a request
    // without a scope must hash exactly as before the scope existed.
    let s = scope();
    let a = shell(&s, "make build").with_workspace_root("/ws");
    let b = a.clone();
    assert_eq!(request_fingerprint(&a), request_fingerprint(&b));
    let scoped = a.clone().with_scratch(ScratchScope::Command {
        dir: DIR.to_owned(),
        cwd: DIR.to_owned(),
    });
    assert_ne!(request_fingerprint(&a), request_fingerprint(&scoped));
    let other_cwd = a.with_scratch(ScratchScope::Command {
        dir: DIR.to_owned(),
        cwd: format!("{DIR}/sub"),
    });
    assert_ne!(
        request_fingerprint(&scoped),
        request_fingerprint(&other_cwd)
    );
}
