//! Contract of [`EventStore`], [`OutboxStore`] and [`UnitOfWork`].

use std::future::Future;
use std::sync::Arc;

use chrono::Duration;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{ExecutionLease, FencingToken, RetentionPeriod};
use craft_domain::events::{CursorResolution, EventKind, EventType};
use craft_domain::ids::{RuntimeId, SessionId, TurnId, WorkerId};
use craft_domain::sequence::Generation;

use super::{
    Fixture, created_event, ephemeral_events, heartbeat_event, new_clock, queued_event,
    root_session, seq, turn_event,
};
use crate::ports::{
    AppendOptions, EventFilter, ExpectedSequence, PortError, PortErrorKind, Precondition,
    WriteBatch, is_cursor_expired, is_not_appendable,
};

/// Run every event-store contract test on a fresh backend each.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Fixture>,
{
    sequences_are_gapless_under_concurrent_appenders(factory(new_clock()).await).await;
    appends_are_idempotent(factory(new_clock()).await).await;
    stale_writers_are_fenced(factory(new_clock()).await).await;
    expected_last_sequence_is_enforced(factory(new_clock()).await).await;
    range_and_cursor_semantics(factory(new_clock()).await).await;
    telemetry_only_events_are_rejected_atomically(factory(new_clock()).await).await;
    ephemeral_stream_events_are_rejected_atomically(factory(new_clock()).await).await;
    filters_and_counts(factory(new_clock()).await).await;
    outbox_follows_commits(factory(new_clock()).await).await;
    recorded_at_comes_from_the_store_clock(factory(new_clock()).await).await;
    retention_sweep_archives_an_expired_prefix(factory(new_clock()).await).await;
    unit_of_work_commits_state_and_events_together(factory(new_clock()).await).await;
}

fn token(
    session: SessionId,
    runtime: RuntimeId,
    generation: u64,
    worker: WorkerId,
) -> FencingToken {
    FencingToken {
        session_id: session,
        runtime_id: runtime,
        generation: Generation::new(generation).expect("generation >= 1"),
        worker_id: worker,
    }
}

async fn grant(fx: &Fixture, token: FencingToken, ttl_secs: i64) {
    let now = fx.clock.now();
    let lease = ExecutionLease::issue(token, now, Duration::seconds(ttl_secs)).expect("ttl > 0");
    fx.leases
        .issue(lease, now)
        .await
        .expect("lease can be issued");
}

/// N concurrent appenders to one session never produce a duplicate or skipped
/// sequence number; every batch is contiguous; the outbox has one row per
/// event.
pub async fn sequences_are_gapless_under_concurrent_appenders(fx: Fixture) {
    const APPENDERS: usize = 32;
    const BATCHES: usize = 5;
    const BATCH: usize = 3;
    let session = SessionId::new();
    let now = fx.clock.now();
    let mut handles = Vec::new();
    for _ in 0..APPENDERS {
        let events = Arc::clone(&fx.events);
        handles.push(tokio::spawn(async move {
            let mut got = Vec::new();
            for _ in 0..BATCHES {
                let batch = (0..BATCH).map(|_| queued_event(session, now)).collect();
                let out = events
                    .append(&session, batch, AppendOptions::default())
                    .await
                    .expect("append succeeds");
                assert_eq!(out.len(), BATCH);
                for w in out.windows(2) {
                    assert_eq!(w[0].sequence.next(), w[1].sequence, "batch is contiguous");
                }
                got.extend(out.into_iter().map(|e| e.sequence.get()));
            }
            got
        }));
    }
    let mut all = Vec::new();
    for h in handles {
        all.extend(h.await.expect("appender task"));
    }
    all.sort_unstable();
    let total = APPENDERS * BATCHES * BATCH;
    let expected: Vec<u64> = (1..=total as u64).collect();
    assert_eq!(all, expected, "no duplicates and no gaps");

    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(total as u64))
    );
    let stored = fx
        .events
        .read_range(&session, None, None, 500, &EventFilter::default())
        .await
        .unwrap();
    assert_eq!(stored.len(), 500.min(total));
    let stored_ids: std::collections::HashSet<_> = stored.iter().map(|e| e.event_id()).collect();
    assert_eq!(stored_ids.len(), stored.len(), "event ids are unique");
    assert_eq!(fx.outbox.pending_count().await.unwrap(), total as u64);
}

/// Re-appending with the same idempotency key, or the same event ids, stores
/// nothing new and returns the original events.
pub async fn appends_are_idempotent(fx: Fixture) {
    let session = SessionId::new();
    let now = fx.clock.now();
    let key = craft_domain::idempotency::IdempotencyKey::new("batch-1").unwrap();
    let first = fx
        .events
        .append(
            &session,
            vec![queued_event(session, now), queued_event(session, now)],
            AppendOptions::idempotent(key.clone()),
        )
        .await
        .unwrap();
    assert_eq!(first.len(), 2);

    // Same key, brand-new envelopes: the stored batch is returned.
    let again = fx
        .events
        .append(
            &session,
            vec![queued_event(session, now), queued_event(session, now)],
            AppendOptions::idempotent(key),
        )
        .await
        .unwrap();
    assert_eq!(again, first);
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(2))
    );
    assert_eq!(fx.outbox.pending_count().await.unwrap(), 2);

    // Same event ids without a key (an at-least-once producer retry).
    let one = queued_event(session, now);
    let stored = fx
        .events
        .append(&session, vec![one.clone()], AppendOptions::default())
        .await
        .unwrap();
    let retried = fx
        .events
        .append(&session, vec![one.clone()], AppendOptions::default())
        .await
        .unwrap();
    assert_eq!(retried, stored);
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(3))
    );

    // A batch that only partially overlaps is refused, not half-applied.
    let err = fx
        .events
        .append(
            &session,
            vec![one, queued_event(session, now)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(3))
    );

    // Duplicate ids inside one batch are refused.
    let dup = queued_event(session, now);
    let err = fx
        .events
        .append(&session, vec![dup.clone(), dup], AppendOptions::default())
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);

    // Events of another session are refused.
    let err = fx
        .events
        .append(
            &session,
            vec![queued_event(SessionId::new(), now)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
}

/// A worker whose lease expired, was superseded by a higher generation, or
/// never existed cannot append; nothing it sends is written.
pub async fn stale_writers_are_fenced(fx: Fixture) {
    let session = SessionId::new();
    let runtime = RuntimeId::new();
    let (worker_a, worker_b) = (WorkerId::new(), WorkerId::new());
    let now = fx.clock.now();
    let a1 = token(session, runtime, 1, worker_a);
    let b2 = token(session, runtime, 2, worker_b);
    let ev = |generation: u64| {
        queued_event(session, now).with_runtime(runtime, Generation::new(generation).unwrap())
    };

    // No lease at all.
    let err = fx
        .events
        .append(&session, vec![ev(1)], AppendOptions::fenced(a1))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict, "no lease: {err}");
    assert_eq!(fx.events.last_sequence(&session).await.unwrap(), None);

    // Valid lease: accepted.
    grant(&fx, a1, 60).await;
    fx.events
        .append(&session, vec![ev(1)], AppendOptions::fenced(a1))
        .await
        .unwrap();

    // Another worker presenting the same generation is not the holder.
    let impostor = token(session, runtime, 1, worker_b);
    let err = fx
        .events
        .append(&session, vec![ev(1)], AppendOptions::fenced(impostor))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);

    // Events that claim a different generation than the token are refused.
    let err = fx
        .events
        .append(&session, vec![ev(2)], AppendOptions::fenced(a1))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(1))
    );

    // Recovery hands the runtime to worker B at generation 2.
    grant(&fx, b2, 60).await;
    let err = fx
        .events
        .append(&session, vec![ev(1)], AppendOptions::fenced(a1))
        .await
        .unwrap_err();
    assert_eq!(
        err.kind(),
        PortErrorKind::Conflict,
        "stale generation: {err}"
    );
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(1)),
        "the stale writer wrote nothing"
    );
    fx.events
        .append(&session, vec![ev(2)], AppendOptions::fenced(b2))
        .await
        .unwrap();

    // A token for another session is refused outright.
    let other = SessionId::new();
    let err = fx
        .events
        .append(
            &other,
            vec![queued_event(other, now)],
            AppendOptions::fenced(b2),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);

    // Expiry fences the holder too; unfenced (control-plane) appends still work.
    fx.clock.advance(Duration::seconds(61));
    let err = fx
        .events
        .append(&session, vec![ev(2)], AppendOptions::fenced(b2))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict, "expired lease: {err}");
    fx.events
        .append(
            &session,
            vec![queued_event(session, fx.clock.now())],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(3))
    );
}

/// `expected_last_sequence` makes an append conditional on the head.
pub async fn expected_last_sequence_is_enforced(fx: Fixture) {
    let session = SessionId::new();
    let now = fx.clock.now();
    let with = |expected| AppendOptions {
        expected_last_sequence: expected,
        ..AppendOptions::default()
    };
    fx.events
        .append(
            &session,
            vec![queued_event(session, now)],
            with(ExpectedSequence::Empty),
        )
        .await
        .unwrap();
    let err = fx
        .events
        .append(
            &session,
            vec![queued_event(session, now)],
            with(ExpectedSequence::Empty),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    let err = fx
        .events
        .append(
            &session,
            vec![queued_event(session, now)],
            with(ExpectedSequence::Exactly(seq(5))),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict);
    fx.events
        .append(
            &session,
            vec![queued_event(session, now)],
            with(ExpectedSequence::Exactly(seq(1))),
        )
        .await
        .unwrap();
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(2))
    );

    // Of N concurrent appenders expecting the same head exactly one wins.
    let racers = 16;
    let mut handles = Vec::new();
    for _ in 0..racers {
        let events = Arc::clone(&fx.events);
        handles.push(tokio::spawn(async move {
            events
                .append(
                    &session,
                    vec![queued_event(session, now)],
                    with(ExpectedSequence::Exactly(seq(2))),
                )
                .await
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
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(3))
    );
}

/// Range reads, cursor resolution and the expired/invalid cursor errors.
pub async fn range_and_cursor_semantics(fx: Fixture) {
    let session = SessionId::new();
    let now = fx.clock.now();
    let none = EventFilter::default();
    // Empty log.
    assert_eq!(fx.events.last_sequence(&session).await.unwrap(), None);
    assert_eq!(
        fx.events
            .earliest_available_sequence(&session)
            .await
            .unwrap(),
        None
    );
    assert!(
        fx.events
            .read_range(&session, None, None, 10, &none)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        fx.events.resolve(&session, None).await.unwrap(),
        CursorResolution::UpToDate
    );

    let batch = (0..10).map(|_| queued_event(session, now)).collect();
    fx.events
        .append(&session, batch, AppendOptions::default())
        .await
        .unwrap();

    let seqs = |evs: &[craft_domain::events::Event]| -> Vec<u64> {
        evs.iter().map(|e| e.sequence.get()).collect()
    };
    let r = fx
        .events
        .read_range(&session, Some(seq(3)), Some(seq(6)), 100, &none)
        .await
        .unwrap();
    assert_eq!(
        seqs(&r),
        vec![4, 5, 6],
        "after is exclusive, through inclusive"
    );
    let r = fx
        .events
        .read_range(&session, None, None, 4, &none)
        .await
        .unwrap();
    assert_eq!(seqs(&r), vec![1, 2, 3, 4], "limit applies in order");
    let r = fx
        .events
        .read_range(&session, Some(seq(10)), None, 10, &none)
        .await
        .unwrap();
    assert!(r.is_empty(), "cursor at head is up to date");
    assert_eq!(
        fx.events
            .get(&session, seq(7))
            .await
            .unwrap()
            .unwrap()
            .sequence,
        seq(7)
    );
    assert!(fx.events.get(&session, seq(11)).await.unwrap().is_none());

    // A cursor ahead of the head is invalid, not "empty".
    let err = fx
        .events
        .read_range(&session, Some(seq(11)), None, 10, &none)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
    assert_eq!(
        fx.events.resolve(&session, Some(seq(11))).await.unwrap(),
        CursorResolution::Invalid {
            head: Some(seq(10))
        }
    );
    assert_eq!(
        fx.events.resolve(&session, Some(seq(10))).await.unwrap(),
        CursorResolution::UpToDate
    );
    assert_eq!(
        fx.events.resolve(&session, Some(seq(4))).await.unwrap(),
        CursorResolution::Replay { from: seq(5) }
    );

    // Archive a prefix: cursors below the retained history expire.
    let receipt = fx.events.archive_range(&session, seq(4)).await.unwrap();
    assert_eq!(receipt.archived, 4);
    assert_eq!(receipt.earliest_available, Some(seq(5)));
    assert_eq!(
        fx.events
            .earliest_available_sequence(&session)
            .await
            .unwrap(),
        Some(seq(5))
    );
    let err = fx
        .events
        .read_range(&session, Some(seq(2)), None, 10, &none)
        .await
        .unwrap_err();
    assert!(is_cursor_expired(&err), "expired cursor: {err}");
    let err = fx
        .events
        .read_range(&session, None, None, 10, &none)
        .await
        .unwrap_err();
    assert!(
        is_cursor_expired(&err),
        "starting from scratch is also expired"
    );
    assert_eq!(
        fx.events.resolve(&session, Some(seq(2))).await.unwrap(),
        CursorResolution::SnapshotRequired {
            earliest_available: seq(5)
        }
    );
    // The boundary cursor (== earliest - 1) is still valid and gapless.
    let r = fx
        .events
        .read_range(&session, Some(seq(4)), None, 3, &none)
        .await
        .unwrap();
    assert_eq!(seqs(&r), vec![5, 6, 7]);
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(10))
    );
    // Appends continue the numbering after archival.
    let more = fx
        .events
        .append(
            &session,
            vec![queued_event(session, now)],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(more[0].sequence, seq(11));
    // Archiving beyond the head is refused; archiving again is a no-op.
    assert_eq!(
        fx.events
            .archive_range(&session, seq(99))
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::Constraint
    );
    assert_eq!(
        fx.events
            .archive_range(&session, seq(4))
            .await
            .unwrap()
            .archived,
        0
    );
    // Even when everything is archived the numbering and earliest stay sane.
    fx.events.archive_range(&session, seq(11)).await.unwrap();
    assert_eq!(
        fx.events
            .earliest_available_sequence(&session)
            .await
            .unwrap(),
        Some(seq(12))
    );
    let r = fx
        .events
        .read_range(&session, Some(seq(11)), None, 10, &none)
        .await
        .unwrap();
    assert!(r.is_empty());
}

/// Telemetry-only events never reach the log, and a batch containing one is
/// rejected as a whole.
pub async fn telemetry_only_events_are_rejected_atomically(fx: Fixture) {
    let session = SessionId::new();
    let now = fx.clock.now();
    let err = fx
        .events
        .append(
            &session,
            vec![queued_event(session, now), heartbeat_event(session, now)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint, "{err}");
    assert!(is_not_appendable(&err), "{err}");
    assert_eq!(fx.events.last_sequence(&session).await.unwrap(), None);
    assert_eq!(fx.outbox.pending_count().await.unwrap(), 0);
    // An empty batch is a no-op.
    assert!(
        fx.events
            .append(&session, vec![], AppendOptions::default())
            .await
            .unwrap()
            .is_empty()
    );
}

/// Ephemeral stream updates (`item.delta`, `tool.execution.output`,
/// `process.output`, `agent.progress`) never reach the log (ADR 0015): a
/// batch containing one is rejected as a whole with the typed durability
/// error, through a plain append and through a unit of work alike, and no
/// sequence number or outbox row is consumed.
pub async fn ephemeral_stream_events_are_rejected_atomically(fx: Fixture) {
    let session = SessionId::new();
    let now = fx.clock.now();
    for ephemeral in ephemeral_events(session, now) {
        let event_type = ephemeral.event_type.clone();
        let err = fx
            .events
            .append(
                &session,
                vec![queued_event(session, now), ephemeral],
                AppendOptions::default(),
            )
            .await
            .unwrap_err();
        assert_eq!(err.kind(), PortErrorKind::Constraint, "{event_type}: {err}");
        assert!(is_not_appendable(&err), "{event_type}: {err}");
        assert!(err.to_string().contains(&event_type.to_string()), "{err}");
    }
    for ephemeral in ephemeral_events(session, now) {
        let batch = WriteBatch::new().append_events(
            session,
            vec![queued_event(session, now), ephemeral],
            AppendOptions::default(),
        );
        let err = fx.uow.commit(batch).await.unwrap_err();
        assert!(is_not_appendable(&err), "{err}");
    }
    assert_eq!(fx.events.last_sequence(&session).await.unwrap(), None);
    assert_eq!(fx.outbox.pending_count().await.unwrap(), 0);
    // Durable events still append, from sequence 1.
    let stored = fx
        .events
        .append(
            &session,
            vec![queued_event(session, now)],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(stored[0].sequence, seq(1));
}

/// By-turn, by-type and counting queries.
pub async fn filters_and_counts(fx: Fixture) {
    let session = SessionId::new();
    let now = fx.clock.now();
    let turn = TurnId::new();
    let batch = vec![
        queued_event(session, now),
        turn_event(session, turn, now),
        created_event(&root_session("t", &[], now), now),
        turn_event(session, turn, now),
    ];
    // The created event belongs to another session: fix it up.
    let mut batch = batch;
    batch[2].session_id = session;
    fx.events
        .append(&session, batch, AppendOptions::default())
        .await
        .unwrap();

    let by_turn = fx
        .events
        .read_by_turn(&session, turn, None, 10)
        .await
        .unwrap();
    assert_eq!(
        by_turn.iter().map(|e| e.sequence.get()).collect::<Vec<_>>(),
        vec![2, 4]
    );
    let by_type = fx
        .events
        .read_by_type(
            &session,
            &[EventKind::Known(EventType::SessionCreated)],
            None,
            10,
        )
        .await
        .unwrap();
    assert_eq!(by_type.len(), 1);
    assert_eq!(by_type[0].sequence, seq(3));
    assert_eq!(
        fx.events
            .count(&session, &EventFilter::default())
            .await
            .unwrap(),
        4
    );
    assert_eq!(
        fx.events
            .count(
                &session,
                &EventFilter {
                    turn_id: Some(turn),
                    ..EventFilter::default()
                }
            )
            .await
            .unwrap(),
        2
    );
    let by_id = fx
        .events
        .get_by_id(&by_turn[0].event_id())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(by_id, by_turn[0]);
}

/// Every committed event is in the outbox, in commit order, until delivered.
pub async fn outbox_follows_commits(fx: Fixture) {
    let (s1, s2) = (SessionId::new(), SessionId::new());
    let now = fx.clock.now();
    fx.events
        .append(
            &s1,
            vec![queued_event(s1, now), queued_event(s1, now)],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    fx.events
        .append(&s2, vec![queued_event(s2, now)], AppendOptions::default())
        .await
        .unwrap();
    // A rejected append leaves no outbox row.
    let _ = fx
        .events
        .append(
            &s2,
            vec![heartbeat_event(s2, now)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    let pending = fx.outbox.fetch_undelivered(100).await.unwrap();
    assert_eq!(pending.len(), 3);
    assert!(
        pending.windows(2).all(|w| w[0].id < w[1].id),
        "commit order"
    );
    assert_eq!(
        pending
            .iter()
            .map(|e| (e.event.session_id(), e.event.sequence.get()))
            .collect::<Vec<_>>(),
        vec![(s1, 1), (s1, 2), (s2, 1)]
    );
    // Fetching does not consume.
    assert_eq!(fx.outbox.fetch_undelivered(100).await.unwrap().len(), 3);
    assert_eq!(fx.outbox.fetch_undelivered(2).await.unwrap().len(), 2);
    fx.outbox.record_attempt(pending[0].id).await.unwrap();
    assert_eq!(fx.outbox.fetch_undelivered(1).await.unwrap()[0].attempts, 1);

    let ids: Vec<_> = pending.iter().take(2).map(|e| e.id).collect();
    assert_eq!(fx.outbox.mark_delivered(&ids).await.unwrap(), 2);
    assert_eq!(
        fx.outbox.mark_delivered(&ids).await.unwrap(),
        0,
        "idempotent"
    );
    assert_eq!(fx.outbox.pending_count().await.unwrap(), 1);
    let rest = fx.outbox.fetch_undelivered(100).await.unwrap();
    assert_eq!(rest.len(), 1);
    assert_eq!(rest[0].event.session_id(), s2);
}

/// `recorded_at` is the store's clock; `occurred_at` is the producer's.
pub async fn recorded_at_comes_from_the_store_clock(fx: Fixture) {
    let session = SessionId::new();
    let occurred = fx.clock.now();
    fx.clock.advance(Duration::seconds(5));
    let stored = fx
        .events
        .append(
            &session,
            vec![queued_event(session, occurred)],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(stored[0].occurred_at(), occurred);
    assert_eq!(stored[0].recorded_at(), fx.clock.now());
    assert!(stored[0].recorded_at() > stored[0].occurred_at());
    let read = fx
        .events
        .read_range(&session, None, None, 10, &EventFilter::default())
        .await
        .unwrap();
    assert_eq!(read[0], stored[0], "what was returned is what is stored");
}

/// The retention hook archives only the expired *prefix*.
pub async fn retention_sweep_archives_an_expired_prefix(fx: Fixture) {
    let session = SessionId::new();
    let t0 = fx.clock.now();
    fx.events
        .append(
            &session,
            vec![queued_event(session, t0), queued_event(session, t0)],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    fx.clock.advance(Duration::days(2));
    let t2 = fx.clock.now();
    fx.events
        .append(
            &session,
            vec![queued_event(session, t2)],
            AppendOptions::default(),
        )
        .await
        .unwrap();

    let none_expired = fx
        .events
        .sweep_retention(&session, RetentionPeriod::Indefinite, t2)
        .await
        .unwrap();
    assert_eq!(none_expired.archived, 0);
    let r = fx
        .events
        .sweep_retention(&session, RetentionPeriod::Days(1), t2)
        .await
        .unwrap();
    assert_eq!(r.archived, 2);
    assert_eq!(r.earliest_available, Some(seq(3)));
    assert_eq!(
        fx.events
            .sweep_retention(&session, RetentionPeriod::Days(1), t2)
            .await
            .unwrap()
            .archived,
        0,
        "idempotent"
    );
    assert_eq!(
        fx.events
            .count(&session, &EventFilter::default())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        fx.events.last_sequence(&session).await.unwrap(),
        Some(seq(3))
    );
}

/// State changes and their events commit together or not at all.
pub async fn unit_of_work_commits_state_and_events_together(fx: Fixture) {
    let now = fx.clock.now();
    let session = root_session("uow", &[], now);
    let id = session.id;

    // A failing op later in the batch rolls everything back.
    let bad = WriteBatch::new()
        .session(session.clone(), Precondition::MustNotExist)
        .append_events(
            id,
            vec![created_event(&session, now)],
            AppendOptions::default(),
        )
        .append_events(id, vec![heartbeat_event(id, now)], AppendOptions::default());
    let err = fx.uow.commit(bad).await.unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
    assert_eq!(
        fx.sessions.get(&id).await.unwrap_err().kind(),
        PortErrorKind::NotFound,
        "the session write was rolled back"
    );
    assert_eq!(fx.events.last_sequence(&id).await.unwrap(), None);
    assert_eq!(fx.outbox.pending_count().await.unwrap(), 0);

    // The same batch without the bad op commits state and events together.
    let good = WriteBatch::new()
        .session(session.clone(), Precondition::MustNotExist)
        .append_events(
            id,
            vec![created_event(&session, now)],
            AppendOptions::default(),
        );
    let receipt = fx.uow.commit(good).await.unwrap();
    assert_eq!(receipt.events.len(), 1);
    assert_eq!(receipt.events[0].sequence, seq(1));
    let stored = fx.sessions.get(&id).await.unwrap();
    assert_eq!(stored.revision, crate::ports::Revision::INITIAL);
    assert_eq!(stored.value.last_event_sequence, Some(seq(1)));
    assert_eq!(fx.outbox.pending_count().await.unwrap(), 1);

    // Optimistic preconditions are checked inside the commit.
    let stale = WriteBatch::new()
        .session(
            stored.value.clone(),
            Precondition::Revision(crate::ports::Revision::from_raw(99)),
        )
        .append_events(id, vec![queued_event(id, now)], AppendOptions::default());
    let err = fx.uow.commit(stale).await.unwrap_err();
    assert!(matches!(err, PortError::Conflict { .. }), "{err}");
    assert_eq!(fx.events.last_sequence(&id).await.unwrap(), Some(seq(1)));

    let update = WriteBatch::new()
        .session(
            stored.value.clone(),
            Precondition::Revision(crate::ports::Revision::INITIAL),
        )
        .append_events(id, vec![queued_event(id, now)], AppendOptions::default());
    let receipt = fx.uow.commit(update).await.unwrap();
    assert_eq!(
        receipt.session_revisions.get(&id).copied(),
        Some(crate::ports::Revision::INITIAL.next())
    );
    assert_eq!(fx.events.last_sequence(&id).await.unwrap(), Some(seq(2)));
}
