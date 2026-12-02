//! Migration behaviour: fresh databases, upgrades from a frozen earlier schema, checksum
//! tampering, interrupted migrations, newer-than-binary databases.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::borrow::Cow;
use std::sync::Arc;

use craft_application::contract::{created_event, queued_event, root_session};
use craft_application::ports::{AppendOptions, EventFilter, PortErrorKind};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_storage::{SqliteStore, StorageConfig, StorageError, embedded_migrator};
use sqlx::migrate::{Migration, MigrationType, Migrator};
use sqlx::{AssertSqlSafe, Connection, SqlSafeStr, SqliteConnection};

/// The schema exactly as released in version 1. Never edit this file: it is the proof that
/// version 1 databases keep upgrading. (`frozen_baseline_equals_embedded_first_migration`
/// fails if `migrations/0001_initial.sql` is ever changed instead of adding a migration.)
const V1: &str = include_str!("fixtures/v0/0001_initial.sql");

fn migrator(set: &[(i64, &str, &str)]) -> Migrator {
    Migrator::with_migrations(
        set.iter()
            .map(|(v, name, sql)| {
                Migration::new(
                    *v,
                    Cow::Owned((*name).to_owned()),
                    MigrationType::Simple,
                    AssertSqlSafe((*sql).to_owned()).into_sql_str(),
                    false,
                )
            })
            .collect(),
    )
}

const V2: &str = "ALTER TABLE sessions ADD COLUMN note TEXT;\n\
    CREATE TABLE session_notes (session_id BLOB NOT NULL, body TEXT NOT NULL) STRICT;\n\
    CREATE INDEX idx_session_notes ON session_notes (session_id);";

async fn open_with(
    path: &std::path::Path,
    clock: Arc<ManualClock>,
    m: Migrator,
) -> Result<SqliteStore, StorageError> {
    SqliteStore::open_with_migrator(StorageConfig::file(path), clock, m).await
}

async fn raw(path: &std::path::Path) -> SqliteConnection {
    SqliteConnection::connect(&format!("sqlite://{}", path.display()))
        .await
        .expect("raw connection")
}

#[test]
fn frozen_baseline_equals_embedded_first_migration() {
    let embedded = embedded_migrator();
    let first = embedded.iter().next().expect("one migration");
    assert_eq!(first.version, 1);
    assert_eq!(
        first.sql.as_str(),
        V1,
        "migrations/0001_initial.sql changed after release; add a new migration instead"
    );
}

#[test]
fn embedded_set_matches_the_migrations_directory() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    let mut files: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".sql"))
        .collect();
    files.sort();
    let embedded: Vec<String> = embedded_migrator()
        .iter()
        .map(|m| format!("{:04}_{}.sql", m.version, m.description))
        .collect();
    assert_eq!(
        files, embedded,
        "every migration file must be embedded in store.rs"
    );
}

#[tokio::test]
async fn fresh_database_has_every_prd_table() {
    let env = common::file_env().await;
    let mut c = raw(&env.path).await;
    let tables: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type IN ('table', 'view')")
            .fetch_all(&mut c)
            .await
            .unwrap();
    for t in [
        "organizations",
        "users",
        "projects",
        "workspaces",
        "sessions",
        "turns",
        "items",
        "runtimes",
        "workers",
        "attachments",
        "clients",
        "events",
        "snapshots",
        "checkpoints",
        "agents",
        "agent_executions",
        "agent_delegations",
        "providers",
        "models",
        "tools",
        "skills",
        "workflows",
        "tool_executions",
        "processes",
        "permission_policies",
        "approval_requests",
        "approval_decisions",
        "artifacts",
        "usage_records",
        "configuration",
        "schema_migrations",
        "leases",
        "executions",
        "provider_invocations",
        "replay_manifests",
        "redactions",
        "outbox",
        "idempotency_keys",
        "retention",
    ] {
        assert!(tables.iter().any(|n| n == t), "missing table {t}");
    }
    let applied: i64 =
        sqlx::query_scalar("SELECT MAX(version) FROM schema_migrations WHERE success = 1")
            .fetch_one(&mut c)
            .await
            .unwrap();
    assert_eq!(applied, craft_storage::latest_schema_version());
    let health = env.store.health().await.unwrap();
    assert!(health.foreign_keys, "foreign keys are enforced");
    assert_eq!(health.journal_mode, "wal");
    assert_eq!(health.schema_version, applied);
    let report = env.store.integrity_check().await.unwrap();
    assert!(report.ok, "{:?}", report.problems);
}

#[tokio::test]
async fn upgrade_from_frozen_v1_preserves_rows_and_takes_a_backup() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));

    // A database as the released version 1 left it, with data.
    let v1 = open_with(&path, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap();
    let now = clock.now();
    let s = root_session("kept", &["a", "b"], now);
    common::ports(&v1)
        .sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .unwrap();
    common::ports(&v1)
        .events
        .append(
            &s.id,
            vec![queued_event(s.id, now)],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    v1.close().await;

    // Upgrade with a synthetic version 2.
    let v2 = open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (2, "notes", V2)]),
    )
    .await
    .unwrap();
    assert_eq!(v2.health().await.unwrap().schema_version, 2);
    let got = common::ports(&v2).sessions.get(&s.id).await.unwrap();
    assert_eq!(got.value.title, "kept");
    assert_eq!(got.value.tags.len(), 2);
    assert_eq!(
        common::ports(&v2)
            .events
            .last_sequence(&s.id)
            .await
            .unwrap()
            .map(|x| x.get()),
        Some(2)
    );
    assert_eq!(
        common::ports(&v2)
            .events
            .read_range(&s.id, None, None, 10, &EventFilter::default())
            .await
            .unwrap()
            .len(),
        2
    );
    // New schema is usable and the old data is untouched.
    let mut c = raw(&path).await;
    sqlx::query("INSERT INTO session_notes (session_id, body) VALUES (x'00', 'n')")
        .execute(&mut c)
        .await
        .unwrap();
    v2.close().await;

    // The pre-migration copy exists and holds the version 1 schema and data.
    let backup = dir.path().join("craft.db.pre-migration-v1.bak");
    assert!(backup.exists(), "backup before migrating");
    let old = open_with(&backup, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap();
    assert_eq!(
        common::ports(&old)
            .sessions
            .get(&s.id)
            .await
            .unwrap()
            .value
            .title,
        "kept"
    );
    old.close().await;
}

#[tokio::test]
async fn a_database_newer_than_the_binary_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (2, "notes", V2)]),
    )
    .await
    .unwrap()
    .close()
    .await;
    let err = open_with(&path, clock, migrator(&[(1, "initial", V1)]))
        .await
        .unwrap_err();
    assert!(matches!(err, StorageError::Migration(_)), "{err}");
}

#[tokio::test]
async fn checksum_tampering_is_detected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    open_with(&path, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap()
        .close()
        .await;

    let tampered = format!("{V1}\n-- a comment that changes the checksum\n");
    let err = open_with(&path, clock.clone(), migrator(&[(1, "initial", &tampered)]))
        .await
        .unwrap_err();
    match err {
        StorageError::Migration(m) => assert!(m.contains("modified"), "{m}"),
        other => panic!("expected a migration error, got {other}"),
    }
    // The database itself is fine and opens with the real migration.
    open_with(&path, clock, migrator(&[(1, "initial", V1)]))
        .await
        .unwrap()
        .close()
        .await;
}

#[tokio::test]
async fn an_interrupted_migration_leaves_the_database_restartable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let v1 = open_with(&path, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap();
    let s = common::new_session(&v1, &clock, "survivor").await;
    v1.close().await;

    // Version 2 creates a table, writes a row, then fails: everything must roll back.
    let broken = "CREATE TABLE half_done (id INTEGER NOT NULL) STRICT;\n\
        INSERT INTO half_done VALUES (1);\n\
        INSERT INTO table_that_does_not_exist VALUES (1);";
    let err = open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (2, "broken", broken)]),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, StorageError::Migration(_)), "{err}");

    let mut c = raw(&path).await;
    let leftovers: Vec<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE name = 'half_done'")
            .fetch_all(&mut c)
            .await
            .unwrap();
    assert!(leftovers.is_empty(), "failed migration left {leftovers:?}");
    let applied: i64 = sqlx::query_scalar("SELECT MAX(version) FROM _sqlx_migrations")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(applied, 1, "still at the last complete version");
    drop(c);

    // Restartable: the old binary opens it, and the fixed migration then applies.
    open_with(&path, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap()
        .close()
        .await;
    let fixed = open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (2, "notes", V2)]),
    )
    .await
    .unwrap();
    assert_eq!(
        common::ports(&fixed)
            .sessions
            .get(&s.id)
            .await
            .unwrap()
            .value
            .title,
        "survivor"
    );
    assert_eq!(fixed.health().await.unwrap().schema_version, 2);
    let _ = PortErrorKind::NotFound;
}

#[tokio::test]
async fn fresh_database_has_the_hub_tables() {
    let env = common::file_env().await;
    let mut c = raw(&env.path).await;
    for t in [
        "hub_feed",
        "hub_session_state",
        "hub_seen",
        "hub_preferences",
    ] {
        let found: Option<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
                .bind(t)
                .fetch_optional(&mut c)
                .await
                .unwrap();
        assert!(found.is_some(), "missing table {t}");
    }
    let versions: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE success = 1 ORDER BY version",
    )
    .fetch_all(&mut c)
    .await
    .unwrap();
    assert!(
        versions.contains(&1) && versions.contains(&11),
        "{versions:?}"
    );
}

/// Migration `0011_hub` on a database at the previous version (v1, with data): rows survive,
/// usage is backfilled from `turn.completed`, the projection guard sits at the head (the relay
/// never counts those turns again) and no old session is flagged for attention.
#[tokio::test]
async fn hub_migration_upgrades_a_v1_database_and_backfills_usage() {
    use craft_application::ports::HubStateStore;
    use craft_domain::entities::TokenUsage;
    use craft_domain::events::payloads::TurnCompletedPayload;
    use craft_domain::events::{EventPayload, NewEvent};
    use craft_domain::ids::{CausationId, CorrelationId};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let v1 = open_with(&path, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap();
    let now = clock.now();
    let s = root_session("old", &[], now);
    let idle = root_session("idle", &[], now);
    let ports = common::ports(&v1);
    ports
        .sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .unwrap();
    ports
        .sessions
        .create(idle.clone(), vec![created_event(&idle, now)])
        .await
        .unwrap();
    let completed = |input: u64, cost: u64| {
        NewEvent::new(
            s.id,
            EventPayload::TurnCompleted(TurnCompletedPayload {
                token_usage: TokenUsage {
                    input_tokens: input,
                    output_tokens: 7,
                    cached_input_tokens: 2,
                    reasoning_tokens: 1,
                },
                cost_micro_usd: cost,
            }),
            CorrelationId::new(),
            CausationId::new(),
            now,
        )
        .unwrap()
    };
    ports
        .events
        .append(
            &s.id,
            vec![
                completed(100, 300),
                queued_event(s.id, now),
                completed(50, 200),
            ],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    v1.close().await;

    let upgraded = open_with(&path, clock.clone(), embedded_migrator())
        .await
        .unwrap();
    let st = upgraded
        .session_state(&s.id)
        .await
        .unwrap()
        .expect("backfilled");
    assert_eq!(st.usage.input_tokens, 150);
    assert_eq!(st.usage.output_tokens, 14);
    assert_eq!(st.usage.cached_input_tokens, 4);
    assert_eq!(st.usage.reasoning_tokens, 2);
    assert_eq!(st.usage.cost_micros, 500);
    assert_eq!(st.usage.turns, 2);
    assert_eq!(st.projected_sequence.map(|x| x.get()), Some(4));
    assert_eq!(st.status_sequence, None);
    let idle_state = upgraded
        .session_state(&idle.id)
        .await
        .unwrap()
        .expect("row");
    assert_eq!(idle_state.usage.turns, 0);
    assert_eq!(upgraded.feed_bounds().await.unwrap().head, None);
    // Existing rows are untouched.
    let got = common::ports(&upgraded).sessions.get(&s.id).await.unwrap();
    assert_eq!(got.value.title, "old");
    assert_eq!(
        got.value.title_source,
        craft_domain::entities::TitleSource::User,
        "records written before title_source existed are treated as user titles"
    );
    assert!(upgraded.integrity_check().await.unwrap().ok);
}

/// Branches may land a lower-numbered migration after a higher one (`0011_hub` before
/// `0003_*`): the runner applies unapplied versions by version, the read-only check notices
/// the missing one, and the pre-migration backup gets a distinct name.
#[tokio::test]
async fn a_lower_numbered_migration_is_applied_after_a_higher_one() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let high = "CREATE TABLE late_high (x INTEGER) STRICT;";
    let low = "CREATE TABLE late_low (x INTEGER) STRICT;";
    open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (11, "high", high)]),
    )
    .await
    .unwrap()
    .close()
    .await;

    let full = migrator(&[(1, "initial", V1), (3, "low", low), (11, "high", high)]);
    // Read-only: the missing lower version is reported, nothing is applied.
    let mut ro = StorageConfig::file(&path);
    ro.read_only = true;
    let err = SqliteStore::open_with_migrator(ro, clock.clone(), full)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, StorageError::Migration(m) if m.contains("migration 3")),
        "{err:?}"
    );

    let store = open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (3, "low", low), (11, "high", high)]),
    )
    .await
    .unwrap();
    store.close().await;
    let mut c = raw(&path).await;
    let versions: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE success = 1 ORDER BY version",
    )
    .fetch_all(&mut c)
    .await
    .unwrap();
    assert_eq!(versions, vec![1, 3, 11]);
    let low_table: Option<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE name = 'late_low'")
            .fetch_optional(&mut c)
            .await
            .unwrap();
    assert!(low_table.is_some());
    let backup = dir.path().join("craft.db.pre-migration-v11-m3.bak");
    assert!(backup.exists(), "a distinct pre-migration backup was taken");
}
