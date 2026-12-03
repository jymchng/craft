//! End to end: agentic memory (WP12 T3) through the SDK against a real
//! daemon on SQLite.
//!
//! * save, list, update, delete and restore through `craft-client`;
//! * the change feed: a client that saved its cursor before a daemon restart
//!   resumes after it with no gap, and a forged cursor names `resync_from`;
//! * entries, revisions and the feed survive the restart;
//! * a session write is a metadata-only `memory.saved` session event;
//! * secrets are refused by the daemon's redactor-backed check.

#![allow(clippy::unwrap_used, clippy::expect_used)]
#![cfg(unix)]

mod support;

use craft_client::protocol::methods as m;
use serde_json::json;
use support::{connect, git_repo, mock, params, scenario, start, stop, within};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn memory_lifecycle_and_change_feed_survive_a_restart() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "demo\n")]);
    let config = support::config(root.path(), &provider.openai_base_url(), vec![]);

    // ---- first daemon -------------------------------------------------------
    let daemon = start(root.path(), config.clone()).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "memory").await;
    let project = s.project_id.clone();

    let start_feed: m::MemoryChangesResult = client
        .memory()
        .changes(params(json!({ "project_id": project, "since": 0 })))
        .await
        .expect("memory.changes");
    let cursor = start_feed.next_since;

    let saved: m::MemorySaveResult = client
        .memory()
        .save(params(json!({
            "session_id": s.session_id,
            "name": "build-command",
            "type": "project",
            "description": "Canary build command",
            "body": "Run `make probe-7731` before pushing.",
        })))
        .await
        .expect("memory.save");
    let id = saved.memory.summary.memory_id.to_string();
    assert_eq!(saved.memory.summary.revision, 1);

    let listed: m::MemoryListResult = client
        .memory()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("memory.list");
    assert_eq!(listed.items.len(), 1);
    assert_eq!(listed.items[0].name, "build-command");

    let updated: m::MemoryResult = client
        .memory()
        .update(params(json!({
            "project_id": project,
            "memory_id": id,
            "expected_revision": 1,
            "str_replace": { "old": "probe-7731", "new": "probe-7732" },
        })))
        .await
        .expect("memory.update");
    assert_eq!(updated.memory.summary.revision, 2);

    let deleted: m::MemoryResult = client
        .memory()
        .delete(params(json!({ "project_id": project, "memory_id": id })))
        .await
        .expect("memory.delete");
    assert_eq!(deleted.memory.summary.revision, 3);

    // A secret is refused, never stored.
    let secret = format!("key {}{}", concat!("gh", "p_"), "d".repeat(36));
    let refused = client
        .memory()
        .save(params::<m::MemorySaveParams>(json!({
            "project_id": project, "name": "creds", "type": "reference",
            "description": "Deploy credentials", "body": secret,
        })))
        .await;
    assert!(refused.is_err());

    // The session write is a metadata-only session event.
    let replay = client
        .events()
        .replay(params(
            json!({ "session_id": s.session_id, "after_sequence": 0, "limit": 500 }),
        ))
        .await
        .expect("event.replay");
    let ev = replay
        .events
        .iter()
        .find(|e| e.event_type == "memory.saved")
        .expect("memory.saved recorded");
    let text = serde_json::to_string(ev).unwrap();
    assert!(!text.contains("probe-7731"), "{text}");

    within("close", client.close()).await;
    stop(&daemon).await;

    // ---- after a restart ----------------------------------------------------
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;

    let restored: m::MemoryResult = client
        .memory()
        .restore(params(json!({
            "project_id": project,
            "name": "build-command",
            "from_revision": 2,
        })))
        .await
        .expect("memory.restore after a restart");
    assert_eq!(restored.memory.summary.revision, 4);
    assert!(restored.memory.body.contains("probe-7732"));

    let revisions: m::MemoryRevisionsResult = client
        .memory()
        .revisions(params(json!({ "project_id": project, "memory_id": id })))
        .await
        .expect("memory.revisions");
    assert_eq!(revisions.items.len(), 4);

    // The cursor saved before the restart resumes with no gap.
    let feed: m::MemoryChangesResult = client
        .memory()
        .changes(params(json!({ "project_id": project, "since": cursor })))
        .await
        .expect("memory.changes after a restart");
    let kinds: Vec<String> = feed
        .changes
        .iter()
        .map(|c| c.kind.as_str().to_owned())
        .collect();
    assert_eq!(kinds, ["created", "updated", "deleted", "restored"]);
    assert!(feed.changes.iter().all(|c| c.memory_id.to_string() == id));
    let seqs: Vec<u64> = feed.changes.iter().map(|c| c.seq).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");

    // A cursor ahead of the head is answered with resync_from.
    let err = client
        .memory()
        .changes(params::<m::MemoryChangesParams>(json!({
            "project_id": project, "since": feed.head + 1000,
        })))
        .await
        .expect_err("a forged cursor is refused");
    let text = format!("{err:?}");
    assert!(text.contains("resync_from"), "{text}");

    within("close", client.close()).await;
    stop(&daemon).await;
}
