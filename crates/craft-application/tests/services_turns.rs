//! TurnService: idempotent start (AC-019), single active turn, queueing,
//! steering, execution hand-off and outcomes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_support;

use std::sync::Arc;

use craft_application::ports::{
    CreateTurnOutcome, ItemRepo, PageRequest, SessionRepo, TurnOutcome, TurnRepo,
};
use craft_application::services::testing::ControlCall;
use craft_application::services::{
    ErrorKind, QueuePolicy, ServiceLimits, StartDisposition, StartTurn, StopOutcome,
};
use craft_domain::entities::{ErrorInfo, TokenUsage};
use craft_domain::events::EventType;
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::state::{SessionStatus, TurnStatus};
use services_support::Kit;

fn start(
    session: craft_domain::ids::SessionId,
    text: &str,
    key: Option<&str>,
    queue: bool,
) -> StartTurn {
    StartTurn {
        session_id: session,
        text: text.to_owned(),
        idempotency_key: key.map(|k| IdempotencyKey::new(k).unwrap()),
        queue_if_busy: queue,
        skills: Vec::new(),
        file_references: Vec::new(),
    }
}

#[tokio::test]
async fn start_commits_turn_item_and_events_in_one_batch_and_schedules_once() {
    let k = Kit::new().await;
    let s = k.session("t").await;
    let r = k
        .turns
        .start(&k.h.owner, start(s.id, "build it", Some("k-1"), false))
        .await
        .unwrap();
    assert_eq!(r.disposition, StartDisposition::Created);
    assert!(r.scheduled);
    assert!(!r.queued_behind_active);
    assert_eq!(r.turn.value.status, TurnStatus::Queued);
    assert_eq!(r.turn.value.ordinal.get(), 1);
    let items = ItemRepo::list_by_turn(&k.h.store, &r.turn.value.id)
        .await
        .unwrap();
    assert_eq!(items.len(), 1);
    assert_eq!(Some(items[0].id), r.turn.value.input_item_id);
    assert_eq!(
        k.event_types(&s.id),
        vec![
            EventType::SessionCreated,
            EventType::TurnCreated,
            EventType::ItemCreated,
            EventType::TurnQueued,
            EventType::SessionStatusChanged
        ]
    );
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(stored.status, SessionStatus::Queued);
    assert_eq!(k.h.scheduler.enqueued(), vec![(s.id, r.turn.value.id)]);
    // All events of the command share one correlation id.
    let evs = k.h.store.all_events(&s.id);
    let corr: std::collections::HashSet<_> =
        evs[1..].iter().map(|e| e.envelope.correlation_id).collect();
    assert_eq!(corr.len(), 1);
}

#[tokio::test]
async fn duplicate_command_returns_same_turn_without_side_effects() {
    let k = Kit::new().await;
    let s = k.session("dup").await;
    let first = k
        .turns
        .start(&k.h.owner, start(s.id, "same", Some("dup-key"), false))
        .await
        .unwrap();
    let events = k.h.store.all_events(&s.id).len();
    let second = k
        .turns
        .start(&k.h.owner, start(s.id, "same", Some("dup-key"), false))
        .await
        .unwrap();
    assert_eq!(second.disposition, StartDisposition::Duplicate);
    assert_eq!(second.turn.value.id, first.turn.value.id);
    assert_eq!(
        k.h.store.all_events(&s.id).len(),
        events,
        "no duplicate events"
    );
    assert_eq!(k.h.scheduler.enqueued().len(), 1, "no duplicate hand-off");
    let turns = TurnRepo::list_by_session(&k.h.store, &s.id, &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(turns.items.len(), 1);
    // Same key, different parameters: a client bug.
    let e = k
        .turns
        .start(&k.h.owner, start(s.id, "DIFFERENT", Some("dup-key"), false))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::IdempotencyConflict);
}

#[tokio::test]
async fn failed_start_releases_the_idempotency_key() {
    let k = Kit::new().await;
    let s = k.session("retry").await;
    // First attempt fails validation *after* the key was claimed? Validation
    // happens before the claim; use a cancelled session to fail inside.
    k.sessions.cancel(&k.h.owner, &s.id, None).await.unwrap();
    let e = k
        .turns
        .start(&k.h.owner, start(s.id, "x", Some("k"), false))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    // The key is free again: a later identical command is not stuck InFlight.
    let e = k
        .turns
        .start(&k.h.owner, start(s.id, "x", Some("k"), false))
        .await
        .unwrap_err();
    assert_eq!(
        e.kind(),
        ErrorKind::SessionConflict,
        "re-evaluated, not replayed"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixteen_concurrent_starts_with_one_key_create_exactly_one_turn() {
    let k = Arc::new(Kit::new().await);
    let s = k.session("race").await;
    let mut tasks = Vec::new();
    for _ in 0..16 {
        let k = Arc::clone(&k);
        tasks.push(tokio::spawn(async move {
            k.turns
                .start(&k.h.owner, start(s.id, "go", Some("one-key"), false))
                .await
        }));
    }
    let mut created = 0;
    let mut dup = 0;
    let mut ids = std::collections::HashSet::new();
    for t in tasks {
        let r = t.await.unwrap().unwrap();
        ids.insert(r.turn.value.id);
        match r.disposition {
            StartDisposition::Created => created += 1,
            StartDisposition::Duplicate => dup += 1,
        }
    }
    assert_eq!((created, dup), (1, 15));
    assert_eq!(ids.len(), 1);
    let turns = TurnRepo::list_by_session(&k.h.store, &s.id, &PageRequest::default())
        .await
        .unwrap();
    assert_eq!(turns.items.len(), 1);
    assert_eq!(k.h.scheduler.enqueued().len(), 1);
    let created_events = k
        .event_types(&s.id)
        .into_iter()
        .filter(|t| *t == EventType::TurnCreated)
        .count();
    assert_eq!(created_events, 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixteen_clients_with_distinct_keys_get_exactly_one_turn_without_queueing() {
    let k = Arc::new(Kit::new().await);
    let s = k.session("race2").await;
    let mut tasks = Vec::new();
    for i in 0..16 {
        let k = Arc::clone(&k);
        tasks.push(tokio::spawn(async move {
            k.turns
                .start(
                    &k.h.owner,
                    start(s.id, "go", Some(&format!("key-{i}")), false),
                )
                .await
        }));
    }
    let mut ok = 0;
    let mut conflicts = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(r) => {
                assert_eq!(r.disposition, StartDisposition::Created);
                ok += 1;
            }
            Err(e) => {
                assert_eq!(e.kind(), ErrorKind::SessionConflict, "{e}");
                conflicts += 1;
            }
        }
    }
    assert_eq!((ok, conflicts), (1, 15));
}

#[tokio::test]
async fn busy_session_queues_only_when_requested_and_configured() {
    let k = Kit::with_limits(ServiceLimits {
        queue_policy: QueuePolicy::Queue { max_queued: 3 },
        ..ServiceLimits::default()
    })
    .await;
    let s = k.session("q").await;
    let first = k
        .turns
        .start(&k.h.owner, start(s.id, "1", None, false))
        .await
        .unwrap();
    // Busy and the client did not ask to queue.
    let e = k
        .turns
        .start(&k.h.owner, start(s.id, "2", None, false))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    let second = k
        .turns
        .start(&k.h.owner, start(s.id, "2", None, true))
        .await
        .unwrap();
    assert!(second.queued_behind_active);
    assert_eq!(second.turn.value.ordinal.get(), 2);
    // `max_queued` bounds all waiting turns, including one not yet picked up.
    k.turns
        .start(&k.h.owner, start(s.id, "3", None, true))
        .await
        .unwrap();
    let e = k
        .turns
        .start(&k.h.owner, start(s.id, "4", None, true))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict, "queue is bounded");
    let _ = first;

    // Reject policy never queues, even when asked.
    let k = Kit::with_limits(ServiceLimits {
        queue_policy: QueuePolicy::Reject,
        ..ServiceLimits::default()
    })
    .await;
    let s = k.session("noq").await;
    k.turns
        .start(&k.h.owner, start(s.id, "1", None, false))
        .await
        .unwrap();
    let e = k
        .turns
        .start(&k.h.owner, start(s.id, "2", None, true))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
}

#[tokio::test]
async fn invalid_input_is_rejected() {
    let k = Kit::new().await;
    let s = k.session("v").await;
    for text in ["", "   \n"] {
        let e = k
            .turns
            .start(&k.h.owner, start(s.id, text, None, false))
            .await
            .unwrap_err();
        assert_eq!(e.kind(), ErrorKind::Validation);
    }
    let long = "x".repeat(craft_application::services::MAX_INPUT_BYTES + 1);
    assert_eq!(
        k.turns
            .start(&k.h.owner, start(s.id, &long, None, false))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Validation
    );
    let long_key = "k".repeat(201);
    assert_eq!(
        k.turns
            .start(&k.h.owner, start(s.id, "ok", Some(&long_key), false))
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Validation
    );
}

#[tokio::test]
async fn scheduler_outage_keeps_the_turn_durably_queued() {
    let k = Kit::new().await;
    let s = k.session("sched").await;
    k.h.scheduler.set_failing(true);
    let r = k
        .turns
        .start(&k.h.owner, start(s.id, "go", None, false))
        .await
        .unwrap();
    assert!(!r.scheduled);
    assert_eq!(
        TurnRepo::get(&k.h.store, &r.turn.value.id)
            .await
            .unwrap()
            .value
            .status,
        TurnStatus::Queued
    );
}

#[tokio::test]
async fn begin_execution_takes_the_single_slot_and_marks_session_running() {
    let k = Kit::new().await;
    let s = k.session("exec").await;
    let a = k
        .turns
        .start(&k.h.owner, start(s.id, "a", None, false))
        .await
        .unwrap();
    let b = k
        .turns
        .start(&k.h.owner, start(s.id, "b", None, true))
        .await
        .unwrap();
    let (_rt, token) = k.runtime_for(&s).await;
    // Only operators (the runtime side) may take the slot.
    let e = k
        .turns
        .begin_execution(&k.h.owner, &token, &a.turn.value.id)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::Authorization);
    let started = k
        .turns
        .begin_execution(&k.system(), &token, &a.turn.value.id)
        .await
        .unwrap();
    assert_eq!(started.value.status, TurnStatus::Running);
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(stored.status, SessionStatus::Running);
    assert_eq!(stored.current_turn_id, Some(a.turn.value.id));
    // A second turn cannot take the slot.
    let e = k
        .turns
        .begin_execution(&k.system(), &token, &b.turn.value.id)
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    // A stale token is fenced.
    let mut stale = token;
    stale.generation = craft_domain::sequence::Generation::new(9).unwrap();
    assert!(
        k.turns
            .begin_execution(&k.system(), &stale, &b.turn.value.id)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn finish_records_outcomes_and_requeues_when_more_work_waits() {
    let k = Kit::new().await;
    let s = k.session("fin").await;
    let a = k
        .turns
        .start(&k.h.owner, start(s.id, "a", None, false))
        .await
        .unwrap();
    let b = k
        .turns
        .start(&k.h.owner, start(s.id, "b", None, true))
        .await
        .unwrap();
    let (_rt, token) = k.runtime_for(&s).await;
    k.turns
        .begin_execution(&k.system(), &token, &a.turn.value.id)
        .await
        .unwrap();
    let done = k
        .turns
        .finish(
            &k.system(),
            &a.turn.value.id,
            TurnOutcome::Completed {
                usage: TokenUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                    ..TokenUsage::default()
                },
                cost_micro_usd: 42,
            },
        )
        .await
        .unwrap();
    assert_eq!(done.value.status, TurnStatus::Completed);
    assert_eq!(done.value.cost_micro_usd, 42);
    // The second turn is waiting: the session goes Completed -> Queued, never
    // straight from Running to Queued.
    let stored = SessionRepo::get(&k.h.store, &s.id).await.unwrap().value;
    assert_eq!(stored.status, SessionStatus::Queued);
    assert_eq!(stored.current_turn_id, None);
    let types = k.event_types(&s.id);
    let completed_at = types
        .iter()
        .position(|t| *t == EventType::TurnCompleted)
        .unwrap();
    assert_eq!(types[completed_at + 1], EventType::SessionStatusChanged);
    assert_eq!(types[completed_at + 2], EventType::SessionStatusChanged);
    // Idempotent.
    let n = k.h.store.all_events(&s.id).len();
    k.turns
        .finish(
            &k.system(),
            &a.turn.value.id,
            TurnOutcome::Failed(ErrorInfo::new("x", "late duplicate")),
        )
        .await
        .unwrap();
    assert_eq!(k.h.store.all_events(&s.id).len(), n);
    // The next turn can now take the slot.
    k.turns
        .begin_execution(&k.system(), &token, &b.turn.value.id)
        .await
        .unwrap();
    k.turns
        .finish(
            &k.system(),
            &b.turn.value.id,
            TurnOutcome::Failed(ErrorInfo::new("provider.down", "boom")),
        )
        .await
        .unwrap();
    assert_eq!(
        SessionRepo::get(&k.h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Failed
    );
}

#[tokio::test]
async fn steer_records_input_and_delivers_to_the_runtime() {
    let k = Kit::new().await;
    let s = k.session("steer").await;
    // No active turn yet.
    assert_eq!(
        k.turns
            .steer(&k.h.owner, &s.id, "hey".into())
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::SessionConflict
    );
    let a = k
        .turns
        .start(&k.h.owner, start(s.id, "a", None, false))
        .await
        .unwrap();
    let (_rt, token) = k.runtime_for(&s).await;
    k.turns
        .begin_execution(&k.system(), &token, &a.turn.value.id)
        .await
        .unwrap();
    let out = k
        .turns
        .steer(&k.h.owner, &s.id, "also do b".into())
        .await
        .unwrap();
    assert!(out.delivered);
    assert_eq!(
        k.h.control.calls(),
        vec![ControlCall::DeliverInput(
            s.id,
            a.turn.value.id,
            "also do b".into()
        )]
    );
    let items = ItemRepo::list_by_turn(&k.h.store, &a.turn.value.id)
        .await
        .unwrap();
    assert_eq!(items.len(), 2, "durable before delivery");
    // Runtime down: the input is still durable.
    k.h.control.set_failing(true);
    let out = k
        .turns
        .steer(&k.h.owner, &s.id, "more".into())
        .await
        .unwrap();
    assert!(!out.delivered);
    assert_eq!(
        ItemRepo::list_by_turn(&k.h.store, &a.turn.value.id)
            .await
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn turn_level_interrupt_and_cancel() {
    let k = Kit::new().await;
    let s = k.session("tc").await;
    let a = k
        .turns
        .start(&k.h.owner, start(s.id, "a", None, false))
        .await
        .unwrap();
    // Cancel the only queued turn: withdrawn, session cannot stay Queued.
    let out = k
        .turns
        .cancel(&k.h.owner, &a.turn.value.id, Some("changed my mind"))
        .await
        .unwrap();
    assert_eq!(out, StopOutcome::Applied);
    assert_eq!(
        TurnRepo::get(&k.h.store, &a.turn.value.id)
            .await
            .unwrap()
            .value
            .status,
        TurnStatus::Cancelled
    );
    assert!(k.h.scheduler.withdrawn().contains(&(s.id, a.turn.value.id)));
    assert_eq!(
        SessionRepo::get(&k.h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Failed
    );
    // Idempotent.
    assert_eq!(
        k.turns
            .cancel(&k.h.owner, &a.turn.value.id, None)
            .await
            .unwrap(),
        StopOutcome::NothingToDo
    );
    // The session accepts a new turn afterwards.
    let b = k
        .turns
        .start(&k.h.owner, start(s.id, "b", None, false))
        .await
        .unwrap();
    let (_rt, token) = k.runtime_for(&s).await;
    k.turns
        .begin_execution(&k.system(), &token, &b.turn.value.id)
        .await
        .unwrap();
    // Not executing => interrupt is a no-op; executing => delegated.
    assert_eq!(
        k.turns
            .interrupt(&k.h.owner, &a.turn.value.id, None)
            .await
            .unwrap(),
        StopOutcome::NothingToDo
    );
    assert_eq!(
        k.turns
            .interrupt(&k.h.owner, &b.turn.value.id, None)
            .await
            .unwrap(),
        StopOutcome::Requested
    );
    // Cancelling the executing turn: runtime told, session parks Interrupted.
    assert_eq!(
        k.turns
            .cancel(&k.h.owner, &b.turn.value.id, None)
            .await
            .unwrap(),
        StopOutcome::Applied
    );
    assert_eq!(
        SessionRepo::get(&k.h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Interrupted
    );
}

#[tokio::test]
async fn get_and_list_are_authorized_and_hide_foreign_turns() {
    let k = Kit::new().await;
    let s = k.session("g").await;
    let a = k
        .turns
        .start(&k.h.owner, start(s.id, "a", None, false))
        .await
        .unwrap();
    let observer = k.h.member(&s, craft_domain::authz::AccessLevel::Observer);
    assert!(k.turns.get(&observer, &a.turn.value.id).await.is_ok());
    assert_eq!(
        k.turns
            .list(&observer, &s.id, &PageRequest::default())
            .await
            .unwrap()
            .items
            .len(),
        1
    );
    let stranger = k.h.stranger();
    assert_eq!(
        k.turns
            .get(&stranger, &a.turn.value.id)
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    assert_eq!(
        k.turns
            .list(&stranger, &s.id, &PageRequest::default())
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::NotFound
    );
    // Observers cannot steer or start.
    assert_eq!(
        k.turns
            .steer(&observer, &s.id, "x".into())
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Authorization
    );
    let _ = CreateTurnOutcome::Created;
}

#[tokio::test]
async fn activated_skills_are_validated_and_recorded_on_the_turn() {
    use craft_domain::entities::{MAX_ACTIVATED_SKILLS, SkillActivation};
    use craft_domain::names::SkillId;
    let k = Kit::new().await;
    let s = k.session("skills").await;
    let act = |n: &str| SkillActivation {
        name: SkillId::new(n).unwrap(),
        arguments: Some("v1".to_owned()),
    };
    let mut req = start(s.id, "release", Some("sk-1"), false);
    req.skills = vec![act("release-check")];
    let r = k.turns.start(&k.h.owner, req.clone()).await.unwrap();
    let stored = TurnRepo::get(&k.h.store, &r.turn.value.id).await.unwrap();
    assert_eq!(stored.value.activated_skills, vec![act("release-check")]);

    // Same key, different skills: an idempotency conflict, not a replay.
    let mut other = req.clone();
    other.skills = vec![act("code-review")];
    let err = k.turns.start(&k.h.owner, other).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::IdempotencyConflict);

    let mut dup = start(s.id, "x", None, true);
    dup.skills = vec![act("a"), act("a")];
    let err = k.turns.start(&k.h.owner, dup).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
    let mut many = start(s.id, "x", None, true);
    many.skills = (0..=MAX_ACTIVATED_SKILLS)
        .map(|i| act(&format!("s{i}")))
        .collect();
    let err = k.turns.start(&k.h.owner, many).await.unwrap_err();
    assert_eq!(err.kind(), ErrorKind::Validation);
}

/// Steering input recorded on a turn that then completes without consuming
/// it gets exactly one follow-up turn.
#[tokio::test]
async fn unconsumed_steering_of_a_completed_turn_gets_one_follow_up() {
    use craft_domain::entities::{AssistantMessage, Item, ItemPayload, StreamingText};
    let k = Kit::new().await;
    let s = k.session("follow-up").await;
    let a = k
        .turns
        .start(&k.h.owner, start(s.id, "a", None, false))
        .await
        .unwrap();
    let (_rt, token) = k.runtime_for(&s).await;
    k.turns
        .begin_execution(&k.system(), &token, &a.turn.value.id)
        .await
        .unwrap();
    // Consumed steer: a completed assistant message follows it.
    let consumed = k
        .turns
        .steer(&k.h.owner, &s.id, "consumed".into())
        .await
        .unwrap();
    assert_eq!(consumed.follow_up_turn_id, None);
    let ordinal = ItemRepo::next_ordinal(&k.h.store, &s.id).await.unwrap();
    let mut answer = Item::new(
        s.id,
        a.turn.value.id,
        ordinal,
        ItemPayload::AssistantMessage(AssistantMessage {
            content: StreamingText::finalized("ok").unwrap(),
            model: None,
        }),
        k.h.ctx.now(),
    );
    answer.complete(None, k.h.ctx.now()).unwrap();
    ItemRepo::append(&k.h.store, answer).await.unwrap();
    // Unconsumed steer: recorded after the final answer.
    let late = k
        .turns
        .steer(&k.h.owner, &s.id, "late".into())
        .await
        .unwrap();
    // Nothing yet: the turn is still running.
    assert_eq!(
        k.turns.follow_up_steers(&a.turn.value.id).await.unwrap(),
        None
    );
    k.turns
        .finish(
            &k.system(),
            &a.turn.value.id,
            TurnOutcome::Completed {
                usage: TokenUsage::default(),
                cost_micro_usd: 0,
            },
        )
        .await
        .unwrap();
    let before = k.h.scheduler.enqueued().len();
    let first = k
        .turns
        .follow_up_steers(&a.turn.value.id)
        .await
        .unwrap()
        .expect("a follow-up turn");
    // Idempotent: the reactor and the steering command may both ask.
    let again = k.turns.follow_up_steers(&a.turn.value.id).await.unwrap();
    assert_eq!(again, Some(first));
    let follow_up = TurnRepo::get(&k.h.store, &first).await.unwrap().value;
    assert_eq!(follow_up.status, TurnStatus::Queued);
    assert_eq!(follow_up.input_item_id, Some(late.item_id));
    assert_eq!(k.h.scheduler.enqueued().len(), before + 1);
    assert_eq!(
        SessionRepo::get(&k.h.store, &s.id)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Queued
    );
}

#[tokio::test]
async fn consumed_or_unfinished_steering_needs_no_follow_up() {
    let k = Kit::new().await;
    let s = k.session("no-follow-up").await;
    let a = k
        .turns
        .start(&k.h.owner, start(s.id, "a", None, false))
        .await
        .unwrap();
    let (_rt, token) = k.runtime_for(&s).await;
    k.turns
        .begin_execution(&k.system(), &token, &a.turn.value.id)
        .await
        .unwrap();
    k.turns.steer(&k.h.owner, &s.id, "x".into()).await.unwrap();
    // Interrupted turns resume and reload the transcript instead.
    k.turns
        .finish(&k.system(), &a.turn.value.id, TurnOutcome::Interrupted)
        .await
        .unwrap();
    assert_eq!(
        k.turns.follow_up_steers(&a.turn.value.id).await.unwrap(),
        None
    );
    // A turn without steering input never gets one.
    let b = k
        .turns
        .start(&k.h.owner, start(s.id, "b", None, true))
        .await
        .unwrap();
    assert_eq!(
        k.turns.follow_up_steers(&b.turn.value.id).await.unwrap(),
        None
    );
}
