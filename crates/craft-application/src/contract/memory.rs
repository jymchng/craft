//! Contract of [`MemoryRepository`](crate::ports::MemoryRepository) (WP12).
//!
//! Every backend runs these scenarios: the in-memory
//! [`MemoryStore`](crate::memory::MemoryStore) in this crate's tests and
//! `SqliteStore` in `craft-storage`'s. The factory builds a **fresh, empty**
//! repository for each scenario. The concurrency scenarios spawn tasks, so run
//! the suite on the multi-thread runtime.

use std::future::Future;
use std::sync::Arc;

use chrono::Duration;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{
    AgentMemoryOwner, ClaimCheckResult, ClaimKind, LinkRelation, LinkSource, MemoryActor,
    MemoryChangeKind, MemoryClaim, MemoryClaimCheck, MemoryContent, MemoryEntry, MemoryLink,
    MemoryName, MemoryOrigin, MemoryScope, MemoryStatus, MemoryType,
};
use craft_domain::ids::{
    MemoryId, ProjectId, SessionId, ToolExecutionId, TurnId, UserId, WorkspaceId,
};
use craft_domain::names::{AgentId, ToolId};

use super::new_clock;
use crate::ports::{
    CursorProblem, MemoryChangeFilter, MemoryChanges, MemoryDelete, MemoryFeedBounds, MemoryQuery,
    MemoryRepository, MemoryRestore, MemoryStatusFilter, MemoryUpdate, NewMemory, PageRequest,
    PortErrorKind,
};

/// A repository under test plus the clock it was built with.
pub struct MemoryFixture {
    /// The clock.
    pub clock: Arc<ManualClock>,
    /// The repository.
    pub repo: Arc<dyn MemoryRepository>,
}

impl std::fmt::Debug for MemoryFixture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("MemoryFixture").finish_non_exhaustive()
    }
}

/// Run every memory repository scenario on a fresh backend each.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = MemoryFixture>,
{
    create_get_and_find_round_trip_every_field(factory(new_clock()).await).await;
    names_are_unique_among_active_entries_of_a_scope(factory(new_clock()).await).await;
    update_checks_revision_status_and_name(factory(new_clock()).await).await;
    tombstone_frees_the_name_and_keeps_history(factory(new_clock()).await).await;
    restore_copies_an_older_revision(factory(new_clock()).await).await;
    links_and_backlinks(factory(new_clock()).await).await;
    claim_checks_follow_the_current_revision(factory(new_clock()).await).await;
    change_feed_is_ordered_and_matches_entries(factory(new_clock()).await).await;
    cursors_outside_the_window_resync(factory(new_clock()).await).await;
    list_filters_and_pages(factory(new_clock()).await).await;
    list_as_of_rebuilds_a_past_index(factory(new_clock()).await).await;
    concurrent_writers_with_one_expected_revision_one_wins(factory(new_clock()).await).await;
    concurrent_creates_of_one_name_one_wins(factory(new_clock()).await).await;
}

// ---- builders ----------------------------------------------------------------------------------

/// A valid name.
#[must_use]
pub fn mname(s: &str) -> MemoryName {
    MemoryName::new(s).expect("valid memory name")
}

/// Content with a body link to every name in `links` and one path claim.
#[must_use]
pub fn content(name: &str, description: &str, body: &str, links: &[&str]) -> MemoryContent {
    MemoryContent::new(
        mname(name),
        MemoryType::Project,
        description,
        body,
        links
            .iter()
            .map(|l| MemoryLink {
                to: mname(l),
                relation: LinkRelation::Related,
                source: LinkSource::Body,
            })
            .collect(),
        vec![MemoryClaim::new(ClaimKind::Path, "src/lib.rs").expect("claim")],
    )
    .expect("valid content")
}

/// A project scope.
#[must_use]
pub fn project_scope() -> MemoryScope {
    MemoryScope::Project {
        project_id: ProjectId::new(),
    }
}

fn model_origin() -> MemoryOrigin {
    MemoryOrigin::new(MemoryActor::Model)
        .in_session(SessionId::new())
        .from_tool(TurnId::new(), ToolExecutionId::new())
}

/// A create request at the clock's now.
#[must_use]
pub fn new_memory(clock: &ManualClock, scope: &MemoryScope, name: &str) -> NewMemory {
    NewMemory {
        id: MemoryId::new(),
        scope: scope.clone(),
        content: content(name, &format!("hook for {name}"), "Body text.", &[]),
        origin: model_origin(),
        at: clock.now(),
    }
}

fn update(
    clock: &ManualClock,
    e: &MemoryEntry,
    c: MemoryContent,
    expected: Option<u32>,
) -> MemoryUpdate {
    MemoryUpdate {
        id: e.id,
        expected_revision: expected,
        content: c,
        origin: MemoryOrigin::new(MemoryActor::User),
        at: clock.now(),
    }
}

fn delete(clock: &ManualClock, e: &MemoryEntry, expected: Option<u32>) -> MemoryDelete {
    MemoryDelete {
        id: e.id,
        expected_revision: expected,
        origin: MemoryOrigin::new(MemoryActor::User),
        reason: Some("wrong".to_owned()),
        at: clock.now(),
    }
}

async fn head(repo: &dyn MemoryRepository) -> u64 {
    repo.feed_bounds().await.unwrap().head
}

// ---- scenarios ---------------------------------------------------------------------------------

/// Every field written by `create` reads back from `get`, `find_active` and
/// `revision`, for every scope kind.
pub async fn create_get_and_find_round_trip_every_field(fx: MemoryFixture) {
    let user = UserId::new();
    let project = ProjectId::new();
    let scopes = [
        MemoryScope::User { user_id: user },
        MemoryScope::Project {
            project_id: project,
        },
        MemoryScope::Workspace {
            workspace_id: WorkspaceId::new(),
        },
        MemoryScope::Session {
            session_id: SessionId::new(),
        },
        MemoryScope::Agent {
            agent: AgentId::new("reviewer").unwrap(),
            owner: AgentMemoryOwner::Project(project),
        },
        MemoryScope::Agent {
            agent: AgentId::new("team/reviewer").unwrap(),
            owner: AgentMemoryOwner::User(user),
        },
    ];
    for (i, scope) in scopes.iter().enumerate() {
        fx.clock.advance(Duration::seconds(1));
        let mut new = new_memory(&fx.clock, scope, "build-cmd");
        new.content = MemoryContent::new(
            mname("build-cmd"),
            MemoryType::Feedback,
            "Use make probe-7731 — always",
            "Rule.\n\n**Why:** speed. See [[deploy]].\n**How to apply:** `src/build.rs`.",
            vec![
                MemoryLink {
                    to: mname("deploy"),
                    relation: LinkRelation::Related,
                    source: LinkSource::Body,
                },
                MemoryLink {
                    to: mname("old-build"),
                    relation: LinkRelation::Supersedes,
                    source: LinkSource::Explicit,
                },
            ],
            vec![
                MemoryClaim::new(ClaimKind::Path, "src/build.rs").unwrap(),
                MemoryClaim::new(ClaimKind::Symbol, "build_probe").unwrap(),
            ],
        )
        .unwrap();
        new.origin = new.origin.tainted_by(vec![
            ToolId::new("http.fetch").unwrap(),
            ToolId::new("mcp:github/get_issue").unwrap(),
        ]);
        let created = fx.repo.create(new.clone()).await.unwrap();
        assert_eq!(created.id, new.id);
        assert_eq!(created.scope, *scope);
        assert_eq!(created.content, new.content);
        assert_eq!(created.status, MemoryStatus::Active);
        assert_eq!(created.revision, 1);
        assert_eq!(created.change_seq, i as u64 + 1);
        assert_eq!(created.created_at, new.at);
        assert_eq!(created.modified_at, new.at);
        assert_eq!(created.verified_at, None);
        assert_eq!(created.origin, new.origin);

        assert_eq!(fx.repo.get(&new.id).await.unwrap(), created);
        assert_eq!(
            fx.repo
                .find_active(scope, &mname("build-cmd"))
                .await
                .unwrap(),
            Some(created.clone())
        );
        let rev = fx.repo.revision(&new.id, 1).await.unwrap();
        assert_eq!(rev.content, new.content);
        assert_eq!(rev.content_sha256, new.content.content_sha256());
        assert_eq!(rev.change, MemoryChangeKind::Created);
        assert_eq!(rev.change_seq, created.change_seq);
        assert_eq!(rev.origin, new.origin);
        assert_eq!(rev.recorded_at, new.at);
    }
    let missing = MemoryId::new();
    assert_eq!(
        fx.repo.get(&missing).await.unwrap_err().kind(),
        PortErrorKind::NotFound
    );
    assert_eq!(
        fx.repo.revision(&missing, 1).await.unwrap_err().kind(),
        PortErrorKind::NotFound
    );
    assert!(
        fx.repo
            .find_active(&scopes[0], &mname("nope"))
            .await
            .unwrap()
            .is_none()
    );
}

/// Same name in one scope is `AlreadyExists`; in another scope it is fine; a
/// reused id is `AlreadyExists`; failed creates write nothing.
pub async fn names_are_unique_among_active_entries_of_a_scope(fx: MemoryFixture) {
    let a = project_scope();
    let b = project_scope();
    let first = fx
        .repo
        .create(new_memory(&fx.clock, &a, "x"))
        .await
        .unwrap();
    let before = head(fx.repo.as_ref()).await;
    let err = fx
        .repo
        .create(new_memory(&fx.clock, &a, "x"))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::AlreadyExists);
    let mut same_id = new_memory(&fx.clock, &a, "y");
    same_id.id = first.id;
    assert_eq!(
        fx.repo.create(same_id).await.unwrap_err().kind(),
        PortErrorKind::AlreadyExists
    );
    assert_eq!(
        head(fx.repo.as_ref()).await,
        before,
        "failed creates wrote nothing"
    );
    fx.repo
        .create(new_memory(&fx.clock, &b, "x"))
        .await
        .unwrap();
}

/// Revisions increase by one; a stale `expected_revision` is `Conflict`;
/// `None` overwrites; a rename onto an active name is `AlreadyExists`;
/// updating a tombstone is `Conflict`.
pub async fn update_checks_revision_status_and_name(fx: MemoryFixture) {
    let scope = project_scope();
    let e = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "a"))
        .await
        .unwrap();
    fx.repo
        .create(new_memory(&fx.clock, &scope, "b"))
        .await
        .unwrap();
    fx.clock.advance(Duration::seconds(5));
    let v2 = fx
        .repo
        .update(update(
            &fx.clock,
            &e,
            content("a", "second", "Two.", &[]),
            Some(1),
        ))
        .await
        .unwrap();
    assert_eq!(v2.revision, 2);
    assert_eq!(v2.content.description, "second");
    assert_eq!(v2.created_at, e.created_at);
    assert_eq!(v2.modified_at, fx.clock.now());
    assert_eq!(v2.origin.actor, MemoryActor::User);

    let before = head(fx.repo.as_ref()).await;
    let stale = fx
        .repo
        .update(update(
            &fx.clock,
            &e,
            content("a", "stale", "x", &[]),
            Some(1),
        ))
        .await
        .unwrap_err();
    assert_eq!(stale.kind(), PortErrorKind::Conflict);
    assert_eq!(head(fx.repo.as_ref()).await, before);
    assert_eq!(
        fx.repo.get(&e.id).await.unwrap().content.description,
        "second"
    );

    let v3 = fx
        .repo
        .update(update(&fx.clock, &e, content("a", "blind", "x", &[]), None))
        .await
        .unwrap();
    assert_eq!(v3.revision, 3);

    let clash = fx
        .repo
        .update(update(
            &fx.clock,
            &e,
            content("b", "rename", "x", &[]),
            None,
        ))
        .await
        .unwrap_err();
    assert_eq!(clash.kind(), PortErrorKind::AlreadyExists);
    let renamed = fx
        .repo
        .update(update(
            &fx.clock,
            &e,
            content("c", "rename", "x", &[]),
            Some(3),
        ))
        .await
        .unwrap();
    assert_eq!(renamed.content.name, mname("c"));
    assert!(
        fx.repo
            .find_active(&scope, &mname("a"))
            .await
            .unwrap()
            .is_none()
    );

    fx.repo
        .delete(delete(&fx.clock, &renamed, None))
        .await
        .unwrap();
    let dead = fx
        .repo
        .update(update(
            &fx.clock,
            &e,
            content("c", "zombie", "x", &[]),
            None,
        ))
        .await
        .unwrap_err();
    assert_eq!(dead.kind(), PortErrorKind::Conflict);
    assert_eq!(
        fx.repo
            .update(update(
                &fx.clock,
                &MemoryEntry {
                    id: MemoryId::new(),
                    ..e
                },
                content("z", "z", "z", &[]),
                None
            ))
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::NotFound
    );
}

/// Delete writes a tombstone revision that keeps the content, frees the name
/// for a new entry, and cannot be repeated.
pub async fn tombstone_frees_the_name_and_keeps_history(fx: MemoryFixture) {
    let scope = project_scope();
    let e = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "gone"))
        .await
        .unwrap();
    let stale = fx
        .repo
        .delete(delete(&fx.clock, &e, Some(9)))
        .await
        .unwrap_err();
    assert_eq!(stale.kind(), PortErrorKind::Conflict);
    let d = fx
        .repo
        .delete(delete(&fx.clock, &e, Some(1)))
        .await
        .unwrap();
    assert_eq!(d.status, MemoryStatus::Deleted);
    assert_eq!(d.revision, 2);
    assert_eq!(d.content, e.content);
    assert_eq!(
        fx.repo
            .delete(delete(&fx.clock, &d, None))
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::Conflict
    );
    assert!(
        fx.repo
            .find_active(&scope, &mname("gone"))
            .await
            .unwrap()
            .is_none()
    );
    let again = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "gone"))
        .await
        .unwrap();
    assert_ne!(again.id, e.id);

    let revs = fx.repo.revisions(&e.id).await.unwrap();
    assert_eq!(revs.len(), 2);
    assert_eq!(revs[1].status, MemoryStatus::Deleted);
    assert_eq!(revs[1].change, MemoryChangeKind::Deleted);
    assert_eq!(revs[1].reason.as_deref(), Some("wrong"));
    assert_eq!(revs[0].content_sha256, revs[1].content_sha256);

    let q = |status| MemoryQuery {
        scopes: vec![scope.clone()],
        status,
        ..MemoryQuery::default()
    };
    let active = fx
        .repo
        .list(&q(MemoryStatusFilter::Active), &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(
        active.items.iter().map(|x| x.id).collect::<Vec<_>>(),
        [again.id]
    );
    let deleted = fx
        .repo
        .list(&q(MemoryStatusFilter::Deleted), &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(
        deleted.items.iter().map(|x| x.id).collect::<Vec<_>>(),
        [e.id]
    );
    let any = fx
        .repo
        .list(&q(MemoryStatusFilter::Any), &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(any.items.len(), 2);
}

/// Restore writes a new active revision with an older revision's content,
/// including undelete; it refuses a name taken meanwhile and unknown
/// revisions.
pub async fn restore_copies_an_older_revision(fx: MemoryFixture) {
    let scope = project_scope();
    let e = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "r"))
        .await
        .unwrap();
    let v2 = fx
        .repo
        .update(update(
            &fx.clock,
            &e,
            content("r", "changed", "New.", &[]),
            None,
        ))
        .await
        .unwrap();
    let back = fx
        .repo
        .restore(MemoryRestore {
            id: e.id,
            from_revision: 1,
            expected_revision: Some(v2.revision),
            origin: MemoryOrigin::new(MemoryActor::User),
            at: fx.clock.now(),
        })
        .await
        .unwrap();
    assert_eq!(back.revision, 3);
    assert_eq!(back.content, e.content);
    let revs = fx.repo.revisions(&e.id).await.unwrap();
    assert_eq!(
        revs.iter().map(|r| r.revision).collect::<Vec<_>>(),
        [1, 2, 3],
        "history is never rewritten"
    );
    assert_eq!(revs[2].change, MemoryChangeKind::Restored);

    // Undelete.
    let d = fx
        .repo
        .delete(delete(&fx.clock, &back, None))
        .await
        .unwrap();
    let undeleted = fx
        .repo
        .restore(MemoryRestore {
            id: e.id,
            from_revision: 2,
            expected_revision: Some(d.revision),
            origin: MemoryOrigin::new(MemoryActor::User),
            at: fx.clock.now(),
        })
        .await
        .unwrap();
    assert!(undeleted.is_active());
    assert_eq!(undeleted.content.description, "changed");

    // The name is taken by another entry while this one is deleted.
    let d2 = fx
        .repo
        .delete(delete(&fx.clock, &undeleted, None))
        .await
        .unwrap();
    fx.repo
        .create(new_memory(&fx.clock, &scope, "r"))
        .await
        .unwrap();
    let taken = fx
        .repo
        .restore(MemoryRestore {
            id: e.id,
            from_revision: 1,
            expected_revision: Some(d2.revision),
            origin: MemoryOrigin::new(MemoryActor::User),
            at: fx.clock.now(),
        })
        .await
        .unwrap_err();
    assert_eq!(taken.kind(), PortErrorKind::AlreadyExists);
    let unknown = fx
        .repo
        .restore(MemoryRestore {
            id: e.id,
            from_revision: 99,
            expected_revision: None,
            origin: MemoryOrigin::new(MemoryActor::User),
            at: fx.clock.now(),
        })
        .await
        .unwrap_err();
    assert_eq!(unknown.kind(), PortErrorKind::NotFound);
}

/// Links are part of the revision; backlinks find active entries that link
/// to a name (existing or not).
pub async fn links_and_backlinks(fx: MemoryFixture) {
    let scope = project_scope();
    let other = project_scope();
    let mut a = new_memory(&fx.clock, &scope, "a");
    a.content = content("a", "links", "See [[b]] and [[future]].", &["b", "future"]);
    let a = fx.repo.create(a).await.unwrap();
    let mut c = new_memory(&fx.clock, &other, "c");
    c.content = content("c", "links", "[[b]]", &["b"]);
    let c = fx.repo.create(c).await.unwrap();
    fx.repo
        .create(new_memory(&fx.clock, &scope, "b"))
        .await
        .unwrap();

    let back = fx
        .repo
        .backlinks(std::slice::from_ref(&scope), &mname("b"))
        .await
        .unwrap();
    assert_eq!(back.iter().map(|e| e.id).collect::<Vec<_>>(), [a.id]);
    let both = fx.repo.backlinks(&[], &mname("b")).await.unwrap();
    assert_eq!(both.len(), 2);
    assert_eq!(
        fx.repo
            .backlinks(std::slice::from_ref(&scope), &mname("future"))
            .await
            .unwrap()
            .len(),
        1
    );
    // Removing the link in a new revision removes the backlink.
    fx.repo
        .update(update(
            &fx.clock,
            &a,
            content("a", "no links", "none", &[]),
            None,
        ))
        .await
        .unwrap();
    assert!(
        fx.repo
            .backlinks(std::slice::from_ref(&scope), &mname("b"))
            .await
            .unwrap()
            .is_empty()
    );
    // A tombstone has no backlinks.
    fx.repo.delete(delete(&fx.clock, &c, None)).await.unwrap();
    assert!(
        fx.repo
            .backlinks(&[], &mname("b"))
            .await
            .unwrap()
            .is_empty()
    );
    // The old revision still records its links.
    let r1 = fx.repo.revision(&a.id, 1).await.unwrap();
    assert_eq!(r1.content.links.len(), 2);
}

/// Claim checks apply to the current revision only.
pub async fn claim_checks_follow_the_current_revision(fx: MemoryFixture) {
    let scope = project_scope();
    let e = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "c"))
        .await
        .unwrap();
    let claim = e.content.claims[0].clone();
    let check = |result| MemoryClaimCheck {
        claim: claim.clone(),
        result,
        checked_at: fx.clock.now(),
    };
    assert!(fx.repo.claim_checks(&e.id).await.unwrap().is_empty());
    fx.repo
        .record_claim_checks(&e.id, 1, vec![check(ClaimCheckResult::Missing)])
        .await
        .unwrap();
    fx.repo
        .record_claim_checks(&e.id, 1, vec![check(ClaimCheckResult::Found)])
        .await
        .unwrap();
    let checks = fx.repo.claim_checks(&e.id).await.unwrap();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].result, ClaimCheckResult::Found);
    let foreign = MemoryClaimCheck {
        claim: MemoryClaim::new(ClaimKind::Path, "not/claimed.rs").unwrap(),
        result: ClaimCheckResult::Found,
        checked_at: fx.clock.now(),
    };
    assert_eq!(
        fx.repo
            .record_claim_checks(&e.id, 1, vec![foreign])
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::Constraint
    );
    assert_eq!(
        fx.repo
            .record_claim_checks(&e.id, 5, vec![])
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::NotFound
    );
    // A new revision starts without checks; a late check of revision 1 is ignored.
    fx.repo
        .update(update(&fx.clock, &e, content("c", "v2", "x", &[]), None))
        .await
        .unwrap();
    assert!(fx.repo.claim_checks(&e.id).await.unwrap().is_empty());
    fx.repo
        .record_claim_checks(&e.id, 1, vec![check(ClaimCheckResult::Missing)])
        .await
        .unwrap();
    assert!(fx.repo.claim_checks(&e.id).await.unwrap().is_empty());
}

/// The feed has one change per write, strictly increasing, equal to the
/// entries' `change_seq`; filters apply; pages advance the cursor.
pub async fn change_feed_is_ordered_and_matches_entries(fx: MemoryFixture) {
    let a = project_scope();
    let b = project_scope();
    assert_eq!(
        fx.repo.feed_bounds().await.unwrap(),
        MemoryFeedBounds::default()
    );
    let x = fx
        .repo
        .create(new_memory(&fx.clock, &a, "x"))
        .await
        .unwrap();
    let y = fx
        .repo
        .create(new_memory(&fx.clock, &b, "y"))
        .await
        .unwrap();
    let x2 = fx
        .repo
        .update(update(&fx.clock, &x, content("x", "v2", "x", &[]), None))
        .await
        .unwrap();
    let xv = fx
        .repo
        .mark_verified(&x.id, 2, fx.clock.now())
        .await
        .unwrap();
    assert_eq!(xv.revision, 2, "verification is not a revision");
    assert_eq!(xv.verified_at, Some(fx.clock.now()));
    assert_eq!(
        fx.repo
            .mark_verified(&x.id, 1, fx.clock.now())
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::Conflict
    );
    let xd = fx.repo.delete(delete(&fx.clock, &xv, None)).await.unwrap();
    assert_eq!(xd.verified_at, None, "a new revision clears verification");

    let page = fx
        .repo
        .changes(0, &MemoryChangeFilter::default(), 100)
        .await
        .unwrap()
        .into_page()
        .unwrap();
    let kinds: Vec<_> = page
        .changes
        .iter()
        .map(|c| (c.seq, c.kind, c.revision))
        .collect();
    assert_eq!(
        kinds,
        [
            (1, MemoryChangeKind::Created, 1),
            (2, MemoryChangeKind::Created, 1),
            (3, MemoryChangeKind::Updated, 2),
            (4, MemoryChangeKind::Verified, 2),
            (5, MemoryChangeKind::Deleted, 3),
        ]
    );
    assert_eq!(page.changes[1].memory_id, y.id);
    assert_eq!(
        (
            page.changes[2].seq,
            page.changes[2].revision,
            page.changes[2].memory_id
        ),
        (x2.change_seq, x2.revision, x2.id)
    );
    assert_eq!((page.next_since, page.head, page.has_more), (5, 5, false));
    assert_eq!(page.changes[0].scope, a);
    assert_eq!(page.changes[0].name, mname("x"));

    // Filter by scope: cursors stay global and advance to the head.
    let only_b = fx
        .repo
        .changes(
            0,
            &MemoryChangeFilter {
                scopes: vec![b.clone()],
            },
            100,
        )
        .await
        .unwrap()
        .into_page()
        .unwrap();
    assert_eq!(only_b.changes.len(), 1);
    assert_eq!(only_b.next_since, 5);

    // Paging.
    let mut since = 0;
    let mut seen = Vec::new();
    loop {
        let p = fx
            .repo
            .changes(since, &MemoryChangeFilter::default(), 2)
            .await
            .unwrap()
            .into_page()
            .unwrap();
        seen.extend(p.changes.iter().map(|c| c.seq));
        assert!(p.next_since >= since);
        since = p.next_since;
        if !p.has_more {
            break;
        }
    }
    assert_eq!(seen, [1, 2, 3, 4, 5]);
    // At the head: empty page, cursor stays.
    let at_head = fx
        .repo
        .changes(5, &MemoryChangeFilter::default(), 10)
        .await
        .unwrap()
        .into_page()
        .unwrap();
    assert!(at_head.changes.is_empty());
    assert_eq!(at_head.next_since, 5);
}

/// Below the floor is `Expired`, above the head is `Invalid`; both name the
/// head; the floor itself is valid; pruning never lowers the floor.
pub async fn cursors_outside_the_window_resync(fx: MemoryFixture) {
    let scope = project_scope();
    for i in 0..5 {
        fx.repo
            .create(new_memory(&fx.clock, &scope, &format!("n{i}")))
            .await
            .unwrap();
    }
    let ahead = fx
        .repo
        .changes(6, &MemoryChangeFilter::default(), 10)
        .await
        .unwrap();
    let MemoryChanges::Resync(r) = ahead else {
        panic!("a cursor ahead of the head must resync");
    };
    assert_eq!(
        (r.problem, r.resync_from, r.since),
        (CursorProblem::Invalid, 5, 6)
    );

    let bounds = fx.repo.prune_changes(3).await.unwrap();
    assert_eq!(bounds, MemoryFeedBounds { floor: 3, head: 5 });
    assert_eq!(
        fx.repo.prune_changes(1).await.unwrap(),
        bounds,
        "lowering the floor is a no-op"
    );
    let expired = fx
        .repo
        .changes(2, &MemoryChangeFilter::default(), 10)
        .await
        .unwrap();
    let MemoryChanges::Resync(r) = expired else {
        panic!("a pruned cursor must resync");
    };
    assert_eq!((r.problem, r.resync_from), (CursorProblem::Expired, 5));
    assert_eq!(r.bounds, bounds);
    let at_floor = fx
        .repo
        .changes(3, &MemoryChangeFilter::default(), 10)
        .await
        .unwrap()
        .into_page()
        .unwrap();
    assert_eq!(
        at_floor.changes.iter().map(|c| c.seq).collect::<Vec<_>>(),
        [4, 5]
    );
    // Revisions survive pruning.
    assert_eq!(
        fx.repo
            .list(
                &MemoryQuery::active_in(vec![scope.clone()]),
                &PageRequest::default()
            )
            .await
            .unwrap()
            .items
            .len(),
        5
    );
    // Pruning past the head clamps; new writes continue the sequence.
    assert_eq!(
        fx.repo.prune_changes(100).await.unwrap(),
        MemoryFeedBounds { floor: 5, head: 5 }
    );
    let next = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "after"))
        .await
        .unwrap();
    assert_eq!(next.change_seq, 6);
    let p = fx
        .repo
        .changes(5, &MemoryChangeFilter::default(), 10)
        .await
        .unwrap()
        .into_page()
        .unwrap();
    assert_eq!(p.changes.iter().map(|c| c.seq).collect::<Vec<_>>(), [6]);
}

/// Scope, type and status filters; pages in id order; malformed cursors.
pub async fn list_filters_and_pages(fx: MemoryFixture) {
    let a = project_scope();
    let b = project_scope();
    let mut ids = Vec::new();
    for i in 0..7 {
        let scope = if i % 2 == 0 { &a } else { &b };
        let mut n = new_memory(&fx.clock, scope, &format!("m{i}"));
        if i == 3 {
            n.content.memory_type = MemoryType::Reference;
        }
        ids.push(fx.repo.create(n).await.unwrap().id);
    }
    ids.sort();
    let mut got = Vec::new();
    let mut page = PageRequest::first(3);
    loop {
        let p = fx.repo.list(&MemoryQuery::default(), &page).await.unwrap();
        assert!(p.items.len() <= 3);
        got.extend(p.items.iter().map(|e| e.id));
        match p.next_cursor {
            Some(c) => page = PageRequest::after(c, 3),
            None => break,
        }
    }
    assert_eq!(got, ids);
    let in_a = fx
        .repo
        .list(
            &MemoryQuery::active_in(vec![a.clone()]),
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(in_a.items.len(), 4);
    let refs = fx
        .repo
        .list(
            &MemoryQuery {
                types: vec![MemoryType::Reference],
                ..MemoryQuery::default()
            },
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(refs.items.len(), 1);
    assert_eq!(refs.items[0].content.name, mname("m3"));
    let bad = fx
        .repo
        .list(
            &MemoryQuery::default(),
            &PageRequest::after(crate::ports::PageCursor::new("garbage"), 3),
        )
        .await
        .unwrap_err();
    assert_eq!(bad.kind(), PortErrorKind::Constraint);
}

/// `list_as_of` returns what was active at a watermark, at that revision.
pub async fn list_as_of_rebuilds_a_past_index(fx: MemoryFixture) {
    let scope = project_scope();
    let a = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "a"))
        .await
        .unwrap(); // 1
    let b = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "b"))
        .await
        .unwrap(); // 2
    let watermark = head(fx.repo.as_ref()).await;
    fx.clock.advance(Duration::hours(1));
    fx.repo
        .update(update(&fx.clock, &a, content("a", "later", "x", &[]), None))
        .await
        .unwrap(); // 3
    fx.repo.delete(delete(&fx.clock, &b, None)).await.unwrap(); // 4
    fx.repo
        .create(new_memory(&fx.clock, &scope, "c"))
        .await
        .unwrap(); // 5

    let past = fx
        .repo
        .list_as_of(std::slice::from_ref(&scope), watermark)
        .await
        .unwrap();
    assert_eq!(past.len(), 2);
    let past_a = past
        .iter()
        .find(|e| e.id == a.id)
        .expect("a at the watermark");
    assert_eq!(past_a.content, a.content);
    assert_eq!(past_a.revision, 1);
    assert_eq!(past_a.modified_at, a.modified_at);
    assert!(past.iter().any(|e| e.id == b.id && e.is_active()));
    let now = fx
        .repo
        .list_as_of(std::slice::from_ref(&scope), 5)
        .await
        .unwrap();
    assert_eq!(now.len(), 2, "b deleted, c created");
    assert!(
        fx.repo
            .list_as_of(std::slice::from_ref(&scope), 0)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        fx.repo
            .list_as_of(&[project_scope()], 5)
            .await
            .unwrap()
            .is_empty()
    );
}

/// N writers expecting the same revision: exactly one succeeds, the rest get
/// `Conflict`, and the history has exactly one new revision.
pub async fn concurrent_writers_with_one_expected_revision_one_wins(fx: MemoryFixture) {
    let scope = project_scope();
    let e = fx
        .repo
        .create(new_memory(&fx.clock, &scope, "hot"))
        .await
        .unwrap();
    let mut tasks = Vec::new();
    for i in 0..8 {
        let repo = Arc::clone(&fx.repo);
        let u = update(
            &fx.clock,
            &e,
            content("hot", &format!("writer {i}"), "x", &[]),
            Some(1),
        );
        tasks.push(tokio::spawn(async move { repo.update(u).await }));
    }
    let mut ok = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(_) => ok += 1,
            Err(err) => assert_eq!(err.kind(), PortErrorKind::Conflict),
        }
    }
    assert_eq!(ok, 1);
    assert_eq!(fx.repo.revisions(&e.id).await.unwrap().len(), 2);
    assert_eq!(head(fx.repo.as_ref()).await, 2);
}

/// N concurrent creates of one name in one scope: exactly one succeeds.
pub async fn concurrent_creates_of_one_name_one_wins(fx: MemoryFixture) {
    let scope = project_scope();
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let repo = Arc::clone(&fx.repo);
        let n = new_memory(&fx.clock, &scope, "same");
        tasks.push(tokio::spawn(async move { repo.create(n).await }));
    }
    let mut ok = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(_) => ok += 1,
            Err(err) => assert_eq!(err.kind(), PortErrorKind::AlreadyExists),
        }
    }
    assert_eq!(ok, 1);
    assert_eq!(head(fx.repo.as_ref()).await, 1);
}
