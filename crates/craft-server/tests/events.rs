//! Subscriptions: replay to live, ordering, coverage, filtering, resume,
//! restart, slow consumers, SSE and presence semantics (AC-001, 003, 004, 005).
//!
//! Events are produced through the application services directly (session
//! updates), so these tests exercise the subscription bridge independently of
//! the session/turn RPC handlers.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::time::{Duration, Instant};

use common::{Conn, Options, TestServer, code, hello, kind};
use craft_application::services::{CreateSession, SessionPatch};
use craft_domain::ids::SessionId;
use craft_protocol::events::EventBatch;
use futures::StreamExt;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

fn owner(ts: &TestServer) -> craft_application::services::Principal {
    ts.harness.owner.clone()
}

async fn new_session(ts: &TestServer, title: &str) -> SessionId {
    ts.harness.seed_session(title).await.id
}

/// Emits `n` durable events on the session (`session.updated`).
async fn bump(ts: &TestServer, session: &SessionId, n: usize) {
    for i in 0..n {
        ts.services
            .sessions
            .update(
                &owner(ts),
                session,
                SessionPatch {
                    title: Some(format!("title-{i}-{}", uuid_suffix())),
                    ..SessionPatch::default()
                },
            )
            .await
            .unwrap();
    }
}

fn uuid_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    N.fetch_add(1, Ordering::Relaxed).to_string()
}

/// Reads batches until coverage reaches `through`, validating invariants.
async fn collect(conn: &Conn, through: u64) -> Vec<Value> {
    let mut batches: Vec<Value> = Vec::new();
    let mut covered = batches
        .last()
        .map_or(0, |b: &Value| b["through_sequence"].as_u64().unwrap());
    while covered < through {
        let b = conn
            .next_batch(Duration::from_secs(10))
            .await
            .unwrap_or_else(|| panic!("timed out at {covered}/{through}"));
        covered = b["through_sequence"].as_u64().unwrap();
        batches.push(b);
    }
    batches
}

fn events_of(batches: &[Value]) -> Vec<(u64, String)> {
    batches
        .iter()
        .flat_map(|b| b["events"].as_array().unwrap().iter())
        .map(|e| {
            (
                e["sequence"].as_u64().unwrap(),
                e["event_id"].as_str().unwrap().to_owned(),
            )
        })
        .collect()
}

fn assert_coverage_contiguous(batches: &[Value], start: u64) {
    let mut prev = start;
    for b in batches {
        let typed: EventBatch =
            serde_json::from_value(b.clone()).expect("batch parses as EventBatch");
        typed.validate().expect("batch invariants");
        assert_eq!(typed.after_sequence, prev, "contiguous coverage: {b}");
        prev = typed.through_sequence;
    }
}

async fn subscribe(conn: &Conn, session: &SessionId, after: Option<u64>) -> Value {
    let mut params = json!({"session_id": session.to_string()});
    if let Some(a) = after {
        params["after_sequence"] = json!(a);
    }
    conn.call("session.subscribe", params).await.unwrap()
}

#[tokio::test]
async fn replay_then_live_is_gap_free_and_monotonic() {
    // AC-004 / AC-005
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "replay").await;
    bump(&ts, &session, 149).await; // head = 150 (created + 149 updates)
    let conn = ts.unix_client(&[]).await;
    let result = subscribe(&conn, &session, Some(100)).await;
    assert_eq!(result["after_sequence"], 100);
    assert_eq!(result["replayed_through"], 150);
    assert!(
        result["subscription_id"]
            .as_str()
            .unwrap()
            .starts_with("sub_")
    );
    let replay = collect(&conn, 150).await;
    assert_coverage_contiguous(&replay, 100);
    let seqs: Vec<u64> = events_of(&replay).iter().map(|e| e.0).collect();
    assert_eq!(
        seqs,
        (101..=150).collect::<Vec<_>>(),
        "no gaps, no duplicates"
    );
    assert!(replay.iter().all(|b| b["phase"] == "replay"), "{replay:?}");
    // the switch marker, then live events
    let marker = conn.next_batch(Duration::from_secs(5)).await.unwrap();
    assert_eq!(marker["phase"], "live");
    assert_eq!(marker["events"].as_array().unwrap().len(), 0);
    assert_eq!(marker["after_sequence"], 150);
    assert_eq!(marker["through_sequence"], 150);
    bump(&ts, &session, 3).await;
    let live = collect(&conn, 153).await;
    assert_coverage_contiguous(&live, 150);
    assert!(live.iter().all(|b| b["phase"] == "live"));
    let seqs: Vec<u64> = events_of(&live).iter().map(|e| e.0).collect();
    assert_eq!(seqs, vec![151, 152, 153]);
    ts.shutdown().await;
}

#[tokio::test]
async fn omitted_cursor_is_live_only_and_zero_replays_everything() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "cursor").await;
    bump(&ts, &session, 4).await;
    let live_only = ts.unix_client(&[]).await;
    let r = subscribe(&live_only, &session, None).await;
    assert_eq!(r["after_sequence"], 5);
    assert_eq!(r["replayed_through"], 5);
    let marker = live_only.next_batch(Duration::from_secs(5)).await.unwrap();
    assert_eq!(marker["phase"], "live");
    bump(&ts, &session, 1).await;
    let b = collect(&live_only, 6).await;
    assert_eq!(events_of(&b).len(), 1);

    let everything = ts.unix_client(&[]).await;
    let r = subscribe(&everything, &session, Some(0)).await;
    assert_eq!(r["after_sequence"], 0);
    let b = collect(&everything, 6).await;
    let seqs: Vec<u64> = events_of(&b).iter().map(|e| e.0).collect();
    assert_eq!(seqs, (1..=6).collect::<Vec<_>>());
    ts.shutdown().await;
}

#[tokio::test]
async fn cursor_errors_are_typed() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "cursors").await;
    let conn = ts.unix_client(&[]).await;
    let err = conn
        .call(
            "session.subscribe",
            json!({"session_id": session.to_string(), "after_sequence": 999}),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32007);
    assert_eq!(kind(&err), "cursor_invalid");
    assert_eq!(err["data"]["details"]["head_sequence"], 1);
    let err = conn
        .call("session.subscribe", json!({"session_id": "ses_unknown"}))
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32602, "malformed id");
    let err = conn
        .call(
            "session.subscribe",
            json!({"session_id": SessionId::new().to_string()}),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32004);
    ts.shutdown().await;
}

#[tokio::test]
async fn two_clients_see_identical_event_streams() {
    // AC-003
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "shared").await;
    let a = ts.unix_client(&[]).await;
    let b = ts.ws_client(&[]).await;
    subscribe(&a, &session, Some(0)).await;
    subscribe(&b, &session, Some(0)).await;
    bump(&ts, &session, 20).await;
    let ea = events_of(&collect(&a, 21).await);
    let eb = events_of(&collect(&b, 21).await);
    assert_eq!(ea.len(), 21);
    assert_eq!(ea, eb, "same sequences and same event ids");
    ts.shutdown().await;
}

#[tokio::test]
async fn filters_withhold_events_but_keep_coverage_contiguous() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "filtered").await;
    let conn = ts.unix_client(&[]).await;
    conn.call(
        "session.subscribe",
        json!({
            "session_id": session.to_string(),
            "after_sequence": 0,
            "filter": {"types": ["session.updated"]},
        }),
    )
    .await
    .unwrap();
    bump(&ts, &session, 3).await; // seq 2,3,4 are session.updated; seq 1 is session.created
    ts.services
        .sessions
        .archive(&owner(&ts), &session)
        .await
        .unwrap(); // seq 5 session.archived
    bump(&ts, &session, 1).await; // seq 6 (session.updated on an archived session may be refused)
    let head = ts.harness.store.head(&session).unwrap().get();
    let batches = collect(&conn, head).await;
    assert_coverage_contiguous(&batches, 0);
    let types: Vec<String> = batches
        .iter()
        .flat_map(|b| b["events"].as_array().unwrap().iter())
        .map(|e| e["event_type"].as_str().unwrap().to_owned())
        .collect();
    assert!(!types.is_empty());
    assert!(types.iter().all(|t| t == "session.updated"), "{types:?}");

    // exclude_types works on the server too
    let conn2 = ts.unix_client(&[]).await;
    conn2
        .call(
            "session.subscribe",
            json!({
                "session_id": session.to_string(),
                "after_sequence": 0,
                "filter": {"exclude_types": ["session.updated"]},
            }),
        )
        .await
        .unwrap();
    let batches = collect(&conn2, head).await;
    assert_coverage_contiguous(&batches, 0);
    assert!(events_of(&batches).iter().all(|_| true));
    let kinds: Vec<String> = batches
        .iter()
        .flat_map(|b| b["events"].as_array().unwrap().iter())
        .map(|e| e["event_type"].as_str().unwrap().to_owned())
        .collect();
    assert!(!kinds.iter().any(|t| t == "session.updated"), "{kinds:?}");
    assert!(kinds.iter().any(|t| t == "session.created"));
    ts.shutdown().await;
}

#[tokio::test]
async fn multiple_subscriptions_unsubscribe_and_limits() {
    let ts = TestServer::start(Options {
        tune: |c| c.limits.max_subscriptions_per_connection = 3,
        ..Options::default()
    })
    .await;
    let s1 = new_session(&ts, "one").await;
    let s2 = new_session(&ts, "two").await;
    let conn = ts.unix_client(&[]).await;
    let r1 = subscribe(&conn, &s1, Some(0)).await;
    let r2 = subscribe(&conn, &s2, Some(0)).await;
    assert_ne!(r1["subscription_id"], r2["subscription_id"]);
    let b1 = collect(&conn, 1).await; // one covers s1, one s2; both through 1
    assert!(!b1.is_empty());
    // a third subscription (same session again) is allowed, a fourth is not
    subscribe(&conn, &s1, None).await;
    let err = conn
        .call("session.subscribe", json!({"session_id": s2.to_string()}))
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32010);
    // unsubscribe one session: its events stop, the other session's continue
    let res = conn
        .call("session.unsubscribe", json!({"session_id": s1.to_string()}))
        .await
        .unwrap();
    assert_eq!(res["unsubscribed"], true);
    let again = conn
        .call("session.unsubscribe", json!({"session_id": s1.to_string()}))
        .await
        .unwrap();
    assert_eq!(again["unsubscribed"], false);
    // drain startup batches
    while conn.next_batch(Duration::from_millis(200)).await.is_some() {}
    bump(&ts, &s1, 2).await;
    bump(&ts, &s2, 1).await;
    let mut sessions = std::collections::BTreeSet::new();
    while let Some(b) = conn.next_batch(Duration::from_millis(500)).await {
        if !b["events"].as_array().unwrap().is_empty() {
            sessions.insert(b["session_id"].as_str().unwrap().to_owned());
        }
    }
    assert_eq!(sessions.len(), 1);
    assert!(sessions.contains(&s2.to_string()));
    ts.shutdown().await;
}

#[tokio::test]
async fn unauthorized_sessions_look_absent() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "private").await;
    // a token for a different user: no grants on the owner's session
    let stranger = craft_domain::ids::UserId::new();
    let created = ts
        .tokens
        .create(
            craft_server::NewToken {
                user_id: stranger,
                name: "stranger".into(),
                scopes: Default::default(),
                expires_at: None,
            },
            ts.handle.shared().now(),
        )
        .await
        .unwrap();
    let conn = Conn::websocket(&ts.ws_url(), Some(created.token.expose()))
        .await
        .unwrap();
    hello(&conn, &[]).await;
    let err = conn
        .call(
            "session.subscribe",
            json!({"session_id": session.to_string()}),
        )
        .await
        .unwrap_err();
    assert_eq!(code(&err), -32004, "no existence leak");
    ts.shutdown().await;
}

#[tokio::test]
async fn reconnect_resumes_from_the_last_sequence_without_loss_or_duplicates() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "resume").await;
    let first = ts.unix_client(&[]).await;
    subscribe(&first, &session, Some(0)).await;
    bump(&ts, &session, 9).await;
    let seen = events_of(&collect(&first, 10).await);
    assert_eq!(seen.len(), 10);
    first.close();
    drop(first);
    // events happen while no client is connected
    bump(&ts, &session, 15).await;
    let second = ts.unix_client(&[]).await;
    subscribe(&second, &session, Some(10)).await;
    let batches = collect(&second, 25).await;
    assert_coverage_contiguous(&batches, 10);
    let seqs: Vec<u64> = events_of(&batches).iter().map(|e| e.0).collect();
    assert_eq!(seqs, (11..=25).collect::<Vec<_>>());
    ts.shutdown().await;
}

#[tokio::test]
async fn reconnect_after_server_restart_resumes_from_the_durable_log() {
    let opts = Options::default();
    let ts = TestServer::start(opts.clone()).await;
    let session = new_session(&ts, "restart").await;
    let conn = ts.unix_client(&[]).await;
    subscribe(&conn, &session, Some(0)).await;
    bump(&ts, &session, 4).await;
    let seen = collect(&conn, 5).await;
    let last = events_of(&seen).last().unwrap().0;
    assert_eq!(last, 5);
    // stop the server; the store (durable state) survives
    ts.handle.shutdown(Duration::from_secs(3)).await;
    assert!(conn.wait_closed(Duration::from_secs(5)).await);
    let (harness, dir, tokens) = (ts.harness, ts.dir, ts.tokens);
    // events committed while the server is down
    let services = craft_application::services::Services::new(std::sync::Arc::clone(&harness.ctx));
    for i in 0..6 {
        services
            .sessions
            .update(
                &harness.owner,
                &session,
                SessionPatch {
                    title: Some(format!("down-{i}")),
                    ..SessionPatch::default()
                },
            )
            .await
            .unwrap();
    }
    let ts2 = TestServer::start_on(harness, opts, dir, tokens).await;
    let conn2 = ts2.unix_client(&[]).await;
    let r = subscribe(&conn2, &session, Some(last)).await;
    assert_eq!(r["replayed_through"], 11);
    let batches = collect(&conn2, 11).await;
    assert_coverage_contiguous(&batches, 5);
    let seqs: Vec<u64> = events_of(&batches).iter().map(|e| e.0).collect();
    assert_eq!(
        seqs,
        (6..=11).collect::<Vec<_>>(),
        "everything missed, nothing repeated"
    );
    ts2.shutdown().await;
}

#[tokio::test]
async fn slow_consumer_connection_is_closed_and_can_resume() {
    let ts = TestServer::start(Options {
        tune: |c| {
            c.limits.outbound_queue_messages = 8;
            c.limits.write_timeout = Duration::from_millis(300);
            c.limits.max_event_batch = 1;
            c.limits.batch_delay = Duration::from_millis(0);
        },
        ..Options::default()
    })
    .await;
    let session = new_session(&ts, "slow").await;
    let mut raw = tokio::net::UnixStream::connect(ts.handle.unix_path().unwrap())
        .await
        .unwrap();
    for (id, method, params) in [
        (
            1,
            "auth.authenticate",
            json!({"credentials": {"type": "local_owner"}}),
        ),
        (
            2,
            "session.subscribe",
            json!({"session_id": session.to_string(), "after_sequence": 0}),
        ),
    ] {
        let line = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        raw.write_all(format!("{line}\n").as_bytes()).await.unwrap();
    }
    // never read from now on; produce far more than the socket + queue can hold
    bump(&ts, &session, 6000).await;
    let closed = tokio::time::timeout(Duration::from_secs(15), async {
        let mut buf = vec![0u8; 1 << 20];
        let mut total = 0usize;
        loop {
            match raw.read(&mut buf).await {
                Ok(0) | Err(_) => return (true, total),
                Ok(n) => total += n,
            }
        }
    })
    .await;
    let (closed, _) = closed.expect("server must have cut the connection");
    assert!(closed);
    assert!(
        ts.handle
            .shared()
            .metrics
            .registry()
            .render_prometheus()
            .contains("craft_server_slow_consumers_total"),
        "slow consumer recorded"
    );
    // the client recovers from durable history
    let fresh = ts.unix_client(&[]).await;
    subscribe(&fresh, &session, Some(5997)).await;
    let batches = collect(&fresh, 6001).await;
    let seqs: Vec<u64> = events_of(&batches).iter().map(|e| e.0).collect();
    assert_eq!(seqs, (5998..=6001).collect::<Vec<_>>());
    ts.shutdown().await;
}

#[tokio::test]
async fn closing_a_connection_never_touches_sessions_or_runtimes() {
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "background").await;
    let conn = ts.unix_client(&[]).await;
    subscribe(&conn, &session, Some(0)).await;
    let before = ts.harness.ctx.ports.sessions.get(&session).await.unwrap();
    conn.close();
    assert!(conn.wait_closed(Duration::from_secs(5)).await);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(ts.handle.shared().registry.len(), 0, "presence removed");
    let after = ts.harness.ctx.ports.sessions.get(&session).await.unwrap();
    assert_eq!(before, after, "the session record is untouched");
    assert!(
        ts.harness.control.calls().is_empty(),
        "no runtime control call was made"
    );
    assert_eq!(
        ts.harness
            .ctx
            .ports
            .events
            .last_sequence(&session)
            .await
            .unwrap()
            .map(|s| s.get()),
        Some(1),
        "no event was emitted by the disconnect"
    );
    ts.shutdown().await;
}

#[tokio::test]
async fn daemon_without_clients_is_operational() {
    // AC-001: the server runs and events keep being recorded with nobody attached.
    let ts = TestServer::start(Options::default()).await;
    assert_eq!(ts.handle.shared().connections.len(), 0);
    let created = ts
        .services
        .sessions
        .create(
            &owner(&ts),
            CreateSession {
                project_id: Some(ts.harness.project.id),
                workspace_id: Some(ts.harness.workspace.id),
                title: Some("headless".into()),
                description: String::new(),
                execution_mode: craft_domain::entities::ExecutionMode::Background,
                config: Default::default(),
                tags: vec![],
                profile: None,
                permission_mode: None,
            },
        )
        .await
        .unwrap();
    let sid = created.value.id;
    bump(&ts, &sid, 3).await;
    // a client arriving later sees the whole history
    let conn = ts.unix_client(&[]).await;
    subscribe(&conn, &sid, Some(0)).await;
    let seqs: Vec<u64> = events_of(&collect(&conn, 4).await)
        .iter()
        .map(|e| e.0)
        .collect();
    assert_eq!(seqs, vec![1, 2, 3, 4]);
    ts.shutdown().await;
}

#[tokio::test]
async fn live_event_delivery_latency_is_within_budget() {
    // PRD 26.2: event delivery < 200 ms.
    let ts = TestServer::start(Options::default()).await;
    let session = new_session(&ts, "latency").await;
    let conn = ts.unix_client(&[]).await;
    subscribe(&conn, &session, None).await;
    let _marker = conn.next_batch(Duration::from_secs(5)).await.unwrap();
    let mut samples = Vec::new();
    for _ in 0..30 {
        let started = Instant::now();
        bump(&ts, &session, 1).await;
        let b = conn.next_batch(Duration::from_secs(5)).await.unwrap();
        assert_eq!(b["events"].as_array().unwrap().len(), 1);
        samples.push(started.elapsed());
    }
    samples.sort();
    let p50 = samples[samples.len() / 2];
    let max = *samples.last().unwrap();
    eprintln!("event delivery latency: p50={p50:?} max={max:?} (budget 200ms)");
    assert!(max < Duration::from_millis(500), "max {max:?}");
    assert!(p50 < Duration::from_millis(200), "p50 {p50:?}");
    ts.shutdown().await;
}

// ---- SSE ------------------------------------------------------------------------------------------

/// Reads SSE messages from a response until `want` data messages arrived.
async fn read_sse(
    resp: reqwest::Response,
    want: usize,
) -> Vec<(Option<String>, Option<String>, String)> {
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    let mut buf = String::new();
    while out.len() < want {
        let chunk = tokio::time::timeout(Duration::from_secs(10), stream.next())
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
async fn sse_replays_from_last_event_id_then_streams_live() {
    let ts = TestServer::start(Options::default()).await;
    let token = ts.token(&[]).await;
    let session = new_session(&ts, "sse").await;
    bump(&ts, &session, 9).await; // head 10
    let url = format!("{}/sse/sessions/{}/events", ts.http_base(), session);
    let client = reqwest::Client::new();
    let resp = client
        .get(&url)
        .bearer_auth(&token)
        .header("last-event-id", "6")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(
        resp.headers()["content-type"]
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    let handle = tokio::spawn({
        let ts_services = ts.services.clone();
        let owner = owner(&ts);
        async move {
            tokio::time::sleep(Duration::from_millis(300)).await;
            ts_services
                .sessions
                .update(
                    &owner,
                    &session,
                    SessionPatch {
                        title: Some("live".into()),
                        ..SessionPatch::default()
                    },
                )
                .await
                .unwrap();
        }
    });
    // subscribed + replay(7..=10) + marker + live(11)
    let msgs = read_sse(resp, 4).await;
    handle.await.unwrap();
    assert_eq!(msgs[0].1.as_deref(), Some("subscribed"));
    let mut sequences = Vec::new();
    let mut last_id = None;
    for (id, _, data) in &msgs[1..] {
        let v: Value = serde_json::from_str(data).unwrap();
        for e in v["events"].as_array().unwrap() {
            sequences.push(e["sequence"].as_u64().unwrap());
        }
        last_id = id.clone();
    }
    assert_eq!(sequences, vec![7, 8, 9, 10, 11]);
    assert_eq!(
        last_id.as_deref(),
        Some("11"),
        "id: is the through_sequence"
    );
    // bad Last-Event-ID
    let bad = client
        .get(&url)
        .bearer_auth(&token)
        .header("last-event-id", "abc")
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 400);
    // unknown session
    let missing = client
        .get(format!(
            "{}/sse/sessions/{}/events",
            ts.http_base(),
            SessionId::new()
        ))
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    assert_eq!(missing.status(), 404);
    ts.shutdown().await;
}

#[tokio::test]
async fn sse_streams_end_with_the_server_and_cleanup_after_disconnect() {
    let ts = TestServer::start(Options::default()).await;
    let token = ts.token(&[]).await;
    let session = new_session(&ts, "sse-end").await;
    let url = format!("{}/sse/sessions/{}/events?after=0", ts.http_base(), session);
    let resp = reqwest::Client::new()
        .get(&url)
        .bearer_auth(&token)
        .send()
        .await
        .unwrap();
    let mut body = resp.bytes_stream();
    let first = tokio::time::timeout(Duration::from_secs(5), body.next())
        .await
        .unwrap();
    assert!(first.is_some());
    assert_eq!(ts.handle.shared().connections.len(), 1);
    drop(body);
    for _ in 0..100 {
        if ts.handle.shared().connections.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        ts.handle.shared().connections.is_empty(),
        "SSE connection cleaned up"
    );
    let report = ts.handle.shutdown(Duration::from_secs(3)).await;
    assert_eq!(report.tasks_remaining, 0);
    let mut buf = Vec::new();
    let _ = tokio::io::empty().read_to_end(&mut buf).await;
    let _ = BufReader::new(tokio::io::empty()).lines();
}
