//! Wire shapes of the agent-hub additions (ADR 0022): round trips, forward
//! compatibility of the new enums, old payloads without the new fields, the
//! `feed.notify` notification and the registry metadata of the new methods.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_protocol::dto::{
    Attention, FeedEntry, FeedEntryKind, HubGroupMode, HubPreferences, Session, TitleSource,
};
use craft_protocol::events::{FeedBatch, ServerNotification, SubscriptionPhase};
use craft_protocol::methods::{
    AccessRequirement, FeedReplayParams, FeedSubscribeParams, Idempotency, Method, Request,
};
use serde_json::{Value, json};

fn round_trip<T: serde::Serialize + serde::de::DeserializeOwned>(v: &Value) -> T {
    let typed: T = serde_json::from_value(v.clone()).unwrap();
    assert_eq!(&serde_json::to_value(&typed).unwrap(), v, "round trip");
    typed
}

fn entry_json() -> Value {
    json!({
        "feed_sequence": 42,
        "kind": "permission_requested",
        "session_id": "ses_0190d4a0b0c07c3a8f1e2d3c4b5a6978",
        "event_sequence": 17,
        "occurred_at": "2026-12-02T10:00:00Z",
        "attention": "needs_approval",
        "turn_id": "trn_0190d4a0b0c07c3a8f1e2d3c4b5a6979",
        "approval_id": "apr_0190d4a0b0c07c3a8f1e2d3c4b5a697a",
        "activity": {
            "kind": "waiting_for_approval",
            "text": "waiting for approval: run cargo test",
            "at": "2026-12-02T10:00:00Z"
        }
    })
}

#[test]
fn feed_entry_and_batch_round_trip() {
    let e: FeedEntry = round_trip(&entry_json());
    assert_eq!(e.kind, FeedEntryKind::PermissionRequested);
    assert_eq!(e.attention, Some(Attention::NeedsApproval));
    let batch = json!({
        "subscription_id": "sub_1",
        "phase": "live",
        "after_feed_sequence": 41,
        "through_feed_sequence": 44,
        "entries": [entry_json()]
    });
    let b: FeedBatch = round_trip(&batch);
    assert_eq!(b.phase, SubscriptionPhase::Live);
    let parsed = ServerNotification::parse("feed.notify", Some(batch.clone()))
        .unwrap()
        .unwrap();
    assert!(matches!(parsed, ServerNotification::Feed(_)));
    assert_eq!(parsed.method(), "feed.notify");
    assert_eq!(parsed.required_capability(), None);
    let note = parsed.into_notification();
    assert_eq!(note.params, Some(batch));
}

#[test]
fn new_enums_are_forward_compatible() {
    let e: FeedEntry = serde_json::from_value(json!({
        "feed_sequence": 1,
        "kind": "something_new",
        "occurred_at": "2026-12-02T10:00:00Z",
        "attention": "brand_new_state"
    }))
    .unwrap();
    assert_eq!(e.kind, FeedEntryKind::Unknown);
    assert_eq!(e.attention, Some(Attention::Unknown));
    let t: TitleSource = serde_json::from_value(json!("generated_by_ai")).unwrap();
    assert_eq!(t, TitleSource::Unknown);
    let p: HubPreferences = serde_json::from_value(json!({})).unwrap();
    assert_eq!(p.group_mode, HubGroupMode::Status);
    assert!(p.pinned.is_empty());
}

#[test]
fn sessions_without_hub_fields_still_parse_and_omit_them() {
    let old = json!({
        "id": "ses_0190d4a0b0c07c3a8f1e2d3c4b5a6978",
        "owner_id": "usr_0190d4a0b0c07c3a8f1e2d3c4b5a6971",
        "title": "old server",
        "status": "running",
        "execution_mode": "foreground",
        "created_at": "2026-12-02T10:00:00Z",
        "updated_at": "2026-12-02T10:00:00Z"
    });
    let s: Session = serde_json::from_value(old).unwrap();
    assert_eq!(s.attention, None);
    assert_eq!(s.activity, None);
    assert_eq!(s.usage, None);
    assert_eq!(s.title_source, None);
    let back = serde_json::to_value(&s).unwrap();
    for absent in [
        "attention",
        "activity",
        "usage",
        "title_source",
        "seen_sequence",
    ] {
        assert!(back.get(absent).is_none(), "{absent} must be omitted");
    }
}

#[test]
fn hub_method_metadata() {
    let check = |name: &str, access: AccessRequirement, idem: Idempotency| {
        let m: Method = name.parse().unwrap();
        let spec = m.spec();
        assert_eq!(spec.access, access, "{name}");
        assert_eq!(spec.idempotency, idem, "{name}");
        assert!(spec.requires_auth(), "{name}");
    };
    check(
        "feed.subscribe",
        AccessRequirement::Authenticated,
        Idempotency::Natural,
    );
    check(
        "feed.unsubscribe",
        AccessRequirement::Authenticated,
        Idempotency::Natural,
    );
    check(
        "feed.replay",
        AccessRequirement::Authenticated,
        Idempotency::ReadOnly,
    );
    check(
        "session.mark_seen",
        AccessRequirement::Observer,
        Idempotency::Natural,
    );
    check(
        "hub.preferences.get",
        AccessRequirement::Authenticated,
        Idempotency::ReadOnly,
    );
    check(
        "hub.preferences.set",
        AccessRequirement::Authenticated,
        Idempotency::Natural,
    );
    // Defaults: absent cursor, empty filter.
    let Request::FeedSubscribe(p) = Request::parse("feed.subscribe", None).unwrap() else {
        panic!("variant");
    };
    assert_eq!(p, FeedSubscribeParams::default());
    let Request::FeedReplay(p) = Request::parse(
        "feed.replay",
        Some(json!({"after_feed_sequence": 7, "filter": {"workspace_path_prefix": "/w"}})),
    )
    .unwrap() else {
        panic!("variant");
    };
    assert_eq!(
        p,
        FeedReplayParams {
            after_feed_sequence: Some(7),
            limit: None,
            filter: craft_protocol::methods::FeedFilter {
                workspace_path_prefix: Some("/w".into()),
                ..Default::default()
            },
        }
    );
    assert!(Request::parse("hub.preferences.get", None).is_ok());
}

#[test]
fn scratch_dir_is_optional_and_round_trips() {
    // ADR 0030: additive, omitted when unknown.
    let base = json!({
        "id": "ses_0190d4a0b0c07c3a8f1e2d3c4b5a6978",
        "owner_id": "usr_0190d4a0b0c07c3a8f1e2d3c4b5a6971",
        "title": "scratch",
        "status": "idle",
        "execution_mode": "foreground",
        "created_at": "2026-12-03T10:00:00Z",
        "updated_at": "2026-12-03T10:00:00Z"
    });
    let old: Session = serde_json::from_value(base.clone()).unwrap();
    assert_eq!(old.scratch_dir, None);
    assert!(
        serde_json::to_value(&old)
            .unwrap()
            .get("scratch_dir")
            .is_none()
    );

    let mut with = base;
    with["scratch_dir"] =
        json!("/home/u/.local/state/craft/scratch/ses_0190d4a0b0c07c3a8f1e2d3c4b5a6978");
    let new: Session = serde_json::from_value(with.clone()).unwrap();
    assert_eq!(
        new.scratch_dir.as_deref(),
        Some("/home/u/.local/state/craft/scratch/ses_0190d4a0b0c07c3a8f1e2d3c4b5a6978")
    );
    assert_eq!(
        serde_json::to_value(&new).unwrap()["scratch_dir"],
        with["scratch_dir"]
    );
}
