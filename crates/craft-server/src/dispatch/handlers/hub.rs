//! Agent-hub methods: `feed.subscribe` / `feed.unsubscribe` / `feed.replay`,
//! `session.mark_seen` and `hub.preferences.get` / `hub.preferences.set`.
//!
//! Every method is authorized: the feed applies per-entry visibility (only
//! sessions the caller may observe, and the caller's own principal entries),
//! `session.mark_seen` requires observe access on the session (checked by the
//! dispatcher and again by the service), and preferences are keyed by the
//! authenticated user. Business rules live in
//! [`OverviewService`](craft_application::services::OverviewService).

use std::sync::Arc;
use std::time::Duration;

use craft_application::services::{FeedFilter, FeedFrame, FeedSubscription, GroupMode};
use craft_domain::ids::SessionId as DomainSessionId;
use craft_domain::sequence::Sequence;
use craft_protocol::dto::{self, FeedEntryKind, HubGroupMode};
use craft_protocol::events::{FeedBatch, ServerNotification, SubscriptionPhase};
use craft_protocol::ids::SubscriptionId;
use craft_protocol::methods::{
    FeedReplayResult, FeedSubscribeResult, FeedUnsubscribeResult, HubPreferencesResult, Request,
    Response, SessionMarkSeenResult,
};
use serde_json::json;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use super::Call;
use crate::connection::{ConnectionCtx, SubEntry};
use crate::error_map::{internal_error, not_implemented, rate_limited_error, validation_error};
use crate::mapping::session::{activity, usage};
use crate::mapping::{HandlerError, HandlerResult, dom, enum_to_wire, wire};
use crate::state::ServerShared;

/// Key under which feed subscriptions are registered on a connection (never a
/// valid session id).
const FEED_KEY: &str = "$feed";
/// Most session ids in a feed filter.
const MAX_FILTER_SESSIONS: usize = 256;
/// How long the first notification waits for the subscribe response.
const GATE_TIMEOUT: Duration = Duration::from_secs(5);
/// Most entries per `feed.notify`.
const MAX_FEED_BATCH: usize = 256;
/// Coalescing window for live batches.
const FEED_BATCH_DELAY: Duration = Duration::from_millis(5);

/// Whether this module answers `request`.
pub(crate) fn handles(request: &Request) -> bool {
    matches!(
        request,
        Request::FeedSubscribe(_)
            | Request::FeedUnsubscribe(_)
            | Request::FeedReplay(_)
            | Request::SessionMarkSeen(_)
            | Request::HubPreferencesGet(_)
            | Request::HubPreferencesSet(_)
    )
}

fn filter_from_wire(f: &craft_protocol::methods::FeedFilter) -> HandlerResult<FeedFilter> {
    if f.session_ids.len() > MAX_FILTER_SESSIONS {
        return Err(validation_error("filter.session_ids", "at most 256 sessions").into());
    }
    let session_ids = f
        .session_ids
        .iter()
        .map(|s| dom::<DomainSessionId>(s.as_str(), "filter.session_ids"))
        .collect::<HandlerResult<Vec<_>>>()?;
    let mut kinds = Vec::with_capacity(f.kinds.len());
    for k in &f.kinds {
        match craft_application::ports::FeedKind::parse(k.as_str()) {
            Some(kind) => kinds.push(kind),
            None => {
                return Err(validation_error("filter.kinds", "unknown feed entry kind").into());
            }
        }
    }
    Ok(FeedFilter {
        workspace_path_prefix: f.workspace_path_prefix.clone(),
        kinds,
        session_ids,
    })
}

/// Maps a committed feed entry to the wire.
pub(crate) fn feed_entry(e: &craft_application::ports::FeedEntry) -> HandlerResult<dto::FeedEntry> {
    let x = &e.entry;
    let d = &x.data;
    Ok(dto::FeedEntry {
        feed_sequence: e.feed_sequence,
        kind: FeedEntryKind::KNOWN
            .iter()
            .copied()
            .find(|k| k.as_str() == x.kind.as_str())
            .unwrap_or(FeedEntryKind::Unknown),
        session_id: x.session_id.as_ref().map(wire).transpose()?,
        event_sequence: x.event_sequence.map(Sequence::get),
        occurred_at: x.occurred_at,
        status: d.status.as_ref().map(enum_to_wire).transpose()?,
        from_status: d.from_status.as_ref().map(enum_to_wire).transpose()?,
        attention: d.attention.as_ref().map(enum_to_wire).transpose()?,
        turn_id: d.turn_id.as_ref().map(wire).transpose()?,
        outcome: d.outcome.clone(),
        approval_id: d.approval_id.as_ref().map(wire).transpose()?,
        child_session_id: d.child_session_id.as_ref().map(wire).transpose()?,
        activity: d.activity.as_ref().map(activity).transpose()?,
        usage: d.usage.as_ref().map(usage),
        title: d.title.clone(),
        seen_sequence: d.seen_sequence.map(Sequence::get),
        revision: d.revision,
    })
}

fn prefs_to_wire(
    v: &craft_application::services::PreferencesView,
) -> HandlerResult<HubPreferencesResult> {
    let p = &v.preferences;
    Ok(HubPreferencesResult {
        preferences: dto::HubPreferences {
            pinned: p.pinned.iter().map(wire).collect::<HandlerResult<_>>()?,
            order: p.order.iter().map(wire).collect::<HandlerResult<_>>()?,
            group_mode: match p.group_mode {
                GroupMode::Status => HubGroupMode::Status,
                GroupMode::Workspace => HubGroupMode::Workspace,
            },
            collapsed_groups: p.collapsed_groups.clone(),
        },
        revision: v.revision,
    })
}

fn prefs_from_wire(
    p: &dto::HubPreferences,
) -> HandlerResult<craft_application::services::HubPreferences> {
    Ok(craft_application::services::HubPreferences {
        pinned: p
            .pinned
            .iter()
            .map(|s| dom(s.as_str(), "preferences.pinned"))
            .collect::<HandlerResult<_>>()?,
        order: p
            .order
            .iter()
            .map(|s| dom(s.as_str(), "preferences.order"))
            .collect::<HandlerResult<_>>()?,
        group_mode: match p.group_mode {
            HubGroupMode::Status => GroupMode::Status,
            HubGroupMode::Workspace => GroupMode::Workspace,
            HubGroupMode::Unknown => {
                return Err(
                    validation_error("preferences.group_mode", "unknown group mode").into(),
                );
            }
        },
        collapsed_groups: p.collapsed_groups.clone(),
    })
}

pub(crate) async fn handle(call: &Call<'_>, request: Request) -> HandlerResult<Response> {
    let overview = &call.svc.overview;
    let principal = &call.principal;
    Ok(match request {
        Request::FeedSubscribe(p) => return subscribe(call, p).await,
        Request::FeedUnsubscribe(p) => {
            let mine = call
                .conn
                .subscription_session(&p.subscription_id)
                .as_deref()
                == Some(FEED_KEY);
            let unsubscribed = mine && call.conn.remove_subscription(&p.subscription_id);
            Response::FeedUnsubscribe(FeedUnsubscribeResult { unsubscribed })
        }
        Request::FeedReplay(p) => {
            let filter = filter_from_wire(&p.filter)?;
            let after = p.after_feed_sequence.filter(|a| *a > 0);
            let page = overview
                .replay(principal, after, p.limit.unwrap_or(100), filter)
                .await?;
            Response::FeedReplay(FeedReplayResult {
                entries: page
                    .entries
                    .iter()
                    .map(feed_entry)
                    .collect::<HandlerResult<_>>()?,
                through_feed_sequence: page.through,
                head_feed_sequence: page.head,
                has_more: page.has_more,
            })
        }
        Request::SessionMarkSeen(p) => {
            let id: DomainSessionId = dom(p.session_id.as_str(), "session_id")?;
            let seq = p
                .sequence
                .map(|n| {
                    Sequence::new(n).map_err(|_| {
                        HandlerError::Rpc(validation_error("sequence", "must be at least 1"))
                    })
                })
                .transpose()?;
            let r = overview.mark_seen(principal, &id, seq).await?;
            Response::SessionMarkSeen(SessionMarkSeenResult {
                session_id: p.session_id,
                seen_sequence: r.seen_sequence.get(),
                attention: enum_to_wire(&r.attention)?,
            })
        }
        Request::HubPreferencesGet(_) => {
            Response::HubPreferencesGet(prefs_to_wire(&overview.preferences(principal).await?)?)
        }
        Request::HubPreferencesSet(p) => {
            let prefs = prefs_from_wire(&p.preferences)?;
            let v = overview
                .set_preferences(principal, prefs, p.expected_revision)
                .await?;
            Response::HubPreferencesSet(prefs_to_wire(&v)?)
        }
        other => {
            return Err(not_implemented(other.method().as_str(), "not an agent-hub method").into());
        }
    })
}

/// `feed.subscribe`: register, read the head, validate the cursor, then a
/// bridge task replays `(after, head]` and goes live (`feed.notify`).
async fn subscribe(
    call: &Call<'_>,
    params: craft_protocol::methods::FeedSubscribeParams,
) -> HandlerResult<Response> {
    let conn = call.conn;
    let shared = call.shared;
    if !conn.is_bidirectional() {
        return Err(not_implemented(
            "feed.subscribe",
            "this transport cannot push; poll feed.replay with a cursor",
        )
        .into());
    }
    if conn.subscription_count() >= shared.config.limits.max_subscriptions_per_connection {
        return Err(rate_limited_error("subscriptions_per_connection", 1000).into());
    }
    let filter = filter_from_wire(&params.filter)?;
    let overview = &call.svc.overview;
    // Absent cursor: live only, from the current head.
    let after = match params.after_feed_sequence {
        None => Some(overview.feed_head().await?),
        Some(n) => Some(n),
    };
    let sub = overview.subscribe(&call.principal, after, filter).await?;
    let after_seq = after.unwrap_or(0);
    let replayed_through = sub.replayed_through();
    let sub_id = SubscriptionId::new(format!("sub_{}", uuid::Uuid::new_v4().simple()))
        .map_err(|e| HandlerError::Rpc(internal_error(&e.to_string(), None)))?;
    let cancel = conn.token().child_token();
    let gate = conn.gate_for(call.request_id);
    conn.add_subscription(
        sub_id.clone(),
        SubEntry {
            session_id: FEED_KEY.to_owned(),
            cancel: cancel.clone(),
        },
    );
    shared.metrics.subscription_delta(1);
    let bridge = FeedBridge {
        conn: conn.clone(),
        shared: Arc::clone(shared),
        sub_id: sub_id.clone(),
        cursor: after_seq,
        phase: SubscriptionPhase::Replay,
    };
    conn.spawn(run(bridge, sub, gate, cancel));
    Ok(Response::FeedSubscribe(FeedSubscribeResult {
        subscription_id: sub_id,
        after_feed_sequence: after_seq,
        replayed_through,
    }))
}

struct FeedBridge {
    conn: ConnectionCtx,
    shared: Arc<ServerShared>,
    sub_id: SubscriptionId,
    cursor: u64,
    phase: SubscriptionPhase,
}

impl FeedBridge {
    fn send(&mut self, through: u64, entries: Vec<dto::FeedEntry>) {
        let batch = FeedBatch {
            subscription_id: self.sub_id.clone(),
            phase: self.phase,
            after_feed_sequence: self.cursor,
            through_feed_sequence: through.max(self.cursor),
            entries,
        };
        self.cursor = batch.through_feed_sequence;
        let note = ServerNotification::Feed(batch).into_notification();
        if self.conn.send_notification(&note).is_err() {
            // The connection is closed as a slow consumer by the outbound
            // queue; the client resumes from its cursor.
            self.shared.metrics.slow_consumer("connection");
        }
    }

    fn flush(&mut self, entries: &mut Vec<dto::FeedEntry>, through: u64) {
        if entries.is_empty() && through <= self.cursor {
            return;
        }
        let batch = std::mem::take(entries);
        self.send(through, batch);
    }

    fn notice(&self, kind: &str, extra: &serde_json::Value) {
        let mut params = json!({ "kind": kind, "subscription_id": self.sub_id });
        if let (Some(p), Some(e)) = (params.as_object_mut(), extra.as_object()) {
            p.extend(e.clone());
        }
        let _ = self
            .conn
            .send_notification(&craft_protocol::jsonrpc::Notification::new(
                "system.notice",
                Some(params),
            ));
    }
}

async fn run(
    mut b: FeedBridge,
    mut sub: FeedSubscription,
    gate: oneshot::Receiver<()>,
    cancel: CancellationToken,
) {
    tokio::select! {
        _ = gate => {}
        () = tokio::time::sleep(GATE_TIMEOUT) => {}
        () = cancel.cancelled() => { finish(&b, &mut sub); return; }
    }
    let mut pending: Vec<dto::FeedEntry> = Vec::new();
    loop {
        let frame = tokio::select! {
            () = cancel.cancelled() => break,
            f = sub.next() => f,
        };
        let mut end = false;
        let mut frames = vec![frame];
        // Coalesce what is immediately available.
        while pending.len() + frames.len() < MAX_FEED_BATCH {
            match tokio::time::timeout(FEED_BATCH_DELAY, sub.next()).await {
                Ok(f) => {
                    let stop = !matches!(f, Some(FeedFrame::Entry(_)));
                    frames.push(f);
                    if stop {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        for frame in frames {
            match frame {
                Some(FeedFrame::Entry(e)) => match feed_entry(&e) {
                    Ok(w) => pending.push(w),
                    Err(_) => {
                        b.shared.metrics.rejected_frame("feed_entry_unmappable");
                    }
                },
                Some(FeedFrame::Live) => {
                    let through = sub.delivered_through().unwrap_or(0);
                    b.flush(&mut pending, through);
                    b.phase = SubscriptionPhase::Live;
                    // The switch marker: an empty live batch.
                    let at = b.cursor;
                    b.send(at, Vec::new());
                }
                Some(FeedFrame::ResyncRequired { from, reason }) => {
                    let through = sub.delivered_through().unwrap_or(0);
                    b.flush(&mut pending, through);
                    b.shared.metrics.slow_consumer("subscription");
                    b.notice(
                        "resync_required",
                        &json!({
                            "feed": true,
                            "after_feed_sequence": from.unwrap_or(b.cursor),
                            "reason": reason,
                        }),
                    );
                    end = true;
                }
                Some(FeedFrame::Closed) | None => end = true,
            }
        }
        if !end {
            let through = sub.delivered_through().unwrap_or(0);
            b.flush(&mut pending, through);
        }
        if end {
            break;
        }
    }
    finish(&b, &mut sub);
}

fn finish(b: &FeedBridge, sub: &mut FeedSubscription) {
    sub.close();
    b.conn.remove_subscription(&b.sub_id);
    b.shared.metrics.subscription_delta(-1);
}
