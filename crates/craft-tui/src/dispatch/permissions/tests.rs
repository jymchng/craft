//! Dispatcher tests of permission modes, grant feedback, `/plan`,
//! `/permissions`, `/skills` and skill activation. Headless, without a
//! server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crossterm::event::KeyCode;
use serde_json::{Value, json};

use crate::app::Registries;
use crate::client::{ClientRequest, RequestId, ResponseData};
use crate::events::{ErrorClass, FailureKind, TuiFailure};
use crate::navigation::routes;
use crate::screens::conversation::prompt;
use crate::state::{Caps, ControlCaps, Dialog};
use crate::testing::fixtures::{Harness, SES, TS, approval, approval_dto, sid};
use crate::testing::{key, typed};
use craft_protocol::dto::{ApprovalScope, PermissionMode, SkillActivation};

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn take(h: &mut Harness, what: impl Fn(&ClientRequest) -> bool) -> (RequestId, ClientRequest) {
    h.take_request(what).expect("the request was issued")
}

fn session_json(mode: &str, revision: u64) -> Value {
    json!({
        "id": SES, "owner_id": "usr_owner", "title": "Fix the bug", "status": "created",
        "execution_mode": "foreground", "created_at": TS, "updated_at": TS,
        "last_event_sequence": 0, "permission_mode": mode, "revision": revision
    })
}

fn rule(id: &str, source: &str, scope: &str, effect: &str, extra: Value) -> Value {
    let mut rule = json!({
        "id": id, "scope": scope, "effect": effect, "source": source, "created_at": TS,
    });
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        rule[key] = value;
    }
    rule
}

pub(crate) fn policies(bypass: bool, items: Value) -> ResponseData {
    ResponseData::Policies {
        result: Box::new(from(json!({
            "permission_mode": "default", "bypass_mode_enabled": bypass,
            "items": items, "page": {}
        }))),
        truncated: false,
    }
}

pub(crate) fn skills() -> ResponseData {
    ResponseData::Skills(Box::new(from(json!({
        "items": [
            {"name": "shout", "description": "Upper-case a sentence", "scope": "project",
             "argument_hint": "<sentence>", "allowed_tools": ["Bash(echo:*)"],
             "integrity": "tracked", "path": "/w/.agents/skills/shout"},
            {"name": "broken", "description": "Has a bad SKILL.md", "scope": "user",
             "available": false, "problem": "missing description", "integrity": "untracked"},
        ],
        "shadowed": [{"name": "shout", "scope": "user", "path": "/home/u/.agents/skills/shout",
                      "shadowed_by": "/w/.agents/skills/shout"}],
        "missing": [{"name": "gone", "scope": "project", "source": "github:o/r"}],
        "problems": [{"severity": "warning", "code": "integrity_mismatch",
                      "path": "/w/.agents/skills/shout", "skill": "shout",
                      "message": "changed since installation"}],
        "workspace_trusted": true,
    }))))
}

/// Opens `SES` and answers the reads that opening asks for: the rules
/// (with `bypass`) and the skills.
fn opened_with(bypass: bool) -> Harness {
    let mut h = Harness::new();
    h.open_default();
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::ListPolicies { .. }));
    h.respond(id, policies(bypass, json!([])));
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::ListSkills { .. }));
    h.respond(id, skills());
    h
}

fn opened() -> Harness {
    opened_with(false)
}

fn mode_set(h: &mut Harness, mode: &str, revision: u64) {
    let (id, _) = take(h, |r| matches!(r, ClientRequest::SetPermissionMode { .. }));
    h.respond(
        id,
        ResponseData::PermissionModeSet(Box::new(from(session_json(mode, revision)))),
    );
}

fn asked_mode(h: &Harness) -> Option<PermissionMode> {
    h.requests().into_iter().rev().find_map(|(_, r)| match r {
        ClientRequest::SetPermissionMode { mode, .. } => Some(mode),
        _ => None,
    })
}

/// The status row at `width` (140 leaves room for the cycle hint next to
/// the "loading" segment of a pending change).
fn status_row(h: &Harness, width: u16) -> String {
    h.screen(width, 24)
        .lines()
        .last()
        .unwrap_or_default()
        .to_owned()
}

// ----- approval prompt ------------------------------------------------------------------------

fn approval_with(scopes: Value, summary: Value) -> Value {
    let mut value = approval(SES, "apr_1", "Run git push");
    value["risk_level"] = json!("medium");
    value["offered_scopes"] = scopes;
    value["request_payload_summary"] = summary;
    value
}

#[test]
fn options_follow_the_offered_scopes_in_claude_code_words() {
    let request = from(approval_with(
        json!(["once", "session", "workspace"]),
        json!({"command": "git push origin main"}),
    ));
    let labels: Vec<String> = prompt::options(&request)
        .into_iter()
        .map(|o| o.label)
        .collect();
    assert_eq!(
        labels,
        [
            "Yes",
            "Yes, and don't ask again for: git push origin main (this session)",
            "Yes, and don't ask again for: git push origin main (in this workspace)",
            "No, and tell craft what to do differently",
        ]
    );
    // The previous release's summary object still works, its `summary`
    // text is the body.
    let legacy = from(approval_with(
        json!([]),
        json!({"summary": "push the branch", "offered_scopes": ["once", "project"]}),
    ));
    let labels: Vec<String> = prompt::options(&legacy)
        .into_iter()
        .map(|o| o.label)
        .collect();
    assert_eq!(labels[1], "Yes, and don't ask again in this project");
    assert_eq!(prompt::subject(&legacy)[1].1, "push the branch");
    // Nothing offered: once and no.
    let plain = approval_dto(SES, "apr_2", "Run ls");
    assert_eq!(prompt::options(&plain).len(), 2);
}

fn prompt_open(h: &mut Harness, value: Value) {
    h.emit("permission.requested", json!({"approval": value}));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Approval(_))
    ));
}

fn decided(value: &Value, status: &str, grant: Option<Value>) -> ResponseData {
    let mut approval = value.clone();
    approval["status"] = json!(status);
    let mut result = json!({"approval": approval, "applied": true});
    if let Some(grant) = grant {
        result["grant"] = grant;
    }
    ResponseData::Decided(Box::new(from(result)))
}

#[test]
fn a_created_grant_is_reported_and_refreshes_the_rules() {
    let mut h = opened();
    let value = approval_with(json!(["once", "session"]), json!({"command": "cargo test"}));
    prompt_open(&mut h, value.clone());
    h.event(key(KeyCode::Char('2')));
    let (id, request) = take(&mut h, |r| {
        matches!(r, ClientRequest::DecideApproval { .. })
    });
    assert!(matches!(
        request,
        ClientRequest::DecideApproval {
            scope: Some(ApprovalScope::Session),
            ..
        }
    ));
    h.respond(
        id,
        decided(
            &value,
            "approved",
            Some(json!({"scope": "session", "created": true, "policy_ids": ["pol_1"]})),
        ),
    );
    assert_eq!(
        h.last_notice(),
        "Approved: Run git push; allowed for this session from now on"
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListPolicies { .. }))
            .is_some(),
        "the listing is refreshed"
    );
}

#[test]
fn a_refused_grant_says_why_and_that_the_approval_stands() {
    let mut h = opened();
    let value = approval_with(
        json!(["once", "workspace"]),
        json!({"command": "rm -rf target"}),
    );
    prompt_open(&mut h, value.clone());
    h.event(key(KeyCode::Char('2')));
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::DecideApproval { .. })
    });
    h.respond(
        id,
        decided(
            &value,
            "approved",
            Some(json!({"scope": "workspace", "created": false,
                        "refused_code": "grant.risk_too_high",
                        "refused_reason": "risk is above the grant limit"})),
        ),
    );
    assert_eq!(
        h.last_notice(),
        "Approved once: Run git push. Not remembered in this workspace: risk is above the grant \
         limit"
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListPolicies { .. }))
            .is_none()
    );
}

#[test]
fn no_and_tell_craft_rejects_and_steers_the_running_turn_with_the_feedback() {
    let mut h = opened();
    h.emit(
        "turn.started",
        json!({"turn": {"id": "trn_1", "session_id": SES, "sequence": 1,
                        "status": "running", "created_at": TS}}),
    );
    let value = approval_with(json!(["once"]), json!({"command": "make deploy"}));
    prompt_open(&mut h, value.clone());
    // Option 2 is "No, and tell craft what to do differently".
    h.event(key(KeyCode::Char('2')));
    let (id, request) = take(&mut h, |r| {
        matches!(r, ClientRequest::DecideApproval { .. })
    });
    assert!(matches!(
        request,
        ClientRequest::DecideApproval {
            decision: craft_protocol::dto::DecisionKind::Reject,
            ..
        }
    ));
    h.respond(id, decided(&value, "rejected", None));
    assert!(
        h.last_notice()
            .contains("Tell craft what to do differently below")
    );
    assert!(
        h.screen(80, 24)
            .contains("Tell craft what to do differently"),
        "the composer asks for the feedback"
    );
    h.command("run the tests instead");
    let (_, steer) = take(&mut h, |r| matches!(r, ClientRequest::Steer { .. }));
    assert!(matches!(steer, ClientRequest::Steer { text, .. } if text == "run the tests instead"));
    assert!(h.state.ui.permissions.feedback.is_none());
}

#[test]
fn a_high_risk_request_still_needs_two_steps() {
    let mut h = opened();
    let mut value = approval_with(json!(["once", "session"]), json!({"command": "rm -rf /"}));
    value["risk_level"] = json!("critical");
    prompt_open(&mut h, value);
    h.event(key(KeyCode::Char('1')));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_none(),
        "a digit only moves the focus"
    );
    h.event(key(KeyCode::Enter));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DecideApproval { .. }))
            .is_some()
    );
}

// ----- permission modes ------------------------------------------------------------------------

#[test]
fn shift_tab_cycles_default_accept_edits_plan_and_coalesces_presses() {
    let mut h = opened();
    assert!(!status_row(&h, 140).contains("on (shift+tab"));
    h.event(key(KeyCode::BackTab));
    assert_eq!(asked_mode(&h), Some(PermissionMode::AcceptEdits));
    assert!(
        status_row(&h, 140).starts_with("⏵⏵ accept edits on (shift+tab to cycle)"),
        "{}",
        status_row(&h, 140)
    );
    // A second press while the first is on its way is remembered, not sent.
    h.event(key(KeyCode::BackTab));
    let pending = h
        .requests()
        .iter()
        .filter(|(_, r)| matches!(r, ClientRequest::SetPermissionMode { .. }))
        .count();
    assert_eq!(pending, 1);
    assert!(status_row(&h, 140).starts_with("⏸ plan mode on"));
    mode_set(&mut h, "accept_edits", 2);
    assert_eq!(asked_mode(&h), Some(PermissionMode::Plan));
    mode_set(&mut h, "plan", 3);
    assert!(status_row(&h, 140).starts_with("⏸ plan mode on (shift+tab to cycle)"));
    // Bypass is not enabled: plan goes back to default.
    h.event(key(KeyCode::BackTab));
    assert_eq!(asked_mode(&h), Some(PermissionMode::Default));
    mode_set(&mut h, "default", 4);
    assert!(!status_row(&h, 140).contains("mode on"));
}

#[test]
fn bypass_is_in_the_cycle_only_when_the_operator_enabled_it() {
    let mut h = opened_with(true);
    h.action(crate::actions::AppCommand::SetPermissionMode(
        PermissionMode::Plan,
    ));
    mode_set(&mut h, "plan", 2);
    h.event(key(KeyCode::BackTab));
    assert_eq!(asked_mode(&h), Some(PermissionMode::Bypass));
    mode_set(&mut h, "bypass", 3);
    let row = status_row(&h, 140);
    assert!(row.starts_with("⏵⏵ bypass permissions on"), "{row}");
}

#[test]
fn a_refused_mode_change_is_explained_and_the_indicator_falls_back() {
    let mut h = opened();
    h.event(key(KeyCode::BackTab));
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::SetPermissionMode { .. })
    });
    h.fail(
        id,
        TuiFailure::new(ErrorClass::Authorization, FailureKind::Other, "forbidden")
            .with_rpc(-32002, None),
    );
    assert_eq!(
        h.last_notice(),
        "Cannot switch to accept edits: not allowed for this client; it pre-approves actions, \
         so it needs the right to decide approvals (owner)"
    );
    assert!(!status_row(&h, 140).contains("accept edits on"));
    // Bypass switched off by the operator.
    h.action(crate::actions::AppCommand::SetPermissionMode(
        PermissionMode::Bypass,
    ));
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::SetPermissionMode { .. })
    });
    h.fail(
        id,
        TuiFailure::new(ErrorClass::Application, FailureKind::Unsupported, "off")
            .with_rpc(-32009, None),
    );
    assert!(
        h.last_notice()
            .contains("the daemon operator has not enabled it"),
        "{}",
        h.last_notice()
    );
}

#[test]
fn the_plan_banner_and_indicator_follow_the_event_stream() {
    let mut h = opened();
    h.emit(
        "session.permission_mode.changed",
        json!({"from": "default", "to": "plan", "changed_by": "usr_other"}),
    );
    let screen = h.screen(100, 24);
    assert!(
        screen.contains("Plan mode: craft reads and plans"),
        "{screen}"
    );
    assert!(status_row(&h, 140).starts_with("⏸ plan mode on"));
    h.emit(
        "session.permission_mode.changed",
        json!({"from": "plan", "to": "default"}),
    );
    assert!(!h.screen(100, 24).contains("Plan mode:"));
}

#[test]
fn slash_plan_toggles_and_sends_its_description_once_planning() {
    let mut h = opened();
    h.command("/plan add a divide function");
    assert_eq!(asked_mode(&h), Some(PermissionMode::Plan));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::StartTurn { .. }))
            .is_none(),
        "nothing is sent before plan mode is on"
    );
    mode_set(&mut h, "plan", 2);
    let (_, turn) = take(&mut h, |r| matches!(r, ClientRequest::StartTurn { .. }));
    assert!(
        matches!(turn, ClientRequest::StartTurn { text, .. } if text == "add a divide function")
    );
    h.command("/plan");
    assert_eq!(asked_mode(&h), Some(PermissionMode::Default));
}

#[test]
fn a_refused_plan_puts_the_description_back() {
    let mut h = opened();
    h.command("/plan add a divide function");
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::SetPermissionMode { .. })
    });
    h.fail(
        id,
        TuiFailure::new(ErrorClass::Authorization, FailureKind::Other, "no").with_rpc(-32002, None),
    );
    assert_eq!(h.composer(), "add a divide function");
    assert!(h.last_notice().starts_with("Cannot switch to plan mode"));
}

// ----- /permissions ----------------------------------------------------------------------------

fn rules() -> Value {
    json!([
        rule(
            "pol_g1",
            "grant",
            "workspace",
            "allow",
            json!({"scope_id": "wks_1", "category": "shell_execution", "command": "git push",
                    "reason": "granted via approval apr_9"})
        ),
        rule(
            "pol_c1",
            "config",
            "global",
            "deny",
            json!({"category": "network_access", "pattern": "*.internal"})
        ),
        rule(
            "pol_s1",
            "session",
            "session",
            "allow",
            json!({"scope_id": SES, "tool": "write_file", "expires_at": "2026-12-01T12:00:00Z"})
        ),
    ])
}

#[test]
fn slash_permissions_groups_rules_by_source_and_revokes_grants() {
    let mut h = opened();
    h.command("/permissions");
    assert_eq!(h.route(), routes::PERMISSIONS);
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::ListPolicies { .. }));
    h.respond(id, policies(false, rules()));
    let screen = h.screen(180, 30);
    let config = screen.find("Configured rules").expect("config heading");
    let grants = screen
        .find("Grants (workspace and project)")
        .expect("grant heading");
    let session = screen.find("Session grants").expect("session heading");
    assert!(config < grants && grants < session, "{screen}");
    assert!(screen.contains("network access *.internal"), "{screen}");
    assert!(screen.contains("workspace wks_1"), "{screen}");
    assert!(screen.contains("until 2026-12-01 12:00 UTC"), "{screen}");
    assert!(screen.contains("granted via approval apr_9"), "{screen}");
    assert!(
        screen.contains("bypass disabled by the operator"),
        "{screen}"
    );
    // The configured rule is first: it cannot be revoked.
    h.event(key(KeyCode::Char('d')));
    assert!(h.last_notice().contains("Only grants can be revoked"));
    // The workspace grant can, after a confirmation.
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Char('d')));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    h.event(key(KeyCode::Char('y')));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::RevokePolicy { .. }));
    assert_eq!(
        request,
        ClientRequest::RevokePolicy {
            session_id: sid(SES),
            scope: craft_protocol::dto::PolicyScope::Workspace,
            scope_id: Some("wks_1".into()),
            policy_id: "pol_g1".parse().unwrap(),
        }
    );
    h.respond(id, ResponseData::Revoked);
    assert_eq!(h.last_notice(), "Grant revoked");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListPolicies { .. }))
            .is_some()
    );
}

// ----- /skills and activation ------------------------------------------------------------------

#[test]
fn slash_skills_shows_state_integrity_pre_approved_tools_and_the_other_lists() {
    let mut h = opened();
    h.command("/skills");
    assert_eq!(h.route(), routes::SKILLS);
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::ListSkills { .. }));
    h.respond(id, skills());
    let screen = h.screen(120, 30);
    for text in [
        "Installed (2)",
        "Shadowed (1)",
        "Missing (1)",
        "Problems (1)",
        "Project skills: trusted workspace",
        "unavailable",
        "tracked",
        "/shout <sentence>  Upper-case a sentence",
        "pre-approved tools: Bash(echo:*)",
    ] {
        assert!(screen.contains(text), "{text}\n{screen}");
    }
    h.event(key(KeyCode::Down));
    let screen = h.screen(120, 30);
    assert!(screen.contains("problem: missing description"), "{screen}");
    h.event(key(KeyCode::Tab));
    assert!(
        h.screen(120, 30)
            .contains("hidden by /w/.agents/skills/shout")
    );
    h.event(key(KeyCode::Tab));
    assert!(
        h.screen(120, 30)
            .contains("in the lock file but not installed")
    );
    h.event(key(KeyCode::Tab));
    assert!(h.screen(120, 30).contains("integrity_mismatch"));
    // Enter on the Installed tab writes the skill into the composer.
    h.event(key(KeyCode::Tab));
    h.event(key(KeyCode::Enter));
    assert_eq!(h.route(), routes::CONVERSATION);
    assert_eq!(h.composer(), "/shout ");
}

#[test]
fn a_skill_line_starts_a_turn_that_activates_the_skill() {
    let mut h = opened();
    h.command("/shout make it loud");
    let (_, request) = take(&mut h, |r| matches!(r, ClientRequest::StartTurn { .. }));
    let ClientRequest::StartTurn { text, skills, .. } = request else {
        unreachable!()
    };
    assert_eq!(text, "/shout make it loud");
    assert_eq!(
        skills,
        vec![SkillActivation {
            name: "shout".into(),
            arguments: Some("make it loud".into()),
        }]
    );
    // An unavailable skill is refused locally, the line kept: the
    // completion popup says why for the bare name, the dispatcher for a
    // line with arguments.
    h.command("/broken");
    assert!(
        h.last_notice().contains("missing description"),
        "{}",
        h.last_notice()
    );
    assert_eq!(h.composer(), "/broken");
    h.state.ui.conversation.composer.clear();
    h.command("/broken now");
    assert!(
        h.last_notice()
            .contains("the skill is unavailable: missing description"),
        "{}",
        h.last_notice()
    );
    assert_eq!(h.composer(), "/broken now");
}

#[test]
fn a_skill_typed_while_a_turn_runs_is_queued_with_its_activation() {
    let mut h = opened();
    h.emit(
        "turn.started",
        json!({"turn": {"id": "trn_1", "session_id": SES, "sequence": 1,
                        "status": "running", "created_at": TS}}),
    );
    h.command("/shout later");
    let queued = h
        .state
        .ui
        .conversation
        .queue
        .front()
        .cloned()
        .expect("queued");
    assert_eq!(queued.skills.len(), 1);
    assert_eq!(queued.skills[0].name, "shout");
}

#[test]
fn slash_completion_lists_installed_skills() {
    let mut h = opened();
    h.events(typed("/sh"));
    let screen = h.screen(120, 30);
    assert!(screen.contains("/shout <sentence>"), "{screen}");
    assert!(screen.contains("skill: Upper-case a sentence"), "{screen}");
    // A required argument: Enter writes the name and waits.
    h.event(key(KeyCode::Enter));
    assert_eq!(h.composer(), "/shout ");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::StartTurn { .. }))
            .is_none()
    );
}

// ----- capability gating -----------------------------------------------------------------------

#[test]
fn modes_rules_and_skills_are_offered_only_when_the_server_lists_their_methods() {
    let caps = Caps {
        controls: ControlCaps {
            set_permission_mode: false,
            list_policies: false,
            update_policy: false,
            skill_list: false,
            ..ControlCaps::all()
        },
        ..Caps::all()
    };
    let mut h = Harness::with_registries(Registries::builtin(), caps);
    h.open_default();
    assert!(
        h.take_request(|r| matches!(
            r,
            ClientRequest::ListPolicies { .. } | ClientRequest::ListSkills { .. }
        ))
        .is_none()
    );
    for (line, method) in [
        ("/plan", "session.set_permission_mode"),
        ("/permissions", "permission.list_policies"),
        ("/skills", "skill.list"),
    ] {
        h.command(line);
        assert!(
            h.last_notice()
                .contains(&format!("`{method}` is not available on this server")),
            "{line}: {}",
            h.last_notice()
        );
        assert_eq!(h.route(), routes::CONVERSATION);
    }
    h.event(key(KeyCode::BackTab));
    assert!(
        h.last_notice()
            .contains("`session.set_permission_mode` is not available"),
        "{}",
        h.last_notice()
    );
    assert!(asked_mode(&h).is_none());
}
