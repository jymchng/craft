//! End to end: managed processes through the protocol (PRD 01 §7.6).
//!
//! `process.start` / `process.stop` reach the daemon's `ProcessManager`
//! through `ManagedProcessControl`; the lifecycle is persisted by the process
//! event recorder and shows up as `process.*` events and in `process.list`.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod support;

use std::time::Duration;

use craft_provider_testing::server::emulation::{Reply, StreamOptions};
use serde_json::json;
use support::{
    connect, events_until, git_repo, mock, params, scenario, start, start_turn, stop, subscribe,
    within,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_managed_process_is_started_listed_and_stopped_through_the_protocol() {
    // A turn that runs for a few seconds, so that the session has a runtime
    // for the process to belong to.
    let slow = "Working on it while a process runs in the background. ".repeat(6);
    let provider = mock()
        .stream_reply_with(
            Reply::text(&slow),
            StreamOptions::new()
                .chunk_size(4)
                .event_delay(Duration::from_millis(40)),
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
    let s = scenario(&client, repo.path(), "processes").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    // Without a runtime there is nothing a process could belong to.
    let too_early = client
        .processes()
        .start(params(json!({
            "session_id": s.session_id,
            "command": "sleep",
            "arguments": ["30"],
        })))
        .await;
    assert!(
        too_early.is_err(),
        "a session without a runtime cannot own a process"
    );

    start_turn(&client, &s.session_id, "Do something slow.").await;
    events_until(&mut sub, "provider.first_token").await;

    let started = client
        .processes()
        .start(params(json!({
            "session_id": s.session_id,
            "command": "sleep",
            "arguments": ["30"],
        })))
        .await
        .expect("process.start")
        .process;
    assert_eq!(support::wire_name(&started.status), "running");
    assert!(started.pid.is_some(), "a running process has a pid");
    assert_eq!(started.session_id, s.session_id);
    let cwd = started
        .working_directory
        .clone()
        .expect("a working directory");
    assert_eq!(
        std::fs::canonicalize(&cwd).unwrap(),
        std::fs::canonicalize(repo.path()).unwrap(),
        "the process runs in the session's workspace"
    );

    // The working directory cannot leave the workspace.
    for outside in ["/", "/tmp", "relative/dir"] {
        let refused = client
            .processes()
            .start(params(json!({
                "session_id": s.session_id,
                "command": "sleep",
                "arguments": ["30"],
                "working_directory": outside,
            })))
            .await;
        assert!(
            refused.is_err(),
            "working directory `{outside}` must be refused"
        );
    }

    let listed = client
        .processes()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("process.list");
    assert!(listed.items.iter().any(|p| p.id == started.id));
    let got = client
        .processes()
        .get(params(json!({ "process_id": started.id })))
        .await
        .expect("process.get")
        .process;
    assert_eq!(got.pid, started.pid);

    let stopped = client
        .processes()
        .stop(params(json!({ "process_id": started.id, "force": true })))
        .await
        .expect("process.stop")
        .process;
    assert_ne!(support::wire_name(&stopped.status), "running");
    // The OS process is really gone.
    let pid = started.pid.unwrap();
    within("the process to disappear", async {
        while std::path::Path::new(&format!("/proc/{pid}")).exists()
            && std::fs::read_to_string(format!("/proc/{pid}/stat"))
                .is_ok_and(|s| !s.contains(") Z "))
        {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;

    // The lifecycle is durable: events on the session, a terminal record. The
    // recorder appends them asynchronously, independently of the turn (which
    // may finish before or after), so wait for the terminal event itself.
    let events = support::events_until_matching(&mut sub, "a terminal process event", |e| {
        matches!(
            e.event_type.as_str(),
            "process.terminated" | "process.exited" | "process.failed"
        )
    })
    .await;
    let seen = support::types(&events);
    assert!(seen.contains(&"process.started"), "{seen:?}");
    within("the terminal process record", async {
        loop {
            let record = client
                .processes()
                .get(params(json!({ "process_id": started.id })))
                .await
                .unwrap()
                .process;
            if support::wire_name(&record.status) != "running" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;

    // Let the turn finish so that the daemon is idle when it stops.
    support::wait_for_status(&client, &s.session_id, "completed").await;
    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
