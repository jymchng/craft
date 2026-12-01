//! The local trace store (migration 0003) and replay status listing, on SQLite
//! and the in-memory reference backend: same observable results.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use chrono::Duration;
use craft_application::memory::MemoryStore;
use craft_application::ports::{PageRequest, SpanStore};
use craft_domain::clock::test_epoch;
use craft_domain::entities::{ErrorInfo, SpanRecord, SpanStatus};
use craft_domain::ids::SessionId;
use craft_domain::trace::{SpanId, TraceId};

async fn exercise(store: Arc<dyn SpanStore>) -> Vec<String> {
    let t0 = test_epoch();
    let trace = TraceId::from_bytes([7; 16]).unwrap();
    let session = SessionId::from_uuid(uuid::Uuid::from_u128(42));
    let root_id = SpanId::from_bytes([1; 8]).unwrap();
    let child_id = SpanId::from_bytes([2; 8]).unwrap();
    let other_id = SpanId::from_bytes([3; 8]).unwrap();
    let mut out = Vec::new();

    // Start and end recorded separately (and the end first) merge into one row.
    let mut end = SpanRecord::start(
        trace,
        root_id,
        None,
        "agent.turn",
        t0 + Duration::seconds(5),
    );
    end.session_id = Some(session);
    end.end(SpanStatus::Ok, None, t0 + Duration::seconds(9));
    store.record(end).await.unwrap();
    let mut start = SpanRecord::start(trace, root_id, None, "agent.turn", t0);
    start.session_id = Some(session);
    start
        .attributes
        .insert("runtime".into(), serde_json::json!("r"));
    store.record(start).await.unwrap();
    let mut child = SpanRecord::start(
        trace,
        child_id,
        Some(root_id),
        "tool.execution",
        t0 + Duration::seconds(1),
    );
    child.session_id = Some(session);
    child.end(
        SpanStatus::Error,
        Some(ErrorInfo::new("tool.failed", "x")),
        t0 + Duration::seconds(2),
    );
    store.record(child.clone()).await.unwrap();
    // An error status is sticky.
    let mut later = child.clone();
    later.status = SpanStatus::Ok;
    later.error = None;
    store.record(later).await.unwrap();
    let mut other = SpanRecord::start(
        trace,
        other_id,
        Some(root_id),
        "provider.invocation",
        t0 + Duration::seconds(3),
    );
    other.session_id = Some(session);
    store.record(other).await.unwrap();

    let root = store.get(&root_id, Some(&trace)).await.unwrap();
    out.push(format!(
        "root start={} end={:?} status={:?} attrs={}",
        root.started_at,
        root.ended_at,
        root.status,
        root.attributes.len()
    ));
    let c = store.get(&child_id, None).await.unwrap();
    out.push(format!(
        "child status={:?} error={:?}",
        c.status,
        c.error.map(|e| e.code)
    ));
    let p1 = store
        .list_trace(&trace, &PageRequest::first(2))
        .await
        .unwrap();
    out.push(format!(
        "page1 {:?} more={}",
        p1.items.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
        p1.next_cursor.is_some()
    ));
    let p2 = store
        .list_trace(&trace, &PageRequest::after(p1.next_cursor.unwrap(), 2))
        .await
        .unwrap();
    out.push(format!(
        "page2 {:?} more={}",
        p2.items.iter().map(|s| s.name.clone()).collect::<Vec<_>>(),
        p2.next_cursor.is_some()
    ));
    let kids = store.children(&trace, &root_id, 10).await.unwrap();
    out.push(format!(
        "children {:?}",
        kids.iter().map(|s| s.name.clone()).collect::<Vec<_>>()
    ));
    let by_session = store
        .list_by_session(&session, &PageRequest::first(10))
        .await
        .unwrap();
    out.push(format!("by session {}", by_session.items.len()));
    out.push(format!(
        "missing {:?}",
        store
            .get(&SpanId::from_bytes([9; 8]).unwrap(), None)
            .await
            .map(|_| ())
            .map_err(|e| e.kind())
    ));
    out
}

#[tokio::test]
async fn span_store_merges_pages_and_matches_the_memory_backend() {
    let env = common::file_env().await;
    let sqlite = exercise(Arc::new(env.store.clone())).await;
    let memory = exercise(Arc::new(MemoryStore::new())).await;
    assert_eq!(sqlite, memory);
    assert!(sqlite[0].contains("status=Ok"), "{sqlite:?}");
    assert!(sqlite[0].contains("attrs=1"), "{sqlite:?}");
    assert!(sqlite[1].contains("Error"), "{sqlite:?}");
    assert_eq!(
        sqlite[2],
        "page1 [\"agent.turn\", \"tool.execution\"] more=true"
    );
    assert_eq!(sqlite[3], "page2 [\"provider.invocation\"] more=false");
}
