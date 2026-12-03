//! Smoke tests of the fake server's agent-hub mode through the SDK's typed
//! API: the feed (subscribe replay then live, replay pages, cursor errors,
//! workspace filter, resync), attention and `session.mark_seen`, and the hub
//! preferences compare-and-set. They validate the fake itself so the TUI hub
//! tests can rely on it.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::time::Duration;

use craft_client::{Client, FeedStreamItem};
use craft_protocol::dto::{Attention, FeedEntryKind, HubGroupMode, HubPreferences};
use craft_protocol::error::ErrorKind;
use craft_protocol::events::{FeedBatch, SubscriptionPhase};
use craft_protocol::methods::{
    FeedFilter, FeedReplayParams, FeedSubscribeParams, FeedUnsubscribeParams,
    HubPreferencesSetParams, SessionListParams, SessionMarkSeenParams,
};
use futures::StreamExt;
use futures::stream::BoxStream;
use support::{FakeServer, HUB_METHODS};

const WAIT: Duration = Duration::from_secs(5);

async fn next_batch(stream: &mut BoxStream<'static, FeedStreamItem>) -> FeedBatch {
    match tokio::time::timeout(WAIT, stream.next()).await {
        Ok(Some(FeedStreamItem::Batch(batch))) => batch,
        other => panic!("expected a feed batch, got {other:?}"),
    }
}

fn kinds(batch: &FeedBatch) -> Vec<FeedEntryKind> {
    batch.entries.iter().map(|e| e.kind).collect()
}

async fn connect(server: &FakeServer) -> Client {
    server.client().await
}

#[tokio::test]
async fn hub_off_keeps_the_methods_unknown() {
    let server = FakeServer::full();
    let session = server.add_session("Plain", "running");
    let client = connect(&server).await;
    let methods = client.server_info().server.methods.clone();
    assert!(HUB_METHODS.iter().all(|m| !methods.iter().any(|n| n == m)));
    let error = client
        .feed()
        .replay(FeedReplayParams::default())
        .await
        .unwrap_err();
    assert_eq!(
        error.rpc_error().map(|e| e.code),
        Some(craft_protocol::error::ErrorCode::MethodNotFound)
    );
    let listed = client
        .sessions()
        .list(SessionListParams::default())
        .await
        .unwrap();
    let only = listed
        .items
        .iter()
        .find(|s| s.id.as_str() == session)
        .unwrap();
    assert!(only.attention.is_none() && only.title_source.is_none());
    assert_eq!(server.feed_head(), 0);
}

#[tokio::test]
async fn feed_subscribe_replays_then_goes_live() {
    let server = FakeServer::with_hub();
    let session = server.add_session("Fix the build", "running");
    let client = connect(&server).await;
    let methods = client.server_info().server.methods.clone();
    assert!(HUB_METHODS.iter().all(|m| methods.iter().any(|n| n == m)));
    let mut feed = client.feed_notifications();
    let subscribed = client
        .feed()
        .subscribe(FeedSubscribeParams {
            after_feed_sequence: Some(0),
            filter: FeedFilter::default(),
        })
        .await
        .unwrap();
    assert_eq!(subscribed.replayed_through, 1);
    let replay = next_batch(&mut feed).await;
    assert_eq!(replay.phase, SubscriptionPhase::Replay);
    assert_eq!(kinds(&replay), [FeedEntryKind::SessionCreated]);
    let marker = next_batch(&mut feed).await;
    assert_eq!(marker.phase, SubscriptionPhase::Live);
    assert!(marker.entries.is_empty());
    assert_eq!(server.feed_subscribers(), 1);

    let approval = server.request_approval(&session, "rm -rf target", None);
    let requested = next_batch(&mut feed).await;
    assert_eq!(requested.after_feed_sequence, 1);
    assert_eq!(requested.through_feed_sequence, 2);
    let entry = &requested.entries[0];
    assert_eq!(entry.kind, FeedEntryKind::PermissionRequested);
    assert_eq!(entry.approval_id.as_ref().unwrap().as_str(), approval);
    assert_eq!(entry.attention, Some(Attention::NeedsApproval));
    let status = next_batch(&mut feed).await;
    assert_eq!(status.entries[0].kind, FeedEntryKind::SessionStatus);
    assert_eq!(status.after_feed_sequence, 2);

    // Approve elsewhere, then complete: unseen until marked seen.
    server.decide_elsewhere(&session, true, "usr_other");
    let started = client.feed().replay(FeedReplayParams::default()).await;
    assert_eq!(started.unwrap().head_feed_sequence, server.feed_head());
    server.set_status(&session, "completed");
    assert_eq!(server.attention(&session), "completed_unseen");
    let seen = client
        .sessions()
        .mark_seen(SessionMarkSeenParams {
            session_id: session.parse().unwrap(),
            sequence: None,
        })
        .await
        .unwrap();
    assert_eq!(seen.attention, Attention::None);
    assert_eq!(seen.seen_sequence, server.head(&session));
    assert_eq!(server.seen(&session), server.head(&session));
    let ahead = client
        .sessions()
        .mark_seen(SessionMarkSeenParams {
            session_id: session.parse().unwrap(),
            sequence: Some(999),
        })
        .await
        .unwrap_err();
    assert_eq!(ahead.kind(), Some(ErrorKind::Validation));

    // Drain until the attention entry arrives.
    loop {
        let batch = next_batch(&mut feed).await;
        if batch
            .entries
            .iter()
            .any(|e| e.kind == FeedEntryKind::Attention)
        {
            assert_eq!(batch.through_feed_sequence, server.feed_head());
            break;
        }
    }

    server.resync_feed_subscribers();
    assert_eq!(server.feed_subscribers(), 0);
}

#[tokio::test]
async fn feed_replay_pages_filters_and_expires() {
    let server = FakeServer::with_hub();
    let repo = server.add_workspace("repo", "/work/repo", None);
    let other = server.add_workspace("other", "/work/repository", None);
    let inside = server.add_session("Inside", "running");
    let outside = server.add_session("Outside", "running");
    server.set_workspace(&inside, &repo);
    server.set_workspace(&outside, &other);
    server.set_activity(&inside, "tool", "cargo test");
    server.set_prefs_elsewhere(serde_json::json!({"pinned": [inside], "group_mode": "workspace"}));
    let client = connect(&server).await;

    let filter = FeedFilter {
        workspace_path_prefix: Some("/work/repo/".to_owned()),
        ..FeedFilter::default()
    };
    let page = client
        .feed()
        .replay(FeedReplayParams {
            after_feed_sequence: None,
            limit: None,
            filter: filter.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        page.entries.iter().map(|e| e.kind).collect::<Vec<_>>(),
        [
            FeedEntryKind::SessionCreated,
            FeedEntryKind::Activity,
            FeedEntryKind::Preferences
        ]
    );
    assert_eq!(page.through_feed_sequence, 4);
    assert!(!page.has_more);

    let first = client
        .feed()
        .replay(FeedReplayParams {
            after_feed_sequence: Some(0),
            limit: Some(1),
            filter: FeedFilter::default(),
        })
        .await
        .unwrap();
    assert_eq!(first.through_feed_sequence, 1);
    assert!(first.has_more);

    let invalid = client
        .feed()
        .subscribe(FeedSubscribeParams {
            after_feed_sequence: Some(99),
            filter: FeedFilter::default(),
        })
        .await
        .unwrap_err();
    assert_eq!(invalid.kind(), Some(ErrorKind::CursorInvalid));

    server.expire_feed();
    let expired = client
        .feed()
        .replay(FeedReplayParams {
            after_feed_sequence: Some(1),
            limit: None,
            filter: FeedFilter::default(),
        })
        .await
        .unwrap_err();
    assert_eq!(expired.kind(), Some(ErrorKind::CursorExpired));

    // Live from the head after an expiry, then unsubscribe.
    let live = client
        .feed()
        .subscribe(FeedSubscribeParams::default())
        .await
        .unwrap();
    assert_eq!(live.after_feed_sequence, 4);
    let gone = client
        .feed()
        .unsubscribe(FeedUnsubscribeParams {
            subscription_id: live.subscription_id,
        })
        .await
        .unwrap();
    assert!(gone.unsubscribed);
    assert_eq!(server.feed_subscribers(), 0);

    server.refuse_feed_subscribe();
    let refused = client
        .feed()
        .subscribe(FeedSubscribeParams::default())
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), Some(ErrorKind::UnsupportedCapability));

    let listed = client
        .sessions()
        .list(SessionListParams::default())
        .await
        .unwrap();
    let row = listed
        .items
        .iter()
        .find(|s| s.id.as_str() == inside)
        .unwrap();
    assert_eq!(row.attention, Some(Attention::None));
    assert_eq!(row.activity.as_ref().unwrap().text, "cargo test");
}

#[tokio::test]
async fn hub_preferences_compare_and_set() {
    let server = FakeServer::with_hub();
    let client = connect(&server).await;
    let initial = client.hub().preferences_get().await.unwrap();
    assert_eq!(initial.revision, 0);
    assert_eq!(initial.preferences, HubPreferences::default());

    let mut prefs = HubPreferences {
        group_mode: HubGroupMode::Workspace,
        ..HubPreferences::default()
    };
    let set = client
        .hub()
        .preferences_set(HubPreferencesSetParams {
            preferences: prefs.clone(),
            expected_revision: Some(0),
        })
        .await
        .unwrap();
    assert_eq!(set.revision, 1);

    server.set_prefs_elsewhere(serde_json::json!({"collapsed_groups": ["done"]}));
    prefs.collapsed_groups = vec!["mine".to_owned()];
    let conflict = client
        .hub()
        .preferences_set(HubPreferencesSetParams {
            preferences: prefs,
            expected_revision: Some(1),
        })
        .await
        .unwrap_err();
    assert_eq!(conflict.kind(), Some(ErrorKind::SessionConflict));
    let (stored, revision) = server.prefs();
    assert_eq!(revision, 2);
    assert_eq!(stored["collapsed_groups"], serde_json::json!(["done"]));
    assert_eq!(server.feed_head(), 2);
}
