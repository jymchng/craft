//! Permission modes, offered grant scopes, grant results and the policy
//! listing: golden fixtures and forward compatibility.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;

use craft_protocol::dto::{
    ApprovalRequest, ApprovalScope, PermissionMode, PolicyScope, PolicySource, Session,
};
use craft_protocol::events::{
    PermissionEvaluatedPayload, PermissionModeChangedPayload, event_types,
};
use craft_protocol::jsonrpc::Message;
use craft_protocol::methods::{
    Method, PermissionDecisionResult, PermissionListPoliciesResult, Request,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

fn load(name: &str) -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(format!("{name}.json"));
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn golden<T: Serialize + DeserializeOwned>(name: &str) -> T {
    let original = load(name);
    let typed: T = serde_json::from_value(original.clone()).unwrap();
    assert_eq!(serde_json::to_value(&typed).unwrap(), original, "{name}");
    typed
}

#[test]
fn approval_with_offered_scopes_roundtrips() {
    let a: ApprovalRequest = golden("approval_request_offered_scopes");
    assert_eq!(
        a.offered_scopes,
        vec![
            ApprovalScope::Once,
            ApprovalScope::Session,
            ApprovalScope::Workspace,
            ApprovalScope::Project
        ]
    );
    // Older servers omit the field: it reads as empty (treat as `once`).
    let old: ApprovalRequest = golden("approval_request");
    assert!(old.offered_scopes.is_empty());
}

#[test]
fn policy_listing_roundtrips() {
    let r: PermissionListPoliciesResult = golden("permission_list_policies_result");
    assert_eq!(r.permission_mode, PermissionMode::AcceptEdits);
    assert_eq!(r.items[0].scope, PolicyScope::Global);
    assert_eq!(r.items[0].source, PolicySource::Config);
    assert_eq!(r.items[1].source, PolicySource::Session);
    assert_eq!(r.page.next_cursor.as_deref(), Some("o:2"));
}

#[test]
fn set_permission_mode_request_is_typed() {
    let Message::Request(raw) =
        Message::from_value(load("rpc_request_session_set_permission_mode")).unwrap()
    else {
        panic!("expected a request")
    };
    let typed = Request::from_jsonrpc(&raw).unwrap();
    assert_eq!(typed.method(), Method::SessionSetPermissionMode);
    let Request::SessionSetPermissionMode(p) = typed else {
        unreachable!()
    };
    assert_eq!(p.permission_mode, PermissionMode::Plan);
    assert_eq!(
        Method::SessionSetPermissionMode.spec().access,
        craft_protocol::methods::AccessRequirement::Editor
    );
    assert_eq!(
        Method::PermissionListPolicies.spec().access,
        craft_protocol::methods::AccessRequirement::Observer
    );
}

#[test]
fn unknown_modes_and_sources_degrade_to_unknown() {
    let m: PermissionMode = serde_json::from_value(json!("yolo")).unwrap();
    assert_eq!(m, PermissionMode::Unknown);
    let s: PolicySource = serde_json::from_value(json!("ldap")).unwrap();
    assert_eq!(s, PolicySource::Unknown);
}

#[test]
fn a_skill_pre_approval_is_listed_with_its_skill() {
    let rule: craft_protocol::dto::EffectivePolicyRule = serde_json::from_value(json!({
        "id": "pol_01J8ZQ7Y3W9X5V2T6R4P8N0M1K",
        "scope": "session",
        "scope_id": "ses_01J8ZQ7Y3W9X5V2T6R4P8N0M1K",
        "tool": "shell_run",
        "pattern": "git add *",
        "effect": "allow",
        "source": "skill",
        "skill": "git-helper",
        "created_at": "2026-12-02T10:00:00Z",
        "reason": "skill `git-helper`: allowed-tools `Bash(git add:*)`"
    }))
    .unwrap();
    assert_eq!(rule.source, PolicySource::Skill);
    assert_eq!(rule.skill.as_deref(), Some("git-helper"));
    let back = serde_json::to_value(&rule).unwrap();
    assert_eq!(back["source"], "skill");
    assert_eq!(back["skill"], "git-helper");
    // Other sources carry no `skill` member.
    let mut plain = rule;
    plain.source = PolicySource::Session;
    plain.skill = None;
    assert!(serde_json::to_value(&plain).unwrap().get("skill").is_none());
}

#[test]
fn additive_fields_are_optional() {
    // A decision result without `grant` (older servers, one-time approvals).
    let approval = load("approval_request");
    let r: PermissionDecisionResult =
        serde_json::from_value(json!({"approval": approval, "applied": true})).unwrap();
    assert!(r.grant.is_none());
    let r: PermissionDecisionResult = serde_json::from_value(json!({
        "approval": load("approval_request"),
        "applied": true,
        "grant": {"scope": "session", "created": false,
                  "refused_code": "grant.risk_too_high", "refused_reason": "too risky"}
    }))
    .unwrap();
    let g = r.grant.unwrap();
    assert!(!g.created);
    assert!(g.policy_ids.is_empty());
    // A session from an older server has no permission mode.
    let mut s = load("session");
    s.as_object_mut().unwrap().remove("permission_mode");
    let s: Session = serde_json::from_value(s).unwrap();
    assert!(s.permission_mode.is_none());
    // `permission.evaluated` without a tool invocation.
    let p: PermissionEvaluatedPayload = serde_json::from_value(json!({
        "decision": {"outcome": "denied", "reason": "PermissionMode"},
        "category": "filesystem_write"
    }))
    .unwrap();
    assert!(p.tool_invocation_id.is_none());
    assert!(p.tool_name.is_none());
    assert!(!p.requires_approval);
    let p: PermissionModeChangedPayload =
        serde_json::from_value(json!({"from": "default", "to": "plan"})).unwrap();
    assert_eq!(p.to, PermissionMode::Plan);
    assert!(event_types::is_known(
        event_types::SESSION_PERMISSION_MODE_CHANGED
    ));
}
