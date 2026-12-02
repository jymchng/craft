//! Snapshots of the session-control surfaces: the model picker, the diff
//! overlay, the `@` workspace completion, the compaction lines and the
//! context indicator, at 80x24 and 120x40.
//!
//! Regenerate with `INSTA_UPDATE=always cargo test -p craft-tui controls_snapshots`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Duration;
use crossterm::event::KeyCode;
use insta::assert_snapshot;
use serde_json::{Value, json};

use super::fixtures::{Harness, SES, item, now};
use super::{key, typed};
use crate::client::{ClientRequest, ResponseData};
use crate::events::TuiEvent;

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

fn opened() -> Harness {
    let mut h = Harness::new();
    h.open_default();
    h
}

#[test]
fn model_picker() {
    let mut h = opened();
    h.command("/model");
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListModels),
        ResponseData::Models {
            items: from(json!([
                {"id": "craft-large", "provider_id": "anthropic", "name": "Craft Large",
                 "context_window": 200000, "capabilities": ["tools", "streaming", "vision"]},
                {"id": "craft-think", "provider_id": "anthropic", "name": "Craft Think",
                 "context_window": 1000000, "capabilities": ["tools", "reasoning"]},
                {"id": "gpt-local", "provider_id": "openai", "name": "gpt-local",
                 "capabilities": ["tools"]},
            ])),
            truncated: false,
        },
    );
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Right));
    h.event(key(KeyCode::Right));
    snap("model_picker", &h);
}

#[test]
fn diff_overlay() {
    let mut h = opened();
    h.command("/diff");
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::WorkspaceStatus { .. }),
        ResponseData::GitStatus(Box::new(from(json!({
            "branch": "main", "ahead": 2, "clean": false,
            "files": [
                {"path": "assets/logo.png", "change": "added", "staged": true},
                {"path": "notes.txt", "change": "untracked"},
                {"path": "src/lexer.rs", "change": "modified", "unstaged": true},
            ]
        })))),
    );
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::WorkspaceDiff { .. }),
        ResponseData::Diff(Box::new(from(json!({
            "base": "abc123", "additions": 4, "deletions": 2,
            "files": [
                {"path": "assets/logo.png", "change": "added", "binary": true},
                {"path": "notes.txt", "change": "untracked", "additions": 1, "deletions": 0,
                 "diff": "@@ -0,0 +1 @@\n+remember the milk\n"},
                {"path": "src/lexer.rs", "change": "modified", "additions": 3, "deletions": 2,
                 "diff": "@@ -10,4 +10,5 @@ impl Lexer {\n     fn next(&mut self) {\n-        self.pos += 1;\n-        self.peek()\n+        self.pos = self.pos.saturating_add(1);\n+        self.skip_whitespace();\n+        self.peek()\n     }\n", "truncated": true},
            ]
        })))),
    );
    snap("diff_list", &h);
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Enter));
    snap("diff_detail", &h);
}

#[test]
fn at_completion_popup() {
    let mut h = opened();
    h.events(typed("explain @src/le"));
    h.event(TuiEvent::Timer(now() + Duration::seconds(1)));
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListFiles { .. }),
        ResponseData::Files(Box::new(from(json!({
            "items": [
                {"path": "src/ast", "kind": "directory"},
                {"path": "src/ast/expr.rs", "kind": "file"},
                {"path": "src/lexer.rs", "kind": "file"},
                {"path": "src/lexer_tests.rs", "kind": "file"},
                {"path": "src/level", "kind": "directory"},
                {"path": "src/main.rs", "kind": "file"},
            ],
            "page": {}, "source": "git"
        })))),
    );
    snap("at_completion", &h);
}

#[test]
fn compaction_lines() {
    let mut h = opened();
    let mut user = item(
        SES,
        "itm_u1",
        1,
        "user_message",
        "completed",
        json!({"text": "Fix the parser"}),
    );
    user["turn_id"] = json!("trn_1");
    h.emit("item.created", json!({"item": user}));
    let request = "Compaction requested (with instructions).\n<!--craft.context.compact_request/v1 {\"instructions\":\"keep the API decisions\"} -->";
    let mut input = item(
        SES,
        "itm_c1",
        2,
        "status_update",
        "completed",
        json!({"message": request}),
    );
    input["turn_id"] = json!("trn_2");
    h.emit("item.created", json!({"item": input}));
    let summary = "Earlier conversation compacted (items 1-1).\n<!--craft.context.summary/v1 {\"covered_items\":12,\"summary\":\"s\",\"trigger\":\"manual\",\"tokens_before\":45200,\"tokens_after\":3100} -->";
    let mut output = item(
        SES,
        "itm_c2",
        3,
        "status_update",
        "completed",
        json!({"message": summary}),
    );
    output["turn_id"] = json!("trn_2");
    h.emit("item.created", json!({"item": output}));
    snap("compaction_lines", &h);
}

#[test]
fn context_indicator() {
    let mut h = opened();
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::SessionContext { .. }),
        ResponseData::Context(Box::new(from(json!({
            "session_id": SES, "model_id": "craft-large", "context_window": 200000,
            "last_input_tokens": 172000, "compaction_strategy": "summarize",
            "compaction_threshold": 0.8, "summary_active": false
        })))),
    );
    snap("context_indicator", &h);
}
