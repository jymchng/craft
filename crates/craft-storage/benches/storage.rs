//! Criterion benchmarks of the SQLite adapter (file database, `synchronous = NORMAL`, WAL).
//!
//! Run with `cargo bench -p craft-storage`. The results and the machine they were measured on
//! are recorded in `docs/architecture/persistence.md`; the PRD 01 26.2 targets they are compared
//! against are: session create < 200 ms, event persistence < 50 ms, metadata retrieval < 100 ms.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::sync::Arc;

#[path = "../tests/common/mod.rs"]
mod common;
use common::ports;

use craft_application::contract::{created_event, queued_event, root_session_in};
use craft_application::ports::{
    AppendOptions, EventFilter, PageRequest, SessionFilter, SessionQuery, TranscriptAnchor,
    TranscriptFilter, WriteBatch,
};
use craft_domain::clock::SystemClock;
use craft_domain::entities::{AssistantMessage, Item, ItemPayload, StreamingText, Turn};
use craft_domain::ids::{ProjectId, SessionId};
use craft_domain::sequence::{Ordinal, Sequence};
use craft_storage::{SqliteStore, StorageConfig};
use criterion::{Criterion, criterion_group, criterion_main};
use tokio::runtime::Runtime;

fn setup() -> (Runtime, SqliteStore, tempfile::TempDir) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let store = rt
        .block_on(SqliteStore::open_with_clock(
            StorageConfig::file(dir.path().join("bench.db")),
            Arc::new(SystemClock),
        ))
        .unwrap();
    (rt, store, dir)
}

fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now()
}

fn bench(c: &mut Criterion) {
    let (rt, store, _dir) = setup();
    let mut g = c.benchmark_group("storage");
    g.sample_size(30);
    g.measurement_time(std::time::Duration::from_secs(4));

    // Event append: one event, one transaction.
    let session = SessionId::new();
    g.bench_function("event_append_single", |b| {
        b.iter(|| {
            rt.block_on(ports(&store).events.append(
                &session,
                vec![queued_event(session, now())],
                AppendOptions::default(),
            ))
            .unwrap()
        });
    });

    // Event append: 50 events, one transaction.
    let batched = SessionId::new();
    g.bench_function("event_append_batch_50", |b| {
        b.iter(|| {
            let batch = (0..50).map(|_| queued_event(batched, now())).collect();
            rt.block_on(
                ports(&store)
                    .events
                    .append(&batched, batch, AppendOptions::default()),
            )
            .unwrap()
        });
    });

    // Event range read: 100 events from the middle of a 20k-event session.
    let big = SessionId::new();
    rt.block_on(async {
        for _ in 0..20 {
            let batch = (0..1000).map(|_| queued_event(big, now())).collect();
            ports(&store)
                .events
                .append(&big, batch, AppendOptions::default())
                .await
                .unwrap();
        }
    });
    let mid = Sequence::new(10_000).unwrap();
    g.bench_function("event_range_read_100_of_20k", |b| {
        b.iter(|| {
            rt.block_on(ports(&store).events.read_range(
                &big,
                Some(mid),
                None,
                100,
                &EventFilter::default(),
            ))
            .unwrap()
        });
    });

    // Outbox fetch: oldest 100 undelivered rows (20k+ are pending).
    g.bench_function("outbox_fetch_100", |b| {
        b.iter(|| {
            rt.block_on(ports(&store).outbox.fetch_undelivered(100))
                .unwrap()
        });
    });

    // Session create: row + tags + the session.created event in one transaction.
    let project = ProjectId::new();
    g.bench_function("session_create", |b| {
        b.iter(|| {
            let s = root_session_in(project, "bench", &["a", "b"], now());
            rt.block_on(
                ports(&store)
                    .sessions
                    .create(s.clone(), vec![created_event(&s, now())]),
            )
            .unwrap()
        });
    });

    // Session list: first page of 50 out of the sessions created above (project filter).
    g.bench_function("session_list_page_50", |b| {
        b.iter(|| {
            rt.block_on(ports(&store).sessions.list(&SessionQuery {
                filter: SessionFilter {
                    project_id: Some(project),
                    ..SessionFilter::default()
                },
                page: PageRequest::first(50),
                ..SessionQuery::default()
            }))
            .unwrap()
        });
    });

    // Session get (metadata retrieval).
    let one = root_session_in(project, "one", &[], now());
    rt.block_on(
        ports(&store)
            .sessions
            .create(one.clone(), vec![created_event(&one, now())]),
    )
    .unwrap();
    g.bench_function("session_get", |b| {
        b.iter(|| rt.block_on(ports(&store).sessions.get(&one.id)).unwrap());
    });

    // Transcript page: latest 50 items of a 5k-item session.
    let ts = root_session_in(project, "transcript", &[], now());
    rt.block_on(async {
        ports(&store)
            .sessions
            .create(ts.clone(), vec![created_event(&ts, now())])
            .await
            .unwrap();
        let mut turn = Turn::new(ts.id, Ordinal::FIRST, None, None, now());
        turn.queue(now()).unwrap();
        ports(&store).turns.create(turn.clone()).await.unwrap();
        for chunk in 0..10u64 {
            let mut batch = WriteBatch::new();
            for i in 1..=500u64 {
                let mut item = Item::new(
                    ts.id,
                    turn.id,
                    Ordinal::new(chunk * 500 + i).unwrap(),
                    ItemPayload::AssistantMessage(AssistantMessage {
                        content: StreamingText::finalized("a typical short assistant reply")
                            .unwrap(),
                        model: None,
                    }),
                    now(),
                );
                item.complete(None, now()).unwrap();
                batch = batch.item(item);
            }
            ports(&store).uow.commit(batch).await.unwrap();
        }
    });
    g.bench_function("transcript_page_latest_50_of_5k", |b| {
        b.iter(|| {
            rt.block_on(ports(&store).transcript.page(
                &ts.id,
                TranscriptAnchor::Latest,
                50,
                &TranscriptFilter::default(),
            ))
            .unwrap()
        });
    });

    // Concurrent append: 16 tasks append one event each to the same session, per iteration.
    let contended = SessionId::new();
    g.bench_function("event_append_16_concurrent", |b| {
        b.iter(|| {
            rt.block_on(async {
                let mut hs = Vec::new();
                for _ in 0..16 {
                    let store = store.clone();
                    hs.push(tokio::spawn(async move {
                        ports(&store)
                            .events
                            .append(
                                &contended,
                                vec![queued_event(contended, now())],
                                AppendOptions::default(),
                            )
                            .await
                            .unwrap()
                    }));
                }
                for h in hs {
                    h.await.unwrap();
                }
            });
        });
    });
    g.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
