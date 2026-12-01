//! Tests of the session projection: bounds, idempotence and the central
//! property that replaying the event stream yields the same model as
//! "snapshot plus tail".

#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::dto::{LogChunk, LogStream, SessionSnapshot};
use craft_protocol::events::EventEnvelope;
use proptest::prelude::*;
use serde_json::{Value, json};

use super::session::{LogKey, MAX_ITEMS, MAX_LOG_LINES, MAX_LOG_STREAMS, SessionView};
use crate::testing::fixtures::{SES, TS, event, item, session, snapshot, turn};

fn chunk(offset: u64, text: &str) -> LogChunk {
    LogChunk {
        offset,
        stream: LogStream::Stdout,
        text: text.to_owned(),
        timestamp: None,
    }
}

fn empty_view() -> SessionView {
    SessionView::from_snapshot(snapshot(session(SES, "T", "created"), 0))
}

#[test]
fn log_buffer_joins_partial_lines_and_skips_duplicates() {
    let mut view = empty_view();
    let log = view.log_mut(LogKey::Process("prc_1".into()));
    assert!(log.append(&chunk(0, "compiling\nlink")));
    assert!(log.append(&chunk(14, "ing\ndone\n")));
    assert!(!log.append(&chunk(0, "compiling\n")), "already seen");
    assert!(log.append(&chunk(20, "ne\nextra\n")), "overlap is trimmed");
    let lines: Vec<&str> = log.lines.iter().map(String::as_str).collect();
    assert_eq!(lines, ["compiling", "linking", "done", "extra"]);
    assert!(log.append(&chunk(500, "later\n")));
    assert_eq!(
        log.lines.get(4).map(String::as_str),
        Some("[... output gap ...]")
    );
    assert!(!log.append(&chunk(506, "")));
}

#[test]
fn log_buffers_are_bounded_in_lines_and_streams() {
    let mut view = empty_view();
    let log = view.log_mut(LogKey::Tool("tex_1".into()));
    let mut offset = 0;
    for n in 0..(MAX_LOG_LINES + 50) {
        let text = format!("line {n}\u{1b}[0m\n");
        log.append(&chunk(offset, &text));
        offset += text.len() as u64;
    }
    assert_eq!(log.lines.len(), MAX_LOG_LINES);
    assert_eq!(log.lines.dropped(), 50);
    assert!(log.lines.iter().all(|l| !l.chars().any(char::is_control)));
    for n in 0..(MAX_LOG_STREAMS + 5) {
        view.log_mut(LogKey::Process(format!("prc_{n}")));
    }
    assert_eq!(view.logs.len(), MAX_LOG_STREAMS);
}

#[test]
fn items_are_capped_and_the_truncation_is_visible() {
    let mut view = empty_view();
    for n in 1..=(MAX_ITEMS as u64 + 25) {
        let payload = json!({"item": item(SES, &format!("itm_{n}"), n, "user_message", "completed", json!({"text": "x"}))});
        view.apply_event(&event(SES, n, "item.created", payload));
    }
    assert_eq!(view.items.len(), MAX_ITEMS);
    assert_eq!(view.evicted_items, 25);
    assert!(view.history_truncated);
    assert_eq!(view.items[0].item.id.as_str(), "itm_26");
    assert!(view.activity.len() <= super::session::MAX_ACTIVITY);
}

#[test]
fn stream_text_survives_a_gap_until_completion() {
    let mut view = empty_view();
    let created = json!({"item": item(SES, "itm_1", 1, "assistant_message", "in_progress", json!({"text": ""}))});
    view.apply_event(&event(SES, 1, "item.created", created));
    view.apply_event(&event(
        SES,
        2,
        "item.delta",
        json!({"item_id": "itm_1", "offset": 0, "delta": "Hel"}),
    ));
    view.apply_event(&event(
        SES,
        3,
        "item.delta",
        json!({"item_id": "itm_1", "offset": 9, "delta": "!"}),
    ));
    let activity = &view.activities()[0];
    assert_eq!(activity.body, "Hel");
    assert!(activity.partial, "a lost delta is flagged, not hidden");
    let done = json!({"item": item(SES, "itm_1", 1, "assistant_message", "completed", json!({"text": "Hello world!"}))});
    view.apply_event(&event(SES, 4, "item.completed", done));
    let activity = &view.activities()[0];
    assert_eq!(activity.body, "Hello world!");
    assert!(!activity.partial && !activity.streaming);
    // A late delta after completion changes nothing.
    view.apply_event(&event(
        SES,
        5,
        "item.delta",
        json!({"item_id": "itm_1", "offset": 12, "delta": "?"}),
    ));
    assert_eq!(view.items[0].text(), Some("Hello world!"));
}

#[test]
fn history_pages_are_merged_without_duplicates() {
    let mut view = empty_view();
    view.history_truncated = true;
    let created = json!({"item": item(SES, "itm_5", 5, "user_message", "completed", json!({"text": "recent"}))});
    view.apply_event(&event(SES, 9, "item.created", created));
    let entry =
        |id: &str, sequence: u64, item_id: Option<&str>| -> craft_protocol::dto::TranscriptEntry {
            let mut value = json!({
                "id": id, "session_id": SES, "kind": "user_message", "state": "finalized",
                "sequence": sequence, "updated_sequence": sequence, "created_at": TS,
                "content": [{"kind": "text", "text": format!("entry {id}")}]
            });
            if let Some(item_id) = item_id {
                value["item_id"] = json!(item_id);
            }
            serde_json::from_value(value).unwrap()
        };
    let added = view.prepend_history(
        vec![
            entry("msg_2", 2, None),
            entry("msg_1", 1, None),
            entry("msg_5", 9, Some("itm_5")),
        ],
        true,
        Some("cursor-1".into()),
    );
    assert_eq!(added, 2, "an entry already shown as an item is skipped");
    assert_eq!(
        view.history
            .iter()
            .map(|e| e.id.as_str())
            .collect::<Vec<_>>(),
        ["msg_1", "msg_2"]
    );
    assert!(view.history_truncated);
    assert_eq!(view.history_cursor.as_deref(), Some("cursor-1"));
    assert_eq!(
        view.prepend_history(vec![entry("msg_1", 1, None)], false, None),
        0
    );
    assert!(!view.history_truncated);
}

// ----- model-based property: replay == snapshot + tail ---------------------------------------

#[derive(Debug, Clone)]
enum Op {
    StartTurn,
    EndTurn(u8),
    NewItem(u8),
    Delta(usize, String),
    CompleteItem(usize),
    RequestApproval,
    ResolveApproval(usize, bool),
    Status(u8),
    Mode(bool),
    Runtime(u8),
    ProcessStart,
    ProcessExit(usize),
    AgentSpawn,
    AgentEnd(usize, bool),
    Unknown,
}

fn op() -> impl Strategy<Value = Op> {
    prop_oneof![
        Just(Op::StartTurn),
        (0u8..3).prop_map(Op::EndTurn),
        (0u8..4).prop_map(Op::NewItem),
        (any::<usize>(), "[a-zé日 ]{0,6}").prop_map(|(i, t)| Op::Delta(i, t)),
        any::<usize>().prop_map(Op::CompleteItem),
        Just(Op::RequestApproval),
        (any::<usize>(), any::<bool>()).prop_map(|(i, a)| Op::ResolveApproval(i, a)),
        (0u8..5).prop_map(Op::Status),
        any::<bool>().prop_map(Op::Mode),
        (0u8..4).prop_map(Op::Runtime),
        Just(Op::ProcessStart),
        any::<usize>().prop_map(Op::ProcessExit),
        Just(Op::AgentSpawn),
        (any::<usize>(), any::<bool>()).prop_map(|(i, s)| Op::AgentEnd(i, s)),
        Just(Op::Unknown),
    ]
}

/// A tiny authoritative model of one session: it mutates its state and emits
/// the corresponding event, exactly as a server would.
#[derive(Default)]
struct Model {
    session: Value,
    turns: Vec<Value>,
    items: Vec<Value>,
    approvals: Vec<Value>,
    runtime: Option<Value>,
    processes: Vec<Value>,
    agents: Vec<Value>,
    events: Vec<EventEnvelope>,
    ids: u64,
}

impl Model {
    fn new() -> Self {
        Self {
            session: serde_json::to_value(session(SES, "Model", "created")).unwrap(),
            ..Self::default()
        }
    }

    fn id(&mut self) -> u64 {
        self.ids += 1;
        self.ids
    }

    fn emit(&mut self, event_type: &str, payload: Value) {
        let sequence = self.events.len() as u64 + 1;
        self.session["last_event_sequence"] = json!(sequence);
        self.events.push(event(SES, sequence, event_type, payload));
    }

    fn snapshot(&self) -> SessionSnapshot {
        let active = |list: &[Value], states: &[&str]| -> Vec<Value> {
            list.iter()
                .filter(|v| states.contains(&v["status"].as_str().unwrap()))
                .cloned()
                .collect()
        };
        serde_json::from_value(json!({
            "session": self.session,
            "last_event_sequence": self.events.len(),
            "turns": self.turns,
            "items": self.items,
            "runtime": self.runtime,
            "pending_approvals": self.approvals,
            "active_agents": active(&self.agents, &["pending", "running"])
                .into_iter().map(|d| json!({"delegation": d})).collect::<Vec<_>>(),
            "active_processes": active(&self.processes, &["starting", "running"]),
            "generated_at": TS,
        }))
        .unwrap()
    }

    fn apply(&mut self, op: Op) {
        match op {
            Op::StartTurn => {
                if self.turns.last().is_some_and(|t| t["status"] == "running") {
                    return;
                }
                let n = self.id();
                let turn = turn(
                    SES,
                    &format!("trn_{n}"),
                    self.turns.len() as u64 + 1,
                    "running",
                );
                self.turns.push(turn.clone());
                self.session["current_turn_id"] = turn["id"].clone();
                self.emit("turn.started", json!({"turn": turn}));
            }
            Op::EndTurn(how) => {
                let Some(turn) = self.turns.last_mut().filter(|t| t["status"] == "running") else {
                    return;
                };
                let (status, event_type) = match how {
                    0 => ("completed", "turn.completed"),
                    1 => ("failed", "turn.failed"),
                    _ => ("interrupted", "turn.interrupted"),
                };
                turn["status"] = json!(status);
                let turn = turn.clone();
                self.session
                    .as_object_mut()
                    .unwrap()
                    .remove("current_turn_id");
                self.emit(event_type, json!({"turn": turn}));
            }
            Op::NewItem(kind) => {
                let n = self.id();
                let (kind, status, payload) = match kind {
                    0 => ("assistant_message", "in_progress", json!({"text": ""})),
                    1 => (
                        "user_message",
                        "completed",
                        json!({"text": format!("message {n}")}),
                    ),
                    2 => (
                        "tool_call",
                        "in_progress",
                        json!({"tool_call_id": "c", "tool_name": "grep", "arguments": {}}),
                    ),
                    _ => ("status_update", "completed", json!({"message": "working"})),
                };
                let item = item(
                    SES,
                    &format!("itm_{n}"),
                    self.items.len() as u64 + 1,
                    kind,
                    status,
                    payload,
                );
                self.items.push(item.clone());
                self.emit("item.created", json!({"item": item}));
            }
            Op::Delta(index, text) => {
                let streaming: Vec<usize> = (0..self.items.len())
                    .filter(|i| {
                        self.items[*i]["kind"] == "assistant_message"
                            && self.items[*i]["status"] == "in_progress"
                    })
                    .collect();
                if streaming.is_empty() || text.is_empty() {
                    return;
                }
                let item = &mut self.items[streaming[index % streaming.len()]];
                let current = item["payload"]["text"].as_str().unwrap().to_owned();
                item["payload"]["text"] = json!(format!("{current}{text}"));
                let id = item["id"].clone();
                self.emit(
                    "item.delta",
                    json!({"item_id": id, "field": "text", "offset": current.len(), "delta": text}),
                );
            }
            Op::CompleteItem(index) => {
                let open: Vec<usize> = (0..self.items.len())
                    .filter(|i| self.items[*i]["status"] == "in_progress")
                    .collect();
                if open.is_empty() {
                    return;
                }
                let item = &mut self.items[open[index % open.len()]];
                item["status"] = json!("completed");
                let item = item.clone();
                self.emit("item.completed", json!({"item": item}));
            }
            Op::RequestApproval => {
                let n = self.id();
                let approval = crate::testing::fixtures::approval(SES, &format!("apr_{n}"), "act");
                self.approvals.push(approval.clone());
                self.emit("permission.requested", json!({"approval": approval}));
            }
            Op::ResolveApproval(index, approved) => {
                if self.approvals.is_empty() {
                    return;
                }
                let at = index % self.approvals.len();
                let mut approval = self.approvals.remove(at);
                approval["status"] = json!(if approved { "approved" } else { "expired" });
                let event_type = if approved {
                    "permission.approved"
                } else {
                    "permission.expired"
                };
                self.emit(event_type, json!({"approval": approval}));
            }
            Op::Status(status) => {
                let to = [
                    "running",
                    "waiting_for_approval",
                    "waiting_for_input",
                    "completed",
                    "failed",
                ][usize::from(status)];
                let from = self.session["status"].clone();
                self.session["status"] = json!(to);
                self.emit("session.status.changed", json!({"from": from, "to": to}));
            }
            Op::Mode(background) => {
                let to = if background {
                    "background"
                } else {
                    "foreground"
                };
                self.session["execution_mode"] = json!(to);
                self.emit("session.execution_mode.changed", json!({"to": to}));
            }
            Op::Runtime(status) => {
                let (status, event_type) = [
                    ("running", "runtime.started"),
                    ("recovering", "runtime.recovering"),
                    ("stalled", "runtime.stalled"),
                    ("terminated", "runtime.terminated"),
                ][usize::from(status)];
                let generation = self
                    .runtime
                    .as_ref()
                    .map_or(1, |r| r["generation"].as_u64().unwrap() + 1);
                let runtime = json!({
                    "id": "rtm_1", "session_id": SES, "status": status, "generation": generation,
                    "recovery_state": "none"
                });
                self.runtime = Some(runtime.clone());
                self.emit(event_type, json!({"runtime": runtime}));
            }
            Op::ProcessStart => {
                let n = self.id();
                let process = json!({"id": format!("prc_{n}"), "session_id": SES, "command": "cargo", "status": "running"});
                self.processes.push(process.clone());
                self.emit("process.started", json!({"process": process}));
            }
            Op::ProcessExit(index) => {
                let running: Vec<usize> = (0..self.processes.len())
                    .filter(|i| self.processes[*i]["status"] == "running")
                    .collect();
                if running.is_empty() {
                    return;
                }
                let process = &mut self.processes[running[index % running.len()]];
                process["status"] = json!("exited");
                let process = process.clone();
                self.emit("process.exited", json!({"process": process}));
            }
            Op::AgentSpawn => {
                let n = self.id();
                let delegation = json!({
                    "id": format!("dlg_{n}"), "parent_session_id": SES, "task_description": "sub task",
                    "status": "running", "created_at": TS
                });
                self.agents.push(delegation.clone());
                self.emit("agent.spawned", json!({"delegation": delegation}));
            }
            Op::AgentEnd(index, success) => {
                let running: Vec<usize> = (0..self.agents.len())
                    .filter(|i| self.agents[*i]["status"] == "running")
                    .collect();
                if running.is_empty() {
                    return;
                }
                let delegation = &mut self.agents[running[index % running.len()]];
                delegation["status"] = json!(if success { "completed" } else { "failed" });
                let delegation = delegation.clone();
                let event_type = if success {
                    "agent.completed"
                } else {
                    "agent.failed"
                };
                self.emit(event_type, json!({"delegation": delegation}));
            }
            Op::Unknown => self.emit("future.thing.happened", json!({"x": 1})),
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// Replaying all events from an empty snapshot gives the same projection
    /// as starting from a snapshot taken at any point and applying the tail,
    /// and as a second client that receives every event twice.
    #[test]
    fn replay_equals_snapshot_plus_tail(
        ops in proptest::collection::vec(op(), 0..80),
        cut in any::<prop::sample::Index>(),
    ) {
        let mut model = Model::new();
        let initial = model.snapshot();
        let cut_at = cut.index(ops.len() + 1);
        let mut middle = None;
        for (index, op) in ops.into_iter().enumerate() {
            if index == cut_at {
                middle = Some(model.snapshot());
            }
            model.apply(op);
        }
        let middle = middle.unwrap_or_else(|| model.snapshot());

        let mut replayed = SessionView::from_snapshot(initial.clone());
        for event in &model.events {
            replayed.apply_event(event);
        }
        let mut resumed = SessionView::from_snapshot(middle.clone());
        for event in model.events.iter().filter(|e| e.sequence > middle.last_event_sequence) {
            resumed.apply_event(event);
        }
        let mut duplicated = SessionView::from_snapshot(initial);
        for event in &model.events {
            duplicated.apply_event(event);
            duplicated.apply_event(event);
        }
        let from_final = SessionView::from_snapshot(model.snapshot());

        prop_assert_eq!(replayed.projection(), resumed.projection());
        prop_assert_eq!(replayed.projection(), duplicated.projection());
        prop_assert_eq!(replayed.projection(), from_final.projection());
        prop_assert_eq!(replayed.undecodable_events, 0);
    }
}
