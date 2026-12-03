//! Live steering: input recorded while a turn runs reaches the model at the
//! next safe boundary, never inside an open tool exchange.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::sync::Arc;
use std::time::Duration;

use craft_application::memory::MemoryStore;
use craft_application::ports::{Clock, ItemRepo, WorkerGateway};
use craft_domain::clock::ManualClock;
use craft_domain::entities::{Item, ItemKind, ItemPayload, SideEffectClass, UserMessage};
use craft_domain::ids::{ItemId, SessionId, TurnId};
use craft_domain::state::ItemStatus;
use craft_provider::{ContentBlock, Role};
use craft_provider_testing::provider::{MockResponse, MockToolCall, MockedProvider};
use craft_runtime::seam::{SteerMessage, SteerSender, TurnEnd, TurnRunner, steer_channel};
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World};
use tokio_util::sync::CancellationToken;

/// What `TurnService::steer` does: a durable user item of the active turn,
/// then a hint to the runner.
#[derive(Clone)]
struct Steerer {
    store: MemoryStore,
    clock: Arc<ManualClock>,
    session: SessionId,
    turn: TurnId,
    tx: Option<SteerSender>,
}

impl Steerer {
    async fn steer(&self, text: &str) -> ItemId {
        let ordinal = ItemRepo::next_ordinal(&self.store, &self.session)
            .await
            .unwrap();
        let mut item = Item::new(
            self.session,
            self.turn,
            ordinal,
            ItemPayload::UserMessage(UserMessage {
                text: text.into(),
                author: None,
                file_references: Vec::new(),
            }),
            Clock::now(self.clock.as_ref()),
        );
        item.status = ItemStatus::Completed;
        let id = item.id;
        ItemRepo::append(&self.store, item).await.unwrap();
        if let Some(tx) = &self.tx {
            tx.try_send(SteerMessage::Input(text.into())).unwrap();
        }
        id
    }
}

fn steerer(w: &World, tx: Option<SteerSender>) -> Steerer {
    Steerer {
        store: w.store.clone(),
        clock: Arc::clone(&w.clock),
        session: w.session_id(),
        turn: w.turn_id,
        tx,
    }
}

async fn run_steerable(w: &World, inbox: craft_runtime::seam::SteerInbox) -> TurnEnd {
    let gateway: Arc<dyn WorkerGateway> = w.gateway.clone();
    w.runner
        .run_with_inbox(
            w.assignment(false),
            gateway,
            CancellationToken::new(),
            inbox,
        )
        .await
}

/// Flatten a request into `(role, block)` in order.
fn blocks(messages: &[craft_provider::Message]) -> Vec<(Role, ContentBlock)> {
    messages
        .iter()
        .flat_map(|m| m.content.iter().map(move |b| (m.role, b.clone())))
        .collect()
}

fn position_of_text(blocks: &[(Role, ContentBlock)], needle: &str) -> usize {
    blocks
        .iter()
        .position(|(_, b)| matches!(b, ContentBlock::Text { text } if text.contains(needle)))
        .unwrap_or_else(|| panic!("{needle:?} not in request: {blocks:?}"))
}

#[tokio::test]
async fn steering_during_a_tool_batch_lands_after_the_exchange() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "read").arguments(json!({"path": "a"}))])
        .scenario()
        .respond_with_text("done")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("contents".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider.clone(), host).await;
    w.user_says("read a").await;
    let (tx, inbox) = steer_channel(4);
    let s = steerer(&w, Some(tx));
    // While the tool body runs (call durable, result not yet): the steer
    // item takes the ordinal right after the call.
    let s2 = s.clone();
    w.host.on_run(move |_| {
        futures::executor::block_on(s2.steer("also check b"));
    });

    assert_eq!(run_steerable(&w, inbox).await, TurnEnd::Completed);

    // Durable order: the steer item sits between call and result.
    let kinds: Vec<_> = w.items().await.iter().map(Item::kind).collect();
    assert_eq!(
        kinds,
        vec![
            ItemKind::UserMessage,
            ItemKind::ToolCall,
            ItemKind::UserMessage,
            ItemKind::ToolResult,
            ItemKind::AssistantMessage
        ]
    );
    // The model saw call, result, then the steer: never inside the exchange.
    let second = provider.invocation(1).unwrap();
    let msgs = &second.request.messages;
    let roles: Vec<Role> = msgs.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![Role::User, Role::Assistant, Role::Tool, Role::User]
    );
    assert_eq!(msgs[3].text(), "also check b");
    assert_eq!(provider.invocation_count(), 2);
}

#[tokio::test]
async fn a_restarted_turn_renders_a_mid_exchange_steer_after_the_exchange() {
    let provider = MockedProvider::builder()
        .respond_with_text("resumed answer")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("read a").await;
    // Crash fixture in ordinal order: call, steer, result.
    let call = w.seed_tool_call("read", json!({"path": "a"})).await;
    steerer(&w, None).steer("steer between").await;
    w.seed_tool_result(call, "contents").await;

    assert_eq!(w.run().await, TurnEnd::Completed);

    let req = provider.invocation(0).unwrap();
    let roles: Vec<Role> = req.request.messages.iter().map(|m| m.role).collect();
    assert_eq!(
        roles,
        vec![Role::User, Role::Assistant, Role::Tool, Role::User]
    );
    assert_eq!(req.request.messages[3].text(), "steer between");
}

#[tokio::test]
async fn steering_while_the_answer_streams_continues_the_turn() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with(
            MockResponse::text("first answer, streamed slowly")
                .chunk_size(3)
                .chunk_delay(Duration::from_millis(15)),
        )
        .scenario()
        .respond_with_text("second answer")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("question").await;
    let (tx, inbox) = steer_channel(4);
    let s = steerer(&w, Some(tx));
    let steering = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        s.steer("focus on X").await
    });

    assert_eq!(run_steerable(&w, inbox).await, TurnEnd::Completed);
    steering.await.unwrap();

    assert_eq!(provider.invocation_count(), 2, "one more round trip");
    let second = provider.invocation(1).unwrap();
    let b = blocks(&second.request.messages);
    assert!(
        position_of_text(&b, "first answer") < position_of_text(&b, "focus on X"),
        "the steer follows the answer the model gave before seeing it: {b:?}"
    );
    assert_eq!(second.request.messages.last().unwrap().role, Role::User);
    let answers: Vec<String> = w
        .items()
        .await
        .iter()
        .filter_map(|i| match &i.payload {
            ItemPayload::AssistantMessage(m) if i.status == ItemStatus::Completed => {
                Some(m.content.text().to_owned())
            }
            _ => None,
        })
        .collect();
    assert_eq!(
        answers,
        vec!["first answer, streamed slowly", "second answer"]
    );
}

#[tokio::test]
async fn undelivered_steering_is_found_at_the_final_boundary() {
    // No inbox at all (`run` passes a closed one): the durable item is still
    // picked up by the re-read before the turn completes.
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with(
            MockResponse::text("first")
                .chunk_size(1)
                .chunk_delay(Duration::from_millis(15)),
        )
        .scenario()
        .respond_with_text("second")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("question").await;
    let s = steerer(&w, None);
    let steering = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(20)).await;
        s.steer("late input").await
    });
    assert_eq!(w.run().await, TurnEnd::Completed);
    steering.await.unwrap();
    assert_eq!(provider.invocation_count(), 2);
    let last = provider.invocation(1).unwrap();
    assert_eq!(last.request.messages.last().unwrap().text(), "late input");
}

#[tokio::test]
async fn concurrent_steers_from_two_senders_are_all_consumed_in_order() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "read").arguments(json!({}))])
        .scenario()
        .respond_with_text("done")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("ok".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider.clone(), host).await;
    w.user_says("go").await;
    let (tx, inbox) = steer_channel(4);
    let alice = steerer(&w, Some(tx.clone()));
    let bob = steerer(&w, Some(tx));
    w.host.on_run(move |_| {
        futures::executor::block_on(async {
            alice.steer("from alice").await;
            bob.steer("from bob").await;
        });
    });

    assert_eq!(run_steerable(&w, inbox).await, TurnEnd::Completed);

    let second = provider.invocation(1).unwrap();
    let b = blocks(&second.request.messages);
    let (a, bb) = (
        position_of_text(&b, "from alice"),
        position_of_text(&b, "from bob"),
    );
    assert!(a < bb, "{b:?}");
    let result = b
        .iter()
        .position(|(_, blk)| matches!(blk, ContentBlock::ToolResult { .. }))
        .unwrap();
    assert!(result < a, "both steers follow the tool result: {b:?}");
    assert_eq!(provider.invocation_count(), 2);
}

#[tokio::test]
async fn no_steering_means_no_extra_round_trip() {
    let provider = MockedProvider::builder()
        .respond_with_text("only answer")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    let (_tx, inbox) = steer_channel(4);
    assert_eq!(run_steerable(&w, inbox).await, TurnEnd::Completed);
    assert_eq!(provider.invocation_count(), 1);
}
