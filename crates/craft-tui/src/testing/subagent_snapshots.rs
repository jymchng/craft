//! Snapshots of the child-agent surfaces at 80x24 and 120x40: the spawn
//! block, the agent panel with three and with seven children, the footer
//! pill, the tasks dialog, the agent detail view, the completion notice and
//! an expanded report.
//!
//! Regenerate with `INSTA_UPDATE=always cargo test -p craft-tui subagent_snapshots`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crossterm::event::KeyCode;
use insta::assert_snapshot;
use serde_json::{Value, json};

use super::fixtures::{Harness, SES, TS, item, session, snapshot};
use super::{ctrl, key};
use crate::client::{ClientRequest, ResponseData, SubagentRequest, SubagentResponse};
use crate::events::TuiEvent;

const SIZES: [(u16, u16); 2] = [(80, 24), (120, 40)];

fn snap(name: &str, h: &Harness) {
    for (width, height) in SIZES {
        assert_snapshot!(format!("{name}_{width}x{height}"), h.screen(width, height));
    }
}

const TYPES: [&str; 3] = ["general-purpose", "explore", "plan"];
const TITLES: [&str; 7] = [
    "Research the parser",
    "Find flaky login tests",
    "Plan the session API",
    "Audit error handling",
    "Survey the CLI flags",
    "Map the storage layer",
    "Check the release notes",
];

/// An `AgentNode` of `SES`: child `n`, started `ago` seconds before the
/// fixture clock.
pub(crate) fn child(n: usize, status: &str, ago: i64, tokens: Option<u64>) -> Value {
    let at = (super::fixtures::now() - chrono::Duration::seconds(ago)).to_rfc3339();
    let mut activity = json!({
        "description": TITLES[n % TITLES.len()],
        "agent_type": TYPES[n % TYPES.len()],
        "started_at": at,
    });
    if let Some(tokens) = tokens {
        activity["total_tokens"] = json!(tokens);
    }
    if n == 0 {
        activity["model"] = json!("sonnet-5.5");
    }
    json!({
        "delegation": {
            "id": format!("dlg_{n}"), "parent_session_id": SES,
            "child_session_id": format!("ses_c{n}"),
            "task_description": format!("{}: read the code and report what you find, with file names and line numbers.", TITLES[n % TITLES.len()]),
            "status": status, "created_at": at,
        },
        "session": {
            "id": format!("ses_c{n}"), "parent_session_id": SES, "title": TITLES[n % TITLES.len()],
            "status": if status == "needs_input" { "waiting_for_approval" } else { "running" },
            "execution_mode": "background", "updated_at": TS,
        },
        "activity": activity,
    })
}

fn list(h: &mut Harness, nodes: Vec<Value>) {
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::Subagent(SubagentRequest::List { .. })))
        .expect("agent.list was asked for");
    h.respond(
        id,
        ResponseData::Subagent(SubagentResponse::Listed {
            nodes: serde_json::from_value(Value::Array(nodes)).unwrap(),
            truncated: false,
        }),
    );
}

fn opened() -> Harness {
    let mut h = Harness::new();
    let mut s = serde_json::to_value(session(SES, "Fix the flaky login test", "running")).unwrap();
    s["configuration"] = json!({"model": "craft-large"});
    h.open(snapshot(serde_json::from_value(s).unwrap(), 0));
    h
}

fn quiet(h: &mut Harness) {
    let hold = h.state.ui.animation.hold_until;
    h.event(TuiEvent::Frame(hold));
    h.state.ui.notifications.toasts.clear();
}

pub(crate) fn with_children(n: usize) -> Harness {
    let mut h = opened();
    let nodes = (0..n)
        .map(|i| {
            let status = if i == 2 { "needs_input" } else { "running" };
            child(
                i,
                status,
                3_600 - 300 * i64::try_from(i).unwrap(),
                Some(496_600 / (i as u64 + 1)),
            )
        })
        .collect();
    list(&mut h, nodes);
    quiet(&mut h);
    h
}

fn emit_item(h: &mut Harness, id: &str, sequence: u64, kind: &str, status: &str, payload: Value) {
    let mut value = item(SES, id, sequence, kind, status, payload);
    value["turn_id"] = json!("trn_1");
    let event = if status == "completed" || status == "failed" {
        "item.completed"
    } else {
        "item.started"
    };
    h.emit(event, json!({"item": value}));
}

fn spawned() -> Harness {
    let mut h = opened();
    list(&mut h, Vec::new());
    h.emit(
        "turn.started",
        json!({"turn": {"id": "trn_1", "session_id": SES, "sequence": 1, "status": "running", "created_at": TS, "started_at": TS}}),
    );
    emit_item(
        &mut h,
        "itm_u",
        1,
        "user_message",
        "completed",
        json!({"text": "Find why the login test is flaky"}),
    );
    emit_item(
        &mut h,
        "itm_c",
        2,
        "tool_call",
        "completed",
        json!({"tool_call_id": "call_1", "tool_name": "delegate", "arguments": {
            "description": "Research the parser", "model": "sonnet-5.5",
            "subagent_type": "general-purpose",
            "prompt": "Read the parser and list every place that drops a token.",
        }}),
    );
    emit_item(
        &mut h,
        "itm_r",
        3,
        "tool_result",
        "completed",
        json!({"tool_call_id": "call_1", "output": "delegated as dlg_0 (child session ses_c0). The child works in the background; its final report will arrive as a new message when it finishes."}),
    );
    h
}

#[test]
fn spawn_block() {
    let mut h = spawned();
    let nodes = vec![child(0, "running", 75, Some(7_600))];
    h.emit(
        "agent.spawned",
        json!({"delegation": nodes[0]["delegation"]}),
    );
    list(&mut h, nodes);
    quiet(&mut h);
    snap("spawn_block", &h);
}

#[test]
fn panel_with_three_children() {
    let h = with_children(3);
    snap("panel_three", &h);
}

#[test]
fn panel_with_seven_children() {
    let h = with_children(7);
    snap("panel_seven", &h);
}

#[test]
fn footer_pill_focused() {
    let mut h = with_children(2);
    let mut waiting = session("ses_w", "Deploy the docs", "waiting_for_approval");
    waiting.updated_at = super::fixtures::now();
    h.state.app.sessions.push(waiting);
    h.event(key(KeyCode::Down));
    snap("footer_pill", &h);
}

#[test]
fn tasks_dialog() {
    let mut h = with_children(3);
    h.state.app.open.as_mut().unwrap().processes = serde_json::from_value(json!([
        {"id": "prc_1", "session_id": SES, "command": "cargo", "arguments": ["watch", "-x", "test"], "status": "running"},
    ]))
    .unwrap();
    h.command("/tasks");
    let mut done = child(3, "completed", 7_200, Some(12_000));
    done["delegation"]["completed_at"] = json!("2026-12-01T09:30:00Z");
    let nodes = vec![
        child(0, "running", 3_600, Some(496_600)),
        child(1, "running", 3_300, Some(248_300)),
        child(2, "needs_input", 3_000, Some(165_533)),
        done,
    ];
    list(&mut h, nodes);
    h.event(key(KeyCode::Down));
    quiet(&mut h);
    snap("tasks_dialog", &h);
}

#[test]
fn detail_view() {
    let mut h = with_children(3);
    h.command("/tasks");
    h.event(key(KeyCode::Enter));
    assert_eq!(h.route(), crate::navigation::routes::AGENT_DETAIL);
    let (id, _) = h
        .take_request(|r| matches!(r, ClientRequest::Subagent(SubagentRequest::Inspect { .. })))
        .expect("agent.inspect");
    let calls: Vec<Value> = [
        ("Read", json!({"path": "src/parser.rs"})),
        ("Grep", json!({"pattern": "drop_token"})),
        ("Bash", json!({"command": "cargo test -p parser"})),
        ("Read", json!({"path": "src/lexer.rs"})),
        ("Edit", json!({"path": "src/parser.rs"})),
        ("Bash", json!({"command": "cargo test -p parser -- tokens"})),
    ]
    .into_iter()
    .enumerate()
    .map(|(i, (tool, args))| {
        item(
            "ses_c0",
            &format!("itm_{i}"),
            i as u64 + 1,
            "tool_call",
            "completed",
            json!({"tool_call_id": format!("call_{i}"), "tool_name": tool, "arguments": args}),
        )
    })
    .collect();
    let node = child(0, "running", 3_600, Some(128_300));
    h.respond(
        id,
        ResponseData::Subagent(SubagentResponse::Inspected(Box::new(
            serde_json::from_value(json!({"agent": node, "recent_items": calls})).unwrap(),
        ))),
    );
    quiet(&mut h);
    snap("detail_view", &h);
}

fn reported() -> Harness {
    let mut h = spawned();
    list(&mut h, Vec::new());
    let mut finished = child(0, "completed", 192, Some(48_200));
    finished["delegation"]["completed_at"] = json!(TS);
    h.emit(
        "agent.completed",
        json!({"delegation": finished["delegation"]}),
    );
    emit_item(
        &mut h,
        "itm_a",
        4,
        "agent_result",
        "completed",
        json!({
            "delegation_id": "dlg_0", "child_session_id": "ses_c0", "success": true,
            "status": "completed",
            "summary": "The parser drops a token in two places:\n- src/parser.rs:118 skips a trailing comma\n- src/parser.rs:240 loses the token after an error\nBoth are covered by new tests.",
            "structured": {"places": [{"file": "src/parser.rs", "line": 118}, {"file": "src/parser.rs", "line": 240}]},
            "artifact_ids": ["art_1"],
        }),
    );
    quiet(&mut h);
    h
}

#[test]
fn finished_notice() {
    let h = reported();
    snap("finished_notice", &h);
}

#[test]
fn agent_result_expanded() {
    let mut h = reported();
    h.event(ctrl(KeyCode::Char('o')));
    quiet(&mut h);
    snap("agent_result_expanded", &h);
}
