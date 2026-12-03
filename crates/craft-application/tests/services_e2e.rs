//! Service-level end to end: create session -> start turn -> two live
//! subscribers see the same ordered events -> the approval is decided from the
//! *second* subscriber -> turn completion is replayed to a late joiner.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_support;

use std::time::Duration;

use chrono::Duration as ChronoDuration;
use craft_application::ports::{ApprovalRepo, SessionRepo, TurnOutcome, TurnRepo};
use craft_application::services::testing::ControlCall;
use craft_application::services::{
    OutboxRelay, RelayHandle, Services, StartTurn, SubscribeRequest, Subscription,
    SubscriptionFrame,
};
use craft_domain::authz::AccessLevel;
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, NewApprovalRequest, PermissionCategory, RiskLevel, TokenUsage,
};
use craft_domain::events::payloads::{PermissionRequestedPayload, SessionStatusChangedPayload};
use craft_domain::events::{Event, EventPayload, EventType};
use craft_domain::names::AgentId;
use craft_domain::sequence::Sequence;
use craft_domain::state::{ApprovalStatus, SessionStatus, TurnStatus};
use services_support::Kit;

async fn read_until(sub: &mut Subscription, through: Sequence) -> Vec<Event> {
    let mut out = Vec::new();
    while out.last().is_none_or(|e: &Event| e.sequence < through) {
        match tokio::time::timeout(Duration::from_secs(5), sub.next())
            .await
            .expect("subscription stalled")
        {
            Some(SubscriptionFrame::Event(e)) => out.push(e),
            Some(other) => panic!("unexpected frame {other:?}"),
            None => panic!("subscription ended early"),
        }
    }
    out
}

fn seqs(events: &[Event]) -> Vec<u64> {
    events.iter().map(|e| e.sequence.get()).collect()
}

fn types(events: &[Event]) -> Vec<EventType> {
    events
        .iter()
        .filter_map(|e| e.envelope.known_type())
        .collect()
}

async fn publish(relay: &RelayHandle) {
    relay.drain().await.unwrap();
}

#[tokio::test]
async fn two_subscribers_approval_from_the_second_and_late_joiner_replay() {
    let k = Kit::new().await;
    let svc = Services::new(k.h.ctx.clone());
    let relay = OutboxRelay::manual(k.h.ctx.clone(), svc.hub.clone());
    let sid = k.session("e2e").await.id;
    let approver = k.h.member(&k.session_ref(sid).await, AccessLevel::Approver);

    // Two clients subscribe from the start (the TUI and a phone).
    let mut tui = svc
        .events
        .subscribe(&k.h.owner, SubscribeRequest::new(sid))
        .await
        .unwrap();
    let mut phone = svc
        .events
        .subscribe(&approver, SubscribeRequest::new(sid))
        .await
        .unwrap();

    // 1. Start a turn; the scheduler gets the hand-off.
    let started = svc
        .turns
        .start(
            &k.h.owner,
            StartTurn {
                session_id: sid,
                text: "refactor the parser".into(),
                idempotency_key: Some("e2e-1".parse().unwrap()),
                queue_if_busy: false,
                skills: Vec::new(),
                file_references: Vec::new(),
            },
        )
        .await
        .unwrap();
    let turn_id = started.turn.value.id;
    assert_eq!(k.h.scheduler.enqueued(), vec![(sid, turn_id)]);
    publish(&relay).await;
    let head = k.h.store.head(&sid).unwrap();
    let a = read_until(&mut tui, head).await;
    let b = read_until(&mut phone, head).await;
    assert_eq!(
        seqs(&a),
        seqs(&b),
        "both subscribers see the same ordered stream"
    );
    assert_eq!(
        types(&a),
        vec![
            EventType::SessionCreated,
            EventType::TurnCreated,
            EventType::ItemCreated,
            EventType::TurnQueued,
            EventType::SessionStatusChanged
        ]
    );

    // 2. The runtime (operator side) takes the slot.
    let (_rt, token) = k.runtime_for(&k.session_ref(sid).await).await;
    svc.turns
        .begin_execution(&k.system(), &token, &turn_id)
        .await
        .unwrap();

    // 3. The runtime asks for approval: pending approval + session/turn wait.
    let now = craft_domain::clock::Clock::now(k.h.clock.as_ref());
    let approval = ApprovalRequest::new(
        NewApprovalRequest {
            session_id: sid,
            turn_id,
            runtime_id: token.runtime_id,
            tool_execution_id: None,
            requesting_agent: AgentId::new("coder").unwrap(),
            action_description: "run cargo test".into(),
            risk_level: RiskLevel::Medium,
            requested_permissions: vec![PermissionCategory::ShellExecution],
            request_payload_summary: "cargo test".into(),
            rule: ApprovalRule::AnyApprover,
            expires_at: now + ChronoDuration::minutes(10),
        },
        now,
    )
    .unwrap();
    ApprovalRepo::create(&k.h.store, approval.clone())
        .await
        .unwrap();
    {
        let cmd = k.h.ctx.system_command("test.runtime");
        let cur = SessionRepo::get(&k.h.store, &sid).await.unwrap();
        let mut s = cur.value;
        s.transition(SessionStatus::WaitingForApproval, now)
            .unwrap();
        let events = vec![
            k.h.ctx
                .event(
                    &cmd,
                    sid,
                    EventPayload::PermissionRequested(PermissionRequestedPayload {
                        approval_id: approval.id,
                        tool_execution_id: None,
                        requesting_agent: approval.requesting_agent.clone(),
                        action_description: approval.action_description.clone(),
                        risk_level: approval.risk_level,
                        requested_permissions: approval.requested_permissions.clone(),
                        request_payload_summary: approval.request_payload_summary.clone(),
                        rule: approval.rule.clone(),
                        expires_at: approval.expires_at,
                        approval: Some(Box::new(approval.clone())),
                    }),
                )
                .unwrap(),
            k.h.ctx
                .event(
                    &cmd,
                    sid,
                    EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
                        from: SessionStatus::Running,
                        to: SessionStatus::WaitingForApproval,
                        reason: Some("approval requested".into()),
                    }),
                )
                .unwrap(),
        ];
        SessionRepo::update(&k.h.store, s, cur.revision, events)
            .await
            .unwrap();
        let t = TurnRepo::get(&k.h.store, &turn_id).await.unwrap();
        let mut turn = t.value;
        turn.transition(TurnStatus::WaitingForApproval, now)
            .unwrap();
        TurnRepo::update(&k.h.store, turn, t.revision)
            .await
            .unwrap();
    }
    publish(&relay).await;
    let head = k.h.store.head(&sid).unwrap();
    let a2 = read_until(&mut tui, head).await;
    let b2 = read_until(&mut phone, head).await;
    assert!(types(&a2).contains(&EventType::PermissionRequested));
    assert_eq!(seqs(&a2), seqs(&b2));

    // 4. The second subscriber (phone, approver) sees it and approves.
    let pending = svc.approvals.list_pending(&approver, &sid).await.unwrap();
    assert_eq!(pending.len(), 1);
    // The owner's observer-capped client could not; an editor could not either.
    let editor = k.h.member(&k.session_ref(sid).await, AccessLevel::Editor);
    assert!(
        svc.approvals
            .approve(&editor, &sid, &approval.id, None)
            .await
            .is_err()
    );
    let decided = svc
        .approvals
        .approve(&approver, &sid, &approval.id, Some("looks safe".into()))
        .await
        .unwrap();
    assert_eq!(decided.approval.status, ApprovalStatus::Approved);
    assert!(decided.session_resumed);
    assert!(
        k.h.control
            .calls()
            .iter()
            .any(|c| matches!(c, ControlCall::ApprovalResolved(s, a, ApprovalStatus::Approved) if *s == sid && *a == approval.id)),
        "the runtime is woken"
    );
    publish(&relay).await;
    let head = k.h.store.head(&sid).unwrap();
    let a3 = read_until(&mut tui, head).await;
    let b3 = read_until(&mut phone, head).await;
    assert_eq!(seqs(&a3), seqs(&b3));
    assert_eq!(
        types(&a3),
        vec![
            EventType::PermissionApproved,
            EventType::SessionStatusChanged
        ]
    );
    assert_eq!(
        SessionRepo::get(&k.h.store, &sid)
            .await
            .unwrap()
            .value
            .status,
        SessionStatus::Running
    );

    // 5. The turn completes.
    svc.turns
        .finish(
            &k.system(),
            &turn_id,
            TurnOutcome::Completed {
                usage: TokenUsage {
                    input_tokens: 100,
                    output_tokens: 20,
                    ..TokenUsage::default()
                },
                cost_micro_usd: 1234,
            },
        )
        .await
        .unwrap();
    publish(&relay).await;
    let head = k.h.store.head(&sid).unwrap();
    let a4 = read_until(&mut tui, head).await;
    assert_eq!(
        types(&a4),
        vec![EventType::TurnCompleted, EventType::SessionStatusChanged]
    );

    // 6. A late joiner replays the whole history, gap-free and in order,
    // identical to what the live subscribers saw.
    let observer = k.h.member(&k.session_ref(sid).await, AccessLevel::Observer);
    let mut late = svc
        .events
        .subscribe(&observer, SubscribeRequest::new(sid))
        .await
        .unwrap();
    let replay = read_until(&mut late, head).await;
    let live: Vec<Event> = [a, a2, a3, a4].concat();
    assert_eq!(replay, live, "late joiner == live subscribers");
    assert_eq!(seqs(&replay), (1..=head.get()).collect::<Vec<_>>());
    assert!(types(&replay).contains(&EventType::TurnCompleted));

    // 7. A client that was at sequence 5 resumes from there, nothing more.
    let mut resumed = svc
        .events
        .subscribe(
            &observer,
            SubscribeRequest::new(sid).after(Sequence::new(5).unwrap()),
        )
        .await
        .unwrap();
    let tail = read_until(&mut resumed, head).await;
    assert_eq!(tail.first().map(|e| e.sequence.get()), Some(6));

    // 8. The session is settled, nothing is left behind.
    let s = SessionRepo::get(&k.h.store, &sid).await.unwrap().value;
    assert!(
        matches!(s.status, SessionStatus::Completed),
        "completed, got {:?}",
        s.status
    );
    let report = relay.shutdown_default().await;
    assert!(report.graceful);
}
