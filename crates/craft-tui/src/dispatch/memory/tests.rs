//! Dispatcher tests of the memory surfaces: `/memory` (both tabs, edit,
//! delete, restore), `/remember` with a near-duplicate, the transcript
//! lines, the change feed with its resync, and the capability gating.
//! Headless, without a server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use chrono::Duration;
use crossterm::event::KeyCode;
use serde_json::json;

use crate::actions::{Effect, MemoryEdit};
use crate::app::Registries;
use crate::client::{ClientRequest, ResponseData};
use crate::events::{FailureKind, InputEvent, TuiEvent};
use crate::navigation::routes;
use crate::state::memory::MEMORY_POLL_SECS;
use crate::state::{Caps, ControlCaps, Dialog, MemoryCaps};
use crate::testing::fixtures::{Harness, SES, item, now, sid};
use crate::testing::key;
use crate::testing::memory_fixtures::{
    BODY, DEPLOY, OLD, answer, from, memory, memory_json, memory_open, revisions, rpc_failure, take,
};

fn open_detail(h: &mut Harness) {
    h.event(key(KeyCode::Tab));
    h.event(key(KeyCode::Enter));
    answer(
        h,
        |r| matches!(r, ClientRequest::MemoryRevisions { .. }),
        revisions(),
    );
    answer(
        h,
        |r| matches!(r, ClientRequest::GetMemory { .. }),
        memory(3, BODY),
    );
}

fn memory_effect(h: &Harness) -> Option<MemoryEdit> {
    h.effects.iter().rev().find_map(|e| match e {
        Effect::EditMemory(edit) => Some(edit.clone()),
        _ => None,
    })
}

// ----- /memory: Instructions -----------------------------------------------------------------

#[test]
fn memory_opens_on_the_instruction_files_in_injection_order() {
    let h = memory_open();
    assert_eq!(h.route(), routes::MEMORY);
    let screen = h.screen(120, 40);
    for text in [
        "Instructions (5)",
        "Memories (3)",
        "5 files in the model's context · 5.2 KB of 40.0 KB budget",
        "user     /home/dev/.claude/CLAUDE.md  812 B",
        "project  CLAUDE.md  3.4 KB",
        "@docs/style.md",
        "docs/CLAUDE.md  300 B  [on demand, untrusted]",
        "managed  /etc/craft/managed.md",
        "Label     user's private global instructions for all projects",
        "Enter opens it in $EDITOR on this machine",
        "Skipped or cut (1)",
        "depth_exceeded",
    ] {
        assert!(screen.contains(text), "missing {text:?}\n{screen}");
    }
    let user = screen.find("/home/dev/.claude/CLAUDE.md").unwrap();
    let project = screen.find("CLAUDE.md  3.4 KB").unwrap();
    assert!(user < project, "user files come first");
}

#[test]
fn enter_opens_owned_instruction_files_and_never_managed_ones() {
    let mut h = memory_open();
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Enter));
    assert_eq!(
        h.effects.last(),
        Some(&Effect::OpenFile("/repo/CLAUDE.md".to_owned()))
    );
    // Back from the editor: the files are resolved again.
    h.event(TuiEvent::Input(InputEvent::FileEdited {
        path: "/repo/CLAUDE.md".to_owned(),
        result: Ok(()),
    }));
    assert!(
        h.last_notice()
            .contains("the next model request reads it again")
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ResolveInstructions { .. }))
            .is_some()
    );
    // The managed policy file is read-only.
    h.effects.clear();
    for _ in 0..4 {
        h.event(key(KeyCode::Down));
    }
    h.event(key(KeyCode::Enter));
    assert!(!h.effects.iter().any(|e| matches!(e, Effect::OpenFile(_))));
    assert_eq!(h.last_notice(), "Managed policy files are read-only here");
    assert!(
        h.screen(120, 40)
            .contains("A managed policy file: read-only here")
    );
    // A failed editor is reported, nothing else happens.
    h.event(TuiEvent::Input(InputEvent::FileEdited {
        path: "/x".to_owned(),
        result: Err("`/x` is not on this machine".to_owned()),
    }));
    assert!(h.last_notice().contains("not on this machine"));
}

// ----- /memory: Memories ---------------------------------------------------------------------

#[test]
fn memories_are_filtered_by_scope_type_and_status() {
    let mut h = memory_open();
    h.event(key(KeyCode::Tab));
    let screen = h.screen(120, 40);
    assert!(screen.contains("deploy-steps"), "{screen}");
    assert!(screen.contains("!review-style"), "tainted marker\n{screen}");
    assert!(screen.contains("prefers-terse"), "{screen}");
    assert!(!screen.contains("old-ci"), "deleted are hidden\n{screen}");
    // Scope: user.
    h.event(key(KeyCode::Char('s')));
    let screen = h.screen(120, 40);
    assert!(screen.contains("Scope: user"), "{screen}");
    assert!(screen.contains("prefers-terse") && !screen.contains("deploy-steps"));
    // Scope: project, type: feedback.
    h.event(key(KeyCode::Char('s')));
    h.event(key(KeyCode::Char('t')));
    h.event(key(KeyCode::Char('t')));
    let screen = h.screen(120, 40);
    assert!(screen.contains("Type: feedback"), "{screen}");
    assert!(screen.contains("review-style") && !screen.contains("deploy-steps"));
    // Every type again, deleted shown.
    h.event(key(KeyCode::Char('t')));
    h.event(key(KeyCode::Char('t')));
    h.event(key(KeyCode::Char('t')));
    h.event(key(KeyCode::Char('h')));
    let screen = h.screen(120, 40);
    assert!(screen.contains("(deleted) CI used Jenkins"), "{screen}");
}

#[test]
fn an_entry_opens_with_its_body_links_claims_and_history() {
    let mut h = memory_open();
    open_detail(&mut h);
    let screen = h.screen(120, 40);
    for text in [
        "deploy-steps · project · project scope · revision 3",
        "Written by model in session ses_1",
        "Links: release-checklist (related)",
        "Claims: Makefile found, --skip-tests missing",
        "Run `make release` from a clean main.",
        "r3   updated",
        "r1   created",
    ] {
        assert!(screen.contains(text), "missing {text:?}\n{screen}");
    }
    // Enter on an older revision shows it.
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Enter));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::GetMemory { .. }));
    assert!(matches!(
        request,
        ClientRequest::GetMemory {
            revision: Some(2),
            ..
        }
    ));
    h.respond(id, memory(2, "older text"));
    let screen = h.screen(120, 40);
    assert!(
        screen.contains("revision 2 (viewing; current is 3)"),
        "{screen}"
    );
    assert!(screen.contains("older text"));
    // Esc closes the detail, a second Esc the overlay.
    h.event(key(KeyCode::Esc));
    assert!(h.state.ui.memory.detail.is_none());
    h.event(key(KeyCode::Esc));
    assert_eq!(h.route(), routes::CONVERSATION);
}

#[test]
fn edit_sends_the_new_body_against_the_revision_it_was_made_from() {
    let mut h = memory_open();
    open_detail(&mut h);
    h.event(key(KeyCode::Char('e')));
    let edit = memory_effect(&h).expect("the body goes to the editor");
    assert_eq!(edit.revision, 3);
    assert_eq!(edit.body, BODY);
    // Unchanged: nothing is sent.
    h.event(TuiEvent::Input(InputEvent::MemoryEdited {
        edit: edit.clone(),
        result: Ok(format!("{BODY}\n")),
    }));
    assert_eq!(h.last_notice(), "Memory deploy-steps unchanged");
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::UpdateMemory { .. }))
            .is_none()
    );
    // Changed: `memory.update` with the precondition.
    h.event(TuiEvent::Input(InputEvent::MemoryEdited {
        edit,
        result: Ok("Run `make release`.".to_owned()),
    }));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::UpdateMemory { .. }));
    assert_eq!(
        request,
        ClientRequest::UpdateMemory {
            session_id: sid(SES),
            memory_id: DEPLOY.parse().unwrap(),
            expected_revision: 3,
            description: None,
            body: Some("Run `make release`.".to_owned()),
        }
    );
    h.respond(id, memory(4, "Run `make release`."));
    assert_eq!(
        h.last_notice(),
        "Updated memory: deploy-steps (project), now revision 4"
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::MemoryRevisions { .. }))
            .is_some(),
        "the history is read again"
    );
    let listed = h.state.app.memory.entry(&DEPLOY.parse().unwrap()).unwrap();
    assert_eq!(listed.revision, 4);
}

#[test]
fn edit_from_the_list_fetches_the_body_first() {
    let mut h = memory_open();
    h.event(key(KeyCode::Tab));
    h.event(key(KeyCode::Char('e')));
    assert!(memory_effect(&h).is_none());
    let (id, _) = take(&mut h, |r| {
        matches!(r, ClientRequest::GetMemory { revision: None, .. })
    });
    h.respond(id, memory(3, BODY));
    assert_eq!(memory_effect(&h).unwrap().body, BODY);
}

#[test]
fn a_stale_edit_is_reported_and_the_entry_reloaded() {
    let mut h = memory_open();
    open_detail(&mut h);
    h.action(crate::actions::AppCommand::UpdateMemory {
        memory_id: DEPLOY.parse().unwrap(),
        expected_revision: 3,
        description: None,
        body: Some("x".into()),
    });
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::UpdateMemory { .. }));
    h.fail(
        id,
        rpc_failure(
            FailureKind::Conflict,
            -32005,
            json!({"reason": "revision_conflict", "current_revision": 5}),
        ),
    );
    assert!(h.last_notice().contains("it changed since it was loaded"));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::GetMemory { revision: None, .. }))
            .is_some()
    );
}

#[test]
fn delete_asks_first_and_keeps_the_entry_restorable() {
    let mut h = memory_open();
    h.event(key(KeyCode::Tab));
    h.event(key(KeyCode::Char('d')));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::DeleteMemory { .. }))
            .is_none(),
        "nothing before the confirmation"
    );
    h.event(key(KeyCode::Char('y')));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::DeleteMemory { .. }));
    assert!(matches!(
        request,
        ClientRequest::DeleteMemory {
            expected_revision: 3,
            ..
        }
    ));
    let mut deleted = memory_json(4, BODY);
    deleted["status"] = json!("deleted");
    h.respond(id, ResponseData::Memory(Box::new(from(deleted))));
    assert!(h.last_notice().starts_with("Deleted memory: deploy-steps."));
    let visible = h.state.ui.memory.visible(&h.state.app.memory);
    assert!(
        visible.iter().all(|e| e.name != "deploy-steps"),
        "hidden now"
    );
}

#[test]
fn restore_makes_an_older_revision_current() {
    let mut h = memory_open();
    open_detail(&mut h);
    // The newest revision is current: nothing to restore.
    h.event(key(KeyCode::Char('r')));
    assert_eq!(
        h.last_notice(),
        "That is the current revision: pick an older one"
    );
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Char('r')));
    assert!(matches!(
        h.state.ui.overlays.dialog,
        Some(Dialog::Confirm { .. })
    ));
    h.event(key(KeyCode::Char('y')));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::RestoreMemory { .. }));
    assert_eq!(
        request,
        ClientRequest::RestoreMemory {
            session_id: sid(SES),
            memory_id: DEPLOY.parse().unwrap(),
            from_revision: 2,
            expected_revision: 3,
        }
    );
    h.respond(id, memory(4, "restored"));
    assert_eq!(
        h.last_notice(),
        "Restored memory: deploy-steps to revision 2 (now revision 4)"
    );
}

#[test]
fn a_deleted_entry_can_be_restored_from_its_history() {
    let mut h = memory_open();
    h.event(key(KeyCode::Tab));
    h.event(key(KeyCode::Char('h')));
    // old-ci is the last row.
    for _ in 0..3 {
        h.event(key(KeyCode::Down));
    }
    h.event(key(KeyCode::Enter));
    let revisions = ResponseData::MemoryRevisions(from(json!([
        {"memory_id": OLD, "revision": 1, "change": "created", "status": "active",
         "name": "old-ci", "type": "project", "description": "d", "content_sha256": "1",
         "change_seq": 2, "origin": {"actor": "model"}, "recorded_at": "2026-11-01T09:00:00Z"},
        {"memory_id": OLD, "revision": 2, "change": "deleted", "status": "deleted",
         "name": "old-ci", "type": "project", "description": "d", "content_sha256": "1",
         "change_seq": 5, "origin": {"actor": "user"}, "reason": "deleted in the TUI",
         "recorded_at": "2026-11-02T09:00:00Z"}
    ])));
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::MemoryRevisions { .. }),
        revisions,
    );
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Char('r')));
    h.event(key(KeyCode::Char('y')));
    let (_, request) = take(&mut h, |r| matches!(r, ClientRequest::RestoreMemory { .. }));
    assert!(matches!(
        request,
        ClientRequest::RestoreMemory {
            from_revision: 1,
            expected_revision: 2,
            ..
        }
    ));
}

// ----- /remember -------------------------------------------------------------------------------

#[test]
fn remember_saves_a_project_fact_with_one_enter() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/remember Deploys go through make release");
    assert_eq!(h.route(), routes::REMEMBER);
    h.event(key(KeyCode::Enter));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::SaveMemory { .. }));
    let ClientRequest::SaveMemory { draft, key, .. } = request else {
        unreachable!()
    };
    assert!(!key.is_empty(), "keyed");
    assert_eq!(draft.name, "deploys-go-through-make-release");
    assert_eq!(draft.scope.as_str(), "project");
    assert_eq!(draft.memory_type.as_str(), "project");
    assert_eq!(draft.body, "Deploys go through make release");
    h.respond(
        id,
        ResponseData::MemorySaved(Box::new(from(json!({
            "memory": memory_json(1, "Deploys go through make release"),
            "index_guidance": "The project index is near its cap: merge related memories."
        })))),
    );
    let notices = h.notices();
    assert!(notices.contains(&"Saved memory: deploy-steps (project)".to_owned()));
    assert!(notices.iter().any(|n| n.contains("near its cap")));
    assert_eq!(h.route(), routes::CONVERSATION);
}

#[test]
fn remember_picks_type_and_scope() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/remember");
    for c in "be terse".chars() {
        h.event(crate::testing::char_key(c));
    }
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Right)); // type: feedback
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Right)); // scope: user
    h.event(key(KeyCode::Down));
    for c in "terse".chars() {
        h.event(crate::testing::char_key(c));
    }
    h.event(key(KeyCode::Down));
    h.event(key(KeyCode::Enter));
    let (_, request) = take(&mut h, |r| matches!(r, ClientRequest::SaveMemory { .. }));
    let ClientRequest::SaveMemory { draft, .. } = request else {
        unreachable!()
    };
    assert_eq!(
        (
            draft.name.as_str(),
            draft.memory_type.as_str(),
            draft.scope.as_str()
        ),
        ("terse", "feedback", "user")
    );
}

#[test]
fn a_near_duplicate_is_offered_for_update_instead() {
    let mut h = Harness::new();
    h.open_default();
    h.command("/remember Deploys go through make release");
    h.event(key(KeyCode::Enter));
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::SaveMemory { .. }));
    h.fail(
        id,
        rpc_failure(
            FailureKind::Conflict,
            -32005,
            json!({"reason": "already_exists", "near_duplicates": [
                {"memory_id": DEPLOY, "name": "deploy-steps", "type": "project",
                 "scope": {"kind": "project", "id": "prj_1"}, "revision": 3,
                 "description": "Deploys go through make release; never by hand"}
            ]}),
        ),
    );
    assert!(
        h.last_notice()
            .contains("pick it below to update it instead")
    );
    assert_eq!(h.route(), routes::REMEMBER, "the form stays");
    let screen = h.screen(120, 40);
    assert!(
        screen.contains("deploy-steps (project, project, r3)"),
        "{screen}"
    );
    // The duplicate is focused: Enter updates it.
    h.event(key(KeyCode::Enter));
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::UpdateMemory { .. }));
    assert_eq!(
        request,
        ClientRequest::UpdateMemory {
            session_id: sid(SES),
            memory_id: DEPLOY.parse().unwrap(),
            expected_revision: 3,
            description: Some("Deploys go through make release".to_owned()),
            body: Some("Deploys go through make release".to_owned()),
        }
    );
    h.respond(id, memory(4, "Deploys go through make release"));
    assert_eq!(h.route(), routes::CONVERSATION);
}

// ----- transcript lines -----------------------------------------------------------------------

#[test]
fn memory_and_instruction_events_become_dim_lines_without_bodies() {
    let mut h = Harness::new();
    h.open_default();
    let mut user = item(
        SES,
        "itm_u1",
        1,
        "user_message",
        "completed",
        json!({"text": "Hello there"}),
    );
    user["turn_id"] = json!("trn_1");
    h.emit("item.created", json!({"item": user}));
    h.emit(
        "instructions.loaded",
        json!({"path": "docs/CLAUDE.md", "kind": "nested", "activated_at_item": 1}),
    );
    h.emit(
        "memory.updated",
        json!({"memory_id": DEPLOY, "revision": 2, "name": "deploy-steps",
               "scope": {"kind": "project", "id": "p"}, "type": "project", "change_seq": 3,
               "actor": "model", "body": "THE BODY", "tainted_by": ["http.fetch"]}),
    );
    h.emit(
        "memory.deleted",
        json!({"memory_id": DEPLOY, "revision": 3, "name": "deploy-steps",
               "scope": {"kind": "project", "id": "p"}, "type": "project", "change_seq": 4,
               "actor": "user"}),
    );
    let screen = h.screen(120, 30);
    assert!(screen.contains("Loaded docs/CLAUDE.md"), "{screen}");
    assert!(
        screen.contains(
            "Updated memory: deploy-steps (project) after untrusted output of http.fetch"
        ),
        "{screen}"
    );
    assert!(screen.contains("Deleted memory: deploy-steps (project)"));
    assert!(!screen.contains("THE BODY"));
    let hi = screen.find("Hello there").unwrap();
    let loaded = screen.find("Loaded docs/CLAUDE.md").unwrap();
    assert!(hi < loaded, "after the item it followed");
}

// ----- the change feed -----------------------------------------------------------------------

fn changes(items: serde_json::Value, next: u64, more: bool) -> ResponseData {
    ResponseData::MemoryChanges(Box::new(from(json!({
        "changes": items, "next_since": next, "head": next, "has_more": more
    }))))
}

#[test]
fn the_list_stays_live_through_the_change_feed() {
    let mut h = memory_open();
    assert_eq!(
        h.state.app.memory.cursor,
        Some(9),
        "the newest listed change"
    );
    // A memory event of this session asks the feed.
    h.emit(
        "memory.deleted",
        json!({"memory_id": DEPLOY, "revision": 4, "name": "deploy-steps",
               "scope": {"kind": "project", "id": "p"}, "type": "project", "change_seq": 12,
               "actor": "model"}),
    );
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::MemoryChanges { .. }));
    assert!(matches!(
        request,
        ClientRequest::MemoryChanges { since: 9, .. }
    ));
    h.respond(
        id,
        changes(
            json!([{"seq": 12, "memory_id": DEPLOY, "revision": 4, "kind": "deleted",
                    "scope": {"kind": "project", "id": "p"}, "name": "deploy-steps",
                    "at": "2026-12-01T10:00:00Z"}]),
            12,
            true,
        ),
    );
    let entry = h.state.app.memory.entry(&DEPLOY.parse().unwrap()).unwrap();
    assert_eq!(entry.status.as_str(), "deleted");
    assert_eq!(h.state.app.memory.cursor, Some(12));
    // `has_more`: the next page follows at once; a new entry needs the list.
    let (id, request) = take(&mut h, |r| matches!(r, ClientRequest::MemoryChanges { .. }));
    assert!(matches!(
        request,
        ClientRequest::MemoryChanges { since: 12, .. }
    ));
    h.respond(
        id,
        changes(
            json!([{"seq": 13, "memory_id": "mem_01890a5d-ac96-774b-bcce-b302099a8099",
                    "revision": 1, "kind": "created", "scope": {"kind": "user", "id": "u"},
                    "name": "new-one", "at": "2026-12-01T10:00:00Z"}]),
            13,
            false,
        ),
    );
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListMemories { .. }))
            .is_some()
    );
}

#[test]
fn an_expired_cursor_relists_and_continues_from_resync_from() {
    let mut h = memory_open();
    h.event(TuiEvent::Timer(
        now() + Duration::seconds(MEMORY_POLL_SECS + 1),
    ));
    let (id, _) = take(&mut h, |r| matches!(r, ClientRequest::MemoryChanges { .. }));
    h.fail(
        id,
        rpc_failure(
            FailureKind::Other,
            -32008,
            json!({"feed": "memory", "reason": "cursor_expired", "requested_since": 9,
                   "floor": 40, "head": 50, "resync_from": 50}),
        ),
    );
    assert_eq!(h.state.app.memory.resyncs, 1);
    assert_eq!(h.state.app.memory.cursor, None);
    answer(
        &mut h,
        |r| matches!(r, ClientRequest::ListMemories { .. }),
        crate::testing::memory_fixtures::listing(),
    );
    assert_eq!(h.state.app.memory.cursor, Some(50));
    h.event(TuiEvent::Timer(
        now() + Duration::seconds(2 * MEMORY_POLL_SECS + 2),
    ));
    let (_, request) = take(&mut h, |r| matches!(r, ClientRequest::MemoryChanges { .. }));
    assert!(matches!(
        request,
        ClientRequest::MemoryChanges { since: 50, .. }
    ));
}

#[test]
fn the_feed_is_not_polled_when_the_overlay_is_closed() {
    let mut h = memory_open();
    h.event(key(KeyCode::Esc));
    h.event(TuiEvent::Timer(now() + Duration::seconds(60)));
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::MemoryChanges { .. }))
            .is_none()
    );
}

// ----- capability gating ---------------------------------------------------------------------

#[test]
fn without_the_methods_the_commands_are_dimmed_with_the_reason() {
    let caps = Caps {
        controls: ControlCaps::all(),
        memory: MemoryCaps::default(),
        ..Caps::all()
    };
    let mut h = Harness::with_registries(Registries::builtin(), caps);
    h.open_default();
    h.command("/memory");
    assert_ne!(h.route(), routes::MEMORY);
    assert!(
        h.last_notice()
            .contains("`instructions.resolve` and `memory.list` are not available"),
        "{}",
        h.last_notice()
    );
    h.command("/remember x");
    assert!(h.last_notice().contains("`memory.save` is not available"));
    // Only the instructions listed: the Memories tab says what is missing.
    let caps = Caps {
        memory: MemoryCaps {
            instructions: true,
            ..MemoryCaps::default()
        },
        ..Caps::all()
    };
    let mut h = Harness::with_registries(Registries::builtin(), caps);
    h.open_default();
    h.command("/memory memories");
    assert_eq!(h.route(), routes::MEMORY);
    assert!(
        h.take_request(|r| matches!(r, ClientRequest::ListMemories { .. }))
            .is_none()
    );
    assert!(
        h.screen(120, 30)
            .contains("Agentic memory is not available on this server (memory.list)")
    );
}
