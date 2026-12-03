//! Agentic memory on SQLite (migration 0020, WP12 T1): the repository contract on file and
//! in-memory databases, the migration on a fresh database, on the previous schema and on the
//! frozen version-1 fixture (existing rows intact), persistence across a reopen, and the
//! append-only history.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::borrow::Cow;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_application::contract::memory::{self as suite, MemoryFixture, content, new_memory};
use craft_application::contract::{created_event, root_session};
use craft_application::ports::{
    MemoryChangeFilter, MemoryDelete, MemoryQuery, MemoryRepository, MemoryUpdate, PageRequest,
};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::entities::{MemoryActor, MemoryOrigin, MemoryScope};
use craft_domain::ids::ProjectId;
use craft_storage::{SqliteStore, StorageConfig, embedded_migrator, latest_schema_version};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{AssertSqlSafe, Connection, SqlSafeStr, SqliteConnection};

const V1: &str = include_str!("fixtures/v0/0001_initial.sql");
const MEMORY_VERSION: i64 = 20;
const MEMORY_TABLES: [&str; 6] = [
    "memory_entries",
    "memory_revisions",
    "memory_links",
    "memory_claims",
    "memory_changes",
    "memory_feed",
];

static COUNTER: AtomicU32 = AtomicU32::new(0);

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_on_a_file_database() {
    let dir = Arc::new(tempfile::tempdir().unwrap());
    suite::run(&|clock: Arc<ManualClock>| {
        let dir = Arc::clone(&dir);
        async move {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = dir.path().join(format!("memory-{n}.db"));
            let store = SqliteStore::open_with_clock(StorageConfig::file(path), clock.clone())
                .await
                .unwrap();
            MemoryFixture {
                repo: Arc::new(store),
                clock,
            }
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn contract_on_an_in_memory_database() {
    suite::run(&|clock: Arc<ManualClock>| async move {
        let store = SqliteStore::in_memory(clock.clone()).await.unwrap();
        MemoryFixture {
            repo: Arc::new(store),
            clock,
        }
    })
    .await;
}

async fn raw(path: &std::path::Path) -> SqliteConnection {
    SqliteConnection::connect(&format!("sqlite://{}", path.display()))
        .await
        .unwrap()
}

async fn tables(path: &std::path::Path) -> Vec<String> {
    let mut c = raw(path).await;
    sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table'")
        .fetch_all(&mut c)
        .await
        .unwrap()
}

fn scope() -> MemoryScope {
    MemoryScope::Project {
        project_id: ProjectId::new(),
    }
}

/// Write a small history: two entries, an update, a delete, then prune the feed's first change.
async fn exercise(repo: &dyn MemoryRepository, clock: &ManualClock, scope: &MemoryScope) {
    let a = repo.create(new_memory(clock, scope, "keep")).await.unwrap();
    let b = repo.create(new_memory(clock, scope, "drop")).await.unwrap();
    repo.update(MemoryUpdate {
        id: a.id,
        expected_revision: Some(1),
        content: content("keep", "second", "Body two with `src/x.rs`.", &["drop"]),
        origin: MemoryOrigin::new(MemoryActor::User),
        at: clock.now(),
    })
    .await
    .unwrap();
    repo.delete(MemoryDelete {
        id: b.id,
        expected_revision: None,
        origin: MemoryOrigin::new(MemoryActor::Model),
        reason: None,
        at: clock.now(),
    })
    .await
    .unwrap();
    repo.prune_changes(1).await.unwrap();
}

async fn assert_exercised(repo: &dyn MemoryRepository, scope: &MemoryScope) {
    let active = repo
        .list(
            &MemoryQuery::active_in(vec![scope.clone()]),
            &PageRequest::default(),
        )
        .await
        .unwrap();
    assert_eq!(active.items.len(), 1);
    let keep = &active.items[0];
    assert_eq!(keep.revision, 2);
    assert_eq!(keep.content.description, "second");
    assert_eq!(repo.revisions(&keep.id).await.unwrap().len(), 2);
    assert_eq!(
        repo.backlinks(std::slice::from_ref(scope), &keep.content.links[0].to)
            .await
            .unwrap()
            .len(),
        1
    );
    let bounds = repo.feed_bounds().await.unwrap();
    assert_eq!((bounds.floor, bounds.head), (1, 4));
    let page = repo
        .changes(1, &MemoryChangeFilter::default(), 10)
        .await
        .unwrap()
        .into_page()
        .unwrap();
    assert_eq!(
        page.changes.iter().map(|c| c.seq).collect::<Vec<_>>(),
        [2, 3, 4]
    );
    assert!(
        repo.changes(0, &MemoryChangeFilter::default(), 10)
            .await
            .unwrap()
            .into_page()
            .is_err()
    );
}

#[tokio::test]
async fn fresh_database_has_the_memory_tables_and_version() {
    let env = common::file_env().await;
    // Later migrations exist (0022_instruction_activations); the database is
    // at the newest embedded version, which includes the memory migration.
    assert!(latest_schema_version() >= MEMORY_VERSION);
    let names = tables(&env.path).await;
    for t in MEMORY_TABLES {
        assert!(names.iter().any(|n| n == t), "missing table {t}");
    }
    let health = env.store.health().await.unwrap();
    assert_eq!(health.schema_version, latest_schema_version());
    assert!(health.foreign_keys);
    let report = env.store.integrity_check().await.unwrap();
    assert!(report.ok, "{:?}", report.problems);
}

#[tokio::test]
async fn memory_survives_a_restart() {
    let env = common::file_env().await;
    let s = scope();
    exercise(&env.store, &env.clock, &s).await;
    env.store.close().await;
    let reopened = SqliteStore::open_with_clock(StorageConfig::file(&env.path), env.clock.clone())
        .await
        .unwrap();
    assert_exercised(&reopened, &s).await;
    // Sequences continue after a restart; pruned sequences are never reused.
    let next = reopened
        .create(new_memory(&env.clock, &s, "later"))
        .await
        .unwrap();
    assert_eq!(next.change_seq, 5);
    reopened.close().await;
}

#[tokio::test]
async fn revisions_are_append_only_in_the_schema() {
    let env = common::file_env().await;
    let s = scope();
    exercise(&env.store, &env.clock, &s).await;
    let mut c = raw(&env.path).await;
    let err = sqlx::query("UPDATE memory_revisions SET status = 'active'")
        .execute(&mut c)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("append-only"), "{err}");
    // A second active entry with the same name cannot be inserted behind the store's back.
    let dup = sqlx::query(
        "INSERT INTO memory_entries (memory_id, scope_kind, scope_id, name, memory_type, status, \
         revision, change_seq, created_at, modified_at, doc) \
         SELECT randomblob(16), scope_kind, scope_id, name, memory_type, status, 1, 99, 0, 0, doc \
         FROM memory_entries WHERE status = 'active'",
    )
    .execute(&mut c)
    .await;
    assert!(dup.is_err());
}

fn migrator_through(max_version: i64) -> Migrator {
    let m = embedded_migrator();
    Migrator::with_migrations(
        m.iter()
            .filter(|x| x.version <= max_version)
            .cloned()
            .collect(),
    )
}

fn v1_fixture() -> Migrator {
    Migrator::with_migrations(vec![Migration::new(
        1,
        Cow::Borrowed("initial"),
        MigrationType::Simple,
        AssertSqlSafe(V1.to_owned()).into_sql_str(),
        false,
    )])
}

async fn upgrade_keeps_data(previous: Migrator) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let old = SqliteStore::open_with_migrator(StorageConfig::file(&path), clock.clone(), previous)
        .await
        .unwrap();
    let before = old.health().await.unwrap().schema_version;
    assert!(before < MEMORY_VERSION);
    let now = clock.now();
    let session = root_session("kept across the memory migration", &[], now);
    common::ports(&old)
        .sessions
        .create(session.clone(), vec![created_event(&session, now)])
        .await
        .unwrap();
    old.close().await;
    assert!(!tables(&path).await.iter().any(|t| t == "memory_entries"));

    let upgraded = SqliteStore::open_with_migrator(
        StorageConfig::file(&path),
        clock.clone(),
        embedded_migrator(),
    )
    .await
    .unwrap();
    assert_eq!(
        upgraded.health().await.unwrap().schema_version,
        latest_schema_version()
    );
    let kept = common::ports(&upgraded)
        .sessions
        .get(&session.id)
        .await
        .unwrap();
    assert_eq!(kept.value.title, "kept across the memory migration");
    let s = scope();
    exercise(&upgraded, &clock, &s).await;
    assert_exercised(&upgraded, &s).await;
    let report = upgraded.integrity_check().await.unwrap();
    assert!(report.ok, "{:?}", report.problems);
    upgraded.close().await;
}

#[tokio::test]
async fn upgrade_from_the_previous_schema_keeps_data_and_adds_memory() {
    upgrade_keeps_data(migrator_through(MEMORY_VERSION - 1)).await;
}

#[tokio::test]
async fn upgrade_from_the_frozen_version_1_fixture_keeps_data_and_adds_memory() {
    upgrade_keeps_data(v1_fixture()).await;
}
