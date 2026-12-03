//! Messages (WP11) through the supervisor and the worker gateway: a message
//! to a working session hints its runner, and the runtime marks it delivered
//! through the fenced gateway exactly once.
//!
//! Like every supervisor test, this file also runs with the hosts connected
//! over the worker channel: `CRAFT_TEST_REMOTE_WORKERS=1 cargo test -p
//! craft-runtime --test supervisor_messaging`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support_supervisor;

use chrono::Duration;
use craft_application::ports::{ItemRepo, WorkerGateway};
use craft_application::services::{MessageOrigin, SendMessage};
use craft_domain::entities::{DeliveryOutcome, ItemPayload};
use craft_domain::state::TurnStatus;
use craft_runtime::seam::{SteerMessage, TurnEnd};
use support_supervisor::runner::{BoxFut, RunCtx};
use support_supervisor::{Gate, ScriptedRunner, StackOptions, World};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_message_hints_the_running_turn_and_is_marked_delivered_once() {
    let world = World::new().await;
    let hinted = Gate::closed();
    let release = Gate::closed();
    let runner = {
        let hinted = hinted.clone();
        let release = release.clone();
        ScriptedRunner::new(move |mut ctx: RunCtx| -> BoxFut {
            let hinted = hinted.clone();
            let release = release.clone();
            Box::pin(async move {
                tokio::select! {
                    () = ctx.cancel.cancelled() => return TurnEnd::Interrupted,
                    msg = ctx.inbox.recv() => {
                        if !matches!(msg, Some(SteerMessage::Input(_))) {
                            return TurnEnd::Interrupted;
                        }
                    }
                }
                hinted.open();
                release.wait().await;
                TurnEnd::Completed
            })
        })
    };
    let stack = world.stack(StackOptions::new(runner.clone())).await;
    let sender = stack.create_session(&world).await;
    let target = stack.create_session(&world).await;
    let turn = stack.start_turn(&world, target, "work").await;
    runner.wait_started(1).await;

    let sent = stack
        .services
        .messaging
        .send(
            &world.owner,
            SendMessage {
                origin: MessageOrigin::Session(sender),
                to: Some(target.to_string()),
                body: "also update the docs".into(),
                reply_to: None,
                idempotency_key: None,
                notify_when_idle: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(sent.outcome, DeliveryOutcome::Queued);
    assert_eq!(sent.turn_id, turn);
    tokio::time::timeout(std::time::Duration::from_secs(10), hinted.wait())
        .await
        .expect("the running turn was hinted");

    // The runtime marks the message delivered through its fenced gateway.
    let token = runner.log()[0].token;
    let stored = ItemRepo::get(&*stack.ports.items, &sent.message_id)
        .await
        .unwrap()
        .value;
    let t1 = stored.created_at + Duration::seconds(1);
    let mut marked = stored.clone();
    let ItemPayload::Message(m) = &mut marked.payload else {
        panic!("a message item")
    };
    m.delivered_at = Some(t1);
    stack
        .gateway
        .put_item(&token, marked.clone())
        .await
        .unwrap();
    let after = ItemRepo::get(&*stack.ports.items, &sent.message_id)
        .await
        .unwrap()
        .value;
    let ItemPayload::Message(m) = &after.payload else {
        panic!("a message item")
    };
    assert_eq!(m.delivered_at, Some(t1));
    assert_eq!(m.body, "also update the docs");

    // A second mark (a redelivered write, a resumed turn) changes nothing,
    // and nothing else of a settled message can be rewritten.
    let mut again = marked.clone();
    if let ItemPayload::Message(m) = &mut again.payload {
        m.delivered_at = Some(t1 + Duration::seconds(5));
        m.body = "forged".into();
    }
    stack.gateway.put_item(&token, again).await.unwrap();
    let after = ItemRepo::get(&*stack.ports.items, &sent.message_id)
        .await
        .unwrap()
        .value;
    let ItemPayload::Message(m) = &after.payload else {
        panic!("a message item")
    };
    assert_eq!(m.delivered_at, Some(t1));
    assert_eq!(m.body, "also update the docs");

    release.open();
    stack.wait_turn(turn, TurnStatus::Completed).await;
    stack.shutdown_all().await;
}
