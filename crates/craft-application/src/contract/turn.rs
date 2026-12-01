//! Contract of [`TurnRepo`]: duplicate-turn protection and the single
//! active-turn lease.

use std::future::Future;
use std::sync::Arc;

use chrono::Duration;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{ExecutionLease, FencingToken, TokenUsage, Turn};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{RuntimeId, SessionId, TurnId, WorkerId};
use craft_domain::sequence::{Generation, Ordinal};
use craft_domain::state::TurnStatus;

use super::{Fixture, created_event, new_clock, root_session};
use crate::ports::{CreateTurnOutcome, PageRequest, PortErrorKind};

/// Run every turn contract test on a fresh backend each.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Fixture>,
{
    duplicate_turn_creation_is_prevented(factory(new_clock()).await).await;
    only_one_turn_holds_the_session_slot(factory(new_clock()).await).await;
    turn_leases_are_fenced(factory(new_clock()).await).await;
    updates_use_revisions_and_guard_the_slot(factory(new_clock()).await).await;
}

async fn session(fx: &Fixture) -> SessionId {
    let now = fx.clock.now();
    let s = root_session("turns", &[], now);
    fx.sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .expect("create session");
    s.id
}

fn token(session: SessionId, worker: WorkerId, generation: u64) -> FencingToken {
    FencingToken {
        session_id: session,
        runtime_id: RuntimeId::new(),
        generation: Generation::new(generation).expect("generation >= 1"),
        worker_id: worker,
    }
}

async fn grant(fx: &Fixture, token: FencingToken, ttl_secs: i64) {
    let now = fx.clock.now();
    let lease = ExecutionLease::issue(token, now, Duration::seconds(ttl_secs)).expect("ttl > 0");
    fx.leases.issue(lease, now).await.expect("lease");
}

fn queued_turn(
    session: SessionId,
    ordinal: u64,
    key: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Turn {
    let mut t = Turn::new(
        session,
        Ordinal::new(ordinal).expect("ordinal >= 1"),
        None,
        key.map(|k| IdempotencyKey::new(k).expect("valid key")),
        now,
    );
    t.queue(now).expect("pending -> queued");
    t
}

/// Duplicate commands create exactly one turn; ordinals are unique.
pub async fn duplicate_turn_creation_is_prevented(fx: Fixture) {
    let now = fx.clock.now();
    let s = session(&fx).await;

    let first = queued_turn(s, 1, Some("cmd-1"), now);
    let outcome = fx.turns.create(first.clone()).await.unwrap();
    assert!(outcome.is_created());

    // Same idempotency key, different envelope: the original comes back.
    let dup = queued_turn(s, 2, Some("cmd-1"), now);
    match fx.turns.create(dup).await.unwrap() {
        CreateTurnOutcome::Duplicate(orig) => assert_eq!(orig.value.id, first.id),
        other => panic!("expected Duplicate, got {other:?}"),
    }
    assert_eq!(
        fx.turns
            .find_by_idempotency_key(&s, &IdempotencyKey::new("cmd-1").unwrap())
            .await
            .unwrap()
            .unwrap()
            .value
            .id,
        first.id
    );

    // A reused ordinal without the key is refused.
    let err = fx
        .turns
        .create(queued_turn(s, 1, Some("cmd-other"), now))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::AlreadyExists);

    // Unknown session.
    let err = fx
        .turns
        .create(queued_turn(SessionId::new(), 1, None, now))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::NotFound);

    // Concurrent duplicates: exactly one Created, everyone sees the same turn.
    let racers = 16;
    let mut handles = Vec::new();
    for _ in 0..racers {
        let turns = Arc::clone(&fx.turns);
        let t = queued_turn(s, 2, Some("race"), now);
        handles.push(tokio::spawn(async move { turns.create(t).await }));
    }
    let mut created = 0;
    let mut ids = std::collections::HashSet::new();
    for h in handles {
        let out = h.await.expect("task").expect("create or duplicate");
        if out.is_created() {
            created += 1;
        }
        ids.insert(out.turn().value.id);
    }
    assert_eq!(created, 1);
    assert_eq!(ids.len(), 1, "all racers resolve to the same turn");
    let page = fx
        .turns
        .list_by_session(&s, &PageRequest::first(10))
        .await
        .unwrap();
    assert_eq!(page.items.len(), 2, "no phantom turns");
    assert_eq!(
        page.items
            .iter()
            .map(|t| t.value.ordinal.get())
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
}

/// Of N concurrent acquisitions for N different turns of one session exactly
/// one succeeds; the slot frees when the turn finishes.
pub async fn only_one_turn_holds_the_session_slot(fx: Fixture) {
    let now = fx.clock.now();
    let s = session(&fx).await;
    let tok = token(s, WorkerId::new(), 1);
    grant(&fx, tok, 300).await;
    let mut turn_ids: Vec<TurnId> = Vec::new();
    for n in 1..=8 {
        let t = queued_turn(s, n, None, now);
        turn_ids.push(t.id);
        fx.turns.create(t).await.unwrap();
    }
    assert!(fx.turns.active_turn(&s).await.unwrap().is_none());

    let mut handles = Vec::new();
    for id in turn_ids.clone() {
        let turns = Arc::clone(&fx.turns);
        handles.push(tokio::spawn(async move {
            let r = turns.acquire_turn_lease(&id, &tok, now).await;
            (id, r)
        }));
    }
    let mut winners = Vec::new();
    for h in handles {
        let (id, r) = h.await.expect("task");
        match r {
            Ok(t) => {
                assert_eq!(t.value.status, TurnStatus::Running);
                assert_eq!(t.value.runtime_id, Some(tok.runtime_id));
                winners.push(id);
            }
            Err(e) => assert_eq!(e.kind(), PortErrorKind::Conflict, "{e}"),
        }
    }
    assert_eq!(winners.len(), 1, "exactly one turn gets the slot");
    let winner = winners[0];
    let active = fx.turns.active_turn(&s).await.unwrap().unwrap();
    assert_eq!(active.value.id, winner);
    assert_eq!(
        fx.sessions.get(&s).await.unwrap().value.current_turn_id,
        Some(winner)
    );
    // The losers are still queued, untouched.
    let queued = fx
        .turns
        .list_by_session(&s, &PageRequest::first(50))
        .await
        .unwrap()
        .items
        .into_iter()
        .filter(|t| t.value.status == TurnStatus::Queued)
        .count();
    assert_eq!(queued, 7);

    // Re-acquiring the running turn is not allowed either (it is not queued).
    let err = fx
        .turns
        .acquire_turn_lease(&winner, &tok, now)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);

    // Finishing the turn frees the slot for the next one.
    let mut done = active.value.clone();
    done.complete(TokenUsage::default(), 0, now).unwrap();
    fx.turns.update(done, active.revision).await.unwrap();
    assert!(fx.turns.active_turn(&s).await.unwrap().is_none());
    let next = turn_ids.iter().find(|id| **id != winner).copied().unwrap();
    let t = fx.turns.acquire_turn_lease(&next, &tok, now).await.unwrap();
    assert_eq!(t.value.status, TurnStatus::Running);
}

/// A turn can only be started by the live holder of the session's lease.
pub async fn turn_leases_are_fenced(fx: Fixture) {
    let now = fx.clock.now();
    let s = session(&fx).await;
    let t = queued_turn(s, 1, None, now);
    let tid = t.id;
    fx.turns.create(t).await.unwrap();
    let holder = token(s, WorkerId::new(), 1);

    // No lease yet.
    let err = fx
        .turns
        .acquire_turn_lease(&tid, &holder, now)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);

    grant(&fx, holder, 60).await;
    // Someone else's token.
    let stranger = FencingToken {
        worker_id: WorkerId::new(),
        ..holder
    };
    let err = fx
        .turns
        .acquire_turn_lease(&tid, &stranger, now)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    // A token (and lease) of another session cannot start this session's turn.
    let other_session = session(&fx).await;
    let other = token(other_session, WorkerId::new(), 1);
    grant(&fx, other, 60).await;
    let err = fx
        .turns
        .acquire_turn_lease(&tid, &other, now)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert_eq!(
        fx.turns.get(&tid).await.unwrap().value.status,
        TurnStatus::Queued,
        "failed acquisitions change nothing"
    );

    // Expired lease.
    fx.clock.advance(Duration::seconds(61));
    let err = fx
        .turns
        .acquire_turn_lease(&tid, &holder, fx.clock.now())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);

    // A fresh lease works.
    let renewed = FencingToken {
        generation: Generation::new(2).unwrap(),
        ..holder
    };
    grant(&fx, renewed, 60).await;
    fx.turns
        .acquire_turn_lease(&tid, &renewed, fx.clock.now())
        .await
        .unwrap();
    // The old generation is fenced out now.
    let t2 = queued_turn(s, 2, None, now);
    let t2id = t2.id;
    fx.turns.create(t2).await.unwrap();
    let err = fx
        .turns
        .acquire_turn_lease(&t2id, &holder, fx.clock.now())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
}

/// Revision checks on update, and no second executing turn through `update`.
pub async fn updates_use_revisions_and_guard_the_slot(fx: Fixture) {
    let now = fx.clock.now();
    let s = session(&fx).await;
    let a = queued_turn(s, 1, None, now);
    let b = queued_turn(s, 2, None, now);
    let (aid, bid) = (a.id, b.id);
    fx.turns.create(a).await.unwrap();
    fx.turns.create(b).await.unwrap();

    let va = fx.turns.get(&aid).await.unwrap();
    let mut running = va.value.clone();
    running.start(RuntimeId::new(), now).unwrap();
    let updated = fx.turns.update(running, va.revision).await.unwrap();
    assert_eq!(updated.revision, va.revision.next());

    // Stale revision.
    let mut again = va.value.clone();
    again.start(RuntimeId::new(), now).unwrap();
    let err = fx.turns.update(again, va.revision).await.unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);

    // A second turn cannot be moved into an executing state while `a` runs.
    let vb = fx.turns.get(&bid).await.unwrap();
    let mut also = vb.value.clone();
    also.start(RuntimeId::new(), now).unwrap();
    let err = fx.turns.update(also, vb.revision).await.unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert_eq!(
        fx.turns.get(&bid).await.unwrap().value.status,
        TurnStatus::Queued
    );
    assert_eq!(
        fx.turns.get(&TurnId::new()).await.unwrap_err().kind(),
        PortErrorKind::NotFound
    );
}
