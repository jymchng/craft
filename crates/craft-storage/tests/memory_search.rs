//! Full-text search over agentic memory (migration 0021, WP12 T4): the FTS5
//! index on a fresh database and on a database upgraded from version 20 with
//! entries already stored (backfill), index maintenance on update, delete,
//! restore and purge, scope and type filters, query-syntax safety, and the
//! same ranking on SQLite and on the in-memory store.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;

use craft_application::contract::memory::{content, new_memory};
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    MemoryDelete, MemoryRepository, MemoryRestore, MemorySearch, MemorySearchQuery, MemoryUpdate,
    NewMemory,
};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::entities::{MemoryActor, MemoryOrigin, MemoryScope, MemoryType};
use craft_domain::ids::{MemoryId, ProjectId};
use craft_storage::{SqliteStore, StorageConfig, embedded_migrator};
use sqlx::migrate::Migrator;
use sqlx::{Connection, SqliteConnection};

fn scope() -> MemoryScope {
    MemoryScope::Project {
        project_id: ProjectId::new(),
    }
}

fn origin() -> MemoryOrigin {
    MemoryOrigin::new(MemoryActor::Model)
}

fn note(clock: &ManualClock, scope: &MemoryScope, name: &str, desc: &str, body: &str) -> NewMemory {
    NewMemory {
        id: MemoryId::new(),
        scope: scope.clone(),
        content: content(name, desc, body, &[]),
        origin: origin(),
        at: clock.now(),
    }
}

fn query(scopes: Vec<MemoryScope>, terms: &[&str]) -> MemorySearchQuery {
    MemorySearchQuery {
        scopes,
        types: Vec::new(),
        terms: terms.iter().map(|t| (*t).to_owned()).collect(),
        limit: 10,
    }
}

async fn names(search: &dyn MemorySearch, q: &MemorySearchQuery) -> Vec<String> {
    search
        .search(q)
        .await
        .unwrap()
        .into_iter()
        .map(|h| h.entry.content.name.to_string())
        .collect()
}

/// The same scenario on any backend; returns what the ranking checks need.
async fn scenario<S: MemoryRepository + MemorySearch>(store: &S, clock: &ManualClock) {
    let s = scope();
    let other = scope();
    store
        .create(note(
            clock,
            &s,
            "deploy-freeze",
            "No deploys on fridays",
            "Frozen on fridays.",
        ))
        .await
        .unwrap();
    store
        .create(note(
            clock,
            &s,
            "ci-cache",
            "CI cache",
            "The deploy job reuses the cache.",
        ))
        .await
        .unwrap();
    store
        .create(note(clock, &s, "db-notes", "Database", "sqlx migrations."))
        .await
        .unwrap();
    store
        .create(note(
            clock,
            &other,
            "deploy-elsewhere",
            "Deploy",
            "deploy deploy",
        ))
        .await
        .unwrap();

    // Name and description matches rank above a body match; other scopes
    // never match.
    assert_eq!(
        names(store, &query(vec![s.clone()], &["deploy"])).await,
        vec!["deploy-freeze", "ci-cache"]
    );
    assert_eq!(
        names(store, &query(vec![s.clone()], &["fridays"])).await,
        vec!["deploy-freeze"]
    );
    // Empty scopes, empty terms and query syntax match nothing.
    assert!(
        names(store, &query(Vec::new(), &["deploy"]))
            .await
            .is_empty()
    );
    assert!(names(store, &query(vec![s.clone()], &[])).await.is_empty());
    assert!(
        names(
            store,
            &query(vec![s.clone()], &["deploy\" OR \"db", "NEAR(a b)", "*"])
        )
        .await
        .is_empty()
    );
    // Types filter.
    let mut q = query(vec![s.clone()], &["deploy"]);
    q.types = vec![MemoryType::User];
    assert!(names(store, &q).await.is_empty());
}

#[tokio::test]
async fn ranking_scopes_and_query_safety_on_sqlite() {
    let env = common::file_env().await;
    scenario(&env.store, &env.clock).await;
}

#[tokio::test]
async fn ranking_scopes_and_query_safety_in_memory() {
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = MemoryStore::with_clock(clock.clone());
    scenario(&store, &clock).await;
}

#[tokio::test]
async fn the_index_follows_update_delete_restore_and_purge() {
    let env = common::file_env().await;
    let s = scope();
    let e = env
        .store
        .create(note(&env.clock, &s, "tooling", "Formatter", "Use rustfmt."))
        .await
        .unwrap();
    let q = |t: &str| query(vec![s.clone()], &[t]);
    assert_eq!(names(&env.store, &q("rustfmt")).await, vec!["tooling"]);

    let e = env
        .store
        .update(MemoryUpdate {
            id: e.id,
            expected_revision: Some(e.revision),
            content: content("tooling", "Formatter", "Use dprint.", &[]),
            origin: origin(),
            at: env.clock.now(),
        })
        .await
        .unwrap();
    assert!(names(&env.store, &q("rustfmt")).await.is_empty());
    assert_eq!(names(&env.store, &q("dprint")).await, vec!["tooling"]);

    // verified_at changes do not drop the entry from the index.
    let e = env
        .store
        .mark_verified(&e.id, e.revision, env.clock.now())
        .await
        .unwrap();
    assert_eq!(names(&env.store, &q("dprint")).await, vec!["tooling"]);

    let e = env
        .store
        .delete(MemoryDelete {
            id: e.id,
            expected_revision: Some(e.revision),
            origin: origin(),
            reason: None,
            at: env.clock.now(),
        })
        .await
        .unwrap();
    assert!(names(&env.store, &q("dprint")).await.is_empty());

    env.store
        .restore(MemoryRestore {
            id: e.id,
            from_revision: e.revision - 1,
            expected_revision: Some(e.revision),
            origin: origin(),
            at: env.clock.now(),
        })
        .await
        .unwrap();
    assert_eq!(names(&env.store, &q("dprint")).await, vec!["tooling"]);

    // A purge (rows deleted, a later task's operation) leaves no body behind
    // in the index.
    let mut c = SqliteConnection::connect(&format!("sqlite://{}", env.path.display()))
        .await
        .unwrap();
    sqlx::query("PRAGMA foreign_keys = OFF")
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::query("DELETE FROM memory_entries")
        .execute(&mut c)
        .await
        .unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM memory_search")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(left, 0);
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

#[tokio::test]
async fn upgrading_from_version_20_indexes_existing_active_entries() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let s = scope();
    let old = SqliteStore::open_with_migrator(
        StorageConfig::file(&path),
        clock.clone(),
        migrator_through(20),
    )
    .await
    .unwrap();
    assert_eq!(old.health().await.unwrap().schema_version, 20);
    let kept = old
        .create(new_memory(&clock, &s, "kept-entry"))
        .await
        .unwrap();
    let gone = old
        .create(new_memory(&clock, &s, "gone-entry"))
        .await
        .unwrap();
    old.delete(MemoryDelete {
        id: gone.id,
        expected_revision: Some(gone.revision),
        origin: origin(),
        reason: None,
        at: clock.now(),
    })
    .await
    .unwrap();
    old.close().await;

    let upgraded = SqliteStore::open_with_migrator(
        StorageConfig::file(&path),
        clock.clone(),
        embedded_migrator(),
    )
    .await
    .unwrap();
    assert!(upgraded.health().await.unwrap().schema_version >= 21);
    // `new_memory` bodies are "Body text."; descriptions are "hook for <name>".
    let hits = names(&upgraded, &query(vec![s.clone()], &["hook", "body"])).await;
    assert_eq!(hits, vec!["kept-entry"]);
    // The rows are intact and new writes are indexed too.
    assert_eq!(upgraded.get(&kept.id).await.unwrap(), kept);
    upgraded
        .create(note(&clock, &s, "after-upgrade", "Fresh", "zebra"))
        .await
        .unwrap();
    assert_eq!(
        names(&upgraded, &query(vec![s], &["zebra"])).await,
        vec!["after-upgrade"]
    );
    let report = upgraded.integrity_check().await.unwrap();
    assert!(report.ok, "{:?}", report.problems);
    upgraded.close().await;
}

#[tokio::test]
async fn a_fresh_database_has_the_search_table() {
    let env = common::file_env().await;
    let mut c = SqliteConnection::connect(&format!("sqlite://{}", env.path.display()))
        .await
        .unwrap();
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table'")
            .fetch_all(&mut c)
            .await
            .unwrap();
    assert!(tables.iter().any(|t| t == "memory_search"));
    let triggers: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'trigger'")
            .fetch_all(&mut c)
            .await
            .unwrap();
    for t in ["memory_search_ai", "memory_search_au", "memory_search_ad"] {
        assert!(triggers.iter().any(|x| x == t), "missing trigger {t}");
    }
}
