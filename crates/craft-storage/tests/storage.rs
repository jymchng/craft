//! Storage-specific integration tests: restart persistence, rollback atomicity under injected
//! failures, concurrency stress, failure modes (read-only, quota, corruption), archive and
//! redaction workflows, opaque future events, error hygiene.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::sync::Arc;

use chrono::Duration;
use common::{append_n, file_env, lease, new_session, queued_turn, token};
use craft_application::contract::{created_event, queued_event, root_session, seq};
use craft_application::ports::{
    AppendOptions, CreateTurnOutcome, EventFilter, PortError, PortErrorKind, Precondition,
    TranscriptAnchor, TranscriptFilter, WriteBatch,
};
use craft_domain::authz::AccessLevel;
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, Approver, AssistantMessage, DecisionKind, Item, ItemPayload,
    NewApprovalRequest, PermissionCategory, RedactionMode, RedactionRecord, RedactionTarget,
    RiskLevel, StreamingText, TextSnapshot, UserMessage,
};
use craft_domain::events::{EventKind, EventPayload};
use craft_domain::ids::{RuntimeId, SessionId, ToolExecutionId, TurnId, UserId, WorkerId};
use craft_domain::names::AgentId;
use craft_domain::sequence::Ordinal;
use craft_domain::state::{ApprovalStatus, TurnStatus};
use craft_storage::{SqliteStore, StorageConfig};
use sqlx::{Connection, SqliteConnection};

async fn raw(path: &std::path::Path) -> SqliteConnection {
    SqliteConnection::connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("raw connection")
}

fn pending_approval(now: chrono::DateTime<chrono::Utc>, session: SessionId) -> ApprovalRequest {
    ApprovalRequest::new(
        NewApprovalRequest {
            session_id: session,
            turn_id: TurnId::new(),
            runtime_id: RuntimeId::new(),
            tool_execution_id: Some(ToolExecutionId::new()),
            requesting_agent: AgentId::new("coder").unwrap(),
            action_description: "Run `cargo publish`".to_owned(),
            risk_level: RiskLevel::High,
            requested_permissions: vec![PermissionCategory::ShellExecution],
            request_payload_summary: "cargo publish --dry-run".to_owned(),
            rule: ApprovalRule::AnyApprover,
            expires_at: now + Duration::minutes(30),
        },
        now,
    )
    .unwrap()
}

fn owner() -> Approver {
    Approver {
        user_id: UserId::new(),
        access_level: AccessLevel::Owner,
        client_id: None,
    }
}

// ------------------------------------------------------------------------------------ restart

#[tokio::test]
async fn data_sequences_approvals_and_outbox_survive_a_restart() {
    for graceful in [true, false] {
        let env = file_env().await;
        let (path, clock) = (env.path.clone(), env.clock.clone());
        let store = env.store.clone();
        let s = new_session(&store, &clock, "durable").await;
        append_n(&store, s.id, 5, clock.now()).await;
        let approval = pending_approval(clock.now(), s.id);
        common::ports(&store)
            .approvals
            .create(approval.clone())
            .await
            .unwrap();
        common::ports(&store)
            .turns
            .create(queued_turn(s.id, 1, Some("k"), clock.now()))
            .await
            .unwrap();
        let first_two: Vec<_> = common::ports(&store)
            .outbox
            .fetch_undelivered(2)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.id)
            .collect();
        assert_eq!(
            common::ports(&store)
                .outbox
                .mark_delivered(&first_two)
                .await
                .unwrap(),
            2
        );
        assert_eq!(
            common::ports(&store).outbox.pending_count().await.unwrap(),
            4
        );

        if graceful {
            store.close().await;
            assert!(store.is_closed());
            assert_eq!(
                common::ports(&store)
                    .events
                    .last_sequence(&s.id)
                    .await
                    .unwrap_err()
                    .kind(),
                PortErrorKind::Unavailable,
                "calls on a closed store fail with Unavailable"
            );
        }
        drop(store);
        drop(env.store);

        let reopened = SqliteStore::open_with_clock(StorageConfig::file(&path), clock.clone())
            .await
            .unwrap();
        assert_eq!(
            common::ports(&reopened)
                .sessions
                .get(&s.id)
                .await
                .unwrap()
                .value
                .title,
            "durable"
        );
        assert_eq!(
            common::ports(&reopened)
                .events
                .last_sequence(&s.id)
                .await
                .unwrap(),
            Some(seq(6))
        );
        let pending = common::ports(&reopened)
            .approvals
            .get(&approval.id)
            .await
            .unwrap();
        assert_eq!(
            pending.status,
            ApprovalStatus::Pending,
            "a pending approval is still pending"
        );
        assert_eq!(
            common::ports(&reopened)
                .approvals
                .list_pending(&s.id)
                .await
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            common::ports(&reopened)
                .outbox
                .pending_count()
                .await
                .unwrap(),
            4,
            "undelivered outbox rows survive"
        );
        let undelivered = common::ports(&reopened)
            .outbox
            .fetch_undelivered(10)
            .await
            .unwrap();
        assert_eq!(
            undelivered
                .iter()
                .map(|e| e.event.sequence.get())
                .collect::<Vec<_>>(),
            vec![3, 4, 5, 6]
        );
        // Sequence continuity: the next append continues the numbering.
        let next = common::ports(&reopened)
            .events
            .append(
                &s.id,
                vec![queued_event(s.id, clock.now())],
                AppendOptions::default(),
            )
            .await
            .unwrap();
        assert_eq!(next[0].sequence, seq(7));
        // Idempotency of turn creation survives too.
        let again = common::ports(&reopened)
            .turns
            .create(queued_turn(s.id, 2, Some("k"), clock.now()))
            .await
            .unwrap();
        assert!(matches!(again, CreateTurnOutcome::Duplicate(_)));
        reopened.close().await;
    }
}

// ------------------------------------------------------------------------------------ atomicity

#[tokio::test]
async fn a_failing_batch_leaves_nothing_behind_and_no_sequence_gap() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let now = clock.now();
    let s = root_session("atomic", &[], now);

    // Third op fails (revision precondition on a turn that does not exist).
    let ghost = queued_turn(s.id, 1, None, now);
    let bad = WriteBatch::new()
        .session(s.clone(), Precondition::MustNotExist)
        .append_events(
            s.id,
            vec![created_event(&s, now), queued_event(s.id, now)],
            AppendOptions::default(),
        )
        .turn(
            ghost,
            Precondition::Revision(craft_application::ports::Revision::from_raw(7)),
        );
    let err = common::ports(&store).uow.commit(bad).await.unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::NotFound, "{err}");
    assert_eq!(
        common::ports(&store)
            .sessions
            .get(&s.id)
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::NotFound
    );
    assert_eq!(
        common::ports(&store)
            .events
            .last_sequence(&s.id)
            .await
            .unwrap(),
        None
    );
    assert_eq!(
        common::ports(&store).outbox.pending_count().await.unwrap(),
        0
    );

    // The same batch without the bad op: numbering starts at 1 (nothing was consumed).
    let good = WriteBatch::new()
        .session(s.clone(), Precondition::MustNotExist)
        .append_events(
            s.id,
            vec![created_event(&s, now), queued_event(s.id, now)],
            AppendOptions::default(),
        );
    let receipt = common::ports(&store).uow.commit(good).await.unwrap();
    assert_eq!(
        receipt
            .events
            .iter()
            .map(|e| e.sequence.get())
            .collect::<Vec<_>>(),
        vec![1, 2]
    );
    assert_eq!(
        common::ports(&store).outbox.pending_count().await.unwrap(),
        2
    );
}

#[tokio::test]
async fn a_database_error_midway_through_an_append_rolls_everything_back() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "inject").await; // sequence 1
    let mut c = raw(&env.path).await;
    // Inject a failure while the outbox rows of the batch are written.
    sqlx::query(
        "CREATE TRIGGER inject_fail BEFORE INSERT ON outbox WHEN NEW.sequence = 4 \
         BEGIN SELECT RAISE(ABORT, 'injected failure'); END",
    )
    .execute(&mut c)
    .await
    .unwrap();

    let batch = (0..5).map(|_| queued_event(s.id, clock.now())).collect();
    let err = common::ports(&store)
        .events
        .append(&s.id, batch, AppendOptions::default())
        .await
        .unwrap_err();
    assert!(
        matches!(err.kind(), PortErrorKind::Constraint | PortErrorKind::Other),
        "{err}"
    );
    assert!(
        !err.to_string().contains("injected failure"),
        "driver text must not leak: {err}"
    );
    assert_eq!(
        common::ports(&store)
            .events
            .last_sequence(&s.id)
            .await
            .unwrap(),
        Some(seq(1)),
        "head unchanged"
    );
    assert_eq!(
        common::ports(&store)
            .events
            .count(&s.id, &EventFilter::default())
            .await
            .unwrap(),
        1
    );
    assert_eq!(
        common::ports(&store).outbox.pending_count().await.unwrap(),
        1,
        "no outbox rows of the failed batch"
    );
    let mirrored: i64 = sqlx::query_scalar("SELECT last_event_sequence FROM sessions")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(mirrored, 1, "sessions.last_event_sequence was not advanced");

    sqlx::query("DROP TRIGGER inject_fail")
        .execute(&mut c)
        .await
        .unwrap();
    let batch = (0..5).map(|_| queued_event(s.id, clock.now())).collect();
    let ok = common::ports(&store)
        .events
        .append(&s.id, batch, AppendOptions::default())
        .await
        .unwrap();
    assert_eq!(
        ok.first().unwrap().sequence,
        seq(2),
        "no gap after the rolled-back attempt"
    );
    assert_eq!(ok.last().unwrap().sequence, seq(6));
}

// ------------------------------------------------------------------------------------ concurrency

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn sixty_four_appenders_to_one_session_and_to_many_sessions() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let shared = SessionId::new();
    let now = clock.now();
    let mut handles = Vec::new();
    for i in 0..64 {
        let store = store.clone();
        let own = SessionId::new();
        handles.push(tokio::spawn(async move {
            let mut got_shared = Vec::new();
            let mut got_own = Vec::new();
            for _ in 0..10 {
                let batch = (0..3).map(|_| queued_event(shared, now)).collect();
                let out = common::ports(&store)
                    .events
                    .append(&shared, batch, AppendOptions::default())
                    .await
                    .unwrap();
                for w in out.windows(2) {
                    assert_eq!(w[0].sequence.next(), w[1].sequence);
                }
                got_shared.extend(out.iter().map(|e| e.sequence.get()));
                let out = common::ports(&store)
                    .events
                    .append(&own, vec![queued_event(own, now)], AppendOptions::default())
                    .await
                    .unwrap();
                got_own.push(out[0].sequence.get());
            }
            (i, own, got_shared, got_own)
        }));
    }
    for h in handles {
        let (_, own, _, got_own) = h.await.unwrap();
        assert_eq!(
            got_own,
            (1..=10).collect::<Vec<u64>>(),
            "per-session numbering is gapless"
        );
        assert_eq!(
            common::ports(&store)
                .events
                .last_sequence(&own)
                .await
                .unwrap(),
            Some(seq(10))
        );
    }
    let total = 64 * 10 * 3;
    assert_eq!(
        common::ports(&store)
            .events
            .last_sequence(&shared)
            .await
            .unwrap(),
        Some(seq(total))
    );
    let mut seen = Vec::new();
    let mut after = None;
    loop {
        let page = common::ports(&store)
            .events
            .read_range(&shared, after, None, 500, &EventFilter::default())
            .await
            .unwrap();
        let Some(last) = page.last().map(|e| e.sequence) else {
            break;
        };
        seen.extend(page.iter().map(|e| e.sequence.get()));
        after = Some(last);
    }
    assert_eq!(
        seen,
        (1..=total).collect::<Vec<u64>>(),
        "no gaps, no duplicates"
    );
    assert_eq!(
        common::ports(&store).outbox.pending_count().await.unwrap(),
        total + 64 * 10
    );
    assert!(store.integrity_check().await.unwrap().ok);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn thirty_two_concurrent_turn_lease_acquisitions_have_one_winner() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "lease race").await;
    let tok = token(s.id, RuntimeId::new(), 1, WorkerId::new());
    common::ports(&store)
        .leases
        .issue(lease(tok, clock.now(), 600), clock.now())
        .await
        .unwrap();
    let mut turns = Vec::new();
    for ordinal in 1..=32 {
        let t = queued_turn(s.id, ordinal, None, clock.now());
        common::ports(&store).turns.create(t.clone()).await.unwrap();
        turns.push(t.id);
    }
    let mut handles = Vec::new();
    for id in turns {
        let store = store.clone();
        let now = clock.now();
        handles.push(tokio::spawn(async move {
            common::ports(&store)
                .turns
                .acquire_turn_lease(&id, &tok, now)
                .await
        }));
    }
    let mut winners = 0;
    for h in handles {
        match h.await.unwrap() {
            Ok(t) => {
                winners += 1;
                assert_eq!(t.value.status, TurnStatus::Running);
            }
            Err(e) => assert_eq!(e.kind(), PortErrorKind::Conflict, "{e}"),
        }
    }
    assert_eq!(winners, 1);
    let active = common::ports(&store)
        .turns
        .active_turn(&s.id)
        .await
        .unwrap()
        .expect("one active turn");
    assert_eq!(
        common::ports(&store)
            .sessions
            .get(&s.id)
            .await
            .unwrap()
            .value
            .current_turn_id,
        Some(active.value.id)
    );
    // The database itself refuses a second executing turn.
    let mut c = raw(&env.path).await;
    let running: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM turns WHERE status = 'running'")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(running, 1);
    let other = sqlx::query("UPDATE turns SET status = 'running' WHERE status = 'queued'")
        .execute(&mut c)
        .await;
    assert!(
        other.is_err(),
        "ux_turns_one_active rejects a second executing turn"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn thirty_two_concurrent_approval_decisions_have_one_winner() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let req = pending_approval(clock.now(), SessionId::new());
    common::ports(&store)
        .approvals
        .create(req.clone())
        .await
        .unwrap();
    let mut handles = Vec::new();
    for i in 0..32 {
        let store = store.clone();
        let now = clock.now();
        let id = req.id;
        handles.push(tokio::spawn(async move {
            let decision = if i % 2 == 0 {
                DecisionKind::Approve
            } else {
                DecisionKind::Reject
            };
            common::ports(&store)
                .approvals
                .decide(&id, owner(), decision, None, now)
                .await
        }));
    }
    let mut wins = 0;
    for h in handles {
        match h.await.unwrap() {
            Ok(_) => wins += 1,
            Err(e) => assert_eq!(e.kind(), PortErrorKind::Conflict, "{e}"),
        }
    }
    assert_eq!(wins, 1);
    let stored = common::ports(&store).approvals.get(&req.id).await.unwrap();
    assert_eq!(stored.decisions.len(), 1);
    let mut c = raw(&env.path).await;
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM approval_decisions")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(rows, 1, "the decisions mirror table agrees");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn readers_are_not_blocked_by_a_busy_writer() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "rw").await;
    let writer = {
        let store = store.clone();
        let now = clock.now();
        tokio::spawn(async move {
            for _ in 0..200 {
                common::ports(&store)
                    .events
                    .append(
                        &s.id,
                        vec![queued_event(s.id, now)],
                        AppendOptions::default(),
                    )
                    .await
                    .unwrap();
            }
        })
    };
    let mut readers = Vec::new();
    for _ in 0..8 {
        let store = store.clone();
        readers.push(tokio::spawn(async move {
            for _ in 0..100 {
                let head = common::ports(&store)
                    .events
                    .last_sequence(&s.id)
                    .await
                    .unwrap()
                    .unwrap();
                let page = common::ports(&store)
                    .events
                    .read_range(&s.id, None, Some(head), 500, &EventFilter::default())
                    .await
                    .unwrap();
                assert!(
                    page.windows(2)
                        .all(|w| w[0].sequence.next() == w[1].sequence)
                );
            }
        }));
    }
    writer.await.unwrap();
    for r in readers {
        r.await.unwrap();
    }
}

// ------------------------------------------------------------------------------------ failures

#[tokio::test]
async fn a_read_only_database_reports_unavailable_and_still_reads() {
    let env = file_env().await;
    let (path, clock) = (env.path.clone(), env.clock.clone());
    let s = new_session(&env.store, &clock, "ro").await;
    env.store.close().await;
    drop(env.store);

    let mut cfg = StorageConfig::file(&path);
    cfg.read_only = true;
    let ro = SqliteStore::open_with_clock(cfg, clock.clone())
        .await
        .unwrap();
    assert_eq!(
        common::ports(&ro)
            .sessions
            .get(&s.id)
            .await
            .unwrap()
            .value
            .title,
        "ro"
    );
    let err = common::ports(&ro)
        .events
        .append(
            &s.id,
            vec![queued_event(s.id, clock.now())],
            AppendOptions::default(),
        )
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Unavailable, "{err}");
    assert!(common::ports(&ro).events.last_sequence(&s.id).await.is_ok());
}

#[tokio::test]
async fn a_full_database_fails_with_unavailable_and_loses_nothing() {
    let env = file_env().await;
    let (path, clock) = (env.path.clone(), env.clock.clone());
    let base = env.store.health().await.unwrap().database_bytes;
    env.store.close().await;
    drop(env.store);

    // Quota: the current size plus a few pages (the "disk" fills up quickly).
    let mut cfg = StorageConfig::file(&path);
    cfg.max_database_bytes = Some(base + 24 * 4096);
    let store = SqliteStore::open_with_clock(cfg, clock.clone())
        .await
        .unwrap();
    let session = SessionId::new();
    let mut ok = 0u64;
    let mut failure = None;
    for _ in 0..5_000 {
        match common::ports(&store)
            .events
            .append(
                &session,
                vec![queued_event(session, clock.now())],
                AppendOptions::default(),
            )
            .await
        {
            Ok(_) => ok += 1,
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    let failure = failure.expect("the quota must be hit");
    assert_eq!(failure.kind(), PortErrorKind::Unavailable, "{failure}");
    assert!(ok > 0);
    // Everything acknowledged is there, nothing half-written, numbering has no gap.
    assert_eq!(
        common::ports(&store)
            .events
            .last_sequence(&session)
            .await
            .unwrap()
            .map(|s| s.get()),
        Some(ok)
    );
    assert_eq!(
        common::ports(&store)
            .events
            .count(&session, &EventFilter::default())
            .await
            .unwrap(),
        ok
    );
    assert_eq!(
        common::ports(&store).outbox.pending_count().await.unwrap(),
        ok
    );
    assert!(store.integrity_check().await.unwrap().ok);
}

#[tokio::test]
async fn corruption_is_detected_by_the_integrity_check() {
    let env = file_env().await;
    let clock = env.clock.clone();
    let s = new_session(&env.store, &clock, "corrupt me").await;
    for _ in 0..40 {
        append_n(&env.store, s.id, 100, clock.now()).await;
    }
    env.store.close().await;
    drop(env.store);

    let damaged = env.dir.path().join("damaged.db");
    std::fs::copy(&env.path, &damaged).unwrap();
    let len = std::fs::metadata(&damaged).unwrap().len();
    assert!(
        len > 40 * 4096,
        "database is big enough to damage a middle page: {len}"
    );
    {
        use std::io::{Seek, SeekFrom, Write};
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .open(&damaged)
            .unwrap();
        // Zero three pages in the middle of the file (table and index content).
        f.seek(SeekFrom::Start((len / 4096 / 2) * 4096)).unwrap();
        f.write_all(&vec![0u8; 3 * 4096]).unwrap();
    }
    let detected = match SqliteStore::open_with_clock(StorageConfig::file(&damaged), clock).await {
        Err(_) => true,
        Ok(store) => match store.integrity_check().await {
            Ok(report) => !report.ok,
            Err(_) => true,
        },
    };
    assert!(
        detected,
        "a damaged database must not pass the integrity check"
    );

    // The undamaged original still does.
    let good = SqliteStore::open(StorageConfig::file(&env.path))
        .await
        .unwrap();
    assert!(good.integrity_check().await.unwrap().ok);
}

#[tokio::test]
async fn backup_is_consistent_and_never_overwrites() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "backup").await;
    append_n(&store, s.id, 20, clock.now()).await;
    let dest = env.dir.path().join("backup.db");
    store.backup_to(&dest).await.unwrap();
    assert!(
        store.backup_to(&dest).await.is_err(),
        "existing destination is refused"
    );

    // Writes after the backup are not in it; everything before is.
    append_n(&store, s.id, 5, clock.now()).await;
    let copy = SqliteStore::open(StorageConfig::file(&dest)).await.unwrap();
    assert_eq!(
        common::ports(&copy)
            .events
            .last_sequence(&s.id)
            .await
            .unwrap(),
        Some(seq(21))
    );
    assert!(copy.integrity_check().await.unwrap().ok);
    assert_eq!(
        common::ports(&store)
            .events
            .last_sequence(&s.id)
            .await
            .unwrap(),
        Some(seq(26))
    );
}

// ------------------------------------------------------------------------------------ events

#[tokio::test]
async fn unknown_and_future_event_versions_round_trip_as_opaque() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "future").await;
    let now = clock.now();

    // A known type at a schema version newer than this build understands.
    let mut future = queued_event(s.id, now);
    future.schema_version = 99;
    future.payload = EventPayload::Unknown(serde_json::json!({"added_in_v99": {"x": [1, 2, 3]}}));
    // A type this build has never heard of.
    let mut foreign = queued_event(s.id, now);
    foreign.event_type = EventKind::Unknown("workflow.step.finished".to_owned());
    foreign.payload = EventPayload::Unknown(serde_json::json!({"step": "lint", "ok": true}));

    let stored = common::ports(&store)
        .events
        .append(
            &s.id,
            vec![future.clone(), foreign.clone()],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    let read = common::ports(&store)
        .events
        .read_range(&s.id, Some(seq(1)), None, 10, &EventFilter::default())
        .await
        .unwrap();
    assert_eq!(read, stored);
    assert!(read[0].is_opaque() && read[1].is_opaque());
    assert_eq!(read[0].envelope.schema_version, 99);
    assert_eq!(read[0].payload(), &future.payload);
    assert_eq!(read[1].event_type().as_str(), "workflow.step.finished");
    // Unknown names are matched by name in filters.
    let by_type = common::ports(&store)
        .events
        .read_by_type(
            &s.id,
            &[EventKind::Unknown("workflow.step.finished".to_owned())],
            Some(seq(1)),
            10,
        )
        .await
        .unwrap();
    assert_eq!(by_type.len(), 1);
}

#[tokio::test]
async fn archived_events_stay_deduplicated_and_deliverable() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "archive").await;
    let batch: Vec<_> = (0..6).map(|_| queued_event(s.id, clock.now())).collect();
    let stored = common::ports(&store)
        .events
        .append(&s.id, batch.clone(), AppendOptions::default())
        .await
        .unwrap();

    let receipt = common::ports(&store)
        .events
        .archive_range(&s.id, seq(4))
        .await
        .unwrap();
    assert_eq!(receipt.archived, 4);
    assert_eq!(receipt.earliest_available, Some(seq(5)));
    // Replaying an archived batch by event id returns the originals and writes nothing.
    let again = common::ports(&store)
        .events
        .append(&s.id, batch, AppendOptions::default())
        .await
        .unwrap();
    assert_eq!(again, stored);
    assert_eq!(
        common::ports(&store)
            .events
            .last_sequence(&s.id)
            .await
            .unwrap(),
        Some(seq(7))
    );
    // The outbox still delivers events that were archived before delivery.
    let pending = common::ports(&store)
        .outbox
        .fetch_undelivered(100)
        .await
        .unwrap();
    assert_eq!(pending.len(), 7);
    assert_eq!(pending[0].event.sequence, seq(1));
    // The action is recorded, not silent.
    let mut c = raw(&env.path).await;
    let (action, affected): (String, i64) =
        sqlx::query_as("SELECT action, affected FROM retention")
            .fetch_one(&mut c)
            .await
            .unwrap();
    assert_eq!((action.as_str(), affected), ("archive", 4));
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM retention")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(rows, 1);
}

// ------------------------------------------------------------------------------------ redaction

#[tokio::test]
async fn redaction_scrubs_content_and_keeps_an_append_only_record() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "redact").await;
    let turn = queued_turn(s.id, 1, None, clock.now());
    common::ports(&store)
        .turns
        .create(turn.clone())
        .await
        .unwrap();
    let mut item = Item::new(
        s.id,
        turn.id,
        Ordinal::FIRST,
        ItemPayload::UserMessage(UserMessage {
            text: "my password is hunter2".to_owned(),
            author: None,
            file_references: Vec::new(),
        }),
        clock.now(),
    );
    item.complete(None, clock.now()).unwrap();
    common::ports(&store)
        .items
        .append(item.clone())
        .await
        .unwrap();

    let record = RedactionRecord::new(
        s.id,
        RedactionTarget::Item(item.id),
        RedactionMode::Erase,
        "user asked",
        None,
        clock.now(),
    )
    .unwrap();
    let redacted = common::ports(&store)
        .items
        .redact(&item.id, &record)
        .await
        .unwrap();
    assert_eq!(
        redacted.value.status,
        craft_domain::state::ItemStatus::Redacted
    );
    let page = common::ports(&store)
        .transcript
        .page(
            &s.id,
            TranscriptAnchor::Latest,
            10,
            &TranscriptFilter::default(),
        )
        .await
        .unwrap();
    let text = serde_json::to_string(&page.items).unwrap();
    assert!(!text.contains("hunter2"), "content is gone from reads");
    assert_eq!(
        common::ports(&store)
            .redactions
            .list_by_session(&s.id)
            .await
            .unwrap()
            .len(),
        1
    );
    // A second redaction of the same item conflicts.
    let again = RedactionRecord::new(
        s.id,
        RedactionTarget::Item(item.id),
        RedactionMode::Erase,
        "again",
        None,
        clock.now(),
    )
    .unwrap();
    assert!(
        common::ports(&store)
            .items
            .redact(&item.id, &again)
            .await
            .is_err()
    );

    // The audit trail cannot be edited or deleted, even with raw SQL.
    let mut c = raw(&env.path).await;
    assert!(
        sqlx::query("UPDATE redactions SET mode = 'withhold'")
            .execute(&mut c)
            .await
            .is_err()
    );
    assert!(
        sqlx::query("DELETE FROM redactions")
            .execute(&mut c)
            .await
            .is_err()
    );
    // The content is not in the database file's table pages either (secure_delete + overwrite).
    let doc: String = sqlx::query_scalar("SELECT doc FROM items")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert!(!doc.contains("hunter2"));
}

#[tokio::test]
async fn redacting_an_event_payload_keeps_the_sequence() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "redact event").await;
    let stored = common::ports(&store)
        .events
        .append(
            &s.id,
            vec![
                queued_event(s.id, clock.now()),
                queued_event(s.id, clock.now()),
            ],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    let record = RedactionRecord::new(
        s.id,
        RedactionTarget::EventPayload(stored[0].event_id()),
        RedactionMode::Erase,
        "contained a secret",
        None,
        clock.now(),
    )
    .unwrap();
    common::ports(&store)
        .redactions
        .append(record)
        .await
        .unwrap();
    let all = common::ports(&store)
        .events
        .read_range(&s.id, Some(seq(1)), None, 10, &EventFilter::default())
        .await
        .unwrap();
    assert_eq!(all.len(), 2, "history stays gapless");
    assert_eq!(all[0].sequence, seq(2));
    let first = common::ports(&store)
        .events
        .get(&s.id, seq(2))
        .await
        .unwrap()
        .unwrap();
    assert!(first.is_opaque(), "redacted payload is withheld");
    assert_eq!(first.event_id(), stored[0].event_id());
    assert_eq!(
        first.envelope.schema_version,
        stored[0].envelope.schema_version
    );
}

// ------------------------------------------------------------------------------------ streaming

#[tokio::test]
async fn streaming_text_is_one_row_per_item_and_snapshots_are_idempotent() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "stream").await;
    let turn = queued_turn(s.id, 1, None, clock.now());
    common::ports(&store)
        .turns
        .create(turn.clone())
        .await
        .unwrap();
    let item = Item::new(
        s.id,
        turn.id,
        Ordinal::FIRST,
        ItemPayload::AssistantMessage(AssistantMessage {
            content: StreamingText::partial(),
            model: None,
        }),
        clock.now(),
    );
    let v1 = common::ports(&store)
        .items
        .append(item.clone())
        .await
        .unwrap();
    let snap = |text: &str, idx: u64, fin: bool| TextSnapshot {
        text: text.to_owned(),
        through_delta_index: idx,
        finalized: fin,
    };
    let v2 = common::ports(&store)
        .items
        .update_streaming_snapshot(&item.id, snap("Hel", 3, false))
        .await
        .unwrap();
    assert!(v2.revision > v1.revision);
    // The same or an older snapshot changes nothing (no revision bump either).
    let same = common::ports(&store)
        .items
        .update_streaming_snapshot(&item.id, snap("Hel", 3, false))
        .await
        .unwrap();
    let older = common::ports(&store)
        .items
        .update_streaming_snapshot(&item.id, snap("H", 1, false))
        .await
        .unwrap();
    assert_eq!(same.revision, v2.revision);
    assert_eq!(older.revision, v2.revision);
    let v3 = common::ports(&store)
        .items
        .update_streaming_snapshot(&item.id, snap("Hello", 5, true))
        .await
        .unwrap();
    assert_eq!(v3.value.payload.streaming_text().unwrap().text(), "Hello");
    assert!(v3.value.payload.streaming_text().unwrap().is_finalized());
    // Finalized content is never replaced by a stale partial.
    let late = common::ports(&store)
        .items
        .update_streaming_snapshot(&item.id, snap("Hel", 3, false))
        .await
        .unwrap();
    assert_eq!(late.revision, v3.revision);

    let mut c = raw(&env.path).await;
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(
        rows, 1,
        "one row per item, never a row per snapshot or token"
    );
    assert_eq!(
        common::ports(&store).transcript.partial_stream_policy(),
        craft_domain::entities::PartialStreamPolicy::default()
    );
}

// ------------------------------------------------------------------------------------ hygiene

#[tokio::test]
async fn errors_never_contain_sql_or_stored_content() {
    let dir = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let mut cfg = StorageConfig::file(dir.path().join("craft.db"));
    cfg.max_document_bytes = 2048;
    let store = SqliteStore::open_with_clock(cfg, clock.clone())
        .await
        .unwrap();
    let s = new_session(&store, &clock, "hygiene").await;
    let turn = queued_turn(s.id, 1, None, clock.now());
    common::ports(&store)
        .turns
        .create(turn.clone())
        .await
        .unwrap();

    let secret = "SENTINEL-do-not-leak";
    let item = Item::new(
        s.id,
        turn.id,
        Ordinal::FIRST,
        ItemPayload::UserMessage(UserMessage {
            text: format!("{secret}{}", "x".repeat(10_000)),
            author: None,
            file_references: Vec::new(),
        }),
        clock.now(),
    );
    let err = common::ports(&store).items.append(item).await.unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint);
    assert!(!err.to_string().contains(secret), "{err}");

    // Raw database failures are classified, never echoed.
    let e: PortError = common::ports(&store)
        .sessions
        .get(&SessionId::new())
        .await
        .unwrap_err();
    assert!(!e.to_string().to_uppercase().contains("SELECT"), "{e}");
}

#[tokio::test]
async fn ids_are_stored_as_sixteen_byte_blobs() {
    let env = file_env().await;
    let s = new_session(&env.store, &env.clock, "blob").await;
    let mut c = raw(&env.path).await;
    let (len, ty): (i64, String) = sqlx::query_as("SELECT length(id), typeof(id) FROM sessions")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!((len, ty.as_str()), (16, "blob"));
    let id: Vec<u8> = sqlx::query_scalar("SELECT id FROM sessions")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(id, s.id.as_uuid().as_bytes().to_vec());
}

#[tokio::test]
async fn config_conversion_rejects_other_backends() {
    use craft_config::{CraftConfig, CraftPaths, DatabaseBackend};
    let paths = CraftPaths::rooted("/tmp/x");
    let mut cfg = CraftConfig::default();
    let ok = StorageConfig::from_craft_config(&cfg, &paths).unwrap();
    assert_eq!(
        ok.path().unwrap(),
        std::path::Path::new("/tmp/x/data/craft.db")
    );
    cfg.database.backend = DatabaseBackend::Postgres;
    assert!(StorageConfig::from_craft_config(&cfg, &paths).is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_generation_bumps_and_slot_reservations_have_exact_winners() {
    use craft_domain::entities::{Runtime, Worker};
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let p = common::ports(&store);
    let s = new_session(&store, &clock, "recovery race").await;

    // Recovery: of N concurrent recoverers presenting the same generation exactly one wins.
    let mut rt = Runtime::new(s.id, None, clock.now());
    rt.assign_worker(WorkerId::new()).unwrap();
    rt.begin_start().unwrap();
    rt.mark_running(clock.now()).unwrap();
    rt.mark_stalled().unwrap();
    rt.begin_recovery().unwrap();
    let generation = rt.generation;
    craft_application::ports::RuntimeRepo::create(&store, rt.clone())
        .await
        .unwrap();
    let mut handles = Vec::new();
    for _ in 0..16 {
        let store = store.clone();
        let id = rt.id;
        handles.push(tokio::spawn(async move {
            craft_application::ports::RuntimeRepo::bump_generation(
                &store,
                &id,
                generation,
                WorkerId::new(),
            )
            .await
        }));
    }
    let mut winners = 0;
    for h in handles {
        match h.await.unwrap() {
            Ok(r) => {
                winners += 1;
                assert_eq!(r.generation, generation.next());
            }
            Err(e) => assert_eq!(e.kind(), PortErrorKind::Conflict, "{e}"),
        }
    }
    assert_eq!(winners, 1);
    assert_eq!(
        craft_application::ports::RuntimeRepo::get(&store, &rt.id)
            .await
            .unwrap()
            .generation,
        generation.next()
    );

    // Worker slots: with 3 free slots exactly 3 of 12 concurrent reservations succeed.
    let mut w = Worker::register("w", "1", 3, vec![], clock.now()).unwrap();
    w.mark_ready().unwrap();
    craft_application::ports::WorkerRepo::register(&store, w.clone())
        .await
        .unwrap();
    let mut handles = Vec::new();
    for _ in 0..12 {
        let store = store.clone();
        let id = w.id;
        handles.push(tokio::spawn(async move {
            craft_application::ports::WorkerRepo::reserve_slot(&store, &id).await
        }));
    }
    let ok = {
        let mut ok = 0;
        for h in handles {
            if h.await.unwrap().is_ok() {
                ok += 1;
            }
        }
        ok
    };
    assert_eq!(ok, 3);
    let _ = p;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn concurrent_idempotent_creates_and_idempotency_keys_have_one_winner() {
    use craft_application::ports::{IdempotencyScope, IdempotencyState, IdempotencyStore};
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "dup turns").await;
    // 32 concurrent creates of the same turn (same key, different ordinals/ids): one Created.
    let mut handles = Vec::new();
    for i in 0..32u64 {
        let store = store.clone();
        let t = queued_turn(s.id, i + 1, Some("same-key"), clock.now());
        handles.push(tokio::spawn(async move {
            craft_application::ports::TurnRepo::create(&store, t).await
        }));
    }
    let mut created = 0;
    for h in handles {
        if matches!(h.await.unwrap().unwrap(), CreateTurnOutcome::Created(_)) {
            created += 1;
        }
    }
    assert_eq!(created, 1);

    let scope = IdempotencyScope::new("user", "turn.create");
    let key = craft_domain::idempotency::IdempotencyKey::new("req").unwrap();
    let mut handles = Vec::new();
    for _ in 0..32 {
        let (store, scope, key) = (store.clone(), scope.clone(), key.clone());
        let now = clock.now();
        handles.push(tokio::spawn(async move {
            IdempotencyStore::begin(&store, &scope, &key, "fp", now, Duration::hours(1)).await
        }));
    }
    let mut started = 0;
    for h in handles {
        if h.await.unwrap().unwrap() == IdempotencyState::Started {
            started += 1;
        }
    }
    assert_eq!(started, 1);
}

#[tokio::test]
async fn deleting_a_session_removes_the_aggregate_and_keeps_the_log() {
    use craft_domain::entities::{Execution, ProcessRecord};
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let p = common::ports(&store);
    let now = clock.now();
    let s = new_session(&store, &clock, "doomed").await;
    let turn = queued_turn(s.id, 1, None, now);
    p.turns.create(turn.clone()).await.unwrap();
    let mut item = Item::new(
        s.id,
        turn.id,
        Ordinal::FIRST,
        ItemPayload::UserMessage(UserMessage {
            text: "hi".into(),
            author: None,
            file_references: Vec::new(),
        }),
        now,
    );
    item.complete(None, now).unwrap();
    p.items.append(item).await.unwrap();
    craft_application::ports::ExecutionRepo::create(
        &store,
        Execution::initial(s.id, "v1", now).unwrap(),
    )
    .await
    .unwrap();
    craft_application::ports::ProcessRepo::create(
        &store,
        ProcessRecord::new(RuntimeId::new(), s.id, "ls", vec![], "/tmp", None, now).unwrap(),
    )
    .await
    .unwrap();
    p.approvals
        .create(pending_approval(now, s.id))
        .await
        .unwrap();
    let tok = token(s.id, RuntimeId::new(), 1, WorkerId::new());
    p.leases.issue(lease(tok, now, 60), now).await.unwrap();

    // A session with children cannot be deleted (foreign key RESTRICT), nothing changes.
    let child = craft_application::contract::root_session("x", &[], now);
    let mut child = child;
    child.parent_session_id = Some(s.id);
    p.sessions
        .create(child.clone(), vec![created_event(&child, now)])
        .await
        .unwrap();
    let v = p.sessions.get(&s.id).await.unwrap();
    let tombstone = |id| {
        craft_domain::events::NewEvent::new(
            id,
            EventPayload::SessionDeleted(craft_domain::events::payloads::SessionDeletedPayload {
                deleted_by: UserId::new(),
            }),
            craft_domain::ids::CorrelationId::new(),
            craft_domain::ids::CausationId::new(),
            now,
        )
        .unwrap()
    };
    let err = p
        .sessions
        .delete(&s.id, v.revision, tombstone(s.id))
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Constraint, "{err}");
    assert_eq!(
        p.events.last_sequence(&s.id).await.unwrap(),
        Some(seq(1)),
        "tombstone rolled back too"
    );

    // Without children it goes, and everything hanging off it with it.
    let cv = p.sessions.get(&child.id).await.unwrap();
    p.sessions
        .delete(&child.id, cv.revision, tombstone(child.id))
        .await
        .unwrap();
    p.sessions
        .delete(&s.id, v.revision, tombstone(s.id))
        .await
        .unwrap();
    let mut c = raw(&env.path).await;
    for table in [
        "sessions",
        "turns",
        "items",
        "executions",
        "processes",
        "approval_requests",
        "leases",
        "session_tags",
    ] {
        let n: i64 =
            sqlx::query_scalar(sqlx::AssertSqlSafe(format!("SELECT COUNT(*) FROM {table}")))
                .fetch_one(&mut c)
                .await
                .unwrap();
        assert_eq!(n, 0, "{table} is emptied with the session");
    }
    assert_eq!(
        p.events.last_sequence(&s.id).await.unwrap(),
        Some(seq(2)),
        "history is retained"
    );
}

/// Logs written before ADR 0015 hold sequenced ephemeral rows (`item.delta`
/// batches). New appends of those types are refused, but the historical rows
/// stay readable, filterable and replayable, and the log keeps growing after
/// them.
#[tokio::test]
async fn historical_ephemeral_rows_stay_readable_after_appends_reject_them() {
    use craft_application::ports::is_not_appendable;
    use craft_domain::events::EventType;

    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "historical").await; // sequence 1
    let item = craft_domain::ids::ItemId::new();
    let sid = s.id.as_uuid().as_bytes().to_vec();

    // What an older version wrote: a sequenced `item.delta` row.
    let historical = craft_application::contract::ephemeral_events(s.id, clock.now())
        .into_iter()
        .find(|e| e.known_type() == Some(EventType::ItemDelta))
        .unwrap();
    let EventPayload::ItemDelta(mut delta) = historical.payload.clone() else {
        unreachable!("the builder yields an item.delta")
    };
    delta.item_id = item;
    let payload =
        serde_json::to_string(&EventPayload::ItemDelta(delta.clone()).to_value().unwrap()).unwrap();
    let mut c = raw(&env.path).await;
    sqlx::query(
        "INSERT INTO events (session_id, sequence, event_id, event_type, schema_version, \
         turn_id, execution_id, runtime_id, runtime_generation, item_id, trace_id, span_id, \
         correlation_id, causation_id, occurred_at, recorded_at, ephemeral, redaction_id, payload) \
         SELECT session_id, 2, randomblob(16), 'item.delta', schema_version, turn_id, \
         execution_id, runtime_id, runtime_generation, ?, trace_id, span_id, correlation_id, \
         causation_id, occurred_at, recorded_at, 1, NULL, ? \
         FROM events WHERE session_id = ? AND sequence = 1",
    )
    .bind(item.as_uuid().as_bytes().to_vec())
    .bind(payload)
    .bind(sid.clone())
    .execute(&mut c)
    .await
    .unwrap();
    sqlx::query("UPDATE event_streams SET head_sequence = 2 WHERE session_id = ?")
        .bind(sid.clone())
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::query("UPDATE sessions SET last_event_sequence = 2 WHERE id = ?")
        .bind(sid)
        .execute(&mut c)
        .await
        .unwrap();
    drop(c);

    let ports = common::ports(&store);
    // A new append of the same type is refused, atomically.
    let err = ports
        .events
        .append(&s.id, vec![historical], AppendOptions::default())
        .await
        .unwrap_err();
    assert!(is_not_appendable(&err), "{err}");
    assert_eq!(
        ports.events.last_sequence(&s.id).await.unwrap(),
        Some(seq(2))
    );

    // The historical row reads back as a typed event...
    let all = ports
        .events
        .read_range(&s.id, None, None, 10, &EventFilter::default())
        .await
        .unwrap();
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].sequence, seq(2));
    assert_eq!(all[1].envelope.known_type(), Some(EventType::ItemDelta));
    assert_eq!(all[1].envelope.payload, EventPayload::ItemDelta(delta));
    // ...the replay filter can still skip it...
    let durable_only = ports
        .events
        .read_range(
            &s.id,
            None,
            None,
            10,
            &EventFilter {
                exclude_ephemeral: true,
                ..EventFilter::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(durable_only.len(), 1);
    // ...and durable appends continue after it.
    let next = ports
        .events
        .append(
            &s.id,
            vec![queued_event(s.id, clock.now())],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    assert_eq!(next[0].sequence, seq(3));
}
