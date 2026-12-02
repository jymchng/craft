//! Migration 0022 (durable on-demand instruction activations, WP12 T2): the
//! repository on a fresh database, persistence across a reopen, the upgrade
//! from a version 1 database with data, and parity with the in-memory double.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::borrow::Cow;
use std::sync::Arc;

use craft_application::contract::{created_event, root_session};
use craft_application::memory::MemoryInstructionActivations;
use craft_application::ports::{ActivationKind, InstructionActivation, InstructionActivationRepo};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::ids::{SessionId, TurnId};
use craft_storage::{SqliteStore, StorageConfig, embedded_migrator, latest_schema_version};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{AssertSqlSafe, SqlSafeStr};

const V1: &str = include_str!("fixtures/v0/0001_initial.sql");

fn activation(
    session: SessionId,
    path: &str,
    kind: ActivationKind,
    sha: char,
) -> InstructionActivation {
    InstructionActivation {
        session_id: session,
        path: path.to_owned(),
        kind,
        sha256: sha.to_string().repeat(64),
        trigger: "docs/guide.md".to_owned(),
        tool_name: Some("fs_read".to_owned()),
        turn_id: Some(TurnId::new()),
        activated_at_item: Some(7),
        activated_at: test_epoch(),
    }
}

/// The same scenario on any implementation.
async fn exercise(repo: &dyn InstructionActivationRepo) -> SessionId {
    let s = SessionId::new();
    let other = SessionId::new();
    let nested = activation(s, "docs/CLAUDE.md", ActivationKind::Nested, 'a');
    let rule = activation(s, ".claude/rules/py.md", ActivationKind::Rule, 'b');
    assert!(repo.record_activation(&nested).await.unwrap());
    assert!(repo.record_activation(&rule).await.unwrap());
    // Idempotent per (session, path): a replay changes nothing.
    let mut again = nested.clone();
    again.sha256 = "c".repeat(64);
    assert!(!repo.record_activation(&again).await.unwrap());
    // Another session is independent.
    let theirs = activation(other, "docs/CLAUDE.md", ActivationKind::Nested, 'd');
    assert!(repo.record_activation(&theirs).await.unwrap());
    let listed = repo.list_activations(&s).await.unwrap();
    assert_eq!(
        listed,
        vec![nested, rule],
        "activation order, first record wins"
    );
    assert_eq!(repo.list_activations(&other).await.unwrap().len(), 1);
    assert!(
        repo.list_activations(&SessionId::new())
            .await
            .unwrap()
            .is_empty()
    );
    s
}

#[tokio::test]
async fn fresh_database_round_trips_and_survives_a_reopen() {
    let env = common::file_env().await;
    assert!(latest_schema_version() >= 22);
    let s = exercise(&env.store).await;
    env.store.close().await;
    let reopened = SqliteStore::open_with_clock(StorageConfig::file(&env.path), env.clock.clone())
        .await
        .unwrap();
    let after = reopened.list_activations(&s).await.unwrap();
    assert_eq!(after.len(), 2);
    assert_eq!(after[0].path, "docs/CLAUDE.md");
    assert_eq!(after[0].kind, ActivationKind::Nested);
    assert_eq!(after[0].activated_at_item, Some(7));
    assert_eq!(after[1].kind, ActivationKind::Rule);
    reopened.close().await;
}

#[tokio::test]
async fn the_in_memory_double_behaves_the_same() {
    exercise(&MemoryInstructionActivations::new()).await;
}

#[tokio::test]
async fn malformed_rows_are_refused_by_the_schema() {
    let env = common::file_env().await;
    let mut bad = activation(SessionId::new(), "x", ActivationKind::Nested, 'a');
    bad.sha256 = "short".to_owned();
    assert!(env.store.record_activation(&bad).await.is_err());
    let empty = activation(SessionId::new(), "", ActivationKind::Nested, 'a');
    assert!(env.store.record_activation(&empty).await.is_err());
    env.store.close().await;
}

fn v1_only() -> Migrator {
    Migrator::with_migrations(vec![Migration::new(
        1,
        Cow::Borrowed("initial"),
        MigrationType::Simple,
        AssertSqlSafe(V1.to_owned()).into_sql_str(),
        false,
    )])
}

#[tokio::test]
async fn upgrade_from_version_1_keeps_data_and_adds_the_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let v1 = SqliteStore::open_with_migrator(StorageConfig::file(&path), clock.clone(), v1_only())
        .await
        .unwrap();
    let now = clock.now();
    let session = root_session("kept", &[], now);
    common::ports(&v1)
        .sessions
        .create(session.clone(), vec![created_event(&session, now)])
        .await
        .unwrap();
    v1.close().await;

    let upgraded =
        SqliteStore::open_with_migrator(StorageConfig::file(&path), clock, embedded_migrator())
            .await
            .unwrap();
    assert_eq!(
        upgraded.health().await.unwrap().schema_version,
        latest_schema_version()
    );
    assert_eq!(
        common::ports(&upgraded)
            .sessions
            .get(&session.id)
            .await
            .unwrap()
            .value
            .title,
        "kept"
    );
    exercise(&upgraded).await;
    let report = upgraded.integrity_check().await.unwrap();
    assert!(report.ok, "{:?}", report.problems);
    upgraded.close().await;
    assert!(
        dir.path().join("craft.db.pre-migration-v1.bak").exists(),
        "backup before migrating"
    );
}
