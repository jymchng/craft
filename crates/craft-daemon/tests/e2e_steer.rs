//! End to end: steering a running turn (`turn.steer`).
//!
//! * input sent by two clients while the model is answering reaches the model
//!   in the same turn (one more round trip), in order, and every subscriber
//!   sees the durable user items;
//! * steering a session whose turn already ended is refused (nothing is
//!   silently recorded or dropped);
//! * steering survives a daemon restart: the input is durable before it is
//!   delivered and the resumed turn sends it to the model.
//!
//! The race "input recorded after the loop's last transcript re-read but before
//! the turn's completion is persisted" cannot be produced deterministically
//! through the protocol (the window is a few store writes wide); it is covered
//! by `TurnService::follow_up_steers` in `craft-application`'s
//! `services_turns` tests.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_provider_testing::server::emulation::{Reply, StreamOptions};
use serde_json::{Value, json};
use support::{
    assert_message, chat_requests, connect, events_until, events_until_matching, git_repo, mock,
    params, scenario, start, start_turn, stop, subscribe, transcript, wait_for_status, within,
};

/// A streamed answer that takes about a second.
fn slow_answer(text: &str) -> (Reply, StreamOptions) {
    (
        Reply::text(text),
        StreamOptions::new()
            .chunk_size(4)
            .event_delay(Duration::from_millis(30)),
    )
}

fn position(body: &Value, needle: &str) -> usize {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .position(|m| m.to_string().contains(needle))
        .unwrap_or_else(|| panic!("`{needle}` not in {}", body["messages"]))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steering_from_two_clients_reaches_the_model_in_the_same_turn() {
    let (reply, options) = slow_answer(&"Working on the first answer. ".repeat(6));
    let provider = mock()
        .stream_reply_with(reply, options)
        .stream_text("Second answer, steered.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let alice = connect(daemon.socket_path()).await;
    let bob = connect(daemon.socket_path()).await;
    let s = scenario(&alice, repo.path(), "steer").await;
    let mut alice_sub = subscribe(&alice, &s.session_id, 0).await;
    let mut bob_sub = subscribe(&bob, &s.session_id, 0).await;
    let turn = start_turn(&alice, &s.session_id, "Write the plan.").await;
    events_until(&mut alice_sub, "provider.first_token").await;

    // Both clients steer while the answer streams.
    let from_alice = alice
        .turns()
        .steer(params(json!({
            "turn_id": turn.turn.id,
            "text": "Steer from alice: focus on tests.",
        })))
        .await
        .expect("turn.steer (alice)");
    let from_bob = bob
        .turns()
        .steer(params(json!({
            "turn_id": turn.turn.id,
            "text": "Steer from bob: and the docs.",
        })))
        .await
        .expect("turn.steer (bob)");
    assert_eq!(from_alice.turn.id, turn.turn.id);
    assert_eq!(from_bob.turn.id, turn.turn.id);

    // Every subscriber sees both durable user items, attached to the turn.
    for sub in [&mut alice_sub, &mut bob_sub] {
        let mut steers = 0;
        events_until_matching(sub, "both steering items", |e| {
            if e.event_type == "item.created"
                && serde_json::to_string(&e.payload)
                    .unwrap()
                    .contains("Steer from")
            {
                assert_eq!(
                    e.turn_id.as_ref().map(ToString::to_string),
                    Some(turn.turn.id.to_string())
                );
                steers += 1;
            }
            steers == 2
        })
        .await;
    }

    // The same turn completes after one more model call that saw both.
    let tail = events_until(&mut alice_sub, "turn.completed").await;
    assert_eq!(
        tail.last()
            .unwrap()
            .turn_id
            .as_ref()
            .map(ToString::to_string),
        Some(turn.turn.id.to_string())
    );
    wait_for_status(&alice, &s.session_id, "completed").await;
    let requests = chat_requests(&provider);
    assert_eq!(requests.len(), 2, "one extra round trip, one turn");
    let second = &requests[1];
    assert_message(second, "user", "Steer from alice");
    assert_message(second, "user", "Steer from bob");
    assert_message(second, "assistant", "Working on the first answer.");
    assert!(position(second, "Working on the first answer.") < position(second, "Steer from"));
    assert!(position(second, "Steer from alice") <= position(second, "Steer from bob"));
    let text = serde_json::to_string(&transcript(&alice, &s.session_id).await).unwrap();
    assert!(text.contains("Second answer, steered."), "{text}");

    // ---- nothing to steer any more: refused, not recorded -------------------
    let refused = bob
        .turns()
        .steer(params(json!({
            "turn_id": turn.turn.id,
            "text": "too late",
        })))
        .await;
    assert!(refused.is_err(), "steering a finished turn must fail");
    let text = serde_json::to_string(&transcript(&alice, &s.session_id).await).unwrap();
    assert!(!text.contains("too late"), "{text}");

    drop((alice_sub, bob_sub));
    within("close", alice.close()).await;
    within("close", bob.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn steering_is_durable_across_a_daemon_restart() {
    // The first answer streams far longer than the test lets it.
    let (reply, options) = slow_answer(&"This answer is cut by the shutdown. ".repeat(60));
    let provider = mock()
        .stream_reply_with(reply, options)
        .stream_text("Finished after the restart, with the steer.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = || support::config(root.path(), &provider.openai_base_url(), vec![]);

    let daemon = start(root.path(), config()).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "steer-restart").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let turn = start_turn(&client, &s.session_id, "Take your time.").await;
    events_until(&mut sub, "provider.first_token").await;
    client
        .turns()
        .steer(params(json!({
            "turn_id": turn.turn.id,
            "text": "Remember the migration notes.",
        })))
        .await
        .expect("turn.steer");
    drop(sub);
    within("close", client.close()).await;
    let report = within("shutdown", daemon.shutdown(Duration::from_secs(20))).await;
    assert!(report.clean, "{report:?}");
    drop(daemon);

    // ---- second daemon: the resumed turn sends the steer to the model -------
    let daemon = start(root.path(), config()).await;
    let client = connect(daemon.socket_path()).await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    events_until(&mut sub, "turn.completed").await;
    wait_for_status(&client, &s.session_id, "completed").await;
    let requests = chat_requests(&provider);
    assert_eq!(requests.len(), 2, "{requests:?}");
    assert_message(&requests[1], "user", "Remember the migration notes.");
    let text = serde_json::to_string(&transcript(&client, &s.session_id).await).unwrap();
    assert!(text.contains("Remember the migration notes."), "{text}");
    assert!(
        text.contains("Finished after the restart, with the steer."),
        "{text}"
    );

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
