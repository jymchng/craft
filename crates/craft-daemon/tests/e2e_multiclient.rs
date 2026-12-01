//! End to end: several clients, one session (AC-002, AC-003, AC-004, AC-005,
//! AC-006, AC-011, AC-019, AC-024).

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_client::protocol::events::EventEnvelope;
use craft_client::protocol::ids::IdempotencyKey;
use craft_provider_testing::server::emulation::{Reply, StreamOptions};
use serde_json::json;
use support::{
    assert_ordered, connect, events_until, git_repo, mock, params, scenario, start, start_turn,
    stop, subscribe, transcript, wait_for_runtime_settled, wait_for_status, within,
};

/// A reply that streams for a couple of seconds, so that things can happen
/// while the turn is running.
fn slow_reply(text: &str) -> (Reply, StreamOptions) {
    (
        Reply::text(text),
        StreamOptions::new()
            .chunk_size(4)
            .event_delay(Duration::from_millis(40)),
    )
}

fn identity(events: &[EventEnvelope]) -> Vec<(u64, String, String)> {
    events
        .iter()
        .map(|e| (e.sequence, e.event_id.to_string(), e.event_type.clone()))
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn clients_see_one_ordered_history_and_a_turn_outlives_its_clients() {
    let long =
        "This answer is streamed slowly so that a client can leave in the middle of it. ".repeat(3);
    let (reply, options) = slow_reply(&long);
    let (reply2, options2) = slow_reply(&long);
    let provider = mock()
        .stream_text("Quick first answer.")
        .stream_reply_with(reply, options)
        .stream_reply_with(reply2, options2)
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
    let s = scenario(&alice, repo.path(), "shared").await;
    let mut alice_sub = subscribe(&alice, &s.session_id, 0).await;
    let mut bob_sub = subscribe(&bob, &s.session_id, 0).await;

    // ---- AC-003 / AC-005: identical, ordered, gap-free ---------------------
    start_turn(&alice, &s.session_id, "first").await;
    let alice_events = events_until(&mut alice_sub, "turn.completed").await;
    let bob_events = events_until(&mut bob_sub, "turn.completed").await;
    assert_ordered(&alice_events);
    assert_eq!(alice_events.first().unwrap().sequence, 1);
    assert_eq!(
        identity(&alice_events),
        identity(&bob_events),
        "both clients must see the same events in the same order"
    );
    wait_for_status(&alice, &s.session_id, "completed").await;

    // ---- AC-002: one client leaves mid-turn --------------------------------
    start_turn(&alice, &s.session_id, "second, slowly").await;
    let bob_partial = events_until(&mut bob_sub, "provider.first_token").await;
    let bob_last = bob_partial.last().unwrap().sequence;
    drop(bob_sub);
    within("bob leaves", bob.close()).await;

    // ---- AC-024: inspect the running session without attaching -------------
    let inspector = connect(daemon.socket_path()).await;
    let running = inspector
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap()
        .session;
    assert_eq!(support::wire_name(&running.status), "running");
    assert!(running.current_turn_id.is_some());
    let runtime_id = running
        .current_runtime_id
        .expect("a running session has a runtime");
    let runtime = inspector
        .runtimes()
        .inspect(params(json!({ "runtime_id": runtime_id })))
        .await
        .expect("runtime.inspect");
    assert_eq!(runtime.runtime.id, runtime_id);
    assert_eq!(runtime.active_turn_id, running.current_turn_id);
    assert!(
        runtime.lease_expires_at.is_some(),
        "a live runtime holds a lease"
    );
    assert!(!runtime.recent_events.is_empty());
    let report = inspector
        .diagnostics()
        .session(params(json!({ "session_id": s.session_id })))
        .await
        .expect("diagnostics.session")
        .report;
    assert!(!report.areas.is_empty());
    assert!(
        inspector
            .permissions()
            .list(params(json!({ "session_id": s.session_id })))
            .await
            .unwrap()
            .items
            .is_empty()
    );
    within("inspector leaves", inspector.close()).await;

    // The turn finishes for the client that stayed.
    let alice_second = events_until(&mut alice_sub, "turn.completed").await;
    assert_ordered(&alice_second);

    // ---- AC-004: reconnect and replay exactly what was missed --------------
    let bob = connect(daemon.socket_path()).await;
    let mut bob_sub = subscribe(&bob, &s.session_id, bob_last).await;
    let replayed = events_until(&mut bob_sub, "turn.completed").await;
    assert!(replayed.first().unwrap().sequence > bob_last);
    assert_ordered(&replayed);
    let missed: Vec<_> = alice_second
        .iter()
        .filter(|e| e.sequence > bob_last)
        .cloned()
        .collect();
    assert_eq!(identity(&replayed), identity(&missed));
    wait_for_status(&alice, &s.session_id, "completed").await;

    // ---- AC-006: every client leaves, the turn still completes -------------
    let turn = start_turn(&alice, &s.session_id, "third, with nobody watching").await;
    events_until(&mut alice_sub, "turn.started").await;
    drop(alice_sub);
    drop(bob_sub);
    within("alice leaves", alice.close()).await;
    within("bob leaves", bob.close()).await;

    let later = connect(daemon.socket_path()).await;
    within("the unattended turn completes", async {
        loop {
            let t = later
                .turns()
                .get(params(json!({ "turn_id": turn.turn.id })))
                .await
                .unwrap()
                .turn;
            if support::wire_name(&t.status) == "completed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;
    let text = serde_json::to_string(&transcript(&later, &s.session_id).await).unwrap();
    assert!(text.contains("third, with nobody watching"), "{text}");
    // The whole history is still one gap-free sequence.
    let mut all = subscribe(&later, &s.session_id, 0).await;
    let everything = events_until_third_completion(&mut all).await;
    assert_ordered(&everything);
    assert_eq!(everything.first().unwrap().sequence, 1);

    within("close", later.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

async fn events_until_third_completion(
    sub: &mut craft_client::SessionSubscription,
) -> Vec<EventEnvelope> {
    let mut completed = 0;
    support::events_until_matching(sub, "the third turn.completed", |e| {
        if e.event_type == "turn.completed" {
            completed += 1;
        }
        completed == 3
    })
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_repeated_turn_start_with_one_idempotency_key_creates_one_turn() {
    let provider = mock().stream_text("Only once.").build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let other = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "idempotent").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    let key = IdempotencyKey::new("e2e-turn-start-0001").unwrap();
    let request = || -> craft_client::protocol::methods::TurnStartParams {
        params(json!({
            "session_id": s.session_id,
            "input": { "text": "do it once" },
        }))
    };
    let first = client
        .turns()
        .start(request())
        .idempotency_key(key.clone())
        .await
        .expect("first turn.start");
    // The retry: same key, same parameters, even from the same connection.
    let second = client
        .turns()
        .start(request())
        .idempotency_key(key.clone())
        .await
        .expect("repeated turn.start");
    assert_eq!(first.turn.id, second.turn.id);
    assert_eq!(first.input_item.id, second.input_item.id);

    // The same key with different parameters is a conflict, not a new turn.
    let conflicting = client
        .turns()
        .start(params(json!({
            "session_id": s.session_id,
            "input": { "text": "something else" },
        })))
        .idempotency_key(key)
        .await;
    assert!(
        conflicting.is_err(),
        "a reused key with other params must be refused"
    );

    events_until(&mut sub, "turn.completed").await;
    let turns = other
        .turns()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("turn.list");
    assert_eq!(turns.items.len(), 1, "exactly one turn must exist (AC-019)");
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 1, "the model must be asked once");

    within("close", other.close()).await;
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_fork_is_independent_and_leaves_the_original_untouched() {
    let provider = mock()
        .stream_text("Original answer.")
        .stream_text("Answer in the fork.")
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
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "origin").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "original question").await;
    events_until(&mut sub, "turn.completed").await;
    wait_for_status(&client, &s.session_id, "completed").await;
    // The supervisor settles the finished runtime in a later commit that also
    // touches the session row; snapshot only after that, so that the revision
    // comparison below measures the fork alone.
    wait_for_runtime_settled(&client, &s.session_id).await;

    let get = || async {
        client
            .sessions()
            .get(params(json!({ "session_id": s.session_id })))
            .await
            .unwrap()
            .session
    };
    let before = get().await;
    let transcript_before = transcript(&client, &s.session_id).await;

    let fork = client
        .sessions()
        .fork(params(
            json!({ "session_id": s.session_id, "title": "the fork" }),
        ))
        .await
        .expect("session.fork");
    assert_ne!(fork.session.id, s.session_id);
    assert_eq!(fork.source_session_id, s.session_id);
    assert_eq!(fork.session.title, "the fork");

    // The fork runs its own turn.
    let mut fork_sub = subscribe(&client, &fork.session.id, 0).await;
    start_turn(&client, &fork.session.id, "question in the fork").await;
    events_until(&mut fork_sub, "turn.completed").await;
    let fork_text = serde_json::to_string(&transcript(&client, &fork.session.id).await).unwrap();
    assert!(fork_text.contains("Answer in the fork."), "{fork_text}");

    // AC-011: the original did not change.
    let after = get().await;
    assert_eq!(after.id, before.id);
    assert_eq!(after.title, before.title);
    assert_eq!(after.status, before.status);
    assert_eq!(after.last_event_sequence, before.last_event_sequence);
    assert_eq!(after.revision, before.revision);
    assert_eq!(transcript(&client, &s.session_id).await, transcript_before);
    let original_text = serde_json::to_string(&transcript_before).unwrap();
    assert!(!original_text.contains("question in the fork"));

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
