//! Snapshots of the memory surfaces: the `/memory` tabs, the entry detail,
//! the `/remember` form (with near-duplicates) and the memory and
//! instruction lines of the transcript, at 80x24 and 120x40.
//!
//! Regenerate with `INSTA_UPDATE=always cargo test -p craft-tui memory_snapshots`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crossterm::event::KeyCode;
use insta::assert_snapshot;
use serde_json::json;

use super::fixtures::{Harness, SES, item};
use super::key;
use super::memory_fixtures::{
    BODY, DEPLOY, answer, memory, memory_open, revisions, rpc_failure, take,
};
use crate::client::ClientRequest;
use crate::events::FailureKind;

const SIZES: [(u16, u16); 2] = [(80, 24), (120, 40)];

fn snap(name: &str, h: &Harness) {
    for (width, height) in SIZES {
        assert_snapshot!(format!("{name}_{width}x{height}"), h.screen(width, height));
    }
}

#[test]
fn memory_instructions_tab() {
    let mut h = memory_open();
    h.event(key(KeyCode::Down));
    snap("memory_instructions", &h);
}

#[test]
fn memory_memories_tab() {
    let mut h = memory_open();
    h.event(key(KeyCode::Tab));
    snap("memory_memories", &h);
}

#[test]
fn memory_entry_detail() {
    let mut h = memory_open();
    h.event(key(KeyCode::Tab));
    h.event(key(KeyCode::Enter));
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::MemoryRevisions { .. }),
        revisions(),
    );
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::GetMemory { .. }),
        memory(3, BODY),
    );
    h.event(key(KeyCode::Down));
    snap("memory_detail", &h);
}

#[test]
fn remember_form_with_near_duplicates() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/remember feedback Deploys go through make release, never by hand");
    snap("remember_form", &h);
    h.event(key(KeyCode::Enter));
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::SaveMemory { .. }));
    h.fail(
        id,
        rpc_failure(
            FailureKind::Conflict,
            -32005,
            json!({"reason": "already_exists", "near_duplicates": [
                {"memory_id": DEPLOY, "name": "deploys-go-through-make-release-never",
                 "scope": {"kind": "project", "id": "prj_1"}, "type": "project",
                 "revision": 3, "description": "Deploys go through make release"}
            ]}),
        ),
    );
    snap("remember_duplicates", &h);
}

#[test]
fn transcript_memory_and_instruction_lines() {
    let mut h = Harness::new();
    h.open_default();
    let mut user = item(
        SES,
        "itm_u1",
        1,
        "user_message",
        "completed",
        json!({"text": "How do we deploy?"}),
    );
    user["turn_id"] = json!("trn_1");
    h.emit("item.created", json!({"item": user}));
    let mut read = item(
        SES,
        "itm_t1",
        2,
        "assistant_message",
        "completed",
        json!({"text": "Reading the docs first."}),
    );
    read["turn_id"] = json!("trn_1");
    h.emit("item.created", json!({"item": read}));
    h.emit(
        "instructions.loaded",
        json!({"path": "docs/CLAUDE.md", "kind": "nested", "trigger": "docs/guide.md",
               "tool_name": "fs_read", "sha256": "d".repeat(64), "activated_at_item": 2}),
    );
    h.emit(
        "memory.recalled",
        json!({"trigger": "tool", "memory_watermark": 9,
               "hits": [{"memory_id": DEPLOY, "revision": 3, "score": 0.9},
                        {"memory_id": DEPLOY, "revision": 2, "score": 0.4}]}),
    );
    h.emit(
        "memory.saved",
        json!({"memory_id": DEPLOY, "revision": 1, "name": "deploy-steps",
               "scope": {"kind": "project", "id": "prj_1"}, "type": "project",
               "change_seq": 10, "actor": "model"}),
    );
    snap("transcript_memory_lines", &h);
}
