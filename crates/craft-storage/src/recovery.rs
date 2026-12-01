//! Checkpoints, snapshots, replay manifests and the append-only redaction trail.
//!
//! # Redaction (PRD 04 14.5)
//!
//! A [`RedactionRecord`] is inserted into `redactions`, a table whose triggers reject `UPDATE`
//! and `DELETE`, in the **same transaction** that scrubs the targeted content in place:
//!
//! | Target | Scrub |
//! |---|---|
//! | `Item` | `Item::redact` (content cleared, status `Redacted`, `redaction_id` set) |
//! | `EventPayload` | payload replaced by `{"redacted":true}`; envelope and sequence kept, so the log stays gapless |
//! | `ToolIo` | tool input and artifact references cleared |
//! | `ProviderRawPayload` | raw request/response artifact references cleared |
//! | `Artifact` | metadata hash/name/storage key cleared (blob deletion is `craft-artifacts`' job) |
//!
//! The record, not the absence of data, is the audit trail. `secure_delete=FAST` zeroes freed
//! pages, but the WAL and older backups may still hold pre-redaction bytes until they are
//! checkpointed / rotated (see `docs/operations/backups.md`).

use async_trait::async_trait;
use craft_application::ports::{
    CheckpointStore, Page, PageRequest, PortError, PortResult, RedactionStore, ReplayStore,
    SnapshotStore, SortDirection,
};
use craft_domain::entities::{
    Checkpoint, Item, RedactionRecord, RedactionTarget, ReplayManifest, SessionSnapshot, Snapshot,
};
use craft_domain::ids::{CheckpointId, ExecutionId, ReplayId, SessionId, SnapshotId};
use craft_domain::sequence::Sequence;
use craft_domain::state::{ItemStatus, ReplayStatus};
use futures::TryStreamExt;
use sqlx::{AssertSqlSafe, Row, SqliteConnection};

use crate::codec::{DbId, Val, enum_name, from_doc, to_doc, ts};
use crate::error::{db, map_db};
use crate::events::REDACTED_PAYLOAD;
use crate::store::{Env, SqliteStore};
use crate::stored::{
    KeyKind, Keyset, insert, keyset_page, load, load_opt, overwrite, query_values,
};

// ---------------------------------------------------------------------------------------------
// Checkpoints
// ---------------------------------------------------------------------------------------------

async fn latest_checkpoint(
    c: &mut SqliteConnection,
    session: SessionId,
    at_or_before: Option<Sequence>,
) -> PortResult<Option<Checkpoint>> {
    let bound = if at_or_before.is_some() {
        " AND last_event_sequence IS NOT NULL AND last_event_sequence <= ?"
    } else {
        ""
    };
    let sql = format!(
        "SELECT revision, doc FROM checkpoints WHERE session_id = ?{bound} \
         ORDER BY (last_event_sequence IS NULL), last_event_sequence DESC, created_at DESC"
    );
    let mut q = sqlx::query(AssertSqlSafe(sql)).bind(session.to_db());
    if let Some(s) = at_or_before {
        q = q.bind(i64::try_from(s.get()).unwrap_or(i64::MAX));
    }
    // Newest first; corrupt or unsealed checkpoints are skipped, never returned.
    let mut rows = q.fetch(&mut *c);
    while let Some(row) = rows.try_next().await.map_err(db)? {
        let doc: String = row.try_get("doc").map_err(db)?;
        // An undecodable document is skipped like a failed integrity check.
        let Ok(cp) = serde_json::from_str::<Checkpoint>(&doc) else {
            continue;
        };
        let valid = cp
            .payload()
            .and_then(|p| p.verify_integrity().map(|()| p))
            .is_ok();
        if valid {
            return Ok(Some(cp));
        }
    }
    Ok(None)
}

#[async_trait]
impl CheckpointStore for SqliteStore {
    async fn put(&self, checkpoint: Checkpoint) -> PortResult<()> {
        checkpoint.payload().map_err(PortError::from)?;
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = insert(&mut tx, env, &checkpoint).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &CheckpointId) -> PortResult<Checkpoint> {
        let mut c = self.read_conn().await?;
        Ok(load::<Checkpoint>(&mut c, *id).await?.value)
    }

    async fn latest_valid(&self, session: &SessionId) -> PortResult<Option<Checkpoint>> {
        let mut c = self.read_conn().await?;
        latest_checkpoint(&mut c, *session, None).await
    }

    async fn latest_valid_at_or_before(
        &self,
        session: &SessionId,
        sequence: Sequence,
    ) -> PortResult<Option<Checkpoint>> {
        let mut c = self.read_conn().await?;
        latest_checkpoint(&mut c, *session, Some(sequence)).await
    }

    async fn list(&self, session: &SessionId, page: &PageRequest) -> PortResult<Page<Checkpoint>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<Checkpoint>(
            &mut c,
            Keyset {
                table: "checkpoints",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "session_id = ?".to_owned(),
                binds: vec![Val::Blob(session.to_db())],
                direction: SortDirection::Descending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }

    async fn delete(&self, id: &CheckpointId) -> PortResult<()> {
        let id = *id;
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            sqlx::query("DELETE FROM checkpoints WHERE id = ?")
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }
}

// ---------------------------------------------------------------------------------------------
// Snapshots
// ---------------------------------------------------------------------------------------------

fn decode_snapshot(row: &sqlx::sqlite::SqliteRow) -> PortResult<(Snapshot, SessionSnapshot)> {
    let doc: String = row.try_get("doc").map_err(db)?;
    let body: String = row.try_get("body").map_err(db)?;
    Ok((
        from_doc::<Snapshot>("snapshot", &doc)?,
        from_doc::<SessionSnapshot>("snapshot body", &body)?,
    ))
}

#[async_trait]
impl SnapshotStore for SqliteStore {
    async fn put(&self, snapshot: Snapshot, body: SessionSnapshot) -> PortResult<()> {
        body.validate().map_err(PortError::from)?;
        let env = self.env();
        let doc = to_doc("snapshot", &snapshot, env.max_doc)?;
        let body_text = to_doc("snapshot body", &body, env.max_doc)?;
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            sqlx::query(
                "INSERT INTO snapshots (id, session_id, kind, last_event_sequence, schema_version, \
                 created_at, revision, doc, body) VALUES (?1, ?2, ?3, ?4, ?5, ?6, 1, ?7, ?8) \
                 ON CONFLICT (id) DO UPDATE SET session_id = ?2, kind = ?3, last_event_sequence = ?4, \
                 schema_version = ?5, created_at = ?6, revision = revision + 1, doc = ?7, body = ?8",
            )
            .bind(snapshot.id.to_db())
            .bind(snapshot.session_id.to_db())
            .bind(enum_name(&snapshot.kind)?)
            .bind(snapshot.last_event_sequence.map(|s| i64::try_from(s.get()).unwrap_or(i64::MAX)))
            .bind(i64::from(snapshot.schema_version))
            .bind(ts(snapshot.created_at)?)
            .bind(doc)
            .bind(body_text)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn latest(&self, session: &SessionId) -> PortResult<Option<(Snapshot, SessionSnapshot)>> {
        let mut c = self.read_conn().await?;
        let row = sqlx::query(
            "SELECT doc, body FROM snapshots WHERE session_id = ? \
             ORDER BY (last_event_sequence IS NULL), last_event_sequence DESC, created_at DESC LIMIT 1",
        )
        .bind(session.to_db())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
        row.as_ref().map(decode_snapshot).transpose()
    }

    async fn get(&self, id: &SnapshotId) -> PortResult<(Snapshot, SessionSnapshot)> {
        let mut c = self.read_conn().await?;
        let row = sqlx::query("SELECT doc, body FROM snapshots WHERE id = ?")
            .bind(id.to_db())
            .fetch_optional(&mut *c)
            .await
            .map_err(db)?
            .ok_or_else(|| PortError::not_found("snapshot", *id))?;
        decode_snapshot(&row)
    }
}

// ---------------------------------------------------------------------------------------------
// Replay manifests
// ---------------------------------------------------------------------------------------------

#[async_trait]
impl ReplayStore for SqliteStore {
    async fn create(&self, manifest: ReplayManifest) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = insert(&mut tx, env, &manifest).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &ReplayId) -> PortResult<ReplayManifest> {
        let mut c = self.read_conn().await?;
        Ok(load::<ReplayManifest>(&mut c, *id).await?.value)
    }

    async fn update(
        &self,
        manifest: ReplayManifest,
        expected_status: ReplayStatus,
    ) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<ReplayManifest>(&mut tx, manifest.id).await?;
            if stored.value.status != expected_status {
                return Err(PortError::conflict(
                    "replay",
                    expected_status,
                    stored.value.status,
                ));
            }
            // The source of a replay never changes.
            if stored.value.source_execution_id != manifest.source_execution_id
                || stored.value.source_session_id != manifest.source_session_id
            {
                return Err(PortError::Constraint(
                    "a replay manifest's source cannot change".to_owned(),
                ));
            }
            overwrite(&mut tx, env, &manifest, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_source_execution(
        &self,
        execution: &ExecutionId,
    ) -> PortResult<Vec<ReplayManifest>> {
        let mut c = self.read_conn().await?;
        query_values::<ReplayManifest>(
            &mut c,
            "SELECT revision, doc FROM replay_manifests WHERE source_execution_id = ? \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(execution.to_db())],
        )
        .await
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<ReplayManifest>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<ReplayManifest>(
            &mut c,
            Keyset {
                table: "replay_manifests",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "source_session_id = ?".to_owned(),
                binds: vec![Val::Blob(session.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }

    async fn list_by_status(
        &self,
        status: ReplayStatus,
        limit: u32,
    ) -> PortResult<Vec<ReplayManifest>> {
        let mut c = self.read_conn().await?;
        let n = PageRequest::first(limit).effective_limit();
        query_values::<ReplayManifest>(
            &mut c,
            format!(
                "SELECT revision, doc FROM replay_manifests WHERE status = ? \
                 ORDER BY created_at, id LIMIT {n}"
            ),
            &[Val::Text(status.as_str().to_owned())],
        )
        .await
    }
}

// ---------------------------------------------------------------------------------------------
// Redactions
// ---------------------------------------------------------------------------------------------

/// Append a redaction record (no scrubbing).
pub(crate) async fn insert_redaction(
    c: &mut SqliteConnection,
    env: Env,
    record: &RedactionRecord,
) -> PortResult<()> {
    let doc = to_doc("redaction", record, env.max_doc)?;
    let r = sqlx::query(
        "INSERT INTO redactions (id, session_id, target_kind, target_id, mode, requested_at, doc) \
         VALUES (?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(record.id.to_db())
    .bind(record.session_id.to_db())
    .bind(record.target.kind_name())
    .bind(record.target.id_string())
    .bind(enum_name(&record.mode)?)
    .bind(ts(record.requested_at)?)
    .bind(doc)
    .execute(&mut *c)
    .await;
    match r {
        Ok(_) => Ok(()),
        Err(sqlx::Error::Database(d)) if d.is_unique_violation() => {
            Err(PortError::already_exists("redaction", record.id))
        }
        Err(e) => Err(map_db(&e)),
    }
}

/// Patch fields of a stored document (used for scrubs of terminal records).
async fn patch_doc(
    c: &mut SqliteConnection,
    table: &'static str,
    id: Vec<u8>,
    patch: impl FnOnce(&mut serde_json::Map<String, serde_json::Value>),
) -> PortResult<()> {
    let sql = format!("SELECT doc FROM {table} WHERE id = ?");
    let doc: Option<String> = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(id.clone())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
    let Some(doc) = doc else { return Ok(()) };
    let mut value: serde_json::Value = serde_json::from_str(&doc)
        .map_err(|_| PortError::Corrupt("stored document cannot be decoded".to_owned()))?;
    if let Some(obj) = value.as_object_mut() {
        patch(obj);
    }
    let sql = format!("UPDATE {table} SET doc = ?, revision = revision + 1 WHERE id = ?");
    sqlx::query(AssertSqlSafe(sql))
        .bind(value.to_string())
        .bind(id)
        .execute(&mut *c)
        .await
        .map_err(db)?;
    Ok(())
}

async fn scrub(c: &mut SqliteConnection, env: Env, record: &RedactionRecord) -> PortResult<()> {
    use serde_json::Value;
    match record.target {
        RedactionTarget::Item(id) => {
            if let Some(stored) = load_opt::<Item>(c, id).await?
                && stored.value.status != ItemStatus::Redacted
            {
                let mut item = stored.value;
                item.redact(record).map_err(PortError::from)?;
                overwrite(c, env, &item, stored.revision.next()).await?;
            }
        }
        RedactionTarget::EventPayload(id) => {
            for table in ["events", "events_archive"] {
                sqlx::query(AssertSqlSafe(format!(
                    "UPDATE {table} SET payload = '{REDACTED_PAYLOAD}', redaction_id = ? \
                     WHERE event_id = ? AND redaction_id IS NULL"
                )))
                .bind(record.id.to_db())
                .bind(id.to_db())
                .execute(&mut *c)
                .await
                .map_err(db)?;
            }
        }
        RedactionTarget::ToolIo(id) => {
            patch_doc(c, "tool_executions", id.to_db(), |o| {
                o.insert("input".into(), Value::Null);
                o.insert("input_artifact".into(), Value::Null);
                o.insert("output_artifact".into(), Value::Null);
            })
            .await?;
        }
        RedactionTarget::ProviderRawPayload(id) => {
            patch_doc(c, "provider_invocations", id.to_db(), |o| {
                o.insert("raw_request".into(), Value::Null);
                o.insert("raw_response".into(), Value::Null);
            })
            .await?;
        }
        RedactionTarget::Artifact(id) => {
            patch_doc(c, "artifacts", id.to_db(), |o| {
                o.insert("sha256".into(), Value::Null);
                o.insert("name".into(), Value::String("[redacted]".to_owned()));
                o.insert("storage_key".into(), Value::String(String::new()));
            })
            .await?;
            sqlx::query("UPDATE artifacts SET sha256 = NULL WHERE id = ?")
                .bind(id.to_db())
                .execute(&mut *c)
                .await
                .map_err(db)?;
        }
    }
    Ok(())
}

#[async_trait]
impl RedactionStore for SqliteStore {
    async fn append(&self, record: RedactionRecord) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            insert_redaction(&mut tx, env, &record).await?;
            scrub(&mut tx, env, &record).await
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_session(&self, session: &SessionId) -> PortResult<Vec<RedactionRecord>> {
        let mut c = self.read_conn().await?;
        let rows = sqlx::query("SELECT doc FROM redactions WHERE session_id = ? ORDER BY seq")
            .bind(session.to_db())
            .fetch_all(&mut *c)
            .await
            .map_err(db)?;
        rows.iter()
            .map(|r| {
                let doc: String = r.try_get("doc").map_err(db)?;
                from_doc::<RedactionRecord>("redaction", &doc)
            })
            .collect()
    }
}
