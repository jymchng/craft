//! End to end through the SDK: the agent-hub capabilities on a real daemon
//! (SQLite store, outbox relay, worker, mocked provider).
//!
//! Two sessions run in one workspace; one parks on an approval. A client
//! watching the daemon-wide feed sees the request and the attention change
//! without polling, finds the approval with `permission.list` **without** a
//! session, and a *second* client approves it; the attention clears, the
//! session completes, and `session.mark_seen` settles it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_client::protocol::dto::{Attention, FeedEntry};
use craft_client::protocol::ids::SessionId;
use craft_client::{Client, FeedStreamItem};
use craft_config::PermissionPolicy;
use craft_provider_testing::server::emulation::ToolCall;
use futures::StreamExt;
use futures::stream::BoxStream;
use serde_json::json;
use support::{
    connect, git_repo, mock, params, rule, scenario, start, start_turn, stop, wait_for_status,
    within,
};

const MARK_SCRIPT: &str = "#!/bin/sh\necho ran >> marker.txt\n";

/// Feed entries until one matches `pred`, checking contiguous coverage.
async fn feed_until(
    feed: &mut BoxStream<'static, FeedStreamItem>,
    cursor: &mut u64,
    what: &str,
    pred: impl Fn(&FeedEntry) -> bool,
) -> Vec<FeedEntry> {
    let mut seen = Vec::new();
    let found = tokio::time::timeout(Duration::from_secs(30), async {
        while let Some(item) = feed.next().await {
            let FeedStreamItem::Batch(batch) = item else {
                panic!("the test listener must not lag");
            };
            assert_eq!(batch.after_feed_sequence, *cursor, "contiguous coverage");
            *cursor = batch.through_feed_sequence;
            for e in batch.entries {
                let hit = pred(&e);
                seen.push(e);
                if hit {
                    return true;
                }
            }
        }
        false
    })
    .await
    .unwrap_or(false);
    assert!(found, "feed never showed {what}; saw {seen:#?}");
    seen
}

async fn attention_of(client: &Client, session: &SessionId) -> Option<Attention> {
    let got = client
        .sessions()
        .get(params(json!({ "session_id": session })))
        .await
        .expect("session.get");
    got.session.attention
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_feed_shows_an_approval_and_another_client_clears_it() {
    let provider = mock()
        // Session A, turn 1: ask to run a command (policy: ask).
        .stream_tool_calls([ToolCall::new("call_shell", "shell_run")
            .arguments(json!({ "argv": ["sh", "mark.sh"] }))])
        // Session B: a plain answer while A waits.
        .stream_text("B is done.")
        // Session A after the approval.
        .stream_text("The script ran.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("mark.sh", MARK_SCRIPT)]);
    let daemon = start(
        root.path(),
        support::config(
            root.path(),
            &provider.openai_base_url(),
            vec![rule("shell_run", PermissionPolicy::Ask)],
        ),
    )
    .await;
    let watcher = connect(daemon.socket_path()).await;
    let mut feed = watcher.feed_notifications();

    let a = scenario(&watcher, repo.path(), "approval").await;
    let b = watcher
        .sessions()
        .create(params(json!({
            "project_id": a.project_id,
            "workspace_id": a.workspace_id,
        })))
        .await
        .expect("session.create")
        .session;
    assert_eq!(
        b.title_source.map(|t| t.as_str()),
        Some("placeholder"),
        "no title given"
    );

    // Subscribe to the whole retained feed, scoped to this repository.
    let sub = watcher
        .feed()
        .subscribe(params(json!({
            "after_feed_sequence": 0,
            "filter": { "workspace_path_prefix": repo.path().to_str().unwrap() },
        })))
        .await
        .expect("feed.subscribe");
    let mut cursor = sub.after_feed_sequence;
    feed_until(&mut feed, &mut cursor, "both sessions created", |e| {
        e.session_id.as_ref() == Some(&b.id) && e.kind.as_str() == "session_created"
    })
    .await;

    // A parks on an approval; the feed says so without any polling.
    start_turn(&watcher, &a.session_id, "Run the marker script.").await;
    let seen = feed_until(&mut feed, &mut cursor, "A waiting for approval", |e| {
        e.session_id.as_ref() == Some(&a.session_id)
            && e.kind.as_str() == "session_status"
            && e.attention == Some(Attention::NeedsApproval)
    })
    .await;
    assert!(
        seen.iter()
            .any(|e| e.kind.as_str() == "permission_requested"
                && e.session_id.as_ref() == Some(&a.session_id)),
        "{seen:#?}"
    );
    wait_for_status(&watcher, &a.session_id, "waiting_for_approval").await;
    assert_eq!(
        attention_of(&watcher, &a.session_id).await,
        Some(Attention::NeedsApproval)
    );

    // B runs to completion meanwhile; its first message names it.
    start_turn(&watcher, &b.id, "summarize the release notes for me").await;
    wait_for_status(&watcher, &b.id, "completed").await;
    feed_until(&mut feed, &mut cursor, "B's suggested title", |e| {
        e.session_id.as_ref() == Some(&b.id) && e.kind.as_str() == "session_updated"
    })
    .await;
    let b_now = watcher
        .sessions()
        .get(params(json!({ "session_id": b.id })))
        .await
        .unwrap()
        .session;
    assert_eq!(b_now.title, "Summarize the release notes for me");
    assert_eq!(b_now.title_source.map(|t| t.as_str()), Some("suggested"));
    assert_eq!(b_now.attention, Some(Attention::CompletedUnseen));
    assert!(b_now.usage.is_some_and(|u| u.turns == 1));
    assert_eq!(
        b_now.activity.as_ref().map(|a| a.text.as_str()),
        Some("done")
    );

    // A second client finds the approval without naming a session.
    let approver = connect(daemon.socket_path()).await;
    let pending = approver
        .permissions()
        .list(params(json!({})))
        .await
        .expect("permission.list without session_id");
    assert_eq!(pending.items.len(), 1, "{:?}", pending.items);
    assert_eq!(pending.items[0].session_id, a.session_id);
    let decision = approver
        .permissions()
        .approve(params(json!({ "approval_id": pending.items[0].id })))
        .await
        .expect("permission.approve");
    assert!(decision.applied);

    // The watcher's feed shows the decision; the attention clears.
    feed_until(&mut feed, &mut cursor, "the decision", |e| {
        e.session_id.as_ref() == Some(&a.session_id)
            && e.kind.as_str() == "permission_decided"
            && e.outcome.as_deref() == Some("approved")
    })
    .await;
    wait_for_status(&watcher, &a.session_id, "completed").await;
    feed_until(&mut feed, &mut cursor, "A completed", |e| {
        e.session_id.as_ref() == Some(&a.session_id)
            && e.kind.as_str() == "session_status"
            && e.status.is_some_and(|s| s.as_str() == "completed")
    })
    .await;
    assert_eq!(
        attention_of(&watcher, &a.session_id).await,
        Some(Attention::CompletedUnseen)
    );
    let cleared = approver
        .permissions()
        .list(params(json!({})))
        .await
        .unwrap();
    assert!(cleared.items.is_empty());

    // Seeing it settles the attention, for this principal, in every client.
    let seen = watcher
        .sessions()
        .mark_seen(params(json!({ "session_id": a.session_id })))
        .await
        .expect("session.mark_seen");
    assert_eq!(seen.attention, Attention::None);
    feed_until(&mut feed, &mut cursor, "the attention entry", |e| {
        e.kind.as_str() == "attention" && e.session_id.as_ref() == Some(&a.session_id)
    })
    .await;
    assert_eq!(
        attention_of(&approver, &a.session_id).await,
        Some(Attention::None)
    );

    // Preferences are shared by both clients of the principal.
    approver
        .hub()
        .preferences_set(params(json!({
            "preferences": { "pinned": [a.session_id] },
            "expected_revision": 0,
        })))
        .await
        .expect("hub.preferences.set");
    let prefs = watcher.hub().preferences_get().await.unwrap();
    assert_eq!(prefs.revision, 1);
    assert_eq!(prefs.preferences.pinned, vec![a.session_id.clone()]);

    within("close", approver.close()).await;
    within("close", watcher.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}
