//! End to end: failure isolation (CLAUDE.md §8.3).
//!
//! A panic inside one session's turn must fail that turn and nothing else:
//! the daemon keeps serving, other sessions run, and the panicking session
//! itself stays usable.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use craft_application::ports::WorkerGateway;
use craft_config::CraftPaths;
use craft_daemon::{Daemon, Listen};
use craft_runtime::seam::{TurnAssignment, TurnEnd, TurnRunner};
use support::{
    connect, events_until, git_repo, mock, scenario, start_turn, stop, subscribe, transcript,
    wait_for_status, within,
};
use tokio_util::sync::CancellationToken;

/// Panics on the first turn it is given, then behaves.
#[derive(Debug)]
struct PanicOnce {
    inner: Arc<dyn TurnRunner>,
    armed: AtomicBool,
}

#[async_trait]
impl TurnRunner for PanicOnce {
    async fn run(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
    ) -> TurnEnd {
        assert!(
            !self.armed.swap(false, Ordering::SeqCst),
            "injected panic in a turn task"
        );
        self.inner.run(assignment, gateway, cancel).await
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panicking_turn_fails_alone_and_the_daemon_keeps_serving() {
    let provider = mock()
        .stream_text("Unaffected session answers.")
        .stream_text("The once-panicking session answers too.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo_a = git_repo(&[]);
    let repo_b = git_repo(&[]);
    let daemon = Daemon::builder(
        support::config(root.path(), &provider.openai_base_url(), vec![]),
        CraftPaths::rooted(root.path()),
    )
    .listen(Listen::Disabled)
    .runner_decorator(Arc::new(|inner| {
        Arc::new(PanicOnce {
            inner,
            armed: AtomicBool::new(true),
        })
    }))
    .build()
    .await
    .unwrap()
    .start()
    .await
    .unwrap();

    let client = connect(daemon.socket_path()).await;
    let doomed = scenario(&client, repo_a.path(), "doomed").await;
    let healthy = scenario(&client, repo_b.path(), "healthy").await;

    // The first turn panics inside the worker's turn task.
    let mut doomed_sub = subscribe(&client, &doomed.session_id, 0).await;
    let panicked = start_turn(&client, &doomed.session_id, "boom").await;
    events_until(&mut doomed_sub, "turn.failed").await;
    let failed = client
        .turns()
        .get(support::params(
            serde_json::json!({ "turn_id": panicked.turn.id }),
        ))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&failed.status), "failed");
    let failure =
        serde_json::to_string(&failed.error.expect("a failed turn reports its error")).unwrap();
    assert!(failure.contains("panic"), "{failure}");
    assert!(
        !failure.contains("injected panic"),
        "the panic message must not be persisted: {failure}"
    );
    assert_eq!(support::chat_requests(&provider).len(), 0);

    // Another session is unaffected: the daemon, the supervisor and the
    // worker are all still alive.
    let mut healthy_sub = subscribe(&client, &healthy.session_id, 0).await;
    start_turn(&client, &healthy.session_id, "still there?").await;
    events_until(&mut healthy_sub, "turn.completed").await;
    let text = serde_json::to_string(&transcript(&client, &healthy.session_id).await).unwrap();
    assert!(text.contains("Unaffected session answers."), "{text}");

    // The session whose turn panicked takes a new turn.
    wait_for_status(&client, &doomed.session_id, "failed").await;
    let resumed = client
        .sessions()
        .resume(support::params(
            serde_json::json!({ "session_id": doomed.session_id }),
        ))
        .await;
    // Whether a failed session must be resumed first is the session state
    // machine's business; either way a later turn must be possible.
    drop(resumed);
    let retry = client
        .turns()
        .start(support::params(serde_json::json!({
            "session_id": doomed.session_id,
            "input": { "text": "again, please" },
        })))
        .await
        .expect("a session whose turn panicked accepts a new turn");
    assert_ne!(retry.turn.id, panicked.turn.id);
    events_until(&mut doomed_sub, "turn.completed").await;

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
