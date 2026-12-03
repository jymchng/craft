//! Wire conformance of durable event payloads.
//!
//! For **every** event type of the domain catalog a representative event is
//! pushed through the real server paths (durable replay over a socket, live
//! `event.notify`, SSE, the mapper itself) and the payload the client
//! receives must be exactly the payload type `docs/api/events.md` documents:
//! it deserializes into the `craft_protocol` type and serializing that type
//! again yields the same JSON, so nothing undocumented (in particular no
//! domain payload field) is on the wire.
//!
//! [`documented`] is an exhaustive `match` over the domain `EventType`: a new
//! event type does not compile until its wire payload is named here, and
//! [`event_samples::sample`] does not compile until it has a sample.
//!
//! The inventory appendix of `docs/api/events.md` is generated from the same
//! table (`CRAFT_BLESS=1 cargo test -p craft-server --test event_conformance
//! inventory`), including whether the payload the server used to emit (the
//! stored domain payload) happened to conform.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod event_samples;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::time::Duration;

use common::{Conn, Options, TestServer};
use craft_application::ports::{AppendOptions, ItemRepo};
use craft_domain::entities::{AssistantMessage, Item, ItemPayload, StreamingText};
use craft_domain::events::payloads::{
    ItemCompletedPayload, ItemCreatedPayload, ItemRefPayload, MessageUpdatedPayload,
};
use craft_domain::events::{Event, EventKind, EventPayload, EventType, NewEvent};
use craft_domain::ids::{ExecutionId, RuntimeId, SessionId, TurnId};
use craft_domain::{Generation, Sequence};
use craft_protocol::events as we;
use craft_protocol::events::EventEnvelope;
use craft_server::mapping::event_payload;
use futures::StreamExt;
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

const WAIT: Duration = Duration::from_secs(15);
/// Capabilities under which no event type is withheld.
const ALL_CAPS: &[&str] = &[
    "streaming",
    "runtime.inspect",
    "transcript.read",
    "debug.inspect",
    "interactive_approval",
];

/// Where a payload's content comes from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Source {
    /// The stored resource (one batched read), or the event when it is gone.
    Record(&'static str),
    /// The event alone.
    Event,
}

/// The documented wire payload of an event type.
struct Documented {
    payload: &'static str,
    source: Source,
    check: fn(&Value) -> Result<(), String>,
}

fn check<T: DeserializeOwned + Serialize>(payload: &Value) -> Result<(), String> {
    let typed: T = serde_json::from_value(payload.clone())
        .map_err(|e| format!("not the documented type: {e}"))?;
    let again = serde_json::to_value(&typed).map_err(|e| e.to_string())?;
    if &again == payload {
        Ok(())
    } else {
        Err(format!(
            "carries members the documented type does not have\n  documented: {again}"
        ))
    }
}

macro_rules! doc {
    ($ty:ty, $source:expr) => {
        Documented {
            payload: {
                let full = stringify!($ty);
                match full.rfind(':') {
                    Some(at) => full.split_at(at + 1).1,
                    None => full,
                }
            },
            source: $source,
            check: check::<$ty>,
        }
    };
}

/// Event type to documented wire payload. Exhaustive: no wildcard arm.
fn documented(t: EventType) -> Documented {
    use EventType as T;
    use Source::{Event, Record};
    match t {
        T::SessionCreated
        | T::SessionUpdated
        | T::SessionArchived
        | T::SessionDeleted
        | T::SessionForked => doc!(we::SessionEventPayload, Record("session")),
        T::SessionStatusChanged => doc!(we::SessionStatusChangedPayload, Event),
        T::SessionExecutionModeChanged => doc!(we::ExecutionModeChangedPayload, Event),
        T::SessionPermissionModeChanged => doc!(we::PermissionModeChangedPayload, Event),
        T::SessionAttached | T::SessionDetached => {
            doc!(we::SessionAttachmentPayload, Record("attachment"))
        }
        T::TurnCreated
        | T::TurnQueued
        | T::TurnStarted
        | T::TurnCompleted
        | T::TurnFailed
        | T::TurnInterrupted
        | T::TurnCancelled => doc!(we::TurnEventPayload, Record("turn")),
        T::ItemCreated
        | T::ItemStarted
        | T::ItemUpdated
        | T::ItemCompleted
        | T::ItemFailed
        | T::ItemCancelled => doc!(we::ItemEventPayload, Record("item")),
        T::ItemDelta => doc!(we::ItemDeltaPayload, Event),
        T::RuntimeCreated
        | T::RuntimeStarted
        | T::RuntimeHeartbeat
        | T::RuntimeStalled
        | T::RuntimeRecovering
        | T::RuntimeRestarted
        | T::RuntimeTerminated
        | T::RuntimeFailed => doc!(we::RuntimeEventPayload, Record("runtime")),
        T::ToolExecutionStarted => doc!(we::ToolExecutionPayload, Event),
        T::ToolExecutionCompleted | T::ToolExecutionFailed | T::ToolExecutionCancelled => {
            doc!(we::ToolExecutionPayload, Record("tool execution (name)"))
        }
        T::ToolExecutionOutput => doc!(we::ToolOutputPayload, Event),
        T::PermissionRequested
        | T::PermissionApproved
        | T::PermissionRejected
        | T::PermissionExpired => doc!(we::PermissionEventPayload, Record("approval")),
        T::PermissionEvaluated => {
            doc!(
                we::PermissionEvaluatedPayload,
                Record("tool execution (name)")
            )
        }
        T::AgentSpawned
        | T::AgentDelegated
        | T::AgentStarted
        | T::AgentProgress
        | T::AgentCompleted
        | T::AgentFailed => doc!(we::AgentEventPayload, Record("delegation")),
        T::ProcessStarted | T::ProcessExited | T::ProcessTerminated | T::ProcessFailed => {
            doc!(we::ProcessEventPayload, Record("process"))
        }
        T::ProcessOutput => doc!(we::ProcessOutputPayload, Event),
        T::ExecutionCreated
        | T::ExecutionStarted
        | T::ExecutionCompleted
        | T::ExecutionFailed
        | T::ExecutionInterrupted
        | T::ExecutionRetried
        | T::ExecutionRecovered
        | T::ExecutionBranched => doc!(we::ExecutionEventPayload, Record("execution")),
        T::MessageCreated | T::MessageUpdated | T::MessageFinalized | T::MessageRedacted => {
            doc!(we::MessageEventPayload, Record("item"))
        }
        T::ProviderInvocationStarted
        | T::ProviderInvocationCompleted
        | T::ProviderInvocationFailed
        | T::ProviderInvocationCancelled => {
            doc!(
                we::ProviderInvocationEventPayload,
                Record("provider invocation")
            )
        }
        T::ProviderRequestPrepared | T::ProviderRequestSent | T::ProviderFirstToken => doc!(
            we::ProviderProgressPayload,
            Record("provider invocation (provider, model)")
        ),
        T::ProviderRetryScheduled => doc!(we::ProviderRetryScheduledPayload, Event),
        T::WorkerAssigned
        | T::WorkerLeaseAcquired
        | T::WorkerLeaseRenewed
        | T::WorkerLeaseExpired
        | T::WorkerLost
        | T::WorkerRecovered => doc!(we::WorkerEventPayload, Event),
        T::CheckpointCreated | T::CheckpointRestored => {
            doc!(we::CheckpointEventPayload, Record("checkpoint"))
        }
        T::ReplayCreated | T::ReplayStarted | T::ReplayCompleted | T::ReplayFailed => {
            doc!(we::ReplayEventPayload, Event)
        }
        T::ReplayDiverged => doc!(we::ReplayDivergedPayload, Event),
        T::SessionRewound => doc!(we::SessionRewoundPayload, Event),
        T::FilesRestored => doc!(we::FilesRestoredPayload, Event),
        T::SnapshotPruned => doc!(we::SnapshotPrunedPayload, Event),
        T::ProcessBackgrounded => doc!(we::ProcessBackgroundedPayload, Event),
        T::MonitorStarted | T::MonitorEnded => doc!(we::MonitorEventPayload, Event),
        T::MonitorOutput => doc!(we::MonitorOutputPayload, Event),
        T::MessageSent => doc!(we::MessageSentPayload, Event),
        T::MessageDelivered => doc!(we::MessageDeliveredPayload, Event),
        T::MessageIdleWatchSubscribed => doc!(we::IdleWatchSubscribedPayload, Event),
        T::MessageIdleWatchFired => doc!(we::IdleWatchFiredPayload, Event),
        T::MemorySaved | T::MemoryUpdated | T::MemoryDeleted | T::MemoryRestored => {
            doc!(we::MemoryChangedPayload, Event)
        }
        T::MemoryLinked => doc!(we::MemoryLinkedPayload, Event),
        T::MemoryRecalled => doc!(we::MemoryRecalledPayload, Event),
        T::MemoryClaimFailed => doc!(we::MemoryClaimFailedPayload, Event),
    }
}

/// Asserts that `env` is a well-formed envelope carrying the documented
/// payload of its type. Returns the type.
fn assert_conformant(env: &Value) -> EventType {
    let typed: EventEnvelope = serde_json::from_value(env.clone()).expect("an event envelope");
    let t: EventType = typed
        .event_type
        .parse()
        .unwrap_or_else(|_| panic!("unknown event type {}", typed.event_type));
    let doc = documented(t);
    if let Err(why) = (doc.check)(&typed.payload) {
        panic!(
            "`{t}` does not carry `{}`: {why}\n  on the wire: {}",
            doc.payload, typed.payload
        );
    }
    t
}

/// One stamped sample event per event type (ids of resources are random: the
/// records do not exist, so the mapper rebuilds DTOs from the events).
/// `session.deleted` comes last: a live subscription ends with it.
fn samples(ts: &TestServer, session: SessionId) -> Vec<(EventType, NewEvent)> {
    let ctx = &ts.harness.ctx;
    let cmd = ctx.system_command("conformance");
    let (turn, runtime, execution) = (TurnId::new(), RuntimeId::new(), ExecutionId::new());
    let mut order: Vec<EventType> = EventType::ALL
        .iter()
        .copied()
        .filter(|t| *t != EventType::SessionDeleted)
        .collect();
    order.push(EventType::SessionDeleted);
    order
        .iter()
        .map(|t| {
            let event = ctx
                .event(&cmd, session, event_samples::sample(*t))
                .unwrap()
                .with_turn(turn)
                .with_runtime(runtime, Generation::FIRST)
                .with_execution(execution);
            (*t, event)
        })
        .collect()
}

/// Appends every storable sample to the session's log; returns the types
/// appended, in log order (the store refuses telemetry-only types).
async fn append_samples(ts: &TestServer, session: SessionId) -> Vec<EventType> {
    let events = &ts.harness.ctx.ports.events;
    let mut stored = Vec::new();
    for (t, event) in samples(ts, session) {
        if events.accepts(t) {
            events
                .append(&session, vec![event], AppendOptions::default())
                .await
                .unwrap();
            stored.push(t);
        }
    }
    stored
}

async fn replay_all(conn: &Conn, session: SessionId) -> Vec<Value> {
    let mut out = Vec::new();
    let mut after = 0;
    loop {
        let page = conn
            .call(
                "event.replay",
                json!({"session_id": session.to_string(), "after_sequence": after, "limit": 500}),
            )
            .await
            .unwrap();
        out.extend(page["events"].as_array().unwrap().iter().cloned());
        after = page["through_sequence"].as_u64().unwrap();
        if page["has_more"] != true {
            return out;
        }
    }
}

// ---- every type, every path ---------------------------------------------------

#[tokio::test]
async fn replay_and_list_carry_the_documented_payload_for_every_event_type() {
    let ts = TestServer::start(Options::default()).await;
    let session = ts.harness.seed_session("conformance").await.id;
    let stored = append_samples(&ts, session).await;
    assert!(stored.len() >= 88, "every storable type: {}", stored.len());
    let conn = ts.unix_client(ALL_CAPS).await;

    // event.replay
    let events = replay_all(&conn, session).await;
    let seen: Vec<EventType> = events.iter().map(assert_conformant).collect();
    // `session.created` of the seeded session, then every sample in order
    // (the samples include a second `session.created`).
    assert_eq!(seen[0], EventType::SessionCreated);
    assert_eq!(
        &seen[1..],
        &stored[..],
        "nothing dropped, nothing reordered"
    );
    // Sequences are untouched by the mapping.
    let sequences: Vec<u64> = events
        .iter()
        .map(|e| e["sequence"].as_u64().unwrap())
        .collect();
    assert_eq!(sequences, (1..=events.len() as u64).collect::<Vec<_>>());

    // event.list is the same mapping.
    let listed = conn
        .call(
            "event.list",
            json!({"session_id": session.to_string(), "limit": 200}),
        )
        .await
        .unwrap();
    let listed = listed["events"].as_array().unwrap();
    assert_eq!(listed.len(), events.len());
    for (a, b) in listed.iter().zip(&events) {
        assert_conformant(a);
        assert_eq!(a["payload"], b["payload"], "{}", a["event_type"]);
    }
    ts.shutdown().await;
}

#[tokio::test]
async fn live_event_notify_carries_the_documented_payload_for_every_event_type() {
    let ts = TestServer::start(Options::default()).await;
    let session = ts.harness.seed_session("live").await.id;
    let conn = ts.unix_client(ALL_CAPS).await;
    conn.call(
        "session.subscribe",
        json!({"session_id": session.to_string()}),
    )
    .await
    .unwrap();
    let stored = append_samples(&ts, session).await;
    let head = 1 + stored.len() as u64;
    let mut seen = Vec::new();
    let mut covered = 0;
    while covered < head {
        let batch = conn.next_batch(WAIT).await.expect("a live batch");
        covered = batch["through_sequence"].as_u64().unwrap();
        for e in batch["events"].as_array().unwrap() {
            seen.push(assert_conformant(e));
        }
    }
    assert_eq!(seen, stored, "every type delivered live, in order");
    let metrics = ts.handle.shared().metrics.registry().render_prometheus();
    assert!(
        !metrics.contains("event_unmappable"),
        "no event was skipped: {metrics}"
    );
    ts.shutdown().await;
}

#[tokio::test]
async fn sse_carries_the_documented_payload() {
    let ts = TestServer::start(Options::default()).await;
    let token = ts.token(&[]).await;
    let session = ts.harness.seed_session("sse").await.id;
    let stored = append_samples(&ts, session).await;
    let head = 1 + stored.len() as u64;
    let url = format!(
        "{}/sse/sessions/{}/events?after=0&capabilities={}",
        ts.http_base(),
        session,
        ALL_CAPS.join(",")
    );
    let resp = reqwest::Client::new()
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    let mut seen = Vec::new();
    let mut covered = 0;
    while covered < head {
        let chunk = tokio::time::timeout(WAIT, stream.next())
            .await
            .expect("sse stalled")
            .expect("sse ended")
            .unwrap();
        buf.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(pos) = buf.find("\n\n") {
            let msg = buf[..pos].to_owned();
            buf = buf[pos + 2..].to_owned();
            let named = msg.lines().any(|l| l.starts_with("event:"));
            let data: String = msg
                .lines()
                .filter_map(|l| l.strip_prefix("data:"))
                .map(str::trim_start)
                .collect();
            if named || data.is_empty() {
                continue; // `subscribed`, notices, keep-alives
            }
            let batch: Value = serde_json::from_str(&data).unwrap();
            covered = batch["through_sequence"].as_u64().unwrap();
            for e in batch["events"].as_array().unwrap() {
                seen.push(assert_conformant(e));
            }
        }
    }
    assert_eq!(&seen[1..], &stored[..]);
    ts.shutdown().await;
}

#[tokio::test]
async fn the_mapper_is_total_including_types_the_store_refuses() {
    let ts = TestServer::start(Options::default()).await;
    let ports = &ts.harness.ctx.ports;
    let session = ts.harness.seed_session("mapper").await.id;

    // Every type, including telemetry-only ones that never reach the log.
    let events: Vec<Event> = samples(&ts, session)
        .into_iter()
        .enumerate()
        .map(|(i, (_, new))| Event::from_new(new, Sequence::new(i as u64 + 2).unwrap()))
        .collect();
    let mapped = event_payload::envelopes(ports, events.iter()).await;
    assert_eq!(mapped.len(), EventType::ALL.len());
    let mut types = BTreeSet::new();
    for (ev, result) in events.iter().zip(mapped) {
        let env = result.unwrap_or_else(|_| panic!("{} unmappable", ev.envelope.event_type));
        // The envelope itself is preserved field by field.
        assert_eq!(env.sequence, ev.sequence.get());
        assert_eq!(env.event_id.as_str(), ev.envelope.event_id.to_string());
        assert_eq!(env.session_id.as_str(), session.to_string());
        assert_eq!(env.timestamp, ev.recorded_at);
        assert_eq!(
            env.correlation_id.as_str(),
            ev.envelope.correlation_id.to_string()
        );
        types.insert(assert_conformant(&serde_json::to_value(&env).unwrap()));
    }
    assert_eq!(types.len(), EventType::ALL.len(), "every catalog type");

    // A type this build does not know passes through untouched: type string
    // and payload preserved, never dropped.
    let mut future = ts
        .harness
        .ctx
        .event(
            &ts.harness.ctx.system_command("conformance"),
            session,
            event_samples::sample(EventType::TurnQueued),
        )
        .unwrap();
    future.event_type = EventKind::Unknown("context.compacted".to_owned());
    future.payload = EventPayload::Unknown(json!({"summary_item": "itm_x", "n": [1, 2]}));
    let future = Event::from_new(future, Sequence::new(999).unwrap());
    let mapped = event_payload::envelopes(ports, [&future]).await;
    let env = mapped.into_iter().next().unwrap().unwrap();
    assert_eq!(env.event_type, "context.compacted");
    assert_eq!(env.payload, json!({"summary_item": "itm_x", "n": [1, 2]}));
    assert!(!env.is_known_type());

    // When even the session is gone, only the events that describe it can
    // rebuild it; the others are an error for that event, never a leaked
    // domain payload.
    let gone = SessionId::new();
    let events: Vec<Event> = samples(&ts, gone)
        .into_iter()
        .enumerate()
        .map(|(i, (_, new))| Event::from_new(new, Sequence::new(i as u64 + 1).unwrap()))
        .collect();
    let mapped = event_payload::envelopes(ports, events.iter()).await;
    for (ev, result) in events.iter().zip(mapped) {
        let t = ev.envelope.known_type().unwrap();
        match (t, result) {
            (
                EventType::SessionUpdated | EventType::SessionArchived | EventType::SessionForked,
                Err(_),
            ) => {}
            (_, Ok(env)) => {
                assert_conformant(&serde_json::to_value(&env).unwrap());
            }
            (t, Err(_)) => panic!("{t} must be mappable without its records"),
        }
    }
    ts.shutdown().await;
}

// ---- real records ----------------------------------------------------------------

#[tokio::test]
async fn events_of_a_real_turn_carry_the_stored_resources() {
    let ts = TestServer::start(Options::default()).await;
    let mut caps = ALL_CAPS.to_vec();
    caps.extend(["message.input", "session.subscribe"]);
    let conn = ts.unix_client(&caps).await;
    let created = conn
        .call(
            "session.create",
            json!({
                "project_id": ts.harness.project.id.to_string(),
                "workspace_id": ts.harness.workspace.id.to_string(),
                "title": "real",
            }),
        )
        .await
        .unwrap();
    let session: SessionId = created["session"]["id"].as_str().unwrap().parse().unwrap();
    let started = conn
        .call(
            "turn.start",
            json!({
                "session_id": session.to_string(),
                "input": {"text": "fix the flaky test"},
                "queue_if_busy": true,
            }),
        )
        .await
        .unwrap();
    let turn_id = started["turn"]["id"].as_str().unwrap().to_owned();

    let events = replay_all(&conn, session).await;
    let mut types = Vec::new();
    for e in &events {
        types.push(assert_conformant(e));
    }
    // The turn events carry the turn as `turn.get` returns it.
    let turn_event = events
        .iter()
        .find(|e| e["event_type"] == "turn.created")
        .expect("turn.created");
    let payload: we::TurnEventPayload =
        serde_json::from_value(turn_event["payload"].clone()).unwrap();
    assert_eq!(payload.turn.id.as_str(), turn_id);
    assert_eq!(payload.turn.session_id.as_str(), session.to_string());
    assert!(
        payload.turn.sequence >= 1,
        "the stored ordinal, not a default"
    );
    let fetched = conn
        .call("turn.get", json!({"turn_id": turn_id}))
        .await
        .unwrap();
    assert_eq!(turn_event["payload"]["turn"], fetched["turn"]);

    // The user message item: typed payload plus the raw fallback, identical
    // to what `item.get` returns.
    let item_event = events
        .iter()
        .find(|e| e["event_type"] == "item.created")
        .expect("item.created for the user message");
    let payload: we::ItemEventPayload =
        serde_json::from_value(item_event["payload"].clone()).unwrap();
    assert_eq!(payload.item.payload["text"], "fix the flaky test");
    let raw = payload
        .item
        .raw
        .as_ref()
        .expect("every item carries a fallback");
    assert_eq!(raw.media_type, "text/plain");
    assert_eq!(raw.content, "fix the flaky test");
    assert_eq!(payload.item.fallback_text(), "fix the flaky test");
    let fetched = conn
        .call("item.get", json!({"item_id": payload.item.id}))
        .await
        .unwrap();
    assert_eq!(item_event["payload"]["item"], fetched["item"]);

    // The session event carries the session DTO.
    let session_event = events
        .iter()
        .find(|e| e["event_type"] == "session.created")
        .unwrap();
    let payload: we::SessionEventPayload =
        serde_json::from_value(session_event["payload"].clone()).unwrap();
    assert_eq!(payload.session.id.as_str(), session.to_string());
    assert_eq!(payload.session.title, "real");
    assert!(types.contains(&EventType::TurnCreated));
    ts.shutdown().await;
}

#[tokio::test]
async fn a_streamed_message_is_announced_by_snapshot_notices_without_text() {
    let ts = TestServer::start(Options::default()).await;
    let session = ts.harness.seed_session("snapshot").await.id;
    let ctx = &ts.harness.ctx;
    let cmd = ctx.system_command("producer");
    let turn = TurnId::new();
    let now = ctx.now();

    // A streaming assistant message whose row holds a snapshot of 11 bytes.
    let mut text = StreamingText::partial();
    text.apply_delta(1, "Hello").unwrap();
    text.apply_delta(2, " world").unwrap();
    let ordinal = ItemRepo::next_ordinal(&ts.harness.store, &session)
        .await
        .unwrap();
    let mut item = Item::new(
        session,
        turn,
        ordinal,
        ItemPayload::AssistantMessage(AssistantMessage {
            content: text,
            model: None,
        }),
        now,
    );
    item.start().unwrap();
    ItemRepo::append(&ts.harness.store, item.clone())
        .await
        .unwrap();
    let event = |payload| ctx.event(&cmd, session, payload).unwrap().with_turn(turn);
    ctx.ports
        .events
        .append(
            &session,
            vec![
                event(EventPayload::ItemCreated(ItemCreatedPayload {
                    item_id: item.id,
                    ordinal: item.ordinal,
                    kind: item.kind(),
                    payload: item.payload.clone(),
                })),
                event(EventPayload::ItemStarted(ItemRefPayload {
                    item_id: item.id,
                })),
                event(EventPayload::MessageUpdated(MessageUpdatedPayload {
                    message_id: item.id,
                    through_delta_index: 2,
                    chars: 11,
                })),
            ],
            AppendOptions::default(),
        )
        .await
        .unwrap();

    let conn = ts.unix_client(ALL_CAPS).await;
    let events = replay_all(&conn, session).await;
    for e in &events {
        assert_conformant(e);
    }
    let notice = events
        .iter()
        .find(|e| e["event_type"] == "message.updated")
        .unwrap();
    let payload: we::MessageEventPayload =
        serde_json::from_value(notice["payload"].clone()).unwrap();
    let snapshot = payload.snapshot.expect("the snapshot notice");
    assert_eq!((snapshot.through_stream_seq, snapshot.text_bytes), (2, 11));
    assert_eq!(
        payload.entry.item_id.as_ref().unwrap().as_str(),
        item.id.to_string()
    );
    assert!(payload.entry.id.as_str().starts_with("msg_"));
    assert!(payload.entry.partial);
    assert!(payload.entry.content.is_empty(), "no text in the notice");
    assert!(payload.entry.fallback_text.is_none());
    assert!(
        !notice.to_string().contains("Hello"),
        "the stored text is not repeated in the event log view: {notice}"
    );
    // The text is where the notice says: the item.
    let started = events
        .iter()
        .find(|e| e["event_type"] == "item.started")
        .unwrap();
    assert_eq!(started["payload"]["item"]["payload"]["text"], "Hello world");
    assert_eq!(started["payload"]["item"]["status"], "in_progress");

    // Completion: the durable final content, in the documented shape.
    item.complete(Some("Hello world!".to_owned()), now).unwrap();
    let stored = ItemRepo::get(&ts.harness.store, &item.id).await.unwrap();
    ItemRepo::update(&ts.harness.store, item.clone(), stored.revision)
        .await
        .unwrap();
    ctx.ports
        .events
        .append(
            &session,
            vec![event(EventPayload::ItemCompleted(ItemCompletedPayload {
                item_id: item.id,
                payload: item.payload.clone(),
            }))],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    let events = replay_all(&conn, session).await;
    let completed = events.last().unwrap();
    assert_eq!(assert_conformant(completed), EventType::ItemCompleted);
    assert_eq!(
        completed["payload"]["item"]["payload"]["text"],
        "Hello world!"
    );
    assert_eq!(completed["payload"]["item"]["status"], "completed");
    assert_eq!(
        completed["payload"]["item"]["raw"]["content"],
        "Hello world!"
    );
    ts.shutdown().await;
}

#[tokio::test]
async fn sequenced_stream_chunks_of_older_logs_get_byte_offsets() {
    use craft_domain::events::payloads::{ItemDeltaPayload, OutputStream, ProcessOutputPayload};
    use craft_domain::ids::{ItemId, ProcessId};
    let ts = TestServer::start(Options::default()).await;
    let session = ts.harness.seed_session("legacy").await.id;
    let ctx = &ts.harness.ctx;
    let cmd = ctx.system_command("old-server");
    let (item, process) = (ItemId::new(), ProcessId::new());
    let delta = |i: u64, text: &str| {
        ctx.event(
            &cmd,
            session,
            EventPayload::ItemDelta(ItemDeltaPayload {
                item_id: item,
                delta_index: i,
                text: text.to_owned(),
            }),
        )
        .unwrap()
    };
    let out = |i: u64, stream, text: &str| {
        ctx.event(
            &cmd,
            session,
            EventPayload::ProcessOutput(ProcessOutputPayload {
                process_id: process,
                stream,
                chunk_index: i,
                text: text.to_owned(),
            }),
        )
        .unwrap()
    };
    // What a server before ADR 0015 wrote: sequenced chunks, interleaved.
    // The event log refuses new appends of these types, so they are seeded
    // as historical rows.
    ts.harness
        .store
        .append_historical(
            &session,
            vec![
                delta(1, "Hé"),
                out(1, OutputStream::Stdout, "one\n"),
                delta(2, "llo"),
                out(2, OutputStream::Stderr, "warn\n"),
                out(3, OutputStream::Stdout, "two\n"),
                delta(3, "!"),
            ],
        )
        .unwrap();
    let conn = ts.unix_client(ALL_CAPS).await;
    // Read in two pages: offsets must not restart at a page boundary.
    let mut events = Vec::new();
    for after in [1, 4] {
        let page = conn
            .call(
                "event.replay",
                json!({"session_id": session.to_string(), "after_sequence": after, "limit": 3}),
            )
            .await
            .unwrap();
        events.extend(page["events"].as_array().unwrap().iter().cloned());
    }
    assert_eq!(events.len(), 6);
    let mut text = we::streaming::TextAccumulator::default();
    let mut chunks = Vec::new();
    for e in &events {
        match assert_conformant(e) {
            EventType::ItemDelta => {
                let p: we::ItemDeltaPayload = serde_json::from_value(e["payload"].clone()).unwrap();
                assert_eq!(
                    text.apply(p.offset, &p.delta),
                    we::streaming::ApplyOutcome::Applied
                );
            }
            EventType::ProcessOutput => {
                let p: we::ProcessOutputPayload =
                    serde_json::from_value(e["payload"].clone()).unwrap();
                chunks.push((p.chunk.stream.as_str(), p.chunk.offset, p.chunk.text));
            }
            other => panic!("unexpected {other}"),
        }
    }
    assert_eq!(text.text(), "Héllo!");
    assert_eq!(
        chunks,
        vec![
            ("stdout", 0, "one\n".to_owned()),
            ("stderr", 0, "warn\n".to_owned()),
            ("stdout", 4, "two\n".to_owned()),
        ]
    );
    ts.shutdown().await;
}

#[tokio::test]
async fn background_work_events_carry_the_monitor_built_from_the_event() {
    use craft_domain::events::payloads::{
        MonitorEndReason, MonitorEndedPayload, MonitorOutputPayload, MonitorStartedPayload,
        ProcessBackgroundedPayload,
    };
    use craft_domain::ids::{ProcessId, ToolExecutionId};
    let ts = TestServer::start(Options::default()).await;
    let ports = &ts.harness.ctx.ports;
    let session = ts.harness.seed_session("background").await.id;
    let ctx = &ts.harness.ctx;
    let cmd = ctx.system_command("background");
    let (process, tool) = (ProcessId::new(), ToolExecutionId::new());
    let long = format!(
        "Monitor \"ticker\" script failed (exit 3) {}",
        "x".repeat(2000)
    );
    let payloads = vec![
        EventPayload::ProcessBackgrounded(ProcessBackgroundedPayload {
            process_id: process,
            tool_execution_id: Some(tool),
            description: "run the tests".into(),
            promoted: true,
        }),
        EventPayload::MonitorStarted(MonitorStartedPayload {
            process_id: process,
            tool_execution_id: Some(tool),
            description: "ticker".into(),
            command: "bash ticker.sh".into(),
            timeout_ms: 90_000,
            filter: Some("tick".into()),
            wake: true,
        }),
        EventPayload::MonitorOutput(MonitorOutputPayload {
            process_id: process,
            batch_index: 1,
            line_count: 2,
            truncated_lines: 5,
            text: "tick 1\ntick 2\n".into(),
        }),
        EventPayload::MonitorEnded(MonitorEndedPayload {
            process_id: process,
            reason: MonitorEndReason::Failed,
            exit_code: Some(3),
            events_delivered: 1,
            message: long,
        }),
    ];
    let events: Vec<Event> = payloads
        .into_iter()
        .enumerate()
        .map(|(i, p)| {
            Event::from_new(
                ctx.event(&cmd, session, p).unwrap(),
                Sequence::new(i as u64 + 2).unwrap(),
            )
        })
        .collect();
    let mapped = event_payload::envelopes_strict(ports, events.iter())
        .await
        .unwrap();
    for env in &mapped {
        assert_conformant(&serde_json::to_value(env).unwrap());
    }
    let at = |i: usize| events[i].envelope.timestamp;

    let backgrounded: we::ProcessBackgroundedPayload =
        serde_json::from_value(mapped[0].payload.clone()).unwrap();
    assert_eq!(backgrounded.process_id.as_str(), process.to_string());
    assert_eq!(
        backgrounded.tool_execution_id.unwrap().as_str(),
        tool.to_string()
    );
    assert_eq!(backgrounded.description, "run the tests");
    assert!(backgrounded.promoted);

    let started: we::MonitorEventPayload =
        serde_json::from_value(mapped[1].payload.clone()).unwrap();
    let m = &started.monitor;
    assert_eq!(m.process_id.as_str(), process.to_string());
    assert_eq!(m.session_id.as_str(), session.to_string());
    assert_eq!(m.status.as_str(), "running");
    assert_eq!(
        (m.description.as_str(), m.command.as_str()),
        ("ticker", "bash ticker.sh")
    );
    assert_eq!(m.timeout_ms, 90_000);
    assert_eq!(m.filter.as_deref(), Some("tick"));
    assert!(m.wake);
    assert_eq!(m.events_delivered, 0);
    assert_eq!(m.created_at, Some(at(1)));
    assert_eq!(
        m.deadline_at,
        Some(at(1) + chrono::Duration::milliseconds(90_000))
    );
    assert!(m.ended_at.is_none() && m.exit_code.is_none());
    assert!(started.message.is_none());

    let output: we::MonitorOutputPayload =
        serde_json::from_value(mapped[2].payload.clone()).unwrap();
    assert_eq!(output.process_id.as_str(), process.to_string());
    assert_eq!(
        (
            output.batch_index,
            output.line_count,
            output.truncated_lines
        ),
        (1, 2, 5)
    );
    assert_eq!(output.text, "tick 1\ntick 2\n");

    let ended: we::MonitorEventPayload = serde_json::from_value(mapped[3].payload.clone()).unwrap();
    let m = &ended.monitor;
    assert_eq!(m.process_id.as_str(), process.to_string());
    assert_eq!(m.session_id.as_str(), session.to_string());
    assert_eq!(m.status.as_str(), "failed");
    assert_eq!(m.exit_code, Some(3));
    assert_eq!(m.events_delivered, 1);
    assert_eq!(m.ended_at, Some(at(3)));
    // What only `monitor.started` knows takes neutral values.
    assert_eq!((m.description.as_str(), m.command.as_str()), ("", ""));
    assert_eq!((m.timeout_ms, m.wake), (0, false));
    assert!(m.filter.is_none() && m.created_at.is_none() && m.deadline_at.is_none());
    // The notice is bounded like every other free-text message.
    let message = ended.message.expect("the end notice");
    assert!(message.starts_with("Monitor \"ticker\" script failed (exit 3)"));
    assert!(message.chars().count() <= 513, "{}", message.len());
    assert!(message.ends_with('…'));

    // Every end reason maps to the monitor status of the same name.
    for reason in [
        MonitorEndReason::Expired,
        MonitorEndReason::Exited,
        MonitorEndReason::Failed,
        MonitorEndReason::Stopped,
        MonitorEndReason::Lost,
    ] {
        let ev = Event::from_new(
            ctx.event(
                &cmd,
                session,
                EventPayload::MonitorEnded(MonitorEndedPayload {
                    process_id: process,
                    reason,
                    exit_code: None,
                    events_delivered: 0,
                    message: "ended".into(),
                }),
            )
            .unwrap(),
            Sequence::new(100).unwrap(),
        );
        let env = event_payload::envelopes_strict(ports, [&ev])
            .await
            .unwrap()
            .remove(0);
        assert_eq!(env.payload["monitor"]["status"], reason.as_str());
        assert!(env.payload["monitor"].get("exit_code").is_none());
    }
    ts.shutdown().await;
}

// ---- inventory ---------------------------------------------------------------------

const BEGIN: &str =
    "<!-- BEGIN EVENT PAYLOAD INVENTORY (generated by craft-server tests/event_conformance.rs) -->";
const END: &str = "<!-- END EVENT PAYLOAD INVENTORY -->";

/// The appendix: one row per event type, plus whether the payload the server
/// used to send (the stored domain payload, verbatim) conformed.
fn inventory() -> (String, usize) {
    let mut rows = String::new();
    let mut non_conformant = 0;
    for t in EventType::ALL {
        let doc = documented(*t);
        let stored = event_samples::sample(*t).to_value().unwrap();
        let before = if (doc.check)(&stored).is_ok() {
            "conformed"
        } else {
            non_conformant += 1;
            "**did not conform** (stored payload sent verbatim)"
        };
        let source = match doc.source {
            Source::Record(what) => format!("stored {what}; the event when the record is gone"),
            Source::Event => "the event".to_owned(),
        };
        rows.push_str(&format!(
            "| `{t}` | `{}` | {source} | {before} | conforms |\n",
            doc.payload
        ));
    }
    let table = format!(
        "{BEGIN}\n\n**{} event types: {} did not conform before the fix, {} did; all conform now.**\n\n\
         | Event type | Wire payload | Built from | Before the fix | Now |\n|---|---|---|---|---|\n{rows}\n{END}",
        EventType::ALL.len(),
        non_conformant,
        EventType::ALL.len() - non_conformant,
    );
    (table, non_conformant)
}

#[test]
fn inventory_in_the_docs_matches_the_implementation() {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/api/events.md");
    let doc = std::fs::read_to_string(&path).unwrap();
    let (table, non_conformant) = inventory();
    assert!(non_conformant > 0, "the inventory is computed, not assumed");
    let start = doc
        .find(BEGIN)
        .expect("inventory start marker in events.md");
    let end = doc.find(END).expect("inventory end marker in events.md") + END.len();
    if std::env::var_os("CRAFT_BLESS").is_some() {
        let updated = format!("{}{table}{}", &doc[..start], &doc[end..]);
        std::fs::write(&path, updated).unwrap();
        return;
    }
    assert_eq!(
        &doc[start..end],
        table,
        "docs/api/events.md inventory is stale: run CRAFT_BLESS=1 cargo test -p craft-server \
         --test event_conformance inventory"
    );
    // Every catalog type also has its catalog row with the same payload type.
    for t in EventType::ALL {
        let needle = format!("| `{t}` | `{}` |", documented(*t).payload);
        assert!(
            doc.matches(&needle).count() >= 2,
            "`{t}`: the catalog and the inventory must both say `{}`",
            documented(*t).payload
        );
    }
}
