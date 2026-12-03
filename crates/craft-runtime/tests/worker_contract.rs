//! The error and acceptance contract the agent loop relies on:
//!
//! 1. a `PortError::Conflict` from any gateway method means *fenced* and
//!    nothing else; an ordinal collision on `put_item` is `AlreadyExists`;
//! 2. `put_provider_invocation(expected_status = None)` accepts a record that is
//!    already `Sent`;
//! 3. `publish_events` accepts unknown event types (persisted unchanged) and
//!    ephemeral `item.delta` (accepted, never persisted: ADR 0015).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use std::sync::Arc;

use craft_application::ports::{
    AppendOptions, ExpectedSequence, PortError, PortErrorKind, TurnOutcome, WorkerGateway,
};
use craft_domain::clock::Clock;
use craft_domain::entities::{
    FencingToken, Item, ItemPayload, ProviderInvocation, ToolExecution, UserMessage,
};
use craft_domain::events::payloads::ItemDeltaPayload;
use craft_domain::events::{EventKind, EventPayload};
use craft_domain::ids::{ItemId, SessionId, TurnId};
use craft_domain::names::{ModelId, ProviderId, ToolId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{ProviderInvocationStatus, ToolExecutionStatus};
use craft_runtime::worker::is_fenced;
use support_supervisor::helpers::{factory, plain_event};
use support_supervisor::{ScriptedRunner, Stack, StackOptions, World};

async fn live_token(
    world: &World,
    stack: &Stack,
    runner: &Arc<ScriptedRunner>,
) -> (SessionId, TurnId, FencingToken) {
    let session = stack.create_session(world).await;
    let turn = stack.start_turn(world, session, "work").await;
    runner.wait_started(1).await;
    (session, turn, runner.log()[0].token)
}

fn item(world: &World, session: SessionId, turn: TurnId, ordinal: u64) -> Item {
    Item::new(
        session,
        turn,
        Ordinal::new(ordinal).unwrap(),
        ItemPayload::UserMessage(UserMessage {
            text: "x".into(),
            author: None,
            file_references: Vec::new(),
        }),
        world.clock.now(),
    )
}

fn assert_not_conflict(e: &PortError) {
    assert_ne!(
        e.kind(),
        PortErrorKind::Conflict,
        "must not look fenced: {e}"
    );
    assert!(!is_fenced(e));
}

#[tokio::test]
async fn an_ordinal_collision_is_already_exists_not_conflict() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, token) = live_token(&world, &stack, &runner).await;
    let ordinal = stack
        .ports
        .items
        .next_ordinal(&session)
        .await
        .unwrap()
        .get();

    stack
        .gateway
        .put_item(&token, item(&world, session, turn, ordinal))
        .await
        .unwrap();
    let e = stack
        .gateway
        .put_item(&token, item(&world, session, turn, ordinal))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), PortErrorKind::AlreadyExists, "{e}");
    stack.shutdown_all().await;
}

#[tokio::test]
async fn only_fenced_refusals_are_conflicts() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, token) = live_token(&world, &stack, &runner).await;
    let gw = &stack.gateway;
    let now = world.clock.now();

    // Wrong expected tool status on a live (non-terminal) record: an ordinary
    // compare-and-set miss.
    let mut tool = ToolExecution::request(
        session,
        turn,
        ToolId::new("fs.read").unwrap(),
        serde_json::json!({}),
        now,
    );
    gw.put_tool_execution(&token, tool.clone(), None)
        .await
        .unwrap();
    tool.start(token.runtime_id, now).unwrap();
    let e = gw
        .put_tool_execution(&token, tool.clone(), Some(ToolExecutionStatus::Running))
        .await
        .unwrap_err();
    assert_not_conflict(&e);

    // A stale expected head on an event append.
    let opts = AppendOptions {
        expected_last_sequence: ExpectedSequence::Empty,
        ..AppendOptions::default()
    };
    let e = gw
        .publish_events(&token, vec![plain_event(&world.clock, session)], opts)
        .await
        .unwrap_err();
    assert_not_conflict(&e);

    // A transition the state machine refuses (finishing twice with a different
    // outcome is idempotent; resolving a turn from the wrong status is not).
    let e = gw
        .request_approval(
            &token,
            support_supervisor::helpers::approval_request(&world.clock, &token, TurnId::new()),
        )
        .await
        .unwrap_err();
    assert_not_conflict(&e);

    // The real fence still is a conflict, from every method.
    let stale = FencingToken {
        generation: craft_domain::sequence::Generation::new(token.generation.get() + 1).unwrap(),
        ..token
    };
    for e in [
        gw.heartbeat(&stale, None, None).await.unwrap_err(),
        gw.publish_events(
            &stale,
            vec![plain_event(&world.clock, session)],
            AppendOptions::default(),
        )
        .await
        .unwrap_err(),
        gw.put_item(&stale, item(&world, session, turn, 50))
            .await
            .unwrap_err(),
        gw.finish_turn(&stale, &turn, TurnOutcome::Interrupted)
            .await
            .unwrap_err(),
    ] {
        assert_eq!(e.kind(), PortErrorKind::Conflict);
        assert!(is_fenced(&e));
    }
    stack.shutdown_all().await;
}

#[tokio::test]
async fn a_provider_invocation_may_be_created_already_sent() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, _turn, token) = live_token(&world, &stack, &runner).await;
    let now = world.clock.now();
    let execution = stack.ports.executions.list_active(&session).await.unwrap()[0]
        .value
        .id;

    let mut inv = ProviderInvocation::start(
        session,
        execution,
        ProviderId::new("anthropic").unwrap(),
        ModelId::new("model-x").unwrap(),
        serde_json::json!({}),
        now,
    );
    inv.mark_prepared(None, now).unwrap();
    inv.mark_sent(now).unwrap();
    assert_eq!(inv.status, ProviderInvocationStatus::Sent);

    stack
        .gateway
        .put_provider_invocation(&token, inv.clone(), None)
        .await
        .unwrap();
    let stored = stack.ports.provider_invocations.get(&inv.id).await.unwrap();
    assert_eq!(stored.status, ProviderInvocationStatus::Sent);
    // A redelivered create (lost reply) is not an error.
    stack
        .gateway
        .put_provider_invocation(&token, inv.clone(), None)
        .await
        .unwrap();
    // The normal progression still works.
    let mut next = inv.clone();
    next.mark_first_token(now).unwrap();
    stack
        .gateway
        .put_provider_invocation(&token, next, Some(ProviderInvocationStatus::Sent))
        .await
        .unwrap();
    stack.shutdown_all().await;
}

#[tokio::test]
async fn unknown_and_ephemeral_events_are_accepted() {
    let world = World::new().await;
    let runner = ScriptedRunner::block_until_cancel();
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let (session, turn, token) = live_token(&world, &stack, &runner).await;
    let f = factory(&world.clock);

    // An event type this build does not know (forward compatibility).
    // `NewEvent::new` refuses `Unknown` payloads (read path only), so rewrite
    // a known envelope the way a newer runtime's event looks to this gateway.
    let mut unknown = f
        .event(
            f.correlation(),
            session,
            EventPayload::TurnQueued(Default::default()),
        )
        .unwrap();
    unknown.payload = EventPayload::Unknown(serde_json::json!({"summary_item": "itm_x"}));
    unknown.event_type = EventKind::Unknown("context.compacted".to_owned());
    let unknown = unknown.with_turn(turn);

    // An ephemeral stream event.
    let delta = f
        .event(
            f.correlation(),
            session,
            EventPayload::ItemDelta(ItemDeltaPayload {
                item_id: ItemId::new(),
                delta_index: 1,
                text: "hel".into(),
            }),
        )
        .unwrap()
        .with_turn(turn);

    let stored = stack
        .gateway
        .publish_events(&token, vec![unknown, delta], AppendOptions::default())
        .await
        .unwrap();
    // Both are accepted. The unknown type is durable (unknown types are
    // carried through the store by design); the ephemeral delta is routed to
    // the live path and never reaches the store.
    assert_eq!(stored.len(), 1);
    assert_eq!(
        stored[0].envelope.event_type.to_string(),
        "context.compacted"
    );
    let types = stack.event_types(session).await;
    assert!(types.iter().any(|t| t == "context.compacted"), "{types:?}");
    assert!(!types.iter().any(|t| t == "item.delta"), "{types:?}");
    assert_eq!(stack.gateway.ephemeral_stats().no_sink, 1);
    // Telemetry-only types are still refused (and are not "fenced").
    let hb = f
        .event(
            f.correlation(),
            session,
            EventPayload::RuntimeHeartbeat(
                craft_domain::events::payloads::RuntimeHeartbeatPayload {
                    worker_id: token.worker_id,
                    resource_usage: None,
                    current_operation: None,
                },
            ),
        )
        .unwrap();
    let e = stack
        .gateway
        .publish_events(&token, vec![hb], AppendOptions::default())
        .await
        .unwrap_err();
    assert_not_conflict(&e);
    stack.shutdown_all().await;
}
