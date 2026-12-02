//! Migration 0004 (file snapshots, ADR 0021): the repository on a fresh
//! database, persistence across a reopen, and the upgrade from a version 1
//! database.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::borrow::Cow;
use std::sync::Arc;

use craft_application::contract::{created_event, root_session};
use craft_application::ports::{
    FileSnapshotRepo, FileState, NewFileSnapshot, RewindRecord, RewindStatus, ShellCaveat,
};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::events::payloads::{RewindBoundary, RewindMode};
use craft_domain::ids::{SessionId, ToolExecutionId, TurnId};
use craft_storage::{SqliteStore, StorageConfig, embedded_migrator, latest_schema_version};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{AssertSqlSafe, SqlSafeStr};

const V1: &str = include_str!("fixtures/v0/0001_initial.sql");
const SHA_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
const SHA_B: &str = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

fn row(
    session: SessionId,
    turn: TurnId,
    call: ToolExecutionId,
    path: &str,
    sha: Option<&str>,
) -> NewFileSnapshot {
    NewFileSnapshot {
        session_id: session,
        turn_id: turn,
        tool_execution_id: call,
        tool_name: "fs_write".to_owned(),
        workspace_root: "/w".to_owned(),
        path: path.to_owned(),
        existed_before: sha.is_some(),
        mode: Some(0o644),
        size: 3,
        blob_sha256: sha.map(str::to_owned),
        not_restorable: None,
        created_at: test_epoch(),
    }
}

async fn exercise(store: &SqliteStore) -> SessionId {
    let s = SessionId::new();
    let t = TurnId::new();
    let call = ToolExecutionId::new();
    let first = store
        .record_snapshot(row(s, t, call, "a.txt", Some(SHA_A)))
        .await
        .unwrap()
        .expect("inserted");
    // The first pre-image of (call, path) wins.
    assert!(
        store
            .record_snapshot(row(s, t, call, "a.txt", Some(SHA_B)))
            .await
            .unwrap()
            .is_none()
    );
    let second = store
        .record_snapshot(row(s, t, ToolExecutionId::new(), "new.txt", None))
        .await
        .unwrap()
        .unwrap();
    assert!(second.seq > first.seq);
    store
        .record_post_image(
            &call,
            "a.txt",
            &FileState::File {
                sha256: SHA_B.to_owned(),
            },
        )
        .await
        .unwrap();
    let caveat = ShellCaveat {
        session_id: s,
        turn_id: t,
        tool_execution_id: ToolExecutionId::new(),
        tool_name: "shell_run".to_owned(),
        reason: "shell".to_owned(),
        created_at: test_epoch(),
    };
    store.record_caveat(caveat.clone()).await.unwrap();
    store.record_caveat(caveat).await.unwrap();

    let rows = store.list_snapshots(&s).await.unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].snapshot.blob_sha256.as_deref(), Some(SHA_A));
    assert_eq!(
        rows[0].post,
        Some(FileState::File {
            sha256: SHA_B.to_owned()
        })
    );
    assert!(!rows[1].snapshot.existed_before);
    assert_eq!(rows[1].post, None);
    assert_eq!(store.list_caveats(&s).await.unwrap().len(), 1);

    assert!(store.blob_in_use(SHA_A).await.unwrap());
    store.mark_pruned(&[first.seq]).await.unwrap();
    assert!(!store.blob_in_use(SHA_A).await.unwrap());
    assert!(store.list_snapshots(&s).await.unwrap()[0].pruned);

    store
        .begin_rewind(RewindRecord {
            rewind_id: "rwd_1".to_owned(),
            session_id: s,
            to_turn_id: t,
            boundary: RewindBoundary::Before,
            mode: RewindMode::Both,
            forced: false,
            status: RewindStatus::InProgress,
            started_at: test_epoch(),
            finished_at: None,
            summary: None,
        })
        .await
        .unwrap();
    store
        .finish_rewind(
            "rwd_1",
            RewindStatus::Completed,
            serde_json::json!({"files": 1}),
            test_epoch(),
        )
        .await
        .unwrap();
    let rewinds = store.list_rewinds(&s).await.unwrap();
    assert_eq!(rewinds.len(), 1);
    assert_eq!(rewinds[0].status, RewindStatus::Completed);
    assert_eq!(rewinds[0].boundary, RewindBoundary::Before);
    assert_eq!(rewinds[0].mode, RewindMode::Both);
    assert_eq!(rewinds[0].summary, Some(serde_json::json!({"files": 1})));
    assert!(
        store
            .finish_rewind(
                "missing",
                RewindStatus::Failed,
                serde_json::json!({}),
                test_epoch()
            )
            .await
            .is_err()
    );
    s
}

#[tokio::test]
async fn fresh_database_round_trips_and_survives_a_reopen() {
    let env = common::file_env().await;
    // Version 4 is not the newest any more (0020_memory); it must be applied.
    assert!(latest_schema_version() >= 4);
    let s = exercise(&env.store).await;
    env.store.close().await;
    let reopened = SqliteStore::open_with_clock(StorageConfig::file(&env.path), env.clock.clone())
        .await
        .unwrap();
    assert_eq!(reopened.list_snapshots(&s).await.unwrap().len(), 2);
    assert_eq!(reopened.list_rewinds(&s).await.unwrap().len(), 1);
    reopened.close().await;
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
async fn upgrade_from_version_1_keeps_data_and_adds_the_tables() {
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
    upgraded.close().await;
}
