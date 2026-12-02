//! Snapshots of permission modes, the approval prompt with grant scopes,
//! `/permissions` and `/skills`, at 80x24 and 120x40.
//!
//! Regenerate with `INSTA_UPDATE=always cargo test -p craft-tui permissions_snapshots`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crossterm::event::KeyCode;
use insta::assert_snapshot;
use serde_json::{Value, json};

use super::fixtures::{Harness, SES, TS, approval};
use super::key;
use crate::client::{ClientRequest, ResponseData};

const SIZES: [(u16, u16); 2] = [(80, 24), (120, 40)];

fn snap(name: &str, h: &Harness) {
    for (width, height) in SIZES {
        assert_snapshot!(format!("{name}_{width}x{height}"), h.screen(width, height));
    }
}

fn from<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).unwrap()
}

fn answer(h: &mut Harness, what: impl Fn(&ClientRequest) -> bool, data: ResponseData) {
    let (id, _) = h.take_request(what).expect("the request was issued");
    h.respond(id, data);
}

fn policies(items: Value) -> ResponseData {
    ResponseData::Policies {
        result: Box::new(from(json!({
            "permission_mode": "default", "bypass_mode_enabled": false,
            "items": items, "page": {}
        }))),
        truncated: false,
    }
}

fn skills() -> ResponseData {
    ResponseData::Skills(Box::new(from(json!({
        "items": [
            {"name": "code-review", "description": "Review the current diff for bugs",
             "scope": "project", "argument_hint": "[target]", "integrity": "tracked",
             "allowed_tools": ["Bash(git diff:*)", "Read", "Grep"],
             "path": "/work/app/.agents/skills/code-review"},
            {"name": "pdf-tools", "description": "Fill, merge and inspect PDF files",
             "scope": "user", "integrity": "modified"},
            {"name": "release", "description": "Cut a release", "scope": "project",
             "trusted": false, "integrity": "untracked"},
            {"name": "broken", "description": "A skill with an invalid SKILL.md",
             "scope": "project", "available": false, "problem": "missing description",
             "integrity": "pending"},
        ],
        "shadowed": [{"name": "code-review", "scope": "user",
                      "path": "/home/u/.agents/skills/code-review",
                      "shadowed_by": "/work/app/.agents/skills/code-review"}],
        "problems": [{"severity": "error", "code": "missing_description",
                      "path": "/work/app/.agents/skills/broken/SKILL.md", "skill": "broken",
                      "message": "the front matter has no description"}],
        "workspace_trusted": true,
    }))))
}

/// Opens `SES` and answers the rules and skills reads of the open.
fn opened() -> Harness {
    let mut h = Harness::new();
    h.open_default();
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListPolicies { .. }),
        policies(json!([])),
    );
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListSkills { .. }),
        skills(),
    );
    h
}

fn set_mode(h: &mut Harness, mode: &str) {
    h.emit(
        "session.permission_mode.changed",
        json!({"from": "default", "to": mode}),
    );
}

#[test]
fn mode_indicator() {
    for mode in ["default", "accept_edits", "plan", "bypass"] {
        let mut h = opened();
        if mode != "default" {
            set_mode(&mut h, mode);
        }
        snap(&format!("mode_{mode}"), &h);
    }
}

#[test]
fn approval_with_scopes() {
    let mut h = opened();
    let mut request = approval(SES, "apr_1", "Run a shell command in the workspace");
    request["risk_level"] = json!("medium");
    request["offered_scopes"] = json!(["once", "session", "workspace"]);
    request["request_payload_summary"] = json!({"command": "cargo test --workspace"});
    h.emit("permission.requested", json!({"approval": request}));
    snap("approval_scopes", &h);
}

#[test]
fn permissions_overlay() {
    let mut h = opened();
    h.command("/permissions");
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListPolicies { .. }),
        policies(json!([
            {"id": "pol_1", "scope": "global", "effect": "deny", "source": "config",
             "category": "network_access", "pattern": "*.internal.example", "created_at": TS},
            {"id": "pol_2", "scope": "global", "effect": "ask", "source": "config",
             "category": "git_mutation", "created_at": TS},
            {"id": "pol_3", "scope": "workspace", "scope_id": "wks_1", "effect": "allow",
             "source": "grant", "category": "shell_execution", "command": "git push origin main",
             "created_at": TS, "reason": "granted via approval apr_7"},
            {"id": "pol_4", "scope": "session", "scope_id": SES, "effect": "allow",
             "source": "session", "category": "filesystem_write", "pattern": "src/**",
             "expires_at": "2026-12-01T18:00:00Z", "created_at": TS,
             "reason": "granted via approval apr_8"},
        ])),
    );
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Down));
    snap("permissions_overlay", &h);
}

#[test]
fn skills_overlay() {
    let mut h = opened();
    h.command("/skills");
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListSkills { .. }),
        skills(),
    );
    snap("skills_overlay", &h);
    h.event(key(KeyCode::BackTab));
    snap("skills_problems", &h);
}
