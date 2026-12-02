//! [`BackgroundStore`]: background tasks and their notices (migration 0010).
//!
//! Both records are plain typed rows (no `doc`): the port defines them field by field and every
//! field is queried or compared. Every write is one short `BEGIN IMMEDIATE` transaction on the
//! single writer, which is what makes the compare-and-set of [`BackgroundStore::update_task`],
//! the task-plus-notice settlement of [`BackgroundStore::settle_task`] and the claim of
//! [`BackgroundStore::claim_notices`] atomic. Neither record joins a
//! `WriteBatch` (see the port documentation for the crash windows).
//!
//! Ordering: tasks are "oldest first" by `(created_at, seq)`, where `seq` is the explicit
//! creation counter, so tasks created with equal timestamps keep their creation order. Notices
//! are ordered by `(created_at, id)`; `id` uses SQLite's `BINARY` collation, i.e. byte order,
//! which is the order of Rust `String`s.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    BackgroundNotice, BackgroundStore, BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus,
    NoticeKind, NoticeState, PortError, PortResult,
};
use craft_domain::ids::{ProcessId, SessionId, ToolExecutionId, TurnId};
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::codec::{DbId, Val, bind, from_ts, opt_id, opt_ts, ts};
use crate::error::{corrupt, db};
use crate::store::{SqliteStore, WriteTx};

const TASK: &str = "background_task";

/// Columns of `background_tasks` in the order [`decode_task`] reads them.
const TASK_COLUMNS: &str = "process_id, session_id, kind, description, command, \
     tool_execution_id, promoted, status, exit_code, wake, timeout_ms, deadline_at, filter, \
     events_delivered, created_at, ended_at, end_message";

const NOTICE_COLUMNS: &str = "id, session_id, process_id, kind, text, created_at, state, \
     batch_id, delivered_turn_id, delivered_at";

/// Most ids bound in one `IN (...)` list of `claim_notices` (well under SQLite's variable limit).
const CLAIM_CHUNK: usize = 256;

/// Reject a text field larger than the document bound: the port promises bounded fields, the
/// store enforces it rather than growing rows without limit.
fn bounded(what: &'static str, text: &str, max: usize) -> PortResult<()> {
    if text.len() > max {
        return Err(PortError::Constraint(format!(
            "{what} is {} bytes; the limit is {max}",
            text.len()
        )));
    }
    Ok(())
}

/// A `u64` counter as a column value; out-of-range values are refused, not saturated, so a
/// stored record always reads back equal to what was written.
fn u64_col(what: &'static str, v: u64) -> PortResult<i64> {
    i64::try_from(v).map_err(|_| PortError::Constraint(format!("{what} is out of range")))
}

fn u64_of(what: &'static str, v: i64) -> PortResult<u64> {
    u64::try_from(v).map_err(|_| corrupt(what))
}

fn count_of(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn opt_from_ts(v: Option<i64>) -> Option<DateTime<Utc>> {
    v.map(from_ts)
}

fn opt_text(v: Option<&String>) -> Val {
    v.map_or(Val::Null, |s| Val::Text(s.clone()))
}

fn decode_id<T: DbId>(row: &SqliteRow, col: &'static str) -> PortResult<T> {
    let bytes: Vec<u8> = row.try_get(col).map_err(db)?;
    T::from_db(&bytes)
}

fn decode_opt_id<T: DbId>(row: &SqliteRow, col: &'static str) -> PortResult<Option<T>> {
    let bytes: Option<Vec<u8>> = row.try_get(col).map_err(db)?;
    bytes.map(|b| T::from_db(&b)).transpose()
}

fn decode_bool(row: &SqliteRow, col: &'static str) -> PortResult<bool> {
    match row.try_get::<i64, _>(col).map_err(db)? {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(corrupt("background task flag")),
    }
}

fn decode_task(row: &SqliteRow) -> PortResult<BackgroundTask> {
    let kind: String = row.try_get("kind").map_err(db)?;
    let status: String = row.try_get("status").map_err(db)?;
    let exit_code: Option<i64> = row.try_get("exit_code").map_err(db)?;
    let timeout_ms: Option<i64> = row.try_get("timeout_ms").map_err(db)?;
    Ok(BackgroundTask {
        process_id: decode_id::<ProcessId>(row, "process_id")?,
        session_id: decode_id::<SessionId>(row, "session_id")?,
        kind: BackgroundTaskKind::parse(&kind).ok_or_else(|| corrupt("background task kind"))?,
        description: row.try_get("description").map_err(db)?,
        command: row.try_get("command").map_err(db)?,
        tool_execution_id: decode_opt_id::<ToolExecutionId>(row, "tool_execution_id")?,
        promoted: decode_bool(row, "promoted")?,
        status: BackgroundTaskStatus::parse(&status)
            .ok_or_else(|| corrupt("background task status"))?,
        exit_code: exit_code
            .map(|c| i32::try_from(c).map_err(|_| corrupt("background task exit code")))
            .transpose()?,
        wake: decode_bool(row, "wake")?,
        timeout_ms: timeout_ms
            .map(|v| u64_of("background task timeout", v))
            .transpose()?,
        deadline_at: opt_from_ts(row.try_get("deadline_at").map_err(db)?),
        filter: row.try_get("filter").map_err(db)?,
        events_delivered: u64_of(
            "background task counter",
            row.try_get("events_delivered").map_err(db)?,
        )?,
        created_at: from_ts(row.try_get("created_at").map_err(db)?),
        ended_at: opt_from_ts(row.try_get("ended_at").map_err(db)?),
        end_message: row.try_get("end_message").map_err(db)?,
    })
}

fn decode_notice(row: &SqliteRow) -> PortResult<BackgroundNotice> {
    let kind: String = row.try_get("kind").map_err(db)?;
    let state: String = row.try_get("state").map_err(db)?;
    Ok(BackgroundNotice {
        id: row.try_get("id").map_err(db)?,
        session_id: decode_id::<SessionId>(row, "session_id")?,
        process_id: decode_id::<ProcessId>(row, "process_id")?,
        kind: NoticeKind::parse(&kind).ok_or_else(|| corrupt("background notice kind"))?,
        text: row.try_get("text").map_err(db)?,
        created_at: from_ts(row.try_get("created_at").map_err(db)?),
        state: NoticeState::parse(&state).ok_or_else(|| corrupt("background notice state"))?,
        batch_id: row.try_get("batch_id").map_err(db)?,
        delivered_turn_id: decode_opt_id::<TurnId>(row, "delivered_turn_id")?,
        delivered_at: opt_from_ts(row.try_get("delivered_at").map_err(db)?),
    })
}

/// The column values of a task, in [`TASK_COLUMNS`] order, validated before any transaction
/// starts.
fn task_values(task: &BackgroundTask, max: usize) -> PortResult<Vec<Val>> {
    bounded("background task description", &task.description, max)?;
    bounded("background task command", &task.command, max)?;
    if let Some(f) = &task.filter {
        bounded("background task filter", f, max)?;
    }
    if let Some(m) = &task.end_message {
        bounded("background task end message", m, max)?;
    }
    Ok(vec![
        Val::Blob(task.process_id.to_db()),
        Val::Blob(task.session_id.to_db()),
        Val::from(task.kind.as_str()),
        Val::Text(task.description.clone()),
        Val::Text(task.command.clone()),
        opt_id(task.tool_execution_id),
        Val::from(task.promoted),
        Val::from(task.status.as_str()),
        task.exit_code.map_or(Val::Null, |c| Val::Int(i64::from(c))),
        Val::from(task.wake),
        match task.timeout_ms {
            Some(v) => Val::Int(u64_col("background task timeout", v)?),
            None => Val::Null,
        },
        opt_ts(task.deadline_at)?,
        opt_text(task.filter.as_ref()),
        Val::Int(u64_col("background task counter", task.events_delivered)?),
        Val::Int(ts(task.created_at)?),
        opt_ts(task.ended_at)?,
        opt_text(task.end_message.as_ref()),
    ])
}

/// The column values of a notice, in [`NOTICE_COLUMNS`] order, validated before any
/// transaction starts.
fn notice_values(notice: &BackgroundNotice, max: usize) -> PortResult<Vec<Val>> {
    if notice.id.is_empty() {
        return Err(PortError::Constraint(
            "a notice id must not be empty".to_owned(),
        ));
    }
    bounded("background notice id", &notice.id, max)?;
    bounded("background notice text", &notice.text, max)?;
    if let Some(b) = &notice.batch_id {
        bounded("background notice batch", b, max)?;
    }
    Ok(vec![
        Val::Text(notice.id.clone()),
        Val::Blob(notice.session_id.to_db()),
        Val::Blob(notice.process_id.to_db()),
        Val::from(notice.kind.as_str()),
        Val::Text(notice.text.clone()),
        Val::Int(ts(notice.created_at)?),
        Val::from(notice.state.as_str()),
        opt_text(notice.batch_id.as_ref()),
        opt_id(notice.delivered_turn_id),
        opt_ts(notice.delivered_at)?,
    ])
}

/// Insert a notice inside an open write transaction unless its id exists; whether it was
/// inserted.
async fn insert_notice(tx: &mut WriteTx, values: &[Val]) -> PortResult<bool> {
    let sql = format!(
        "INSERT INTO background_notices ({NOTICE_COLUMNS}) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) ON CONFLICT (id) DO NOTHING"
    );
    let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
    for v in values {
        q = bind(q, v);
    }
    Ok(q.execute(&mut **tx).await.map_err(db)?.rows_affected() == 1)
}

fn not_found(process: &ProcessId) -> PortError {
    PortError::NotFound {
        entity: TASK,
        id: process.to_string(),
    }
}

impl SqliteStore {
    async fn task_rows(&self, filter: &str, binds: Vec<Val>) -> PortResult<Vec<BackgroundTask>> {
        let sql = format!(
            "SELECT {TASK_COLUMNS} FROM background_tasks WHERE {filter} ORDER BY created_at, seq"
        );
        let mut c = self.read_conn().await?;
        let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
        for v in &binds {
            q = bind(q, v);
        }
        let rows = q.fetch_all(&mut *c).await.map_err(db)?;
        rows.iter().map(decode_task).collect()
    }
}

#[async_trait]
impl BackgroundStore for SqliteStore {
    async fn create_task(&self, task: BackgroundTask) -> PortResult<()> {
        let values = task_values(&task, self.env().max_doc)?;
        let placeholders = vec!["?"; values.len()].join(", ");
        let sql = format!(
            "INSERT INTO background_tasks ({TASK_COLUMNS}) VALUES ({placeholders}) \
             ON CONFLICT (process_id) DO NOTHING"
        );
        let mut tx = self.begin_write().await?;
        let r = async {
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
            for v in &values {
                q = bind(q, v);
            }
            // Another unique key (the tool call) still fails as `AlreadyExists` via `db`.
            let inserted = q.execute(&mut *tx).await.map_err(db)?.rows_affected();
            if inserted == 0 {
                return Err(PortError::AlreadyExists {
                    entity: TASK,
                    id: task.process_id.to_string(),
                });
            }
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn get_task(&self, process: &ProcessId) -> PortResult<BackgroundTask> {
        self.task_rows("process_id = ?", vec![Val::Blob(process.to_db())])
            .await?
            .into_iter()
            .next()
            .ok_or_else(|| not_found(process))
    }

    async fn find_by_tool_execution(
        &self,
        tool_execution: &ToolExecutionId,
    ) -> PortResult<Option<BackgroundTask>> {
        Ok(self
            .task_rows(
                "tool_execution_id = ?",
                vec![Val::Blob(tool_execution.to_db())],
            )
            .await?
            .into_iter()
            .next())
    }

    async fn update_task(
        &self,
        task: BackgroundTask,
        expected: BackgroundTaskStatus,
    ) -> PortResult<()> {
        self.settle_task(task, expected, None).await.map(|_| ())
    }

    async fn settle_task(
        &self,
        task: BackgroundTask,
        expected: BackgroundTaskStatus,
        notice: Option<BackgroundNotice>,
    ) -> PortResult<bool> {
        let values = task_values(&task, self.env().max_doc)?;
        let notice_values = notice
            .as_ref()
            .map(|n| notice_values(n, self.env().max_doc))
            .transpose()?;
        let assignments = TASK_COLUMNS
            .split(", ")
            .skip(1) // process_id is the key
            .map(|c| format!("{} = ?", c.trim()))
            .collect::<Vec<_>>()
            .join(", ");
        let update = format!("UPDATE background_tasks SET {assignments} WHERE process_id = ?");
        let select = format!("SELECT {TASK_COLUMNS} FROM background_tasks WHERE process_id = ?");
        let mut tx = self.begin_write().await?;
        let r = async {
            // Read-compare-write inside one BEGIN IMMEDIATE transaction on the single writer:
            // nothing can change the row between the comparison and the UPDATE.
            let row = sqlx::query(sqlx::AssertSqlSafe(select))
                .bind(task.process_id.to_db())
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
            let stored = match row {
                Some(row) => decode_task(&row)?,
                None => return Err(not_found(&task.process_id)),
            };
            // A terminal record never changes again (an identical rewrite is a no-op, so
            // retried writes converge). Same order of checks as the in-memory store.
            let frozen = !stored.status.is_live() && stored != task;
            if stored.status != expected || frozen {
                return Err(PortError::Conflict {
                    entity: TASK,
                    expected: expected.as_str().to_owned(),
                    actual: stored.status.as_str().to_owned(),
                });
            }
            if stored.session_id != task.session_id {
                return Err(PortError::Constraint(
                    "a background task cannot change its session".to_owned(),
                ));
            }
            if stored != task {
                let mut q = sqlx::query(sqlx::AssertSqlSafe(update));
                for v in values.iter().skip(1) {
                    q = bind(q, v);
                }
                q.bind(task.process_id.to_db())
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
            // The notice joins the same transaction: a settled task always has its notice.
            match notice_values {
                Some(values) => insert_notice(&mut tx, &values).await,
                None => Ok(false),
            }
        }
        .await;
        tx.finish(r).await
    }

    async fn list_tasks(&self, session: &SessionId) -> PortResult<Vec<BackgroundTask>> {
        self.task_rows("session_id = ?", vec![Val::Blob(session.to_db())])
            .await
    }

    async fn list_running(&self) -> PortResult<Vec<BackgroundTask>> {
        self.task_rows("status = 'running'", Vec::new()).await
    }

    async fn count_running(&self, session: Option<&SessionId>) -> PortResult<u64> {
        let mut c = self.read_conn().await?;
        let n: i64 = match session {
            Some(s) => sqlx::query_scalar(
                "SELECT COUNT(*) FROM background_tasks WHERE status = 'running' AND session_id = ?",
            )
            .bind(s.to_db())
            .fetch_one(&mut *c)
            .await
            .map_err(db)?,
            None => {
                sqlx::query_scalar("SELECT COUNT(*) FROM background_tasks WHERE status = 'running'")
                    .fetch_one(&mut *c)
                    .await
                    .map_err(db)?
            }
        };
        Ok(count_of(n))
    }

    async fn add_notice(&self, notice: BackgroundNotice) -> PortResult<bool> {
        let values = notice_values(&notice, self.env().max_doc)?;
        let mut tx = self.begin_write().await?;
        let r = insert_notice(&mut tx, &values).await;
        tx.finish(r).await
    }

    async fn sessions_with_pending_notices(&self, limit: u32) -> PortResult<Vec<SessionId>> {
        // Each session's oldest open notice decides its place; notice ids are unique, so the
        // order is total.
        let mut c = self.read_conn().await?;
        let rows: Vec<Vec<u8>> = sqlx::query_scalar(
            "SELECT session_id FROM ( \
                 SELECT session_id, created_at, id, ROW_NUMBER() OVER ( \
                     PARTITION BY session_id ORDER BY created_at, id) AS rn \
                 FROM background_notices WHERE state IN ('pending', 'claimed')) \
             WHERE rn = 1 ORDER BY created_at, id LIMIT ?",
        )
        .bind(i64::from(limit))
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter().map(|b| SessionId::from_db(b)).collect()
    }

    async fn pending_notices(&self, session: &SessionId) -> PortResult<Vec<BackgroundNotice>> {
        let sql = format!(
            "SELECT {NOTICE_COLUMNS} FROM background_notices \
             WHERE session_id = ? AND state IN ('pending', 'claimed') ORDER BY created_at, id"
        );
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(session.to_db())
            .fetch_all(&mut *c)
            .await
            .map_err(db)?;
        rows.iter().map(decode_notice).collect()
    }

    async fn claim_notices(
        &self,
        session: &SessionId,
        ids: &[String],
        batch: &str,
    ) -> PortResult<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        bounded("background notice batch", batch, self.env().max_doc)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let mut claimed = 0;
            // One transaction: the claim is all-or-nothing however many chunks it takes.
            // Duplicate ids are harmless (a notice moves out of `pending` once).
            for chunk in ids.chunks(CLAIM_CHUNK) {
                let placeholders = vec!["?"; chunk.len()].join(", ");
                let sql = format!(
                    "UPDATE background_notices SET state = 'claimed', batch_id = ? \
                     WHERE session_id = ? AND state = 'pending' AND id IN ({placeholders})"
                );
                let mut q = sqlx::query(sqlx::AssertSqlSafe(sql))
                    .bind(batch)
                    .bind(session.to_db());
                for id in chunk {
                    q = q.bind(id.as_str());
                }
                claimed += q.execute(&mut *tx).await.map_err(db)?.rows_affected();
            }
            Ok(claimed)
        }
        .await;
        tx.finish(r).await
    }

    async fn mark_delivered(
        &self,
        batch: &str,
        turn: &TurnId,
        at: DateTime<Utc>,
    ) -> PortResult<u64> {
        let at = ts(at)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            Ok(sqlx::query(
                "UPDATE background_notices \
                 SET state = 'delivered', delivered_turn_id = ?, delivered_at = ? \
                 WHERE batch_id = ? AND state = 'claimed'",
            )
            .bind(turn.to_db())
            .bind(at)
            .bind(batch)
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected())
        }
        .await;
        tx.finish(r).await
    }

    async fn drop_notices(&self, session: &SessionId, at: DateTime<Utc>) -> PortResult<u64> {
        let at = ts(at)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            Ok(sqlx::query(
                "UPDATE background_notices SET state = 'dropped', delivered_at = ? \
                 WHERE session_id = ? AND state IN ('pending', 'claimed')",
            )
            .bind(at)
            .bind(session.to_db())
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected())
        }
        .await;
        tx.finish(r).await
    }

    async fn count_wakes_since(
        &self,
        session: &SessionId,
        since: DateTime<Utc>,
    ) -> PortResult<u64> {
        let since = ts(since)?;
        let mut c = self.read_conn().await?;
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(DISTINCT batch_id) FROM background_notices \
             WHERE session_id = ? AND state = 'delivered' AND delivered_at >= ?",
        )
        .bind(session.to_db())
        .bind(since)
        .fetch_one(&mut *c)
        .await
        .map_err(db)?;
        Ok(count_of(n))
    }
}
