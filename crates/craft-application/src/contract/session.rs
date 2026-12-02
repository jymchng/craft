//! Contract of [`SessionRepo`].

use std::future::Future;
use std::sync::Arc;

use chrono::Duration;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{NewSession, Session};
use craft_domain::hierarchy::DelegationLimits;
use craft_domain::ids::{ProjectId, SessionId};
use craft_domain::state::SessionStatus;

use super::{Fixture, created_event, new_clock, queued_event, root_session, root_session_in, seq};
use crate::ports::{
    ArchivedFilter, PageRequest, ParentFilter, PortErrorKind, Revision, SessionFilter,
    SessionQuery, SessionSortKey, SortDirection,
};

/// Run every session contract test on a fresh backend each.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Fixture>,
{
    create_stores_session_and_initial_events_atomically(factory(new_clock()).await).await;
    updates_use_optimistic_concurrency(factory(new_clock()).await).await;
    listing_filters_sorts_and_paginates(factory(new_clock()).await).await;
    archive_and_unarchive(factory(new_clock()).await).await;
    hierarchy_queries(factory(new_clock()).await).await;
    delete_removes_the_aggregate_and_records_a_tombstone(factory(new_clock()).await).await;
}

async fn create(fx: &Fixture, s: Session) -> Session {
    let now = fx.clock.now();
    let (stored, events) = fx
        .sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .expect("create");
    assert_eq!(events.len(), 1);
    stored.value
}

/// `create` stores the session and its first event in one step.
pub async fn create_stores_session_and_initial_events_atomically(fx: Fixture) {
    let now = fx.clock.now();
    let s = root_session("first", &[], now);
    let (stored, events) = fx
        .sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .unwrap();
    assert_eq!(stored.revision, Revision::INITIAL);
    assert_eq!(events[0].sequence, seq(1));
    assert_eq!(stored.value.last_event_sequence, Some(seq(1)));
    assert_eq!(fx.sessions.get(&s.id).await.unwrap(), stored);
    assert_eq!(fx.outbox.pending_count().await.unwrap(), 1);

    // Duplicate id.
    let err = fx
        .sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::AlreadyExists);
    assert_eq!(fx.events.last_sequence(&s.id).await.unwrap(), Some(seq(1)));

    // A bad initial event stores nothing, not even the session.
    let s2 = root_session("second", &[], now);
    let err = fx
        .sessions
        .create(s2.clone(), vec![super::heartbeat_event(s2.id, now)])
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
    assert_eq!(
        fx.sessions.get(&s2.id).await.unwrap_err().kind(),
        PortErrorKind::NotFound
    );
    assert_eq!(fx.events.last_sequence(&s2.id).await.unwrap(), None);

    // Unknown sessions.
    assert_eq!(
        fx.sessions.get(&SessionId::new()).await.unwrap_err().kind(),
        PortErrorKind::NotFound
    );
}

/// `update` is guarded by the revision; events are appended only on success;
/// of N concurrent updates from the same revision exactly one wins.
pub async fn updates_use_optimistic_concurrency(fx: Fixture) {
    let now = fx.clock.now();
    let s = create(&fx, root_session("occ", &[], now)).await;
    let v1 = fx.sessions.get(&s.id).await.unwrap();

    let mut renamed = v1.value.clone();
    renamed.set_title("renamed", now).unwrap();
    let (v2, events) = fx
        .sessions
        .update(renamed.clone(), v1.revision, vec![queued_event(s.id, now)])
        .await
        .unwrap();
    assert_eq!(v2.revision, Revision::INITIAL.next());
    assert_eq!(v2.value.title, "renamed");
    assert_eq!(events[0].sequence, seq(2));
    assert_eq!(v2.value.last_event_sequence, Some(seq(2)));

    // A stale writer conflicts and appends nothing.
    let mut stale = v1.value.clone();
    stale.set_title("stale", now).unwrap();
    let err = fx
        .sessions
        .update(stale, v1.revision, vec![queued_event(s.id, now)])
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert_eq!(fx.events.last_sequence(&s.id).await.unwrap(), Some(seq(2)));
    assert_eq!(fx.sessions.get(&s.id).await.unwrap().value.title, "renamed");

    // The event store owns last_event_sequence: a stale copy cannot rewind it.
    let mut rewind = v2.value.clone();
    rewind.last_event_sequence = None;
    let (v3, _) = fx
        .sessions
        .update(rewind, v2.revision, vec![])
        .await
        .unwrap();
    assert_eq!(v3.value.last_event_sequence, Some(seq(2)));

    // N racers from the same revision: exactly one wins.
    let racers = 16;
    let mut handles = Vec::new();
    for i in 0..racers {
        let sessions = Arc::clone(&fx.sessions);
        let mut mine = v3.value.clone();
        mine.set_title(format!("racer {i}"), now).unwrap();
        let rev = v3.revision;
        handles.push(tokio::spawn(async move {
            sessions.update(mine, rev, vec![]).await
        }));
    }
    let mut wins = 0;
    for h in handles {
        match h.await.expect("task") {
            Ok(_) => wins += 1,
            Err(e) => assert_eq!(e.kind(), PortErrorKind::Conflict),
        }
    }
    assert_eq!(wins, 1);
    assert_eq!(
        fx.sessions.get(&s.id).await.unwrap().revision,
        v3.revision.next()
    );
}

/// Filters, sorting and cursor pagination (PRD 01 §6.3).
pub async fn listing_filters_sorts_and_paginates(fx: Fixture) {
    let project = ProjectId::new();
    let other_project = ProjectId::new();
    let t0 = fx.clock.now();
    let specs: [(&str, &[&str], ProjectId); 7] = [
        ("alpha", &["ci"], project),
        ("bravo", &["ci", "rust"], project),
        ("charlie", &[], project),
        ("delta", &["rust"], project),
        ("echo", &["ci"], project),
        ("foxtrot", &[], other_project),
        ("golf", &["ci"], other_project),
    ];
    let mut ids = Vec::new();
    for (title, tags, prj) in specs {
        fx.clock.advance(Duration::seconds(1));
        let s = root_session_in(prj, title, tags, fx.clock.now());
        ids.push(create(&fx, s).await.id);
    }
    // Make "charlie" Queued so status filters have something to find.
    let c = fx.sessions.get(&ids[2]).await.unwrap();
    let mut queued = c.value.clone();
    queued
        .transition(SessionStatus::Queued, fx.clock.now())
        .unwrap();
    fx.sessions
        .update(queued, c.revision, vec![])
        .await
        .unwrap();

    let all = |q: SessionQuery| {
        let sessions = Arc::clone(&fx.sessions);
        async move {
            let mut out = Vec::new();
            let mut page = q.page.clone();
            loop {
                let p = sessions
                    .list(&SessionQuery {
                        page: page.clone(),
                        ..q.clone()
                    })
                    .await
                    .unwrap();
                out.extend(p.items.iter().map(|v| v.value.title.clone()));
                match p.next_cursor {
                    Some(c) => page = PageRequest::after(c, q.page.limit),
                    None => break,
                }
            }
            out
        }
    };
    let query = |filter: SessionFilter, sort, direction, limit| SessionQuery {
        filter,
        sort,
        direction,
        page: PageRequest::first(limit),
    };

    // Pagination visits every row exactly once, in order, whatever the page size.
    for limit in [1, 2, 3, 7, 50] {
        let by_name = all(query(
            SessionFilter::default(),
            SessionSortKey::Name,
            SortDirection::Ascending,
            limit,
        ))
        .await;
        assert_eq!(
            by_name,
            [
                "alpha", "bravo", "charlie", "delta", "echo", "foxtrot", "golf"
            ],
            "limit {limit}"
        );
    }
    let desc = all(query(
        SessionFilter::default(),
        SessionSortKey::Name,
        SortDirection::Descending,
        3,
    ))
    .await;
    assert_eq!(desc.first().map(String::as_str), Some("golf"));
    assert_eq!(desc.last().map(String::as_str), Some("alpha"));

    // Default sort is last activity, newest first. "charlie" was just updated.
    let recent = all(query(
        SessionFilter::default(),
        SessionSortKey::LastActivity,
        SortDirection::Descending,
        100,
    ))
    .await;
    assert_eq!(recent.len(), 7);
    let created = all(query(
        SessionFilter::default(),
        SessionSortKey::CreatedAt,
        SortDirection::Ascending,
        100,
    ))
    .await;
    assert_eq!(created[0], "alpha");
    assert_eq!(created[6], "golf");

    // Filters.
    let f =
        |filter: SessionFilter| query(filter, SessionSortKey::Name, SortDirection::Ascending, 100);
    assert_eq!(
        all(f(SessionFilter {
            project_id: Some(other_project),
            ..Default::default()
        }))
        .await,
        ["foxtrot", "golf"]
    );
    assert_eq!(
        all(f(SessionFilter {
            tags: vec!["ci".into(), "rust".into()],
            ..Default::default()
        }))
        .await,
        ["bravo"],
        "tags must all match"
    );
    assert_eq!(
        all(f(SessionFilter {
            statuses: vec![SessionStatus::Queued],
            ..Default::default()
        }))
        .await,
        ["charlie"]
    );
    assert_eq!(
        all(f(SessionFilter {
            title_contains: Some("LT".into()),
            ..Default::default()
        }))
        .await,
        ["delta"]
    );
    assert_eq!(
        all(f(SessionFilter {
            created_after: Some(t0 + Duration::seconds(6)),
            ..Default::default()
        }))
        .await,
        ["foxtrot", "golf"]
    );
    assert_eq!(
        all(f(SessionFilter {
            parent: ParentFilter::RootsOnly,
            ..Default::default()
        }))
        .await
        .len(),
        7
    );

    // A malformed cursor is rejected, not ignored.
    let err = fx
        .sessions
        .list(&SessionQuery {
            page: PageRequest::after(crate::ports::PageCursor::new("garbage"), 5),
            ..SessionQuery::default()
        })
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
}

/// Archival hides sessions from the default listing and is reversible.
pub async fn archive_and_unarchive(fx: Fixture) {
    let now = fx.clock.now();
    let s = create(&fx, root_session("to archive", &[], now)).await;
    let v = fx.sessions.get(&s.id).await.unwrap();
    let (archived, _) = fx
        .sessions
        .archive(&s.id, v.revision, now, vec![queued_event(s.id, now)])
        .await
        .unwrap();
    assert!(archived.value.archived_at.is_some());
    assert_eq!(archived.revision, v.revision.next());

    let listed = |archived_filter| {
        let sessions = Arc::clone(&fx.sessions);
        async move {
            sessions
                .list(&SessionQuery {
                    filter: SessionFilter {
                        archived: archived_filter,
                        ..Default::default()
                    },
                    ..SessionQuery::default()
                })
                .await
                .unwrap()
                .items
                .len()
        }
    };
    assert_eq!(listed(ArchivedFilter::Exclude).await, 0);
    assert_eq!(listed(ArchivedFilter::Only).await, 1);
    assert_eq!(listed(ArchivedFilter::Include).await, 1);

    // Archiving again, or with a stale revision, fails.
    assert!(
        fx.sessions
            .archive(&s.id, archived.revision, now, vec![])
            .await
            .is_err()
    );
    assert_eq!(
        fx.sessions
            .unarchive(&s.id, v.revision, now, vec![])
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::Conflict
    );
    let (restored, _) = fx
        .sessions
        .unarchive(&s.id, archived.revision, now, vec![])
        .await
        .unwrap();
    assert!(restored.value.archived_at.is_none());
    assert_eq!(listed(ArchivedFilter::Exclude).await, 1);
}

/// Parent/child queries used by delegation limits and tree views.
pub async fn hierarchy_queries(fx: Fixture) {
    let now = fx.clock.now();
    let limits = DelegationLimits::default();
    let root = create(&fx, root_session("root", &[], now)).await;
    let child = |parent: &Session, title: &str| {
        Session::new_child(
            parent,
            parent.workspace_id,
            NewSession {
                title: Some(title.to_owned()),
                description: String::new(),
                execution_mode: root.execution_mode,
                config: Default::default(),
                tags: vec![],
            },
            &[],
            0,
            &limits,
            fx.clock.now(),
        )
        .unwrap()
    };
    fx.clock.advance(Duration::seconds(1));
    let a = create(&fx, child(&root, "a")).await;
    fx.clock.advance(Duration::seconds(1));
    let b = create(&fx, child(&root, "b")).await;
    fx.clock.advance(Duration::seconds(1));
    let a1 = create(&fx, child(&a, "a1")).await;

    let kids = fx
        .sessions
        .children(&root.id, &PageRequest::first(10))
        .await
        .unwrap();
    assert_eq!(
        kids.items
            .iter()
            .map(|v| v.value.title.as_str())
            .collect::<Vec<_>>(),
        ["a", "b"]
    );
    assert_eq!(
        fx.sessions.ancestors(&a1.id).await.unwrap(),
        vec![a.id, root.id]
    );
    assert!(fx.sessions.ancestors(&root.id).await.unwrap().is_empty());
    let all = fx.sessions.descendants(&root.id, None).await.unwrap();
    assert_eq!(
        all.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(),
        ["a", "b", "a1"],
        "breadth first"
    );
    let one_level = fx.sessions.descendants(&root.id, Some(1)).await.unwrap();
    assert_eq!(one_level.len(), 2);
    assert!(
        fx.sessions
            .descendants(&b.id, None)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fx.sessions.count_active_children(&root.id).await.unwrap(),
        2
    );

    // Finished children no longer count against the fan-out limit.
    let v = fx.sessions.get(&b.id).await.unwrap();
    let mut cancelled = v.value.clone();
    cancelled
        .transition(SessionStatus::Cancelled, fx.clock.now())
        .unwrap();
    fx.sessions
        .update(cancelled, v.revision, vec![])
        .await
        .unwrap();
    assert_eq!(
        fx.sessions.count_active_children(&root.id).await.unwrap(),
        1
    );

    // Children of a missing parent are refused at creation.
    let orphan_parent = root_session("ghost", &[], now);
    let orphan = child(&orphan_parent, "orphan");
    let err = fx
        .sessions
        .create(orphan.clone(), vec![created_event(&orphan, now)])
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::NotFound);
}

/// Delete removes the aggregate; the tombstone event is the audit trail.
pub async fn delete_removes_the_aggregate_and_records_a_tombstone(fx: Fixture) {
    let now = fx.clock.now();
    let s = create(&fx, root_session("doomed", &[], now)).await;
    let v = fx.sessions.get(&s.id).await.unwrap();
    let tombstone = |id| {
        use craft_domain::events::payloads::SessionDeletedPayload;
        craft_domain::events::NewEvent::new(
            id,
            craft_domain::events::EventPayload::SessionDeleted(SessionDeletedPayload {
                deleted_by: craft_domain::ids::UserId::new(),
            }),
            craft_domain::ids::CorrelationId::new(),
            craft_domain::ids::CausationId::new(),
            now,
        )
        .unwrap()
    };
    // Stale revision: nothing happens.
    let err = fx
        .sessions
        .delete(&s.id, Revision::from_raw(42), tombstone(s.id))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert!(fx.sessions.get(&s.id).await.is_ok());
    assert_eq!(fx.events.last_sequence(&s.id).await.unwrap(), Some(seq(1)));

    let ev = fx
        .sessions
        .delete(&s.id, v.revision, tombstone(s.id))
        .await
        .unwrap();
    assert_eq!(ev.sequence, seq(2));
    assert_eq!(
        fx.sessions.get(&s.id).await.unwrap_err().kind(),
        PortErrorKind::NotFound
    );
    // History is retained until the retention workflow removes it.
    assert_eq!(fx.events.last_sequence(&s.id).await.unwrap(), Some(seq(2)));
}
