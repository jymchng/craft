//! File snapshot metadata, shell caveats and rewind operations (migration 0004, ADR 0018).
//!
//! Pre-image bytes are not stored here: rows reference blobs by SHA-256.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    FileSnapshot, FileSnapshotRepo, FileState, NewFileSnapshot, PortError, PortResult,
    RewindRecord, RewindStatus, ShellCaveat,
};
use craft_domain::events::payloads::{RewindBoundary, RewindMode};
use craft_domain::ids::{SessionId, ToolExecutionId, TurnId};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::codec::{DbId, enum_name, from_ts, ts};
use crate::error::{corrupt, db};
use crate::store::SqliteStore;

/// Longest stored rewind summary.
const MAX_SUMMARY_BYTES: usize = 256 * 1024;

fn opt_u32(v: Option<i64>) -> PortResult<Option<u32>> {
    v.map(|m| u32::try_from(m).map_err(|_| corrupt("file mode")))
        .transpose()
}

fn snapshot_from_row(row: &SqliteRow) -> PortResult<FileSnapshot> {
    let id = |c: &str| -> PortResult<Vec<u8>> { row.try_get::<Vec<u8>, _>(c).map_err(db) };
    let post_kind: Option<String> = row.try_get("post_kind").map_err(db)?;
    let post = match post_kind.as_deref() {
        None => None,
        Some("missing") => Some(FileState::Missing),
        Some("file") => Some(FileState::File {
            sha256: row
                .try_get::<Option<String>, _>("post_sha256")
                .map_err(db)?
                .ok_or_else(|| corrupt("file snapshot post-image"))?,
        }),
        Some("other") => Some(FileState::Other {
            what: row
                .try_get::<Option<String>, _>("post_what")
                .map_err(db)?
                .unwrap_or_default(),
        }),
        Some(_) => return Err(corrupt("file snapshot post-image")),
    };
    let size: i64 = row.try_get("size").map_err(db)?;
    Ok(FileSnapshot {
        seq: row.try_get("seq").map_err(db)?,
        snapshot: NewFileSnapshot {
            session_id: SessionId::from_db(&id("session_id")?)?,
            turn_id: TurnId::from_db(&id("turn_id")?)?,
            tool_execution_id: ToolExecutionId::from_db(&id("tool_execution_id")?)?,
            tool_name: row.try_get("tool_name").map_err(db)?,
            workspace_root: row.try_get("workspace_root").map_err(db)?,
            path: row.try_get("path").map_err(db)?,
            existed_before: row.try_get::<i64, _>("existed_before").map_err(db)? != 0,
            mode: opt_u32(row.try_get("mode").map_err(db)?)?,
            size: u64::try_from(size).map_err(|_| corrupt("file snapshot size"))?,
            blob_sha256: row.try_get("blob_sha256").map_err(db)?,
            not_restorable: row.try_get("not_restorable").map_err(db)?,
            created_at: from_ts(row.try_get("created_at").map_err(db)?),
        },
        post,
        pruned: row.try_get::<i64, _>("pruned").map_err(db)? != 0,
    })
}

fn parse_name<T: serde::de::DeserializeOwned>(what: &str, s: &str) -> PortResult<T> {
    serde_json::from_value(serde_json::Value::String(s.to_owned())).map_err(|_| corrupt(what))
}

fn rewind_from_row(row: &SqliteRow) -> PortResult<RewindRecord> {
    let boundary: String = row.try_get("boundary").map_err(db)?;
    let mode: String = row.try_get("mode").map_err(db)?;
    let status: String = row.try_get("status").map_err(db)?;
    let summary: Option<String> = row.try_get("summary").map_err(db)?;
    let finished: Option<i64> = row.try_get("finished_at").map_err(db)?;
    Ok(RewindRecord {
        rewind_id: row.try_get("rewind_id").map_err(db)?,
        session_id: SessionId::from_db(&row.try_get::<Vec<u8>, _>("session_id").map_err(db)?)?,
        to_turn_id: TurnId::from_db(&row.try_get::<Vec<u8>, _>("to_turn_id").map_err(db)?)?,
        boundary: parse_name::<RewindBoundary>("rewind boundary", &boundary)?,
        mode: parse_name::<RewindMode>("rewind mode", &mode)?,
        forced: row.try_get::<i64, _>("forced").map_err(db)? != 0,
        status: RewindStatus::parse(&status).ok_or_else(|| corrupt("rewind status"))?,
        started_at: from_ts(row.try_get("started_at").map_err(db)?),
        finished_at: finished.map(from_ts),
        summary: summary
            .map(|s| serde_json::from_str(&s).map_err(|_| corrupt("rewind summary")))
            .transpose()?,
    })
}

const SNAPSHOT_COLUMNS: &str = "seq, session_id, turn_id, tool_execution_id, tool_name, \
     workspace_root, path, existed_before, mode, size, blob_sha256, not_restorable, post_kind, \
     post_sha256, post_what, pruned, created_at";

#[async_trait]
impl FileSnapshotRepo for SqliteStore {
    async fn record_snapshot(&self, s: NewFileSnapshot) -> PortResult<Option<FileSnapshot>> {
        let created = ts(s.created_at)?;
        let size = i64::try_from(s.size)
            .map_err(|_| PortError::Constraint("file size out of range".to_owned()))?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let done = sqlx::query(
                "INSERT INTO file_snapshots (session_id, turn_id, tool_execution_id, tool_name, \
                 workspace_root, path, existed_before, mode, size, blob_sha256, not_restorable, \
                 created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (tool_execution_id, path) DO NOTHING",
            )
            .bind(s.session_id.to_db())
            .bind(s.turn_id.to_db())
            .bind(s.tool_execution_id.to_db())
            .bind(&s.tool_name)
            .bind(&s.workspace_root)
            .bind(&s.path)
            .bind(i64::from(s.existed_before))
            .bind(s.mode.map(i64::from))
            .bind(size)
            .bind(&s.blob_sha256)
            .bind(&s.not_restorable)
            .bind(created)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            if done.rows_affected() == 0 {
                return Ok(None);
            }
            let seq = done.last_insert_rowid();
            Ok(Some(FileSnapshot {
                seq,
                snapshot: s,
                post: None,
                pruned: false,
            }))
        }
        .await;
        tx.finish(r).await
    }

    async fn record_post_image(
        &self,
        tool_execution: &ToolExecutionId,
        path: &str,
        state: &FileState,
    ) -> PortResult<()> {
        let (kind, sha, what) = match state {
            FileState::Missing => ("missing", None, None),
            FileState::File { sha256 } => ("file", Some(sha256.as_str()), None),
            FileState::Other { what } => ("other", None, Some(what.as_str())),
        };
        let mut tx = self.begin_write().await?;
        let r = async {
            sqlx::query(
                "UPDATE file_snapshots SET post_kind = ?, post_sha256 = ?, post_what = ? \
                 WHERE tool_execution_id = ? AND path = ?",
            )
            .bind(kind)
            .bind(sha)
            .bind(what)
            .bind(tool_execution.to_db())
            .bind(path)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn record_caveat(&self, c: ShellCaveat) -> PortResult<()> {
        let created = ts(c.created_at)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            sqlx::query(
                "INSERT INTO file_snapshot_caveats (session_id, turn_id, tool_execution_id, \
                 tool_name, reason, created_at) VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (tool_execution_id) DO NOTHING",
            )
            .bind(c.session_id.to_db())
            .bind(c.turn_id.to_db())
            .bind(c.tool_execution_id.to_db())
            .bind(&c.tool_name)
            .bind(&c.reason)
            .bind(created)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn list_snapshots(&self, session: &SessionId) -> PortResult<Vec<FileSnapshot>> {
        let mut c = self.read_conn().await?;
        let sql = format!(
            "SELECT {SNAPSHOT_COLUMNS} FROM file_snapshots WHERE session_id = ? ORDER BY seq"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(session.to_db())
            .fetch_all(&mut *c)
            .await
            .map_err(db)?;
        rows.iter().map(snapshot_from_row).collect()
    }

    async fn list_caveats(&self, session: &SessionId) -> PortResult<Vec<ShellCaveat>> {
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(
            "SELECT session_id, turn_id, tool_execution_id, tool_name, reason, created_at \
             FROM file_snapshot_caveats WHERE session_id = ? ORDER BY seq",
        )
        .bind(session.to_db())
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|row| {
                Ok(ShellCaveat {
                    session_id: SessionId::from_db(
                        &row.try_get::<Vec<u8>, _>("session_id").map_err(db)?,
                    )?,
                    turn_id: TurnId::from_db(&row.try_get::<Vec<u8>, _>("turn_id").map_err(db)?)?,
                    tool_execution_id: ToolExecutionId::from_db(
                        &row.try_get::<Vec<u8>, _>("tool_execution_id")
                            .map_err(db)?,
                    )?,
                    tool_name: row.try_get("tool_name").map_err(db)?,
                    reason: row.try_get("reason").map_err(db)?,
                    created_at: from_ts(row.try_get("created_at").map_err(db)?),
                })
            })
            .collect()
    }

    async fn mark_pruned(&self, seqs: &[i64]) -> PortResult<()> {
        if seqs.is_empty() {
            return Ok(());
        }
        let mut tx = self.begin_write().await?;
        let r = async {
            for seq in seqs {
                sqlx::query("UPDATE file_snapshots SET pruned = 1 WHERE seq = ?")
                    .bind(seq)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn blob_in_use(&self, sha256: &str) -> PortResult<bool> {
        let mut c = self.read_conn().await?;
        let hit: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM file_snapshots WHERE blob_sha256 = ? AND pruned = 0 LIMIT 1",
        )
        .bind(sha256)
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
        Ok(hit.is_some())
    }

    async fn begin_rewind(&self, r: RewindRecord) -> PortResult<()> {
        let started = ts(r.started_at)?;
        let boundary = enum_name(&r.boundary)?;
        let mode = enum_name(&r.mode)?;
        let mut tx = self.begin_write().await?;
        let res = async {
            sqlx::query(
                "INSERT INTO file_rewinds (rewind_id, session_id, to_turn_id, boundary, mode, \
                 forced, status, started_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(&r.rewind_id)
            .bind(r.session_id.to_db())
            .bind(r.to_turn_id.to_db())
            .bind(boundary)
            .bind(mode)
            .bind(i64::from(r.forced))
            .bind(r.status.as_str())
            .bind(started)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(res).await
    }

    async fn finish_rewind(
        &self,
        rewind_id: &str,
        status: RewindStatus,
        summary: serde_json::Value,
        at: DateTime<Utc>,
    ) -> PortResult<()> {
        let at = ts(at)?;
        let mut text = summary.to_string();
        if text.len() > MAX_SUMMARY_BYTES {
            text = serde_json::json!({"truncated": true}).to_string();
        }
        let mut tx = self.begin_write().await?;
        let r = async {
            let done = sqlx::query(
                "UPDATE file_rewinds SET status = ?, finished_at = ?, summary = ? \
                 WHERE rewind_id = ?",
            )
            .bind(status.as_str())
            .bind(at)
            .bind(text)
            .bind(rewind_id)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            if done.rows_affected() == 0 {
                return Err(PortError::NotFound {
                    entity: "rewind",
                    id: rewind_id.to_owned(),
                });
            }
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn list_rewinds(&self, session: &SessionId) -> PortResult<Vec<RewindRecord>> {
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(
            "SELECT rewind_id, session_id, to_turn_id, boundary, mode, forced, status, \
             started_at, finished_at, summary FROM file_rewinds WHERE session_id = ? \
             ORDER BY started_at, rewind_id",
        )
        .bind(session.to_db())
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter().map(rewind_from_row).collect()
    }
}
