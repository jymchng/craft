//! End to end: checkpoints and rewind (ADR 0021) through the SDK.
//!
//! * a scripted model edits files across two turns; `session.rewind` to turn
//!   1 restores the exact pre-turn-2 bytes, after a daemon restart;
//! * the snapshot store, the checkpoint listing and `files.changed` survive
//!   the restart;
//! * a conversation rewind forks the session and the fork's model context
//!   ends at the fork point;
//! * a file changed outside Craft is a conflict until forced;
//! * a rewind while a turn is active is refused; a shell turn is flagged.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use craft_client::Client;
use craft_client::protocol::ids::SessionId;
use craft_client::protocol::methods::{
    FileRestoreStatus, FilesChangedResult, SessionCheckpointsListResult, SessionRewindResult,
};
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use serde_json::json;
use support::{
    connect, events_until, git_repo, mock, params, rule, scenario, start, start_turn, stop,
    subscribe, types, wait_for_status, within,
};

fn write(id: &str, path: &str, content: &str) -> ToolCall {
    ToolCall::new(id, "fs_write").arguments(json!({ "path": path, "content": content }))
}

fn rules() -> Vec<craft_config::PermissionRuleConfig> {
    vec![
        rule("fs_write", PermissionPolicy::Allow),
        rule("shell_run", PermissionPolicy::Ask),
    ]
}

async fn rewind(
    client: &Client,
    session: &SessionId,
    turn: &str,
    mode: &str,
    force: bool,
) -> SessionRewindResult {
    client
        .sessions()
        .rewind(params(json!({
            "session_id": session,
            "to_turn_id": turn,
            "mode": mode,
            "force": force,
        })))
        .await
        .expect("session.rewind")
}

async fn checkpoints(client: &Client, session: &SessionId) -> SessionCheckpointsListResult {
    client
        .sessions()
        .checkpoints_list(params(json!({ "session_id": session })))
        .await
        .expect("session.checkpoints.list")
}

fn read(dir: &std::path::Path, rel: &str) -> Option<String> {
    std::fs::read_to_string(dir.join(rel)).ok()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn rewinding_code_restores_the_pre_turn_two_state_after_a_restart() {
    let provider = mock()
        // turn 1
        .stream_tool_calls([write("c1", "notes.txt", "one\n")])
        .stream_text("Wrote one.")
        // turn 2
        .stream_tool_calls([
            write("c2", "notes.txt", "two\n"),
            write("c3", "sub/extra.txt", "extra\n"),
        ])
        .stream_text("Wrote two.")
        // first turn of the conversation fork
        .stream_text("Back at one.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("notes.txt", "zero\n")]);
    let config = support::config(root.path(), &provider.openai_base_url(), rules());
    let daemon = start(root.path(), config.clone()).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "rewind").await;

    let t1 = start_turn(&client, &s.session_id, "first prompt: write one").await;
    wait_for_status(&client, &s.session_id, "completed").await;
    let t2 = start_turn(&client, &s.session_id, "second prompt: write two").await;
    wait_for_status(&client, &s.session_id, "completed").await;
    assert_eq!(read(repo.path(), "notes.txt").as_deref(), Some("two\n"));
    assert_eq!(
        read(repo.path(), "sub/extra.txt").as_deref(),
        Some("extra\n")
    );
    let t1 = t1.turn.id.to_string();
    let t2 = t2.turn.id.to_string();

    within("close", client.close()).await;
    stop(&daemon).await;

    // ---- after a restart: snapshots persisted, rewind works ---------------
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;

    let list = checkpoints(&client, &s.session_id).await;
    assert_eq!(list.items.len(), 2);
    assert_eq!(list.items[0].turn_id.to_string(), t1);
    assert_eq!(list.items[0].files_changed, 1);
    assert_eq!(list.items[1].files_changed, 2);
    assert_eq!(list.items[1].files_created, 1);
    assert!(
        list.items[0]
            .prompt
            .as_deref()
            .unwrap()
            .contains("first prompt")
    );
    let changed: FilesChangedResult = client
        .files()
        .changed(params(json!({ "session_id": s.session_id, "turn_id": t2 })))
        .await
        .expect("files.changed");
    let paths: Vec<&str> = changed.files.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(paths, vec!["notes.txt", "sub/extra.txt"]);

    // A dry run changes nothing.
    let dry: SessionRewindResult = client
        .sessions()
        .rewind(params(json!({
            "session_id": s.session_id, "to_turn_id": t1, "mode": "code", "dry_run": true,
        })))
        .await
        .unwrap();
    assert!(!dry.applied);
    assert_eq!(read(repo.path(), "notes.txt").as_deref(), Some("two\n"));

    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let out = rewind(&client, &s.session_id, &t1, "code", false).await;
    assert!(out.applied, "{out:?}");
    assert_eq!(out.conflicts, 0);
    assert_eq!(read(repo.path(), "notes.txt").as_deref(), Some("one\n"));
    assert_eq!(
        read(repo.path(), "sub/extra.txt"),
        None,
        "created file removed"
    );
    let events = events_until(&mut sub, "files.restored").await;
    let seen = types(&events);
    assert!(seen.contains(&"session.rewound"), "{seen:?}");
    // The user's repository metadata is untouched by snapshots.
    assert!(repo.path().join(".git").is_dir());
    assert!(!root.path().join("data").join(".git").exists());

    // ---- conversation rewind: a fork whose context ends at turn 1 ---------
    let out = rewind(&client, &s.session_id, &t1, "conversation", false).await;
    assert!(out.applied);
    let fork = out.forked_session_id.expect("fork");
    assert_eq!(read(repo.path(), "notes.txt").as_deref(), Some("one\n"));
    start_turn(&client, &fork, "third prompt in the fork").await;
    wait_for_status(&client, &fork, "completed").await;
    let chats = support::chat_requests(&provider);
    let last = chats.last().unwrap()["messages"].to_string();
    assert!(last.contains("first prompt"), "{last}");
    assert!(!last.contains("second prompt"), "{last}");
    assert!(last.contains("third prompt"), "{last}");

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn conflicts_refuse_until_forced_and_running_turns_refuse() {
    let provider = mock()
        .stream_tool_calls([write("c1", "a.txt", "craft\n")])
        .stream_text("Done.")
        .stream_tool_calls([
            ToolCall::new("call_shell", "shell_run").arguments(json!({ "argv": ["true"] }))
        ])
        .stream_text("Ran it.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("a.txt", "original\n")]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), rules()),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "conflict").await;

    let t1 = start_turn(&client, &s.session_id, "edit a").await;
    wait_for_status(&client, &s.session_id, "completed").await;
    let t1 = t1.turn.id.to_string();
    assert_eq!(read(repo.path(), "a.txt").as_deref(), Some("craft\n"));

    // Someone edits the file by hand.
    std::fs::write(repo.path().join("a.txt"), "by hand\n").unwrap();
    let mut before = client
        .sessions()
        .rewind(params(json!({
            "session_id": s.session_id, "to_turn_id": t1, "mode": "code", "boundary": "before",
        })))
        .await
        .unwrap();
    assert!(!before.applied);
    assert_eq!(before.conflicts, 1);
    assert_eq!(before.files.remove(0).status, FileRestoreStatus::Conflict);
    assert_eq!(read(repo.path(), "a.txt").as_deref(), Some("by hand\n"));
    let forced = client
        .sessions()
        .rewind(params(json!({
            "session_id": s.session_id, "to_turn_id": t1, "mode": "code",
            "boundary": "before", "force": true,
        })))
        .await
        .unwrap();
    assert!(forced.applied);
    assert_eq!(forced.prompt.as_deref(), Some("edit a"));
    assert_eq!(read(repo.path(), "a.txt").as_deref(), Some("original\n"));

    // A turn parked on an approval is active: rewinding is refused.
    let t2 = start_turn(&client, &s.session_id, "run a command").await;
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    let refused = client
        .sessions()
        .rewind(params(json!({
            "session_id": s.session_id, "to_turn_id": t1, "mode": "code",
        })))
        .await;
    assert!(
        refused.is_err(),
        "rewind during an active turn: {refused:?}"
    );

    // Approve; the shell turn is flagged in the checkpoint listing.
    let pending = client
        .permissions()
        .list(params(
            json!({ "session_id": s.session_id, "status": ["pending"] }),
        ))
        .await
        .unwrap();
    let id = serde_json::to_value(&pending.items[0]).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    client
        .permissions()
        .approve(params(json!({ "approval_id": id })))
        .await
        .unwrap();
    wait_for_status(&client, &s.session_id, "completed").await;
    let list = checkpoints(&client, &s.session_id).await;
    let shell = list.items.iter().find(|c| c.turn_id == t2.turn.id).unwrap();
    assert!(shell.shell_caveat);
    assert!(!list.items[0].shell_caveat);

    within("close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
