//! Migration behaviour: fresh databases, upgrades from a frozen earlier schema, checksum
//! tampering, interrupted migrations, newer-than-binary databases.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::borrow::Cow;
use std::sync::Arc;

use craft_application::contract::api_token::token_record;
use craft_application::contract::{created_event, queued_event, root_session};
use craft_application::ports::{
    ApiTokenRepo, ApiTokenSource, AppendOptions, BackgroundNotice, BackgroundStore, EventFilter,
    NoticeKind, PortErrorKind,
};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::ids::UserId;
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
        "spans",
        "api_tokens",
        "background_tasks",
        "background_notices",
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

/// Migration numbers are reserved by parallel work, so a lower number can ship
/// after a higher one (`0002` after `0003`). The runner applies every version
/// that is not applied yet, by version set rather than by the highest applied
/// version; read-only opens report it as pending; a backup is taken first.
#[tokio::test]
async fn a_lower_numbered_migration_shipped_later_is_applied() {
    const V3: &str = "CREATE TABLE gap_three (id INTEGER NOT NULL) STRICT;";
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (3, "three", V3)]),
    )
    .await
    .unwrap()
    .close()
    .await;
    let all = || migrator(&[(1, "initial", V1), (2, "notes", V2), (3, "three", V3)]);

    // A read-only open of the new build sees version 2 as pending.
    let mut ro = StorageConfig::file(&path);
    ro.read_only = true;
    let err = SqliteStore::open_with_migrator(ro.clone(), clock.clone(), all())
        .await
        .unwrap_err();
    match err {
        StorageError::Migration(m) => assert!(m.contains("[2]"), "{m}"),
        other => panic!("expected a migration error, got {other}"),
    }

    // Read-write applies it (after a backup) and keeps version 3.
    let store = open_with(&path, clock.clone(), all()).await.unwrap();
    assert_eq!(store.health().await.unwrap().schema_version, 3);
    let mut c = raw(&path).await;
    sqlx::query("INSERT INTO session_notes (session_id, body) VALUES (x'00', 'n')")
        .execute(&mut c)
        .await
        .unwrap();
    sqlx::query("INSERT INTO gap_three (id) VALUES (1)")
        .execute(&mut c)
        .await
        .unwrap();
    store.close().await;
    assert!(dir.path().join("craft.db.pre-migration-v3-m2.bak").exists());

    // Now nothing is pending, read-only opens succeed.
    SqliteStore::open_with_migrator(ro, clock, all())
        .await
        .unwrap()
        .close()
        .await;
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

/// The real version 2 (`0002_api_tokens`) applied to a version 1 database with data: rows are
/// preserved, the new table works, a pre-migration backup exists, and the upgraded database
/// reopens without migrating again.
#[tokio::test]
async fn upgrade_from_frozen_v1_to_api_tokens_keeps_data_and_adds_the_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));

    let v1 = open_with(&path, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap();
    let s = common::new_session(&v1, &clock, "before tokens").await;
    v1.close().await;

    let upgraded = SqliteStore::open_with_clock(StorageConfig::file(&path), clock.clone())
        .await
        .unwrap();
    assert_eq!(
        upgraded.health().await.unwrap().schema_version,
        craft_storage::latest_schema_version()
    );
    assert!(craft_storage::latest_schema_version() >= 2);
    assert_eq!(
        common::ports(&upgraded)
            .sessions
            .get(&s.id)
            .await
            .unwrap()
            .value
            .title,
        "before tokens"
    );
    assert!(upgraded.list().await.unwrap().is_empty());
    let record = token_record(
        "tok_upgrade",
        UserId::new(),
        clock.now(),
        ApiTokenSource::Api,
    );
    upgraded.create(record.clone()).await.unwrap();
    upgraded.close().await;
    assert!(
        dir.path().join("craft.db.pre-migration-v1.bak").exists(),
        "backup before migrating"
    );

    // Reopening the upgraded database applies nothing and keeps the record.
    let again = SqliteStore::open_with_clock(StorageConfig::file(&path), clock.clone())
        .await
        .unwrap();
    assert_eq!(again.get("tok_upgrade").await.unwrap(), record);
    let report = again.integrity_check().await.unwrap();
    assert!(report.ok, "{:?}", report.problems);
    again.close().await;
}

/// API token records survive a restart unchanged, including revocation and last use, and the
/// table refuses malformed credential material.
#[tokio::test]
async fn api_tokens_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = SqliteStore::open_with_clock(StorageConfig::file(&path), clock.clone())
        .await
        .unwrap();
    let now = clock.now();
    let api = token_record("tok_api", UserId::new(), now, ApiTokenSource::Api);
    let config = token_record(
        "tok_cfg",
        UserId::new(),
        now,
        ApiTokenSource::Config {
            reference: "server.auth.token".to_owned(),
        },
    );
    store.create(api.clone()).await.unwrap();
    store.put(config.clone()).await.unwrap();
    assert!(store.revoke("tok_api", now).await.unwrap());
    store
        .record_use("tok_cfg", now + chrono::Duration::seconds(5))
        .await
        .unwrap();
    // A second configuration token may not claim the same reference.
    let mut clash = config.clone();
    clash.id = "tok_other".to_owned();
    assert_eq!(
        store.put(clash).await.unwrap_err().kind(),
        PortErrorKind::AlreadyExists
    );
    let mut short = api.clone();
    short.id = "tok_short".to_owned();
    short.digest = vec![1; 8];
    assert_eq!(
        store.create(short).await.unwrap_err().kind(),
        PortErrorKind::Constraint
    );
    store.close().await;

    let reopened = SqliteStore::open_with_clock(StorageConfig::file(&path), clock.clone())
        .await
        .unwrap();
    let listed = reopened.list().await.unwrap();
    assert_eq!(listed.len(), 2);
    let api_after = reopened.get("tok_api").await.unwrap();
    assert_eq!(api_after.revoked_at, Some(now));
    assert_eq!(api_after.salt, api.salt);
    assert_eq!(api_after.digest, api.digest);
    let config_after = reopened.get("tok_cfg").await.unwrap();
    assert_eq!(
        config_after.last_used_at,
        Some(now + chrono::Duration::seconds(5))
    );
    assert_eq!(config_after.source, config.source);
    reopened.close().await;
}

/// Migrations developed on parallel branches can land out of order: a database already at
/// `{1, 3}` must still receive `2` when a build ships `{1, 2, 3}`. Pending migrations are
/// decided per version (not "above the highest applied"), a backup is taken first, and a
/// read-only open refuses the database until then.
#[tokio::test]
async fn a_lower_numbered_migration_that_landed_later_is_still_applied() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));
    const V3: &str = "CREATE TABLE later_feature (id INTEGER NOT NULL) STRICT;";

    // A build that had migrations 1 and 3 only.
    let first = open_with(
        &path,
        clock.clone(),
        migrator(&[(1, "initial", V1), (3, "later", V3)]),
    )
    .await
    .unwrap();
    let s = common::new_session(&first, &clock, "gap").await;
    first.close().await;

    let all = || migrator(&[(1, "initial", V1), (2, "notes", V2), (3, "later", V3)]);
    // Read-only: refused while 2 is missing, even though the highest version matches.
    let mut ro = StorageConfig::file(&path);
    ro.read_only = true;
    let err = SqliteStore::open_with_migrator(ro.clone(), clock.clone(), all())
        .await
        .unwrap_err();
    match err {
        StorageError::Migration(m) => assert!(m.contains("[2]"), "{m}"),
        other => panic!("expected a migration error, got {other}"),
    }

    // Read-write: 2 is applied, after a backup, and the data is intact.
    let upgraded = open_with(&path, clock.clone(), all()).await.unwrap();
    let mut c = raw(&path).await;
    let versions: Vec<i64> = sqlx::query_scalar(
        "SELECT version FROM _sqlx_migrations WHERE success = 1 ORDER BY version",
    )
    .fetch_all(&mut c)
    .await
    .unwrap();
    assert_eq!(versions, vec![1, 2, 3]);
    sqlx::query("INSERT INTO session_notes (session_id, body) VALUES (x'00', 'n')")
        .execute(&mut c)
        .await
        .unwrap();
    drop(c);
    assert_eq!(
        common::ports(&upgraded)
            .sessions
            .get(&s.id)
            .await
            .unwrap()
            .value
            .title,
        "gap"
    );
    upgraded.close().await;
    assert!(
        dir.path().join("craft.db.pre-migration-v3-m2.bak").exists(),
        "backup before applying the missing migration"
    );
    // Now complete: the read-only open succeeds.
    SqliteStore::open_with_migrator(ro, clock, all())
        .await
        .unwrap()
        .close()
        .await;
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

/// Applied migration versions, ascending.
async fn applied_versions(path: &std::path::Path) -> Vec<i64> {
    let mut c = raw(path).await;
    sqlx::query_scalar("SELECT version FROM _sqlx_migrations WHERE success = 1 ORDER BY version")
        .fetch_all(&mut c)
        .await
        .unwrap()
}

#[test]
fn background_work_is_version_10_and_the_newest_known() {
    let versions: Vec<i64> = embedded_migrator().iter().map(|m| m.version).collect();
    assert!(versions.contains(&10), "0010_background_work is embedded");
    assert_eq!(
        craft_storage::latest_schema_version(),
        *versions.iter().max().unwrap(),
        "latest is the maximum, not the last listed"
    );
}

#[tokio::test]
async fn upgrade_from_frozen_v1_with_rows_to_the_embedded_set_adds_background_work() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("craft.db");
    let clock = Arc::new(ManualClock::new(test_epoch()));

    // A released version-1 database with a session and its events.
    let v1 = open_with(&path, clock.clone(), migrator(&[(1, "initial", V1)]))
        .await
        .unwrap();
    let now = clock.now();
    let s = root_session("kept", &["a"], now);
    common::ports(&v1)
        .sessions
        .create(s.clone(), vec![created_event(&s, now)])
        .await
        .unwrap();
    v1.close().await;
    assert_eq!(applied_versions(&path).await, vec![1]);

    // The production migration set.
    let store = open_with(&path, clock.clone(), embedded_migrator())
        .await
        .unwrap();
    let versions = applied_versions(&path).await;
    assert!(
        versions.contains(&1) && versions.contains(&10),
        "{versions:?}"
    );
    assert_eq!(
        store.health().await.unwrap().schema_version,
        craft_storage::latest_schema_version()
    );
    // Old rows are intact ...
    let ports = common::ports(&store);
    assert_eq!(ports.sessions.get(&s.id).await.unwrap().value.title, "kept");
    assert_eq!(
        ports
            .events
            .last_sequence(&s.id)
            .await
            .unwrap()
            .map(|x| x.get()),
        Some(1)
    );
    // ... and the new tables work.
    let bg: Arc<dyn BackgroundStore> = Arc::new(store.clone());
    let task = craft_application::contract::background::task(s.id);
    bg.create_task(task.clone()).await.unwrap();
    assert_eq!(bg.get_task(&task.process_id).await.unwrap(), task);
    let notice = BackgroundNotice::pending(
        format!("exit:{}", task.process_id),
        s.id,
        task.process_id,
        NoticeKind::Exit,
        "done",
        now,
    );
    assert!(bg.add_notice(notice.clone()).await.unwrap());
    assert_eq!(bg.pending_notices(&s.id).await.unwrap(), vec![notice]);
    let report = store.integrity_check().await.unwrap();
    assert!(report.ok, "{:?}", report.problems);
    store.close().await;

    // The pre-migration copy holds the version-1 schema only.
    let backup = dir.path().join("craft.db.pre-migration-v1.bak");
    assert!(backup.exists(), "backup before migrating");
    assert_eq!(applied_versions(&backup).await, vec![1]);

    // Reopening read-only with the same build is accepted (nothing pending).
    let mut cfg = StorageConfig::file(&path);
    cfg.read_only = true;
    let ro = SqliteStore::open_with_migrator(cfg, clock, embedded_migrator())
        .await
        .unwrap();
    let ro_bg: Arc<dyn BackgroundStore> = Arc::new(ro.clone());
    assert_eq!(ro_bg.list_tasks(&s.id).await.unwrap().len(), 1);
    ro.close().await;
}
