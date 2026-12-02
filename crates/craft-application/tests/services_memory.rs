//! The agentic memory service (WP12 T3) over the in-memory store: scope
//! authorization, secret refusal, provenance and taint, revisions and
//! conflicts, limits, the change feed with resync, metadata-only session
//! events, and export/import in the Claude Code layout.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use craft_application::ports::{
    BodyEdit, EventFilter, MemoryCaller, MemoryPatch, MemoryRecall, MemoryRepository, MemorySave,
    MemoryService, MemoryServiceError, MemoryStatusFilter, MemoryTarget, PageRequest, SessionRepo,
};
use craft_application::services::testing::Harness;
use craft_application::services::{
    AgenticMemoryService, ErrorKind, ImportConflict, ImportFile, ImportOutcome, ImportRequest,
    MemoryContext, MemoryListFilter, MemoryServiceConfig, Principal,
};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    LinkRelation, MemoryActor, MemoryName, MemoryScope, MemoryScopeKind, MemoryType, NewSession,
    Session,
};
use craft_domain::events::payloads::{MemoryRecallTrigger, SessionCreatedPayload};
use craft_domain::events::{EventPayload, EventType};
use craft_domain::hierarchy::DelegationLimits;
use craft_domain::ids::{SessionId, ToolExecutionId, TurnId};
use craft_domain::names::ToolId;
use craft_memory::{MemoryLimits, SecretDetector};

fn n(s: &str) -> MemoryName {
    MemoryName::new(s).unwrap()
}

fn save(name: &str, ty: MemoryType, description: &str, body: &str) -> MemorySave {
    MemorySave {
        name: n(name),
        memory_type: ty,
        description: description.to_owned(),
        body: body.to_owned(),
        scope: None,
        links: Vec::new(),
    }
}

fn service(h: &Harness) -> AgenticMemoryService {
    AgenticMemoryService::new(Arc::clone(&h.ctx), Arc::new(h.store.clone()))
}

fn in_session(s: &Session) -> MemoryContext {
    MemoryContext {
        session_id: Some(s.id),
        ..MemoryContext::default()
    }
}

fn by_name(name: &str) -> MemoryTarget {
    MemoryTarget::Name {
        name: n(name),
        scope: None,
    }
}

async fn memory_events(h: &Harness, session: &SessionId) -> Vec<craft_domain::events::Event> {
    h.ctx
        .ports
        .events
        .read_range(session, None, None, 1000, &EventFilter::default())
        .await
        .unwrap()
        .into_iter()
        .filter(|e| e.event_type().as_str().starts_with("memory."))
        .collect()
}

async fn child_of(h: &Harness, parent: &Session) -> Session {
    let now = h.ctx.now();
    let child = Session::new_child(
        parent,
        parent.workspace_id,
        NewSession {
            title: Some("child".into()),
            description: String::new(),
            execution_mode: craft_domain::entities::ExecutionMode::Foreground,
            config: Default::default(),
            tags: vec![],
        },
        &[parent.id],
        0,
        &DelegationLimits::default(),
        now,
    )
    .unwrap();
    let cmd = h.ctx.system_command("test.child");
    let created = h
        .ctx
        .event(
            &cmd,
            child.id,
            EventPayload::SessionCreated(SessionCreatedPayload {
                project_id: child.project_id,
                workspace_id: child.workspace_id,
                owner_id: child.owner_id,
                parent_session_id: Some(parent.id),
                title: child.title.clone(),
                execution_mode: child.execution_mode,
            }),
        )
        .unwrap();
    SessionRepo::create(&h.store, child, vec![created])
        .await
        .unwrap()
        .0
        .value
}

// ---- authorization ------------------------------------------------------------------------------

#[tokio::test]
async fn scopes_follow_session_and_project_access() {
    let h = Harness::new().await;
    let mem = service(&h);
    let session = h.seed_session("a").await;
    let ctx = in_session(&session);

    // The owner saves a project memory through the session.
    let saved = mem
        .save_as(
            &h.owner,
            &ctx,
            save(
                "build",
                MemoryType::Project,
                "How to build",
                "Run `make probe`.",
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        saved.entry.scope,
        MemoryScope::Project {
            project_id: h.project.id
        }
    );
    assert_eq!(saved.entry.origin.actor, MemoryActor::User);
    assert_eq!(saved.entry.origin.session_id, Some(session.id));

    // A stranger sees neither the session nor the project.
    let stranger = h.stranger();
    let e = mem
        .list_as(
            &stranger,
            &ctx,
            MemoryListFilter::default(),
            &PageRequest::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    let by_project = MemoryContext {
        project_id: Some(h.project.id),
        ..MemoryContext::default()
    };
    let e = mem
        .get_as(&stranger, &by_project, &by_name("build"), None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    // Without a context the stranger has only its own user scope.
    let page = mem
        .list_as(
            &stranger,
            &MemoryContext::default(),
            MemoryListFilter::default(),
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert!(page.items.is_empty());
    let e = mem
        .get_as(
            &stranger,
            &MemoryContext::default(),
            &MemoryTarget::Id(saved.entry.id),
            None,
        )
        .await
        .unwrap_err();
    assert_eq!(
        e.kind(),
        ErrorKind::NotFound,
        "no hint that the entry exists"
    );

    // An observer of the session reads but cannot write.
    let observer = h.member(&session, AccessLevel::Observer);
    let page = mem
        .list_as(
            &observer,
            &ctx,
            MemoryListFilter::default(),
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(page.items.len(), 1);
    let e = mem
        .save_as(&observer, &ctx, save("x", MemoryType::Project, "x", "x"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    // An editor writes.
    let editor = h.member(&session, AccessLevel::Editor);
    mem.save_as(&editor, &ctx, save("y", MemoryType::Project, "y", "y"))
        .await
        .unwrap();

    // Two contexts at once are refused.
    let both = MemoryContext {
        session_id: Some(session.id),
        project_id: Some(h.project.id),
        ..MemoryContext::default()
    };
    let e = mem
        .list_as(
            &h.owner,
            &both,
            MemoryListFilter::default(),
            &PageRequest::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
}

#[tokio::test]
async fn user_scope_belongs_to_the_principal() {
    let h = Harness::new().await;
    let mem = service(&h);
    let session = h.seed_session("a").await;
    // A user-type memory defaults to the user scope.
    let saved = mem
        .save_as(
            &h.owner,
            &MemoryContext::default(),
            save(
                "role",
                MemoryType::User,
                "Senior Rust engineer",
                "Prefers terse answers.",
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        saved.entry.scope,
        MemoryScope::User {
            user_id: h.owner.user_id
        }
    );
    // A collaborator on the owner's session sees the project, never the
    // owner's user memories.
    let editor = h.member(&session, AccessLevel::Editor);
    let page = mem
        .list_as(
            &editor,
            &in_session(&session),
            MemoryListFilter::default(),
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert!(page.items.is_empty());
    // The model of the session (its owner's caller) sees it.
    let caller = mem
        .session_caller(&session.id, None, None, Vec::new())
        .await
        .unwrap();
    let index = mem.index(&caller).await.unwrap();
    assert_eq!(index.len(), 1);
}

#[tokio::test]
async fn session_scope_is_visible_to_descendants_and_not_to_siblings() {
    let h = Harness::new().await;
    let mem = service(&h);
    let parent = h.seed_session("parent").await;
    let child = child_of(&h, &parent).await;
    let sibling = h.seed_session("sibling").await;
    let mut note = save(
        "scratch",
        MemoryType::Project,
        "Scratch note",
        "Remember the plan.",
    );
    note.scope = Some(MemoryScopeKind::Session);
    mem.save_as(&h.owner, &in_session(&parent), note)
        .await
        .unwrap();
    let list = |s: Session| {
        let mem = mem.clone();
        let owner = h.owner.clone();
        async move {
            mem.list_as(
                &owner,
                &in_session(&s),
                MemoryListFilter {
                    scopes: vec![MemoryScopeKind::Session],
                    ..MemoryListFilter::default()
                },
                &PageRequest::default(),
            )
            .await
            .unwrap()
            .items
            .len()
        }
    };
    assert_eq!(list(parent.clone()).await, 1);
    assert_eq!(
        list(child.clone()).await,
        1,
        "a child sees its parent's session memory"
    );
    assert_eq!(list(sibling).await, 0);
    // Children, forks and teammates see the same project memory as the parent.
    let a = mem
        .session_caller(&parent.id, None, None, Vec::new())
        .await
        .unwrap();
    let b = mem
        .session_caller(&child.id, None, None, Vec::new())
        .await
        .unwrap();
    assert_eq!(a.scopes.project, b.scopes.project);
    assert_eq!(a.scopes.workspace, b.scopes.workspace);
    assert_eq!(a.scopes.user, b.scopes.user);
    assert_eq!(b.scopes.sessions, vec![child.id, parent.id]);
}

// ---- secrets, provenance, events -------------------------------------------------------------

#[derive(Debug)]
struct LiteralDetector;

impl SecretDetector for LiteralDetector {
    fn detect(&self, text: &str) -> Option<&'static str> {
        text.contains("registered-value-7731")
            .then_some("registered_secret")
    }
}

#[tokio::test]
async fn secrets_are_refused_by_the_configured_detector() {
    let h = Harness::new().await;
    let mem = service(&h).with_detector(Arc::new(LiteralDetector));
    let e = mem
        .save_as(
            &h.owner,
            &MemoryContext::default(),
            save(
                "creds",
                MemoryType::Reference,
                "Deploy credentials",
                "the token is registered-value-7731",
            ),
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
    assert!(!e.message().contains("registered-value-7731"));
    // The built-in detector refuses provider keys.
    let mem = service(&h);
    let key = format!("key {}{}", concat!("gh", "p_"), "a".repeat(36));
    let e = mem
        .save_as(
            &h.owner,
            &MemoryContext::default(),
            save("creds", MemoryType::Reference, "x", &key),
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
    let page = mem
        .list_as(
            &h.owner,
            &MemoryContext::default(),
            MemoryListFilter::default(),
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert!(page.items.is_empty(), "nothing was stored");
}

#[tokio::test]
async fn model_writes_record_provenance_taint_and_metadata_only_events() {
    let h = Harness::new().await;
    let mem = service(&h);
    let session = h.seed_session("a").await;
    let turn = TurnId::new();
    let tool = ToolExecutionId::new();
    let caller = mem
        .session_caller(
            &session.id,
            Some(turn),
            Some(tool),
            vec![ToolId::new("http.fetch").unwrap()],
        )
        .await
        .unwrap();
    let body = "The canary build command is `make probe-7731`.";
    let saved = mem
        .save(
            &caller,
            save("canary", MemoryType::Project, "Canary build command", body),
        )
        .await
        .unwrap();
    let origin = &saved.entry.origin;
    assert_eq!(origin.actor, MemoryActor::Model);
    assert_eq!(origin.session_id, Some(session.id));
    assert_eq!(origin.turn_id, Some(turn));
    assert_eq!(origin.tool_execution_id, Some(tool));
    assert!(origin.is_tainted());
    let revs = h.store.revisions(&saved.entry.id).await.unwrap();
    assert_eq!(revs[0].origin, *origin);

    mem.update(
        &caller,
        MemoryPatch {
            target: by_name("canary"),
            expected_revision: Some(1),
            name: None,
            description: None,
            body: Some(BodyEdit::StrReplace {
                old: "probe-7731".into(),
                new: "probe-7732".into(),
            }),
        },
    )
    .await
    .unwrap();
    mem.link(
        &caller,
        &by_name("canary"),
        n("deploy"),
        LinkRelation::Related,
        true,
    )
    .await
    .unwrap();
    mem.delete(&caller, &by_name("canary"), None, Some("stale".into()))
        .await
        .unwrap();
    mem.restore(&caller, &MemoryTarget::Id(saved.entry.id), 2, None)
        .await
        .unwrap();
    mem.record_recall(
        &caller,
        MemoryRecall {
            trigger: MemoryRecallTrigger::Auto,
            hits: vec![(saved.entry.id, 5, 1.0)],
            watermark: 5,
        },
    )
    .await
    .unwrap();

    let events = memory_events(&h, &session.id).await;
    let types: Vec<&str> = events.iter().map(|e| e.event_type().as_str()).collect();
    assert_eq!(
        types,
        [
            "memory.saved",
            "memory.updated",
            "memory.linked",
            "memory.deleted",
            "memory.restored",
            "memory.recalled"
        ]
    );
    for e in &events {
        assert_eq!(e.envelope.turn_id, Some(turn));
        let json = serde_json::to_string(e).unwrap();
        assert!(!json.contains("canary build command is"), "no body: {json}");
        assert!(
            !json.contains("Canary build command"),
            "no description: {json}"
        );
    }
    match events[0].payload() {
        EventPayload::MemorySaved(p) => {
            assert_eq!(p.memory_id, saved.entry.id);
            assert_eq!(p.revision, 1);
            assert_eq!(p.change_seq, saved.entry.change_seq);
            assert_eq!(p.tainted_by, vec![ToolId::new("http.fetch").unwrap()]);
            assert_eq!(p.tool_execution_id, Some(tool));
        }
        other => panic!("unexpected {other:?}"),
    }
    match events[4].payload() {
        EventPayload::MemoryRestored(p) => assert_eq!(p.from_revision, Some(2)),
        other => panic!("unexpected {other:?}"),
    }
    assert_eq!(
        events[5].event_type().as_str(),
        EventType::MemoryRecalled.as_str()
    );

    // Client writes without a session context write no session event.
    mem.save_as(
        &h.owner,
        &MemoryContext {
            project_id: Some(h.project.id),
            ..MemoryContext::default()
        },
        save("other", MemoryType::Project, "Other", "Other."),
    )
    .await
    .unwrap();
    assert_eq!(memory_events(&h, &session.id).await.len(), 6);
}

// ---- revisions, conflicts, duplicates ----------------------------------------------------------

#[tokio::test]
async fn revisions_conflicts_and_restore() {
    let h = Harness::new().await;
    let mem = service(&h);
    let ctx = MemoryContext {
        project_id: Some(h.project.id),
        ..MemoryContext::default()
    };
    let first = mem
        .save_as(
            &h.owner,
            &ctx,
            save("deploy", MemoryType::Project, "Deploy", "v1"),
        )
        .await
        .unwrap()
        .entry;
    let patch = |expected, body: &str| MemoryPatch {
        target: MemoryTarget::Id(first.id),
        expected_revision: expected,
        name: None,
        description: None,
        body: Some(BodyEdit::Replace(body.to_owned())),
    };
    let v2 = mem
        .update_as(&h.owner, &ctx, patch(Some(1), "v2"))
        .await
        .unwrap();
    assert_eq!(v2.revision, 2);
    // A stale precondition is a revision conflict naming the current revision.
    let e = mem
        .update_as(&h.owner, &ctx, patch(Some(1), "v3"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    assert_eq!(
        e.details().get("reason").and_then(|v| v.as_str()),
        Some("revision_conflict")
    );
    assert_eq!(
        e.details()
            .get("current_revision")
            .and_then(serde_json::Value::as_u64),
        Some(2)
    );
    // The same content is not a new revision (natural idempotency).
    let same = mem
        .update_as(&h.owner, &ctx, patch(None, "v2"))
        .await
        .unwrap();
    assert_eq!(same.revision, 2);
    // Delete, delete again (idempotent), restore revision 1.
    let gone = mem
        .delete_as(&h.owner, &ctx, &by_name("deploy"), Some(2), None)
        .await
        .unwrap();
    assert!(!gone.is_active());
    let again = mem
        .delete_as(&h.owner, &ctx, &MemoryTarget::Id(first.id), None, None)
        .await
        .unwrap();
    assert_eq!(again.revision, gone.revision);
    let back = mem
        .restore_as(&h.owner, &ctx, &by_name("deploy"), 1, None)
        .await
        .unwrap();
    assert!(back.is_active());
    assert_eq!(back.content.body, "v1");
    assert_eq!(back.revision, 4);
    let revs = mem
        .revisions_as(&h.owner, &ctx, &MemoryTarget::Id(first.id))
        .await
        .unwrap();
    assert_eq!(
        revs.iter().map(|r| r.revision).collect::<Vec<_>>(),
        [1, 2, 3, 4]
    );
    // A past revision is readable.
    let old = mem
        .get_as(&h.owner, &ctx, &MemoryTarget::Id(first.id), Some(2))
        .await
        .unwrap();
    assert_eq!(old.entry.content.body, "v2");
    // Listing tombstones.
    let deleted = mem
        .list_as(
            &h.owner,
            &ctx,
            MemoryListFilter {
                status: MemoryStatusFilter::Deleted,
                ..MemoryListFilter::default()
            },
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert!(deleted.items.is_empty());
}

#[tokio::test]
async fn duplicate_names_return_near_duplicates() {
    let h = Harness::new().await;
    let mem = service(&h);
    let session = h.seed_session("a").await;
    let caller = mem
        .session_caller(&session.id, None, None, Vec::new())
        .await
        .unwrap();
    mem.save(
        &caller,
        save(
            "canary-build",
            MemoryType::Project,
            "Canary build command uses make probe",
            "x",
        ),
    )
    .await
    .unwrap();
    mem.save(
        &caller,
        save("build-command", MemoryType::Project, "Build command", "y"),
    )
    .await
    .unwrap();
    let e = mem
        .save(
            &caller,
            save(
                "build-command",
                MemoryType::Project,
                "Canary build command",
                "z",
            ),
        )
        .await
        .unwrap_err();
    match e {
        MemoryServiceError::AlreadyExists {
            name,
            near_duplicates,
        } => {
            assert_eq!(name, n("build-command"));
            let names: Vec<_> = near_duplicates
                .iter()
                .map(|e| e.content.name.to_string())
                .collect();
            assert_eq!(names[0], "build-command");
            assert!(names.contains(&"canary-build".to_owned()));
        }
        other => panic!("unexpected {other:?}"),
    }
}

// ---- limits ---------------------------------------------------------------------------------------

#[tokio::test]
async fn size_scope_and_rate_limits() {
    let h = Harness::new().await;
    let limits = MemoryLimits {
        max_writes_per_turn: 2,
        max_entries_per_scope: 3,
        ..MemoryLimits::DEFAULT
    };
    let mem = service(&h).with_config(MemoryServiceConfig {
        limits,
        ..MemoryServiceConfig::default()
    });
    let session = h.seed_session("a").await;
    // 16 KiB body cap.
    let e = mem
        .save_as(
            &h.owner,
            &MemoryContext::default(),
            save("big", MemoryType::User, "Big", &"x".repeat(16 * 1024 + 1)),
        )
        .await
        .unwrap_err();
    assert_eq!(
        e.details().get("reason").and_then(|v| v.as_str()),
        Some("limit_exceeded")
    );
    // Per-turn cap on model writes.
    let caller = mem
        .session_caller(&session.id, Some(TurnId::new()), None, Vec::new())
        .await
        .unwrap();
    mem.save(&caller, save("a", MemoryType::Project, "a", "a"))
        .await
        .unwrap();
    mem.save(&caller, save("b", MemoryType::Project, "b", "b"))
        .await
        .unwrap();
    let e = mem
        .save(&caller, save("c", MemoryType::Project, "c", "c"))
        .await
        .unwrap_err();
    assert!(matches!(
        e,
        MemoryServiceError::LimitExceeded { limit: 2, .. }
    ));
    // A refused write did not consume a slot of the next turn; the scope cap
    // (3 entries) applies to every writer.
    let next = mem
        .session_caller(&session.id, Some(TurnId::new()), None, Vec::new())
        .await
        .unwrap();
    mem.save(&next, save("c", MemoryType::Project, "c", "c"))
        .await
        .unwrap();
    let e = mem
        .save(&next, save("d", MemoryType::Project, "d", "d"))
        .await
        .unwrap_err();
    assert!(matches!(
        e,
        MemoryServiceError::LimitExceeded { limit: 3, .. }
    ));
}

// ---- change feed -----------------------------------------------------------------------------------

#[tokio::test]
async fn change_feed_resumes_and_resyncs() {
    let h = Harness::new().await;
    let mem = service(&h);
    let ctx = MemoryContext {
        project_id: Some(h.project.id),
        ..MemoryContext::default()
    };
    // A second client starts from the head.
    let start = mem.changes_as(&h.owner, &ctx, 0, 100).await.unwrap();
    assert!(start.changes.is_empty());
    let cursor = start.next_since;
    for name in ["a", "b", "c"] {
        mem.save_as(&h.owner, &ctx, save(name, MemoryType::Project, name, name))
            .await
            .unwrap();
    }
    // It resumes after a "reconnect" with no gap, page by page.
    let p1 = mem.changes_as(&h.owner, &ctx, cursor, 2).await.unwrap();
    assert_eq!(p1.changes.len(), 2);
    assert!(p1.has_more);
    let p2 = mem
        .changes_as(&h.owner, &ctx, p1.next_since, 2)
        .await
        .unwrap();
    assert_eq!(p2.changes.len(), 1);
    let names: Vec<_> = p1
        .changes
        .iter()
        .chain(&p2.changes)
        .map(|c| c.name.to_string())
        .collect();
    assert_eq!(names, ["a", "b", "c"]);
    // Another user's writes are filtered out but the cursor still advances.
    let other = Principal::user(craft_domain::ids::UserId::new());
    mem.save_as(
        &other,
        &MemoryContext::default(),
        save("mine", MemoryType::User, "mine", "mine"),
    )
    .await
    .unwrap();
    let p3 = mem
        .changes_as(&h.owner, &ctx, p2.next_since, 10)
        .await
        .unwrap();
    assert!(p3.changes.is_empty());
    assert!(p3.next_since > p2.next_since);
    // A cursor ahead of the head is invalid; one below the floor expired.
    let e = mem
        .changes_as(&h.owner, &ctx, p3.head + 10, 10)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::CursorInvalid);
    assert_eq!(
        e.details()
            .get("resync_from")
            .and_then(serde_json::Value::as_u64),
        Some(p3.head)
    );
    h.store.prune_changes(2).await.unwrap();
    let e = mem.changes_as(&h.owner, &ctx, 1, 10).await.unwrap_err();
    assert_eq!(e.kind(), ErrorKind::CursorExpired);
    assert_eq!(
        e.details().get("feed").and_then(|v| v.as_str()),
        Some("memory")
    );
}

// ---- export / import ---------------------------------------------------------------------------------

#[tokio::test]
async fn export_then_import_round_trips_in_the_claude_code_layout() {
    let h = Harness::new().await;
    let mem = service(&h);
    let source = MemoryContext {
        project_id: Some(h.project.id),
        ..MemoryContext::default()
    };
    mem.save_as(
        &h.owner,
        &source,
        save(
            "probe-command",
            MemoryType::Project,
            "Canary build command: make probe-7731 # not a comment",
            "Run `make probe-7731` from `scripts/build.sh`.\n\nSee [[deploy-steps]].",
        ),
    )
    .await
    .unwrap();
    mem.save_as(
        &h.owner,
        &source,
        save(
            "deploy-steps",
            MemoryType::Reference,
            "Where deploys are documented",
            "The runbook.",
        ),
    )
    .await
    .unwrap();
    let files = mem
        .export_as(&h.owner, &source, MemoryScopeKind::Project)
        .await
        .unwrap();
    let paths: Vec<_> = files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, ["MEMORY.md", "deploy-steps.md", "probe-command.md"]);
    assert!(files[0].content.contains("(probe-command.md)"));
    assert!(files[2].content.starts_with("---\nname: probe-command\n"));
    assert!(files[2].content.contains("  type: project\n"));

    // Import into a fresh project of the same owner.
    let other_id = craft_application::services::ProjectService::new(Arc::clone(&h.ctx))
        .create(
            &h.owner,
            craft_application::services::CreateProject {
                name: "other".into(),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .id;
    let target = MemoryContext {
        project_id: Some(other_id),
        ..MemoryContext::default()
    };
    let import = |on_conflict| ImportRequest {
        files: files
            .iter()
            .map(|f| ImportFile {
                path: f.path.clone(),
                content: f.content.clone(),
            })
            .chain([ImportFile {
                path: "../escape.md".into(),
                content: String::new(),
            }])
            .collect(),
        scope: Some(MemoryScopeKind::Project),
        on_conflict,
    };
    let results = mem
        .import_as(&h.owner, &target, import(ImportConflict::Skip))
        .await
        .unwrap();
    let outcomes: Vec<_> = results.iter().map(|r| r.outcome).collect();
    assert_eq!(
        outcomes,
        [
            ImportOutcome::Skipped,
            ImportOutcome::Created,
            ImportOutcome::Created,
            ImportOutcome::Failed
        ]
    );
    let original = mem
        .export_as(&h.owner, &source, MemoryScopeKind::Project)
        .await
        .unwrap();
    let copied = mem
        .export_as(&h.owner, &target, MemoryScopeKind::Project)
        .await
        .unwrap();
    // Same layout byte for byte except `modified` and `originSessionId`.
    let strip = |s: &str| {
        s.lines()
            .filter(|l| !l.trim_start().starts_with("modified:") && !l.contains("originSessionId"))
            .collect::<Vec<_>>()
            .join("\n")
    };
    assert_eq!(original.len(), copied.len());
    for (a, b) in original.iter().zip(&copied) {
        assert_eq!(a.path, b.path);
        assert_eq!(strip(&a.content), strip(&b.content));
    }
    // The imported revision is attributed to the import.
    let view = mem
        .get_as(&h.owner, &target, &by_name("probe-command"), None)
        .await
        .unwrap();
    assert_eq!(view.entry.origin.actor, MemoryActor::Import);
    assert_eq!(view.entry.content.links.len(), 1);

    // Importing again skips by default and is unchanged with `update`.
    let again = mem
        .import_as(&h.owner, &target, import(ImportConflict::Update))
        .await
        .unwrap();
    assert_eq!(again[1].outcome, ImportOutcome::Unchanged);
    // A stranger cannot import into the project.
    let e = mem
        .import_as(&h.stranger(), &target, import(ImportConflict::Skip))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
}

#[tokio::test]
async fn an_empty_caller_sees_nothing() {
    let h = Harness::new().await;
    let mem = service(&h);
    mem.save_as(
        &h.owner,
        &MemoryContext::default(),
        save("role", MemoryType::User, "Role", "Engineer."),
    )
    .await
    .unwrap();
    let empty = MemoryCaller {
        origin: craft_domain::entities::MemoryOrigin::new(MemoryActor::Model),
        scopes: craft_domain::entities::ApplicableScopes::default(),
    };
    assert!(mem.index(&empty).await.unwrap().is_empty());
    let page = mem.changes(&empty, 0, 100).await.unwrap();
    assert!(page.changes.is_empty());
    assert!(matches!(
        mem.save(&empty, save("x", MemoryType::User, "x", "x"))
            .await,
        Err(MemoryServiceError::Forbidden)
    ));
}
