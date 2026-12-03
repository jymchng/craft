//! SessionService, ProjectService and WorkspaceService behaviour, including
//! the authorization matrix (observer / editor / approver / owner / stranger).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_support;

use craft_application::ports::{
    ArchivedFilter, EventStore, PageRequest, SessionFilter, SessionQuery, SessionRepo,
    SessionSortKey, SortDirection, TurnRepo,
};
use craft_application::services::testing::ControlCall;
use craft_application::services::{
    ControlAck, CreateProject, CreateSession, CreateWorkspace, ErrorKind, ForkRequest, Grant,
    ProjectPatch, SessionPatch, StartTurn, StopOutcome, WorkspaceSource,
};
use craft_domain::authz::{AccessLevel, Operation};
use craft_domain::entities::{ExecutionMode, SessionConfig, WorkspaceKind};
use craft_domain::events::EventType;
use craft_domain::events::payloads::ForkPoint;
use craft_domain::state::{SessionStatus, TurnStatus};
use services_support::Kit;

#[tokio::test]
async fn create_persists_session_with_created_event_before_any_turn() {
    let k = Kit::new().await;
    let s = k.session("first").await;
    assert_eq!(s.status, SessionStatus::Created);
    assert_eq!(s.owner_id, k.h.owner.user_id);
    assert_eq!(k.event_types(&s.id), vec![EventType::SessionCreated]);
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap();
    assert_eq!(stored.value.last_event_sequence.map(|q| q.get()), Some(1));
    assert!(
        TurnRepo::active_turn(&k.h.store, &s.id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn create_validates_input_and_membership() {
    let k = Kit::new().await;
    let base = CreateSession {
        project_id: Some(k.h.project.id),
        workspace_id: Some(k.h.workspace.id),
        ..CreateSession::default()
    };
    let e = k
        .sessions
        .create(
            &k.h.owner,
            CreateSession {
                title: Some("   ".into()),
                ..base.clone()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
    let e = k
        .sessions
        .create(
            &k.h.owner,
            CreateSession {
                project_id: None,
                ..base.clone()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
    // A stranger cannot see the project at all.
    let e = k
        .sessions
        .create(&k.h.stranger(), base.clone())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    // An observer-level project grant may see but not create.
    let observer = k.h.stranger().with_grant(Grant::Project {
        project_id: k.h.project.id,
        level: AccessLevel::Observer,
    });
    let e = k
        .sessions
        .create(&observer, base.clone())
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    // An editor-level project grant may.
    let editor = k.h.stranger().with_grant(Grant::Project {
        project_id: k.h.project.id,
        level: AccessLevel::Editor,
    });
    let s = k.sessions.create(&editor, base).await.unwrap();
    assert_eq!(s.value.owner_id, editor.user_id);
}

#[tokio::test]
async fn workspace_of_another_project_is_rejected() {
    let k = Kit::new().await;
    let other = k
        .projects
        .create(
            &k.h.owner,
            CreateProject {
                name: "other".into(),
                ..CreateProject::default()
            },
        )
        .await
        .unwrap();
    let ws = k
        .workspaces
        .create(
            &k.h.owner,
            &other.id,
            CreateWorkspace {
                name: "w".into(),
                source: WorkspaceSource::LocalDirectory {
                    path: "/tmp/other".into(),
                },
                executor_id: None,
                environment: Default::default(),
            },
        )
        .await
        .unwrap();
    let e = k
        .sessions
        .create(
            &k.h.owner,
            CreateSession {
                project_id: Some(k.h.project.id),
                workspace_id: Some(ws.id),
                ..CreateSession::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
}

#[tokio::test]
async fn list_filters_sorts_and_paginates() {
    let k = Kit::new().await;
    let mut ids = Vec::new();
    for t in ["alpha", "bravo", "charlie"] {
        ids.push(k.session(t).await.id);
        k.h.clock.advance(chrono::Duration::seconds(1));
    }
    let q = |sort, direction, limit| SessionQuery {
        filter: SessionFilter::default(),
        sort,
        direction,
        page: PageRequest::first(limit),
    };
    let by_name = k
        .sessions
        .list(
            &k.h.owner,
            q(SessionSortKey::Name, SortDirection::Ascending, 10),
        )
        .await
        .unwrap();
    let titles: Vec<_> = by_name
        .items
        .iter()
        .map(|s| s.value.title.clone())
        .collect();
    assert_eq!(titles, ["alpha", "bravo", "charlie"]);

    // Pagination follows the cursor to the end without duplicates.
    let mut seen = Vec::new();
    let mut page = PageRequest::first(2);
    loop {
        let p = k
            .sessions
            .list(
                &k.h.owner,
                SessionQuery {
                    sort: SessionSortKey::CreatedAt,
                    direction: SortDirection::Ascending,
                    page: page.clone(),
                    ..SessionQuery::default()
                },
            )
            .await
            .unwrap();
        seen.extend(p.items.iter().map(|s| s.value.id));
        match p.next_cursor {
            Some(c) => page = PageRequest::after(c, 2),
            None => break,
        }
    }
    assert_eq!(seen, ids);

    // A stranger sees nothing; filter by title works.
    let none = k
        .sessions
        .list(&k.h.stranger(), SessionQuery::default())
        .await
        .unwrap();
    assert!(none.items.is_empty());
    let hit = k
        .sessions
        .list(
            &k.h.owner,
            SessionQuery {
                filter: SessionFilter {
                    title_contains: Some("BRAV".into()),
                    ..SessionFilter::default()
                },
                ..SessionQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(hit.items.len(), 1);
}

#[tokio::test]
async fn shared_sessions_are_listed_for_grantees_only() {
    let k = Kit::new().await;
    let shared = k.session("shared").await;
    let _private = k.session("private").await;
    let member = k.h.member(&shared, AccessLevel::Observer);
    let page = k
        .sessions
        .list(&member, SessionQuery::default())
        .await
        .unwrap();
    let ids: Vec<_> = page.items.iter().map(|s| s.value.id).collect();
    assert_eq!(ids, vec![shared.id]);
}

#[tokio::test]
async fn update_emits_event_and_is_noop_when_unchanged() {
    let k = Kit::new().await;
    let s = k.session("t").await;
    let updated = k
        .sessions
        .update(
            &k.h.owner,
            &s.id,
            SessionPatch {
                title: Some("renamed".into()),
                tags: Some(vec!["ci".into()]),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.value.title, "renamed");
    assert_eq!(
        k.event_types(&s.id),
        vec![EventType::SessionCreated, EventType::SessionUpdated]
    );
    // Same values again: no write, no event, same revision.
    let again = k
        .sessions
        .update(
            &k.h.owner,
            &s.id,
            SessionPatch {
                title: Some("renamed".into()),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(again.revision, updated.revision);
    assert_eq!(k.event_types(&s.id).len(), 2);
    // Stale expected revision is a conflict, not retried.
    let e = k
        .sessions
        .update(
            &k.h.owner,
            &s.id,
            SessionPatch {
                title: Some("x".into()),
                expected_revision: Some(craft_application::ports::Revision::INITIAL),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    // Invalid input.
    let e = k
        .sessions
        .update(
            &k.h.owner,
            &s.id,
            SessionPatch {
                config: Some(SessionConfig {
                    temperature: Some(9.0),
                    ..SessionConfig::default()
                }),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
}

#[tokio::test]
async fn archive_and_unarchive_are_idempotent_and_hide_from_default_listing() {
    let k = Kit::new().await;
    let s = k.session("a").await;
    let first = k.sessions.archive(&k.h.owner, &s.id).await.unwrap();
    assert!(first.value.is_archived());
    let second = k.sessions.archive(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(second.revision, first.revision);
    assert!(
        k.sessions
            .list(&k.h.owner, SessionQuery::default())
            .await
            .unwrap()
            .items
            .is_empty()
    );
    let all = k
        .sessions
        .list(
            &k.h.owner,
            SessionQuery {
                filter: SessionFilter {
                    archived: ArchivedFilter::Only,
                    ..SessionFilter::default()
                },
                ..SessionQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(all.items.len(), 1);
    let un = k.sessions.unarchive(&k.h.owner, &s.id).await.unwrap();
    assert!(!un.value.is_archived());
    assert_eq!(
        k.event_types(&s.id),
        vec![
            EventType::SessionCreated,
            EventType::SessionArchived,
            EventType::SessionUpdated
        ]
    );
}

#[tokio::test]
async fn active_sessions_cannot_be_archived_or_deleted() {
    let k = Kit::new().await;
    let s = k.session("busy").await;
    k.turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: s.id,
                text: "go".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        k.sessions
            .archive(&k.h.owner, &s.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::SessionConflict
    );
    assert_eq!(
        k.sessions
            .delete(&k.h.owner, &s.id, true)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::SessionConflict
    );
}

#[tokio::test]
async fn delete_is_explicit_owner_only_and_leaves_a_tombstone() {
    let k = Kit::new().await;
    let s = k.session("doomed").await;
    let editor = k.h.member(&s, AccessLevel::Editor);
    assert_eq!(
        k.sessions
            .delete(&editor, &s.id, true)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Authorization
    );
    assert_eq!(
        k.sessions
            .delete(&k.h.owner, &s.id, false)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Validation,
        "confirmation is mandatory"
    );
    k.sessions.delete(&k.h.owner, &s.id, true).await.unwrap();
    assert_eq!(
        k.sessions.get(&k.h.owner, &s.id).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
    // Never silent: the tombstone is in the durable log.
    let types = k.event_types(&s.id);
    assert_eq!(types.last(), Some(&EventType::SessionDeleted));
}

#[tokio::test]
async fn fork_leaves_original_untouched_and_never_reuses_runtime() {
    let k = Kit::new().await;
    let src = k.session("source").await;
    let (rt, _) = k.runtime_for(&src).await;
    let before = SessionRepo::get(&k.h.store, &src.id).await.unwrap();
    let events_before = k.h.store.all_events(&src.id).len();

    let fork = k
        .sessions
        .fork(
            &k.h.owner,
            &src.id,
            ForkRequest {
                title: Some("branch".into()),
                ..ForkRequest::default()
            },
        )
        .await
        .unwrap();
    assert_ne!(fork.value.id, src.id);
    assert_eq!(fork.value.status, SessionStatus::Created);
    assert_eq!(fork.value.current_runtime_id, None, "no runtime is shared");
    assert_ne!(fork.value.current_runtime_id, Some(rt.id));
    assert!(fork.value.parent_session_id.is_none());
    assert!(fork.value.metadata.contains_key("forked_from"));
    assert_eq!(
        k.event_types(&fork.value.id),
        vec![EventType::SessionCreated, EventType::SessionForked]
    );
    // Original: identical revision and no new events.
    let after = SessionRepo::get(&k.h.store, &src.id).await.unwrap();
    assert_eq!(after, before);
    assert_eq!(k.h.store.all_events(&src.id).len(), events_before);
    assert!(
        k.h.control.calls().is_empty(),
        "forking never talks to the runtime"
    );
}

#[tokio::test]
async fn fork_points_are_validated_against_the_source() {
    let k = Kit::new().await;
    let a = k.session("a").await;
    let b = k.session("b").await;
    let started = k
        .turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: b.id,
                text: "hello".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    // A turn of session b is not a fork point of a.
    let e = k
        .sessions
        .fork(
            &k.h.owner,
            &a.id,
            ForkRequest {
                point: ForkPoint::Turn(started.turn.value.id),
                ..ForkRequest::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
    // It is a valid fork point of b, and so is its input item.
    for point in [
        ForkPoint::Turn(started.turn.value.id),
        ForkPoint::Item(started.turn.value.input_item_id.unwrap()),
    ] {
        k.sessions
            .fork(
                &k.h.owner,
                &b.id,
                ForkRequest {
                    point,
                    ..ForkRequest::default()
                },
            )
            .await
            .unwrap();
    }
    // Unknown checkpoint.
    let e = k
        .sessions
        .fork(
            &k.h.owner,
            &a.id,
            ForkRequest {
                point: ForkPoint::Checkpoint(craft_domain::ids::CheckpointId::new()),
                ..ForkRequest::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::NotFound);
    let clone = k
        .sessions
        .clone_session(&k.h.owner, &a.id, None)
        .await
        .unwrap();
    assert!(clone.value.title.ends_with("(fork)"));
}

#[tokio::test]
async fn execution_mode_change_is_idempotent_and_evented() {
    let k = Kit::new().await;
    let s = k.session("m").await;
    let a = k
        .sessions
        .set_execution_mode(&k.h.owner, &s.id, ExecutionMode::Background)
        .await
        .unwrap();
    assert_eq!(a.value.execution_mode, ExecutionMode::Background);
    let b = k
        .sessions
        .set_execution_mode(&k.h.owner, &s.id, ExecutionMode::Background)
        .await
        .unwrap();
    assert_eq!(a.revision, b.revision);
    assert_eq!(
        k.event_types(&s.id),
        vec![
            EventType::SessionCreated,
            EventType::SessionExecutionModeChanged
        ]
    );
}

#[tokio::test]
async fn tree_queries_follow_the_parent_links() {
    let k = Kit::new().await;
    let root = k.session("root").await;
    let now = craft_domain::clock::Clock::now(k.h.clock.as_ref());
    let child = craft_domain::entities::Session::new_child(
        &root,
        root.workspace_id,
        craft_domain::entities::NewSession {
            title: Some("child".into()),
            ..Default::default()
        },
        &[],
        0,
        &craft_domain::hierarchy::DelegationLimits::default(),
        now,
    )
    .unwrap();
    SessionRepo::create(&k.h.store, child.clone(), vec![])
        .await
        .unwrap();
    let kids = k
        .sessions
        .children(&k.h.owner, &root.id, &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(kids.items.len(), 1);
    assert_eq!(
        k.sessions.ancestors(&k.h.owner, &child.id).await.unwrap(),
        vec![root.id]
    );
    assert_eq!(
        k.sessions
            .descendants(&k.h.owner, &root.id, None)
            .await
            .unwrap()
            .len(),
        1
    );
    // Deleting a parent with children is refused.
    assert_eq!(
        k.sessions
            .delete(&k.h.owner, &root.id, true)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::SessionConflict
    );
}

// ---- control operations ------------------------------------------------------

async fn running_session(k: &Kit) -> (craft_domain::entities::Session, craft_domain::ids::TurnId) {
    let s = k.session("run").await;
    let started = k
        .turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: s.id,
                text: "work".into(),
                idempotency_key: None,
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    let (_rt, token) = k.runtime_for(&s).await;
    k.turns
        .begin_execution(&k.system(), &token, &started.turn.value.id)
        .await
        .unwrap();
    let s = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(s.status, SessionStatus::Running);
    (s, started.turn.value.id)
}

#[tokio::test]
async fn interrupt_delegates_to_runtime_and_is_idempotent() {
    let k = Kit::new().await;
    let (s, turn) = running_session(&k).await;
    let out = k
        .sessions
        .interrupt(&k.h.owner, &s.id, Some("user"))
        .await
        .unwrap();
    assert_eq!(out, StopOutcome::Requested);
    assert_eq!(
        k.h.control.calls(),
        vec![ControlCall::InterruptTurn(s.id, turn)]
    );
    // Durable state only changes when the runtime reports back.
    assert_eq!(
        SessionRepo::get(&k.h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Running
    );
    k.turns
        .finish(
            &k.system(),
            &turn,
            craft_application::ports::TurnOutcome::Interrupted,
        )
        .await
        .unwrap();
    assert_eq!(
        SessionRepo::get(&k.h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Interrupted
    );
    // Nothing active any more: idempotent no-op, runtime not contacted again.
    let calls = k.h.control.calls().len();
    assert_eq!(
        k.sessions.interrupt(&k.h.owner, &s.id, None).await.unwrap(),
        StopOutcome::NothingToDo
    );
    assert_eq!(k.h.control.calls().len(), calls);
}

#[tokio::test]
async fn interrupt_without_runtime_applies_durably() {
    let k = Kit::new().await;
    let (s, turn) = running_session(&k).await;
    k.h.control.set_ack(ControlAck::NoRuntime);
    let out = k.sessions.interrupt(&k.h.owner, &s.id, None).await.unwrap();
    assert_eq!(out, StopOutcome::Applied);
    let t = TurnRepo::get(&k.h.store, &turn).await.unwrap().value;
    assert_eq!(t.status, TurnStatus::Interrupted);
    let s = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(s.status, SessionStatus::Interrupted);
    assert_eq!(s.current_turn_id, None);
    // Runtime control failure is surfaced as retryable, state untouched.
    let (s2, _) = running_session(&k).await;
    k.h.control.set_failing(true);
    let e = k
        .sessions
        .interrupt(&k.h.owner, &s2.id, None)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Unavailable);
    assert!(e.retryable());
}

#[tokio::test]
async fn resume_requeues_the_interrupted_turn() {
    let k = Kit::new().await;
    let (s, turn) = running_session(&k).await;
    k.h.control.set_ack(ControlAck::NoRuntime);
    k.sessions.interrupt(&k.h.owner, &s.id, None).await.unwrap();
    let out = k.sessions.resume(&k.h.owner, &s.id).await.unwrap();
    assert_eq!(out, StopOutcome::Applied);
    assert_eq!(
        SessionRepo::get(&k.h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Queued
    );
    assert_eq!(
        TurnRepo::get(&k.h.store, &turn).await.unwrap().value.status,
        TurnStatus::Queued
    );
    assert!(k.h.scheduler.enqueued().contains(&(s.id, turn)));
    // Already progressing: idempotent.
    assert_eq!(
        k.sessions.resume(&k.h.owner, &s.id).await.unwrap(),
        StopOutcome::NothingToDo
    );
    // A fresh session has nothing to resume.
    let fresh = k.session("fresh").await;
    assert_eq!(
        k.sessions
            .resume(&k.h.owner, &fresh.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Validation
    );
}

#[tokio::test]
async fn cancel_cancels_queued_and_active_work_and_is_idempotent() {
    let k = Kit::new().await;
    let (s, active) = running_session(&k).await;
    let queued = k
        .turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: s.id,
                text: "later".into(),
                idempotency_key: None,
                queue_if_busy: true,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    assert!(queued.queued_behind_active);
    let out = k
        .sessions
        .cancel(&k.h.owner, &s.id, Some("stop"))
        .await
        .unwrap();
    assert_eq!(out, StopOutcome::Applied);
    for t in [active, queued.turn.value.id] {
        assert_eq!(
            TurnRepo::get(&k.h.store, &t).await.unwrap().value.status,
            TurnStatus::Cancelled
        );
    }
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(stored.status, SessionStatus::Cancelled);
    assert_eq!(stored.current_turn_id, None);
    assert!(
        k.h.scheduler
            .withdrawn()
            .contains(&(s.id, queued.turn.value.id))
    );
    assert!(k.h.control.calls().contains(&ControlCall::CancelWork(s.id)));
    // Repeat: no new events, no error.
    let n = k.h.store.all_events(&s.id).len();
    assert_eq!(
        k.sessions.cancel(&k.h.owner, &s.id, None).await.unwrap(),
        StopOutcome::NothingToDo
    );
    assert_eq!(k.h.store.all_events(&s.id).len(), n);
    // Cancelled is terminal: new turns are refused, resume too.
    assert_eq!(
        k.turns
            .start(
                &k.h.owner,
                StartTurn {
                    session_id: s.id,
                    text: "again".into(),
                    idempotency_key: None,
                    queue_if_busy: false,
                    skills: Vec::new(),
                    file_references: Vec::new(),
                }
            )
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::SessionConflict
    );
}

#[tokio::test]
async fn cancel_survives_runtime_failure_and_rejects_settled_sessions() {
    let k = Kit::new().await;
    let (s, _) = running_session(&k).await;
    k.h.control.set_failing(true);
    // Durable cancel wins; the runtime notification is best effort.
    assert_eq!(
        k.sessions.cancel(&k.h.owner, &s.id, None).await.unwrap(),
        StopOutcome::Applied
    );
    // Completed sessions cannot be cancelled (domain state machine).
    let (s2, turn) = running_session(&k).await;
    k.turns
        .finish(
            &k.system(),
            &turn,
            craft_application::ports::TurnOutcome::Completed {
                usage: Default::default(),
                cost_micro_usd: 0,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        k.sessions
            .cancel(&k.h.owner, &s2.id, None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::SessionConflict
    );
}

#[tokio::test]
async fn terminate_stops_runtime_and_parks_session_interrupted() {
    let k = Kit::new().await;
    let (s, turn) = running_session(&k).await;
    let editor = k.h.member(&s, AccessLevel::Editor);
    assert_eq!(
        k.sessions
            .terminate(&editor, &s.id, None)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Authorization,
        "terminate is owner-only"
    );
    let out = k
        .sessions
        .terminate(&k.h.owner, &s.id, Some("maintenance"))
        .await
        .unwrap();
    assert_eq!(out, StopOutcome::Applied);
    assert!(matches!(
        k.h.control.calls().first(),
        Some(ControlCall::TerminateRuntime(sid, _)) if *sid == s.id
    ));
    assert_eq!(
        TurnRepo::get(&k.h.store, &turn).await.unwrap().value.status,
        TurnStatus::Interrupted
    );
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(
        stored.status,
        SessionStatus::Interrupted,
        "history and identity remain"
    );
    // A session without a runtime has nothing to terminate.
    let fresh = k.session("fresh").await;
    assert_eq!(
        k.sessions
            .terminate(&k.h.owner, &fresh.id, None)
            .await
            .unwrap(),
        StopOutcome::NothingToDo
    );
}

// ---- authorization matrix -------------------------------------------------------

#[tokio::test]
async fn authorization_matrix_follows_the_domain_access_table() {
    let k = Kit::new().await;
    let roles = [
        ("owner", None),
        ("editor", Some(AccessLevel::Editor)),
        ("observer", Some(AccessLevel::Observer)),
        ("approver", Some(AccessLevel::Approver)),
    ];
    let ops = [
        Operation::Get,
        Operation::Update,
        Operation::Archive,
        Operation::Unarchive,
        Operation::Fork,
        Operation::Clone,
        Operation::Interrupt,
        Operation::Cancel,
        Operation::Terminate,
        Operation::Resume,
        Operation::SetExecutionMode,
        Operation::SubmitInput,
        Operation::Delete,
    ];
    for (name, level) in roles {
        for op in ops {
            let s = k.session("matrix").await;
            let p = match level {
                None => k.h.owner.clone(),
                Some(l) => k.h.member(&s, l),
            };
            let allowed = level.unwrap_or(AccessLevel::Owner).allows(op);
            let res = match op {
                Operation::Get => k.sessions.get(&p, &s.id).await.map(|_| ()),
                Operation::Update => k
                    .sessions
                    .update(
                        &p,
                        &s.id,
                        SessionPatch {
                            title: Some("t2".into()),
                            ..SessionPatch::default()
                        },
                    )
                    .await
                    .map(|_| ()),
                Operation::Archive => k.sessions.archive(&p, &s.id).await.map(|_| ()),
                Operation::Unarchive => k.sessions.unarchive(&p, &s.id).await.map(|_| ()),
                Operation::Fork => k
                    .sessions
                    .fork(&p, &s.id, ForkRequest::default())
                    .await
                    .map(|_| ()),
                Operation::Clone => k.sessions.clone_session(&p, &s.id, None).await.map(|_| ()),
                Operation::Interrupt => k.sessions.interrupt(&p, &s.id, None).await.map(|_| ()),
                Operation::Cancel => k.sessions.cancel(&p, &s.id, None).await.map(|_| ()),
                Operation::Terminate => k.sessions.terminate(&p, &s.id, None).await.map(|_| ()),
                Operation::Resume => k.sessions.resume(&p, &s.id).await.map(|_| ()),
                Operation::SetExecutionMode => k
                    .sessions
                    .set_execution_mode(&p, &s.id, ExecutionMode::Background)
                    .await
                    .map(|_| ()),
                Operation::SubmitInput => k
                    .turns
                    .start(
                        &p,
                        StartTurn {
                            session_id: s.id,
                            text: "x".into(),
                            idempotency_key: None,
                            queue_if_busy: false,
                            skills: Vec::new(),
                            file_references: Vec::new(),
                        },
                    )
                    .await
                    .map(|_| ()),
                Operation::Delete => k.sessions.delete(&p, &s.id, true).await,
                _ => unreachable!(),
            };
            match (allowed, res) {
                (true, Ok(())) => {}
                (true, Err(e)) => assert_ne!(
                    e.kind(),
                    ErrorKind::Authorization,
                    "{name} must be authorized for {op} but got {e}"
                ),
                (false, Err(e)) => assert_eq!(
                    e.kind(),
                    ErrorKind::Authorization,
                    "{name} must be denied {op}"
                ),
                (false, Ok(())) => panic!("{name} performed {op} without permission"),
            }
        }
    }
    // Non-members never learn that the session exists.
    let s = k.session("hidden").await;
    let stranger = k.h.stranger();
    assert_eq!(
        k.sessions.get(&stranger, &s.id).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        k.sessions
            .archive(&stranger, &s.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        k.turns
            .start(
                &stranger,
                StartTurn {
                    session_id: s.id,
                    text: "x".into(),
                    idempotency_key: None,
                    queue_if_busy: false,
                    skills: Vec::new(),
                    file_references: Vec::new(),
                }
            )
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn project_and_workspace_lifecycle_and_authorization() {
    let k = Kit::new().await;
    let p = k
        .projects
        .create(
            &k.h.owner,
            CreateProject {
                name: "proj".into(),
                repository_url: Some("https://example.invalid/repo.git".into()),
                ..CreateProject::default()
            },
        )
        .await
        .unwrap();
    // Credentials in URLs are rejected by the domain.
    let e = k
        .projects
        .create(
            &k.h.owner,
            CreateProject {
                name: "bad".into(),
                repository_url: Some("https://user:pw@example.invalid/r.git".into()),
                ..CreateProject::default()
            },
        )
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Validation);
    assert_eq!(
        k.projects
            .get(&k.h.stranger(), &p.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    let reader = k.h.stranger().with_grant(Grant::Project {
        project_id: p.id,
        level: AccessLevel::Observer,
    });
    assert!(k.projects.get(&reader, &p.id).await.is_ok());
    assert_eq!(
        k.projects
            .update(&reader, &p.id, ProjectPatch::default())
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Authorization
    );
    let renamed = k
        .projects
        .update(
            &k.h.owner,
            &p.id,
            ProjectPatch {
                name: Some("renamed".into()),
                ..ProjectPatch::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "renamed");

    // Workspace: provisioned through the adapter, recorded, removable.
    let ws = k
        .workspaces
        .create(
            &k.h.owner,
            &p.id,
            CreateWorkspace {
                name: "wt".into(),
                source: WorkspaceSource::GitWorktree {
                    repository_root: "/repo".into(),
                    branch: "feat/x".into(),
                    base_ref: None,
                },
                executor_id: None,
                environment: Default::default(),
            },
        )
        .await
        .unwrap();
    assert_eq!(ws.kind, WorkspaceKind::GitWorktree);
    assert_eq!(ws.git_branch.as_deref(), Some("feat/x"));
    assert_eq!(k.h.workspace_ops.provisioned(), vec!["wt".to_owned()]);
    // Adapter failure: nothing recorded.
    k.h.workspace_ops.set_failing(true);
    assert_eq!(
        k.workspaces
            .create(
                &k.h.owner,
                &p.id,
                CreateWorkspace {
                    name: "w2".into(),
                    source: WorkspaceSource::LocalDirectory { path: "/x".into() },
                    executor_id: None,
                    environment: Default::default()
                }
            )
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Unavailable
    );
    k.h.workspace_ops.set_failing(false);
    assert_eq!(
        k.workspaces
            .list(&k.h.owner, &p.id, &PageRequest::default())
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    // A project with workspaces cannot be deleted; remove the workspace first.
    assert_eq!(
        k.projects
            .delete(&k.h.owner, &p.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::SessionConflict
    );
    k.workspaces
        .remove(&k.h.owner, &ws.id, false)
        .await
        .unwrap();
    assert_eq!(k.h.workspace_ops.removed().len(), 1);
    k.projects.delete(&k.h.owner, &p.id).await.unwrap();
    assert_eq!(
        k.projects.get(&k.h.owner, &p.id).await.unwrap_err().kind(),
        ErrorKind::NotFound
    );
}

#[tokio::test]
async fn workspace_in_use_cannot_be_removed() {
    let k = Kit::new().await;
    let _s = k.session("uses ws").await;
    let e = k
        .workspaces
        .remove(&k.h.owner, &k.h.workspace.id, true)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    assert!(k.h.workspace_ops.removed().is_empty(), "disk untouched");
    let _ = EventStore::last_sequence(&k.h.store, &_s.id).await;
}

/// Records which scratch directories were removed (ADR 0030).
#[derive(Debug, Default)]
struct RecordingScratch {
    removed: std::sync::Mutex<Vec<craft_domain::ids::SessionId>>,
    fail: bool,
}

#[async_trait::async_trait]
impl craft_application::ports::ScratchSpace for RecordingScratch {
    fn session_dir(&self, session: &craft_domain::ids::SessionId) -> Option<std::path::PathBuf> {
        Some(std::path::PathBuf::from("/scratch").join(session.to_string()))
    }

    async fn remove(
        &self,
        session: &craft_domain::ids::SessionId,
    ) -> craft_application::ports::PortResult<bool> {
        self.removed.lock().unwrap().push(*session);
        if self.fail {
            return Err(craft_application::ports::PortError::Other(
                "disk error".to_owned(),
            ));
        }
        Ok(true)
    }
}

#[tokio::test]
async fn delete_removes_the_scratch_directory_and_only_on_a_real_delete() {
    use std::sync::Arc;

    let k = Kit::new().await;
    let scratch = Arc::new(RecordingScratch::default());
    let sessions = craft_application::services::SessionService::new(Arc::new(
        k.h.ctx.as_ref().clone().with_scratch(scratch.clone()),
    ));
    let doomed = k.session("doomed").await;
    let kept = k.session("kept").await;

    // Refused deletes touch nothing.
    let editor = k.h.member(&doomed, AccessLevel::Editor);
    sessions
        .delete(&editor, &doomed.id, true)
        .await
        .unwrap_err();
    sessions
        .delete(&k.h.owner, &doomed.id, false)
        .await
        .unwrap_err();
    assert!(scratch.removed.lock().unwrap().is_empty());

    // Archiving keeps the directory: the retention sweep decides later.
    sessions.archive(&k.h.owner, &kept.id).await.unwrap();
    assert!(scratch.removed.lock().unwrap().is_empty());

    sessions.delete(&k.h.owner, &doomed.id, true).await.unwrap();
    assert_eq!(*scratch.removed.lock().unwrap(), vec![doomed.id]);
}

#[tokio::test]
async fn a_scratch_directory_that_cannot_be_removed_does_not_fail_the_delete() {
    use std::sync::Arc;

    let k = Kit::new().await;
    let scratch = Arc::new(RecordingScratch {
        fail: true,
        ..RecordingScratch::default()
    });
    let sessions = craft_application::services::SessionService::new(Arc::new(
        k.h.ctx.as_ref().clone().with_scratch(scratch.clone()),
    ));
    let s = k.session("doomed").await;
    sessions.delete(&k.h.owner, &s.id, true).await.unwrap();
    assert_eq!(*scratch.removed.lock().unwrap(), vec![s.id]);
    assert_eq!(
        sessions.get(&k.h.owner, &s.id).await.unwrap_err().kind(),
        ErrorKind::NotFound,
        "the session is gone; the sweep collects the directory later"
    );
}
