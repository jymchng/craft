//! Ephemeral stream updates on the wire (`stream.notify`, ADR 0015):
//! capability gating, ordering against `event.notify`, session isolation,
//! unsubscribe, the slow-consumer policy and the SSE variant.
//!
//! The producer is the application's subscription hub driven directly (what
//! the worker gateway does in a daemon), so these tests exercise the
//! subscription bridge and the transports over real sockets and a
//! `MemoryStore`, independently of the agent loop.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::Duration;

use common::{Conn, Options, TestServer, hello};
use craft_application::ports::{EphemeralEvent, EventFilter};
use craft_application::services::SessionPatch;
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{AgentProgressPayload, ItemDeltaPayload};
use craft_domain::ids::{DelegationId, ItemId, SessionId};
use craft_domain::sequence::Sequence;
use craft_protocol::events::{
    EventBatch, ItemDeltaPayload as WireDelta, StreamNotifyParams, StreamUpdate,
};
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

const WAIT: Duration = Duration::from_secs(10);

async fn new_session(ts: &TestServer, title: &str) -> SessionId {
    ts.harness.seed_session(title).await.id
}

/// One durable event (`session.updated`).
async fn bump(ts: &TestServer, session: &SessionId) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    ts.services
        .sessions
        .update(
            &ts.harness.owner,
            session,
            SessionPatch {
                title: Some(format!("t-{}", N.fetch_add(1, Ordering::Relaxed))),
                ..SessionPatch::default()
            },
        )
        .await
        .unwrap();
}

/// The scripted producer: what the worker gateway offers to the hub.
struct Producer<'a> {
    ts: &'a TestServer,
    session: SessionId,
    item: ItemId,
    seq: u64,
    offset: u64,
}

impl<'a> Producer<'a> {
    fn new(ts: &'a TestServer, session: SessionId) -> Self {
        Self {
            ts,
            session,
            item: ItemId::new(),
            seq: 0,
            offset: 0,
        }
    }

    /// Publishes the next delta of the item; returns how many live
    /// subscribers it was queued for.
    fn delta(&mut self, text: &str) -> usize {
        let ctx = &self.ts.harness.ctx;
        self.seq += 1;
        let event = ctx
            .event(
                &ctx.system_command("producer"),
                self.session,
                EventPayload::ItemDelta(ItemDeltaPayload {
                    item_id: self.item,
                    delta_index: self.seq,
                    text: text.to_owned(),
                }),
            )
            .unwrap();
        let head = self.ts.harness.store.head(&self.session);
        let update = EphemeralEvent::new(event, self.seq)
            .with_offset(self.offset)
            .with_anchor(head);
        self.offset += text.len() as u64;
        let before = self.ts.services.events.hub().ephemeral_stats().queued;
        self.ts
            .services
            .events
            .hub()
            .publish_ephemeral(update)
            .unwrap();
        (self.ts.services.events.hub().ephemeral_stats().queued - before) as usize
    }
}

async fn subscribe(conn: &Conn, session: &SessionId, after: Option<u64>) -> Value {
    let mut params = json!({"session_id": session.to_string()});
    if let Some(a) = after {
        params["after_sequence"] = json!(a);
    }
    conn.call("session.subscribe", params).await.unwrap()
}

/// Next notification of either kind: `("event.notify" | "stream.notify", params)`.
async fn next_note(conn: &Conn) -> (String, Value) {
    loop {
        let n = conn
            .next_notification(WAIT)
            .await
            .expect("a notification within the deadline");
        let method = n["method"].as_str().unwrap_or_default().to_owned();
        if method == "event.notify" || method == "stream.notify" {
            return (method, n["params"].clone());
        }
    }
}

/// Reads until the live switch marker; returns the batches seen.
async fn until_live(conn: &Conn) -> Vec<EventBatch> {
    let mut seen = Vec::new();
    loop {
        let (method, params) = next_note(conn).await;
        assert_eq!(
            method, "event.notify",
            "nothing ephemeral before the marker"
        );
        let batch: EventBatch = serde_json::from_value(params).unwrap();
        let marker = batch.phase == craft_protocol::events::SubscriptionPhase::Live
            && batch.events.is_empty();
        seen.push(batch);
        if marker {
            return seen;
        }
    }
}

/// Collects stream updates until `count` arrived.
async fn stream_updates(conn: &Conn, count: usize) -> Vec<StreamUpdate> {
    let mut out = Vec::new();
    while out.len() < count {
        let (method, params) = next_note(conn).await;
        assert_eq!(method, "stream.notify", "{params}");
        let typed: StreamNotifyParams = serde_json::from_value(params).unwrap();
        out.extend(typed.updates);
    }
    out
}

/// Everything already buffered on `conn`, without waiting long.
async fn drain(conn: &Conn) -> Vec<(String, Value)> {
    let mut out = Vec::new();
    while let Some(n) = conn.next_notification(Duration::from_millis(150)).await {
        out.push((
            n["method"].as_str().unwrap_or_default().to_owned(),
            n["params"].clone(),
        ));
    }
    out
}

async fn durable_count(ts: &TestServer, session: &SessionId) -> u64 {
    ts.harness
        .ctx
        .ports
        .events
        .count(session, &EventFilter::default())
        .await
        .unwrap()
}

#[tokio::test]
async fn a_streaming_client_gets_stream_notify_between_event_batches_and_others_get_none() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "stream").await;
    let with = ts.unix_client(&["streaming"]).await;
    let without = ts.unix_client(&[]).await;
    let sub = subscribe(&with, &session, None).await;
    subscribe(&without, &session, None).await;
    until_live(&with).await;
    until_live(&without).await;
    let head = sub["replayed_through"].as_u64().unwrap();
    let events_before = durable_count(&ts, &session).await;

    let mut producer = Producer::new(&ts, session);
    assert_eq!(producer.delta("Hel"), 1, "only the streaming subscription");
    assert_eq!(producer.delta("lo"), 1);
    let first = stream_updates(&with, 2).await;

    bump(&ts, &session).await;
    let (method, params) = next_note(&with).await;
    assert_eq!(method, "event.notify");
    let batch: EventBatch = serde_json::from_value(params).unwrap();
    batch.validate().unwrap();
    assert_eq!(
        batch.after_sequence, head,
        "stream updates never move the cursor"
    );
    assert_eq!(batch.through_sequence, head + 1);
    assert_eq!(batch.events.len(), 1);

    producer.delta(", world");
    let second = stream_updates(&with, 1).await;

    // The typed wire form.
    let all: Vec<StreamUpdate> = first.into_iter().chain(second).collect();
    assert_eq!(
        all.iter().map(|u| u.stream_seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    let mut text = craft_protocol::events::streaming::TextAccumulator::default();
    for u in &all {
        assert_eq!(u.kind, "item.delta");
        assert_eq!(
            u.item_id.as_ref().unwrap().as_str(),
            producer.item.to_string()
        );
        assert!(!u.gap);
        let p: WireDelta = u.payload_as().unwrap();
        assert_eq!(p.field, "text");
        let _ = text.apply(p.offset, &p.delta);
    }
    assert_eq!(text.text(), "Hello, world");
    // The anchor is the durable head the producer had seen: an ordering hint.
    assert_eq!(all[0].base_sequence, head);
    assert_eq!(all[2].base_sequence, head + 1);

    // Nothing ephemeral was persisted or sequenced.
    assert_eq!(durable_count(&ts, &session).await, events_before + 1);
    assert_eq!(
        ts.harness.store.head(&session),
        Some(Sequence::new(head + 1).unwrap())
    );

    // The client without `streaming` saw the durable event and nothing else.
    let seen = drain(&without).await;
    assert!(
        seen.iter().any(|(m, _)| m == "event.notify"),
        "durable events still arrive: {seen:?}"
    );
    assert!(
        !seen.iter().any(|(m, _)| m == "stream.notify"),
        "no stream.notify without the capability: {seen:?}"
    );
    let metrics = ts.handle.shared().metrics.registry().render_prometheus();
    assert!(
        metrics.contains(r#"craft_server_stream_updates_total{outcome="sent"} 3"#),
        "{metrics}"
    );
    ts.shutdown().await;
}

#[tokio::test]
async fn stream_notify_carries_the_subscription_id_and_survives_a_typed_roundtrip() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "typed").await;
    let conn = ts.ws_client(&["streaming"]).await;
    let sub = subscribe(&conn, &session, None).await;
    until_live(&conn).await;

    // An agent progress update: a kind without offsets.
    let ctx = &ts.harness.ctx;
    let delegation = DelegationId::new();
    let event = ctx
        .event(
            &ctx.system_command("producer"),
            session,
            EventPayload::AgentProgress(AgentProgressPayload {
                delegation_id: delegation,
                message: "searching".into(),
                percent: Some(30),
                tool_call_count: None,
                last_tool: None,
            }),
        )
        .unwrap();
    ts.services
        .events
        .hub()
        .publish_ephemeral(EphemeralEvent::new(event, 1))
        .unwrap();
    let (method, params) = next_note(&conn).await;
    assert_eq!(method, "stream.notify");
    assert_eq!(params["subscription_id"], sub["subscription_id"]);
    assert_eq!(params["session_id"], session.to_string());
    let u = &params["updates"][0];
    assert_eq!(u["kind"], "agent.progress");
    assert_eq!(u["delegation_id"], delegation.to_string());
    assert_eq!(u["stream_seq"], 1);
    assert_eq!(u["base_sequence"], 0, "unknown anchor");
    assert!(u.get("gap").is_none(), "absent unless true");
    assert!(u.get("item_id").is_none());
    assert_eq!(u["payload"]["message"], "searching");
    assert_eq!(u["payload"]["percent"], 30);
    assert!(u["occurred_at"].is_string());
    ts.shutdown().await;
}

#[tokio::test]
async fn stream_updates_do_not_leak_across_sessions_and_stop_on_unsubscribe() {
    let ts = TestServer::start(Options::default()).await;
    let a = new_session(&ts, "a").await;
    let b = new_session(&ts, "b").await;
    let on_a = ts.unix_client(&["streaming"]).await;
    let on_b = ts.unix_client(&["streaming"]).await;
    let sub_a = subscribe(&on_a, &a, None).await;
    subscribe(&on_b, &b, None).await;
    until_live(&on_a).await;
    until_live(&on_b).await;

    let mut producer_a = Producer::new(&ts, a);
    assert_eq!(producer_a.delta("only for a"), 1);
    let got = stream_updates(&on_a, 1).await;
    assert_eq!(got[0].stream_seq, 1);
    assert!(
        !drain(&on_b).await.iter().any(|(m, _)| m == "stream.notify"),
        "session b must not see session a's stream"
    );

    // Unsubscribe: delivery stops (the hub has nobody left to offer to).
    let res = on_a
        .call(
            "session.unsubscribe",
            json!({"session_id": a.to_string(), "subscription_id": sub_a["subscription_id"]}),
        )
        .await
        .unwrap();
    assert_eq!(res["unsubscribed"], true);
    let hub = ts.services.events.hub().clone();
    let gone = tokio::time::timeout(WAIT, async {
        while hub.subscriber_count(&a) != 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    assert!(gone.is_ok(), "the bridge unregisters from the hub");
    assert_eq!(producer_a.delta("nobody listens"), 0);
    assert!(!drain(&on_a).await.iter().any(|(m, _)| m == "stream.notify"));
    ts.shutdown().await;
}

#[tokio::test]
async fn nothing_ephemeral_precedes_the_live_marker_of_a_replaying_subscription() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "replay").await;
    for _ in 0..5 {
        bump(&ts, &session).await; // head 6
    }
    let conn = ts.unix_client(&["streaming"]).await;
    let mut producer = Producer::new(&ts, session);
    subscribe(&conn, &session, Some(0)).await;
    // Published while the bridge is still replaying history.
    for i in 0..20 {
        producer.delta(&format!("d{i} "));
    }
    // `until_live` asserts that only `event.notify` arrives before the marker.
    let batches = until_live(&conn).await;
    let replayed: Vec<u64> = batches
        .iter()
        .flat_map(|b| b.events.iter().map(|e| e.sequence))
        .collect();
    assert_eq!(replayed, (1..=6).collect::<Vec<_>>());
    // After the marker the live stream flows.
    producer.delta("live");
    let (method, params) = next_note(&conn).await;
    assert_eq!(method, "stream.notify");
    let typed: StreamNotifyParams = serde_json::from_value(params).unwrap();
    assert!(!typed.updates.is_empty());
    ts.shutdown().await;
}

#[tokio::test]
async fn a_slow_streaming_client_loses_updates_but_keeps_its_connection_and_durable_events() {
    let ts = TestServer::start(Options {
        tune: |c| {
            c.limits.outbound_queue_messages = 16;
            c.limits.outbound_queue_bytes = 8 * 1024 * 1024;
            c.limits.write_timeout = Duration::from_secs(30);
            c.limits.max_event_batch = 1;
            c.limits.batch_delay = Duration::from_millis(0);
        },
        ..Options::default()
    })
    .await;
    let session = new_session(&ts, "slow").await;
    let raw = tokio::net::UnixStream::connect(ts.handle.unix_path().unwrap())
        .await
        .unwrap();
    let (read_half, mut write_half) = raw.into_split();
    for (id, method, params) in [
        (
            1,
            "client.hello",
            json!({
                "client": {"client_type": "sdk", "name": "slow", "version": "1.0.0"},
                "protocol": {"min": 1, "max": 1},
                "capabilities": ["streaming"],
            }),
        ),
        (
            2,
            "auth.authenticate",
            json!({"credentials": {"type": "local_owner"}}),
        ),
        (
            3,
            "session.subscribe",
            json!({"session_id": session.to_string()}),
        ),
    ] {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        write_half
            .write_all(format!("{line}\n").as_bytes())
            .await
            .unwrap();
    }
    // Wait until the subscription is registered, then stop reading.
    let hub = ts.services.events.hub().clone();
    tokio::time::timeout(WAIT, async {
        while hub.subscriber_count(&session) == 0 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("subscribed");

    // Far more live output than the socket buffer plus the droppable half of
    // the queue can hold: 2000 deltas of 32 KiB each.
    let chunk = "x".repeat(32 * 1024);
    let mut producer = Producer::new(&ts, session);
    for i in 0..2000 {
        producer.delta(&chunk);
        if i % 50 == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
    let dropped = tokio::time::timeout(WAIT, async {
        loop {
            let text = ts.handle.shared().metrics.registry().render_prometheus();
            if text
                .contains(r#"craft_server_stream_updates_total{outcome="dropped_slow_consumer"}"#)
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    assert!(dropped.is_ok(), "stream updates were dropped, not queued");

    // Durable events still go through, and a later delta announces the loss.
    bump(&ts, &session).await;
    bump(&ts, &session).await;
    tokio::time::sleep(Duration::from_millis(50)).await;

    // The client finally reads everything that was queued for it.
    let mut lines = BufReader::new(read_half).lines();
    let mut durable = Vec::new();
    let mut stream_seqs: Vec<(u64, bool)> = Vec::new();
    let mut after_resume_sent = false;
    let finished = tokio::time::timeout(Duration::from_secs(30), async {
        while let Ok(Some(line)) = lines.next_line().await {
            let v: Value = serde_json::from_str(&line).unwrap();
            match v["method"].as_str() {
                Some("event.notify") => {
                    for e in v["params"]["events"].as_array().unwrap() {
                        durable.push(e["sequence"].as_u64().unwrap());
                    }
                }
                Some("stream.notify") => {
                    for u in v["params"]["updates"].as_array().unwrap() {
                        stream_seqs.push((
                            u["stream_seq"].as_u64().unwrap(),
                            u["gap"].as_bool().unwrap_or(false),
                        ));
                    }
                }
                _ => {}
            }
            if durable.len() >= 2 && !after_resume_sent {
                // The reader has caught up: one more delta must arrive, and
                // it must carry `gap` because earlier ones were dropped.
                after_resume_sent = true;
                producer.delta("tail");
            }
            if after_resume_sent && stream_seqs.last().is_some_and(|(s, _)| *s == 2001) {
                return true;
            }
        }
        false
    })
    .await;
    assert_eq!(finished, Ok(true), "the connection stayed open and usable");
    assert_eq!(durable.len(), 2, "both durable events arrived: {durable:?}");
    assert!(durable.windows(2).all(|w| w[0] + 1 == w[1]));
    assert!(
        stream_seqs.len() < 2001,
        "some of the 2001 updates were dropped ({})",
        stream_seqs.len()
    );
    assert!(
        stream_seqs.windows(2).all(|w| w[0].0 < w[1].0),
        "what arrives is still in order"
    );
    assert_eq!(
        stream_seqs.last(),
        Some(&(2001, true)),
        "the first update after the loss announces it"
    );
    let metrics = ts.handle.shared().metrics.registry().render_prometheus();
    assert!(
        !metrics.contains(r#"craft_server_slow_consumers_total{kind="connection"}"#),
        "stream updates never close a slow connection: {metrics}"
    );
    ts.shutdown().await;
}

/// Reads SSE messages until `want` of them arrived: `(id, event, data)`.
async fn read_sse(
    resp: reqwest::Response,
    want: usize,
) -> Vec<(Option<String>, Option<String>, String)> {
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    while out.len() < want {
        let chunk = tokio::time::timeout(WAIT, stream.next())
            .await
            .expect("sse stalled")
            .expect("sse ended")
            .unwrap();
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf.find("\n\n") {
            let msg = buf[..pos].to_owned();
            buf = buf[pos + 2..].to_owned();
            let (mut id, mut event, mut data) = (None, None, String::new());
            for line in msg.lines() {
                if let Some(v) = line.strip_prefix("id:") {
                    id = Some(v.trim().to_owned());
                } else if let Some(v) = line.strip_prefix("event:") {
                    event = Some(v.trim().to_owned());
                } else if let Some(v) = line.strip_prefix("data:") {
                    data.push_str(v.trim_start());
                }
            }
            if !data.is_empty() {
                out.push((id, event, data));
            }
        }
    }
    out
}

#[tokio::test]
async fn sse_delivers_stream_updates_as_a_named_event_without_an_id() {
    let ts = TestServer::start(Options::default()).await;
    let token = ts.token(&[]).await;
    let session = new_session(&ts, "sse").await;
    let url = format!("{}/sse/sessions/{}/events", ts.http_base(), session);
    let client = reqwest::Client::new();

    // With the capability (query form; `X-Craft-Capabilities` works too).
    let resp = client
        .get(format!("{url}?capabilities=streaming"))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    // Without it.
    let plain = client.get(&url).bearer_auth(&token).send().await.unwrap();
    assert_eq!(plain.status(), 200);

    let hub = ts.services.events.hub().clone();
    tokio::time::timeout(WAIT, async {
        while hub.subscriber_count(&session) < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("both SSE subscriptions registered");

    let reader = tokio::spawn(read_sse(resp, 5));
    let plain_reader = tokio::spawn(read_sse(plain, 3));
    // Let both streams pass their live marker before anything is produced.
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut producer = Producer::new(&ts, session);
    assert_eq!(
        producer.delta("Hel"),
        1,
        "only the streaming SSE connection"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    bump(&ts, &session).await;
    tokio::time::sleep(Duration::from_millis(50)).await;
    producer.delta("lo");

    // subscribed, live marker, stream, event batch, stream
    let msgs = reader.await.unwrap();
    assert_eq!(msgs[0].1.as_deref(), Some("subscribed"));
    let stream_msgs: Vec<_> = msgs
        .iter()
        .filter(|m| m.1.as_deref() == Some("stream"))
        .collect();
    assert_eq!(stream_msgs.len(), 2, "{msgs:?}");
    let mut text = String::new();
    for (id, _, data) in &stream_msgs {
        assert!(
            id.is_none(),
            "stream updates have no id: Last-Event-ID stays a durable sequence"
        );
        let params: StreamNotifyParams = serde_json::from_str(data).unwrap();
        for u in params.updates {
            let p: WireDelta = u.payload_as().unwrap();
            text.push_str(&p.delta);
        }
    }
    assert_eq!(text, "Hello");
    // Durable batches keep their id, which is all a reconnect needs.
    let batch_ids: Vec<u64> = msgs
        .iter()
        .filter(|m| m.1.is_none())
        .filter_map(|m| m.0.as_ref().and_then(|id| id.parse().ok()))
        .collect();
    assert_eq!(batch_ids.last(), Some(&2), "{msgs:?}");

    // The plain SSE connection: subscribed, marker, the durable batch.
    let plain_msgs = plain_reader.await.unwrap();
    assert!(
        plain_msgs.iter().all(|m| m.1.as_deref() != Some("stream")),
        "{plain_msgs:?}"
    );
    assert!(plain_msgs.iter().any(|m| m.0.as_deref() == Some("2")));
    ts.shutdown().await;
}

#[tokio::test]
async fn the_hello_result_advertises_streaming_and_gating_follows_the_negotiated_set() {
    let ts = TestServer::start(Options::default()).await;
    let conn = Conn::unix(ts.handle.unix_path().unwrap()).await.unwrap();
    let result = hello(&conn, &["streaming", "x.unknown_future_cap"]).await;
    let negotiated: Vec<&str> = result["capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert_eq!(negotiated, vec!["streaming"]);
    ts.shutdown().await;
}
