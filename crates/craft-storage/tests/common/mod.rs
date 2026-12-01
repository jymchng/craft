//! Shared helpers for the storage integration tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::Arc;

use chrono::Duration;
use craft_application::contract::{created_event, queued_event, root_session};
use craft_application::ports::{
    AppendOptions, ApprovalRepo, EventStore, ItemRepo, LeaseRepo, OutboxStore, RedactionStore,
    SessionRepo, TranscriptStore, TurnRepo, UnitOfWork,
};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::entities::{ExecutionLease, FencingToken, Session, Turn};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{RuntimeId, SessionId, WorkerId};
use craft_domain::sequence::{Generation, Ordinal};
use craft_storage::{SqliteStore, StorageConfig};

/// One handle per port, as services hold them (`Arc<dyn Port>`). The store implements many
/// ports with overlapping method names, so tests go through these typed handles.
#[derive(Clone)]
pub struct Ports {
    pub events: Arc<dyn EventStore>,
    pub outbox: Arc<dyn OutboxStore>,
    pub uow: Arc<dyn UnitOfWork>,
    pub sessions: Arc<dyn SessionRepo>,
    pub turns: Arc<dyn TurnRepo>,
    pub approvals: Arc<dyn ApprovalRepo>,
    pub leases: Arc<dyn LeaseRepo>,
    pub items: Arc<dyn ItemRepo>,
    pub transcript: Arc<dyn TranscriptStore>,
    pub redactions: Arc<dyn RedactionStore>,
}

pub fn ports(store: &SqliteStore) -> Ports {
    Ports {
        events: Arc::new(store.clone()),
        outbox: Arc::new(store.clone()),
        uow: Arc::new(store.clone()),
        sessions: Arc::new(store.clone()),
        turns: Arc::new(store.clone()),
        approvals: Arc::new(store.clone()),
        leases: Arc::new(store.clone()),
        items: Arc::new(store.clone()),
        transcript: Arc::new(store.clone()),
        redactions: Arc::new(store.clone()),
    }
}

pub struct Env {
    pub dir: tempfile::TempDir,
    pub path: PathBuf,
    pub clock: Arc<ManualClock>,
    pub store: SqliteStore,
}

/// A migrated temp-file store with a manual clock.
pub async fn file_env() -> Env {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = SqliteStore::open_with_clock(StorageConfig::file(&path), clock.clone())
        .await
        .expect("open");
    Env {
        dir,
        path,
        clock,
        store,
    }
}

/// Create a root session with its `session.created` event.
pub async fn new_session(store: &SqliteStore, clock: &ManualClock, title: &str) -> Session {
    let now = clock.now();
    let s = root_session(title, &[], now);
    ports(store)
        .sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .expect("create session");
    s
}

pub async fn append_n(
    store: &SqliteStore,
    session: SessionId,
    n: usize,
    now: chrono::DateTime<chrono::Utc>,
) {
    let batch = (0..n).map(|_| queued_event(session, now)).collect();
    ports(store)
        .events
        .append(&session, batch, AppendOptions::default())
        .await
        .expect("append");
}

pub fn queued_turn(
    session: SessionId,
    ordinal: u64,
    key: Option<&str>,
    now: chrono::DateTime<chrono::Utc>,
) -> Turn {
    let mut t = Turn::new(
        session,
        Ordinal::new(ordinal).unwrap(),
        None,
        key.map(|k| IdempotencyKey::new(k).unwrap()),
        now,
    );
    t.queue(now).unwrap();
    t
}

pub fn token(
    session: SessionId,
    runtime: RuntimeId,
    generation: u64,
    worker: WorkerId,
) -> FencingToken {
    FencingToken {
        session_id: session,
        runtime_id: runtime,
        generation: Generation::new(generation).unwrap(),
        worker_id: worker,
    }
}

pub fn lease(token: FencingToken, now: chrono::DateTime<chrono::Utc>, secs: i64) -> ExecutionLease {
    ExecutionLease::issue(token, now, Duration::seconds(secs)).unwrap()
}
