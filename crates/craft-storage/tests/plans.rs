//! Query-plan assertions on a realistic seeded dataset: the hot queries must use indexes (no
//! table scans, no temporary sort B-trees) with 50k events and 5k items in one session.
//!
//! The statements below are the ones the adapter emits (`events.rs`, `turns.rs`, `sessions.rs`);
//! they are repeated here so a change of the production SQL that loses an index shows up as a
//! failing assertion next to the index definition.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

mod common;

use std::time::Instant;

use common::{append_n, file_env, new_session, queued_turn};
use craft_application::contract::created_event;
use craft_application::contract::root_session_in;
use craft_application::ports::{
    EventFilter, PageRequest, SessionFilter, SessionQuery, SessionSortKey, SortDirection,
    TranscriptAnchor, TranscriptFilter, WriteBatch,
};
use craft_domain::clock::Clock;
use craft_domain::entities::{AssistantMessage, Item, ItemPayload, StreamingText};
use craft_domain::ids::{ProjectId, SessionId};
use craft_domain::sequence::Ordinal;
use sqlx::{AssertSqlSafe, Connection, Row, SqliteConnection};

fn hex(id: &SessionId) -> String {
    let b = id.as_uuid();
    let s: String = b.as_bytes().iter().map(|x| format!("{x:02x}")).collect();
    format!("x'{s}'")
}

async fn plan(c: &mut SqliteConnection, sql: &str) -> String {
    let rows = sqlx::query(AssertSqlSafe(format!("EXPLAIN QUERY PLAN {sql}")))
        .fetch_all(&mut *c)
        .await
        .unwrap();
    rows.iter()
        .map(|r| r.get::<String, _>("detail"))
        .collect::<Vec<_>>()
        .join(" | ")
}

fn assert_indexed(plan: &str, table: &str, what: &str) {
    assert!(
        plan.contains(&format!("SEARCH {table} USING")),
        "{what}: expected an index search on {table}, got: {plan}"
    );
    assert!(
        !plan.contains(&format!("SCAN {table}")),
        "{what}: full scan of {table}: {plan}"
    );
    assert!(
        !plan.contains("TEMP B-TREE"),
        "{what}: needs a temporary sort: {plan}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hot_queries_use_indexes_on_a_large_session() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "big").await;
    let t0 = Instant::now();
    for _ in 0..50 {
        append_n(&store, s.id, 1000, clock.now()).await;
    }
    let turn = queued_turn(s.id, 1, None, clock.now());
    common::ports(&store)
        .turns
        .create(turn.clone())
        .await
        .unwrap();
    for chunk in 0..10u64 {
        let mut batch = WriteBatch::new();
        for i in 1..=500u64 {
            let ordinal = Ordinal::new(chunk * 500 + i).unwrap();
            let mut item = Item::new(
                s.id,
                turn.id,
                ordinal,
                ItemPayload::AssistantMessage(AssistantMessage {
                    content: StreamingText::finalized("hello world").unwrap(),
                    model: None,
                }),
                clock.now(),
            );
            item.complete(None, clock.now()).unwrap();
            batch = batch.item(item);
        }
        common::ports(&store).uow.commit(batch).await.unwrap();
    }
    // Many other sessions so the listing queries have something to choose from.
    let projects: Vec<ProjectId> = (0..5).map(|_| ProjectId::new()).collect();
    for i in 0..250 {
        let now = clock.now() + chrono::Duration::seconds(i);
        let other = root_session_in(projects[(i % 5) as usize], &format!("s{i}"), &[], now);
        common::ports(&store)
            .sessions
            .create(other.clone(), vec![created_event(&other, now)])
            .await
            .unwrap();
    }
    eprintln!(
        "seeded 50k events + 5k items + 250 sessions in {:?}",
        t0.elapsed()
    );

    let mut c = SqliteConnection::connect(&format!("sqlite://{}", env.path.display()))
        .await
        .unwrap();
    let id = hex(&s.id);
    let cols = "session_id, sequence, event_id, event_type, schema_version, turn_id, execution_id, \
        runtime_id, runtime_generation, item_id, trace_id, span_id, correlation_id, causation_id, \
        occurred_at, recorded_at, ephemeral, redaction_id, payload";

    let p = plan(&mut c, &format!(
        "SELECT {cols} FROM events WHERE session_id = {id} AND sequence > 25000 AND sequence <= 25100 \
         ORDER BY sequence LIMIT 100")).await;
    assert_indexed(&p, "events", "event range by (session, sequence)");

    let p = plan(
        &mut c,
        &format!(
            "SELECT {cols} FROM events WHERE session_id = {id} AND sequence > 100 \
         AND event_type IN ('turn.queued') ORDER BY sequence LIMIT 50"
        ),
    )
    .await;
    assert_indexed(&p, "events", "events by type");

    let p = plan(
        &mut c,
        &format!(
            "SELECT {cols} FROM events WHERE session_id = {id} AND sequence > 0 \
         AND turn_id = x'00000000000000000000000000000001' ORDER BY sequence LIMIT 50"
        ),
    )
    .await;
    assert_indexed(&p, "events", "events by turn");

    let p = plan(
        &mut c,
        "SELECT event_id FROM events WHERE event_id = x'00000000000000000000000000000001'",
    )
    .await;
    assert_indexed(&p, "events", "event by id");

    let p = plan(
        &mut c,
        &format!(
            "SELECT revision, doc FROM items WHERE session_id = {id} ORDER BY ordinal DESC LIMIT 50"
        ),
    )
    .await;
    assert_indexed(&p, "items", "transcript latest page");
    let p = plan(&mut c, &format!(
        "SELECT revision, doc FROM items WHERE session_id = {id} AND ordinal > 2500 ORDER BY ordinal ASC LIMIT 50")).await;
    assert_indexed(&p, "items", "transcript page after an ordinal");
    let p = plan(&mut c, &format!(
        "SELECT revision, doc FROM items WHERE session_id = {id} AND kind IN ('assistant_message') \
         AND ordinal < 2500 ORDER BY ordinal DESC LIMIT 50")).await;
    assert_indexed(&p, "items", "transcript page with a kind filter");

    let p = plan(
        &mut c,
        &format!(
            "SELECT revision, doc FROM turns WHERE session_id = {id} \
         AND status IN ('running', 'waiting_for_approval', 'waiting_for_input') LIMIT 1"
        ),
    )
    .await;
    assert_indexed(&p, "turns", "active turn");

    let project = hex_project(&projects[0]);
    let p = plan(
        &mut c,
        &format!(
            "SELECT updated_at AS k, id, revision, doc, last_event_sequence FROM sessions \
         WHERE (1 = 1 AND project_id = {project} AND archived_at IS NULL) \
         ORDER BY updated_at DESC, id DESC LIMIT 51"
        ),
    )
    .await;
    assert_indexed(
        &p,
        "sessions",
        "session list filtered by project, newest activity first",
    );
    let p = plan(
        &mut c,
        "SELECT updated_at AS k, id, revision, doc, last_event_sequence FROM sessions \
         WHERE (1 = 1 AND archived_at IS NULL) AND (updated_at, id) < (1800000000000000000, x'ff') \
         ORDER BY updated_at DESC, id DESC LIMIT 51",
    )
    .await;
    assert!(
        p.contains("USING INDEX idx_sessions_activity") || p.contains("USING INDEX idx_sessions_"),
        "default listing keyset: {p}"
    );
    assert!(!p.contains("TEMP B-TREE"), "{p}");

    let p = plan(
        &mut c,
        "SELECT o.id FROM outbox o WHERE o.delivered_at IS NULL ORDER BY o.id LIMIT 100",
    )
    .await;
    assert!(
        p.contains("idx_outbox_pending"),
        "outbox relay uses the partial index: {p}"
    );

    let p = plan(&mut c, &format!(
        "SELECT revision, doc FROM approval_requests WHERE session_id = {id} AND status = 'pending' \
         ORDER BY created_at, id")).await;
    assert_indexed(&p, "approval_requests", "pending approvals of a session");

    // And the real ports on this dataset behave (and are fast).
    let t = Instant::now();
    let page = common::ports(&store)
        .events
        .read_range(
            &s.id,
            Some(craft_application::contract::seq(25_000)),
            None,
            100,
            &EventFilter::default(),
        )
        .await
        .unwrap();
    assert_eq!(page.len(), 100);
    let read_ms = t.elapsed();
    let t = Instant::now();
    let tp = common::ports(&store)
        .transcript
        .page(
            &s.id,
            TranscriptAnchor::Latest,
            50,
            &TranscriptFilter::default(),
        )
        .await
        .unwrap();
    assert_eq!(tp.items.len(), 50);
    assert!(tp.has_more_before && !tp.has_more_after);
    let page_ms = t.elapsed();
    let t = Instant::now();
    let listed = common::ports(&store)
        .sessions
        .list(&SessionQuery {
            filter: SessionFilter {
                project_id: Some(projects[0]),
                ..SessionFilter::default()
            },
            sort: SessionSortKey::LastActivity,
            direction: SortDirection::Descending,
            page: PageRequest::first(50),
        })
        .await
        .unwrap();
    assert_eq!(listed.items.len(), 50);
    eprintln!(
        "event range(100) {read_ms:?}, transcript page(50) {page_ms:?}, session list(50) {:?}",
        t.elapsed()
    );
    assert!(read_ms.as_millis() < 1000 && page_ms.as_millis() < 1000);
    let _ = clock.now();
}

fn hex_project(id: &ProjectId) -> String {
    let s: String = id
        .as_uuid()
        .as_bytes()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect();
    format!("x'{s}'")
}
