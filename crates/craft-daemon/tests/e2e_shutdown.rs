//! End to end: shutting down with work in progress (CLAUDE.md §8.2, AC-008).
//!
//! * a turn that is running when the daemon shuts down is parked, not
//!   completed, and the next daemon resumes it;
//! * a second shutdown request takes the fast path and still leaves the
//!   directories reusable;
//! * a client that stays subscribed during the shutdown receives the events
//!   that park its turn (`runtime.recovering`) **before** its connection
//!   closes: the server drains, the supervisor parks, the relay flushes, and
//!   only then are connections closed.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_client::SessionEvent;
use craft_provider_testing::server::emulation::{Reply, StreamOptions};
use futures::StreamExt;
use serde_json::json;
use support::{
    connect, events_until, git_repo, mock, params, scenario, start, start_turn, stop, subscribe,
    transcript, wait_for_status, within,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_running_turn_is_parked_by_shutdown_and_resumed_by_the_next_daemon() {
    // The first answer streams for far longer than the test lets it.
    let slow = "This answer will never be finished by the first daemon. ".repeat(40);
    let provider = mock()
        .stream_reply_with(
            Reply::text(&slow),
            StreamOptions::new()
                .chunk_size(4)
                .event_delay(Duration::from_millis(50)),
        )
        .stream_text("Finished by the second daemon.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let config = || support::config(root.path(), &provider.openai_base_url(), vec![]);

    // ---- first daemon: shut down in the middle of the answer ---------------
    let daemon = start(root.path(), config()).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "parked").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let turn = start_turn(&client, &s.session_id, "Take your time.").await;
    events_until(&mut sub, "provider.first_token").await;
    drop(sub);
    within("close", client.close()).await;

    let report = within("shutdown", daemon.shutdown(Duration::from_secs(20))).await;
    assert!(report.clean, "{report:?}");
    let supervisor = report.supervisor.as_ref().expect("the supervisor stopped");
    assert_eq!(supervisor.turns_at_start, 1, "{supervisor:?}");
    assert_eq!(supervisor.leaked_tasks, 0);
    assert!(
        supervisor.runtimes_marked_for_recovery >= 1,
        "{supervisor:?}"
    );
    assert!(!daemon.socket_path().exists());
    assert!(!daemon.pid_file().exists());
    drop(daemon);

    // ---- second daemon: the turn is resumed, not lost and not "completed" --
    let daemon = start(root.path(), config()).await;
    assert!(
        daemon
            .startup_report()
            .resumes_scheduled
            .iter()
            .any(|id| id.to_string() == s.session_id.to_string()),
        "the parked session must be scheduled for resumption: {:?}",
        daemon.startup_report()
    );
    let client = connect(daemon.socket_path()).await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let history = events_until(&mut sub, "turn.completed").await;
    support::assert_ordered(&history);
    let seen = support::types(&history);
    assert_eq!(
        seen.iter().filter(|t| **t == "turn.completed").count(),
        1,
        "the turn completes exactly once, after the restart"
    );
    assert_eq!(
        history
            .last()
            .unwrap()
            .turn_id
            .as_ref()
            .map(ToString::to_string),
        Some(turn.turn.id.to_string()),
        "the SAME turn completes"
    );
    assert!(
        seen.contains(&"runtime.restarted") || seen.contains(&"worker.recovered"),
        "{seen:?}"
    );
    wait_for_status(&client, &s.session_id, "completed").await;

    let text = serde_json::to_string(&transcript(&client, &s.session_id).await).unwrap();
    assert!(text.contains("Take your time."), "{text}");
    assert!(text.contains("Finished by the second daemon."), "{text}");
    // The model was asked again once (a streamed response cannot be resumed).
    assert_eq!(support::chat_requests(&provider).len(), 2);
    let turn_after = client
        .turns()
        .get(params(json!({ "turn_id": turn.turn.id })))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&turn_after.status), "completed");

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_second_shutdown_request_takes_the_fast_path() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let config = || support::config(root.path(), &provider.openai_base_url(), vec![]);
    let daemon = start(root.path(), config()).await;
    let client = connect(daemon.socket_path()).await;

    // Two requests, as two signals would be.
    daemon.request_shutdown();
    daemon.request_shutdown();
    within("the shutdown request", daemon.shutdown_requested()).await;
    let report = within("fast shutdown", daemon.shutdown(Duration::from_secs(20))).await;
    assert!(report.forced, "{report:?}");
    assert!(!report.clean, "a forced shutdown is not reported as clean");
    assert!(
        report.elapsed < Duration::from_secs(8),
        "the fast path must not wait for the deadline: {report:?}"
    );
    // Even the fast path closes storage and removes the lifecycle files.
    assert!(report.storage_closed, "{report:?}");
    assert!(
        report.pid_file_removed && report.socket_removed,
        "{report:?}"
    );
    assert!(!daemon.socket_path().exists());
    assert!(!daemon.pid_file().exists());
    // Shutdown is idempotent.
    let again = daemon.shutdown(Duration::from_secs(1)).await;
    assert_eq!(again.forced, report.forced);
    drop(client);

    // The lock was released and the data is intact: a new daemon starts.
    let next = start(root.path(), config()).await;
    stop(&next).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_subscriber_receives_the_park_events_before_its_connection_closes() {
    let slow = "An answer that the shutdown interrupts. ".repeat(60);
    let provider = mock()
        .stream_reply_with(
            Reply::text(&slow),
            StreamOptions::new()
                .chunk_size(4)
                .event_delay(Duration::from_millis(50)),
        )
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
    let s = scenario(&client, repo.path(), "watched-shutdown").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(&client, &s.session_id, "Take your time.").await;
    events_until(&mut sub, "provider.first_token").await;

    // Shut down while the client is still subscribed, and keep reading.
    let deadline = Duration::from_secs(20);
    let shutting = {
        let daemon = daemon.clone();
        tokio::spawn(async move { daemon.shutdown(deadline).await })
    };
    let mut after: Vec<String> = Vec::new();
    within("the subscription to end", async {
        while let Some(next) = sub.next().await {
            match next {
                Ok(SessionEvent::Event(e)) => after.push(e.event_type),
                Ok(SessionEvent::Stream(_) | SessionEvent::Live { .. }) => {}
                // Connection lost (closed by the server) or ended.
                Ok(_) | Err(_) => break,
            }
        }
    })
    .await;
    let report = within("shutdown", shutting).await.unwrap();

    assert!(
        after.iter().any(|t| t == "runtime.recovering"),
        "the park events must reach the subscriber before the connection closes: {after:?}"
    );
    assert!(
        !after.iter().any(|t| t == "turn.completed"),
        "a shutdown never completes the turn: {after:?}"
    );
    assert!(report.clean, "{report:?}");
    let server = report.server.as_ref().expect("the server was closed");
    assert!(server.subscriptions_flushed, "{server:?}");
    assert!(report.elapsed < deadline, "{report:?}");
    let supervisor = report.supervisor.as_ref().expect("the supervisor stopped");
    assert!(
        supervisor.runtimes_marked_for_recovery >= 1,
        "{supervisor:?}"
    );

    drop(sub);
    drop(client);
    provider.shutdown().await;
}
