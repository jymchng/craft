//! [`HubStateStore`]: the agent hub feed, projection, seen markers and preferences (migration
//! `0011_hub`, ADR 0020).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    FeedBounds, FeedData, FeedEntry, FeedKind, FeedScope, HubStateStore, NewFeedEntry, PortError,
    PortResult, SeenMarker, SessionActivity, SessionHubState, SessionUsage, StoredPreferences,
};
use craft_domain::entities::ApprovalRequest;
use craft_domain::ids::{ApprovalId, SessionId, UserId};
use craft_domain::sequence::Sequence;
use craft_domain::state::ApprovalStatus;
use sqlx::Row;
use sqlx::sqlite::SqliteRow;

use crate::codec::{DbId, Val, from_doc, from_ts, to_doc, ts};
use crate::error::{corrupt, db};
use crate::store::SqliteStore;
use crate::stored::query_values;

const FEED_COLUMNS: &str = "feed_sequence, session_id, event_sequence, kind, owner_id, \
    project_id, principal_id, workspace_path, occurred_at, data";

const STATE_COLUMNS: &str = "session_id, projected_sequence, status_sequence, activity, \
    input_tokens, output_tokens, cached_input_tokens, reasoning_tokens, cost_micros, turns";

fn i64_of(v: u64) -> PortResult<i64> {
    i64::try_from(v).map_err(|_| PortError::Constraint("value out of range".to_owned()))
}

fn u64_of(v: i64) -> PortResult<u64> {
    u64::try_from(v).map_err(|_| corrupt("negative counter"))
}

fn seq_of(v: Option<i64>) -> PortResult<Option<Sequence>> {
    v.map(|n| {
        u64::try_from(n)
            .ok()
            .and_then(|n| Sequence::new(n).ok())
            .ok_or_else(|| corrupt("sequence"))
    })
    .transpose()
}

fn opt_seq(s: Option<Sequence>) -> PortResult<Option<i64>> {
    s.map(|s| i64_of(s.get())).transpose()
}

fn opt_id<T: DbId>(row: &SqliteRow, col: &str) -> PortResult<Option<T>> {
    let bytes: Option<Vec<u8>> = row.try_get(col).map_err(db)?;
    bytes.map(|b| T::from_db(&b)).transpose()
}

fn feed_row(row: &SqliteRow) -> PortResult<FeedEntry> {
    let kind: String = row.try_get("kind").map_err(db)?;
    let data: String = row.try_get("data").map_err(db)?;
    let feed_sequence: i64 = row.try_get("feed_sequence").map_err(db)?;
    Ok(FeedEntry {
        feed_sequence: u64_of(feed_sequence)?,
        entry: NewFeedEntry {
            session_id: opt_id(row, "session_id")?,
            event_sequence: seq_of(row.try_get("event_sequence").map_err(db)?)?,
            kind: FeedKind::parse(&kind).ok_or_else(|| corrupt("feed kind"))?,
            scope: FeedScope {
                owner_id: opt_id(row, "owner_id")?,
                project_id: opt_id(row, "project_id")?,
                workspace_path: row.try_get("workspace_path").map_err(db)?,
                principal_id: opt_id(row, "principal_id")?,
            },
            data: from_doc::<FeedData>("feed entry", &data)?,
            occurred_at: from_ts(row.try_get("occurred_at").map_err(db)?),
        },
    })
}

fn state_row(row: &SqliteRow) -> PortResult<(SessionId, SessionHubState)> {
    let sid: Vec<u8> = row.try_get("session_id").map_err(db)?;
    let activity: Option<String> = row.try_get("activity").map_err(db)?;
    let n = |c: &str| -> PortResult<u64> { u64_of(row.try_get::<i64, _>(c).map_err(db)?) };
    Ok((
        SessionId::from_db(&sid)?,
        SessionHubState {
            projected_sequence: seq_of(row.try_get("projected_sequence").map_err(db)?)?,
            status_sequence: seq_of(row.try_get("status_sequence").map_err(db)?)?,
            activity: activity
                .map(|a| from_doc::<SessionActivity>("session activity", &a))
                .transpose()?,
            usage: SessionUsage {
                input_tokens: n("input_tokens")?,
                output_tokens: n("output_tokens")?,
                cached_input_tokens: n("cached_input_tokens")?,
                reasoning_tokens: n("reasoning_tokens")?,
                cost_micros: n("cost_micros")?,
                turns: n("turns")?,
            },
        },
    ))
}

impl SqliteStore {
    async fn insert_feed(
        &self,
        tx: &mut sqlx::SqliteConnection,
        entries: Vec<NewFeedEntry>,
    ) -> PortResult<Vec<FeedEntry>> {
        let env = self.env();
        let recorded_at = ts(self.now())?;
        let mut out = Vec::with_capacity(entries.len());
        for e in entries {
            let data = to_doc("feed entry", &e.data, env.max_doc)?;
            let id: i64 = sqlx::query_scalar(
                "INSERT INTO hub_feed (session_id, event_sequence, kind, owner_id, project_id, \
                 principal_id, workspace_path, occurred_at, recorded_at, data) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING feed_sequence",
            )
            .bind(e.session_id.map(DbId::to_db))
            .bind(opt_seq(e.event_sequence)?)
            .bind(e.kind.as_str())
            .bind(e.scope.owner_id.map(DbId::to_db))
            .bind(e.scope.project_id.map(DbId::to_db))
            .bind(e.scope.principal_id.map(DbId::to_db))
            .bind(e.scope.workspace_path.clone())
            .bind(ts(e.occurred_at)?)
            .bind(recorded_at)
            .bind(data)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            out.push(FeedEntry {
                feed_sequence: u64_of(id)?,
                entry: e,
            });
        }
        Ok(out)
    }
}

#[async_trait]
impl HubStateStore for SqliteStore {
    async fn session_state(&self, session: &SessionId) -> PortResult<Option<SessionHubState>> {
        Ok(self
            .session_states(std::slice::from_ref(session))
            .await?
            .into_iter()
            .next()
            .map(|(_, s)| s))
    }

    async fn session_states(
        &self,
        sessions: &[SessionId],
    ) -> PortResult<Vec<(SessionId, SessionHubState)>> {
        let mut out = Vec::with_capacity(sessions.len());
        let mut c = self.read_conn().await?;
        // Bounded IN lists (SQLite's default variable limit is far above 500).
        for chunk in sessions.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT {STATE_COLUMNS} FROM hub_session_state WHERE session_id IN ({marks})"
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql));
            for s in chunk {
                q = q.bind(s.to_db());
            }
            for row in q.fetch_all(&mut *c).await.map_err(db)? {
                out.push(state_row(&row)?);
            }
        }
        Ok(out)
    }

    async fn project(
        &self,
        session: &SessionId,
        through: Sequence,
        state: SessionHubState,
        entries: Vec<NewFeedEntry>,
    ) -> PortResult<Vec<FeedEntry>> {
        if state.projected_sequence != Some(through) {
            return Err(PortError::Constraint(
                "projected_sequence must equal `through`".to_owned(),
            ));
        }
        let env = self.env();
        let activity = state
            .activity
            .as_ref()
            .map(|a| to_doc("session activity", a, env.max_doc))
            .transpose()?;
        let now = ts(self.now())?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let current: Option<Option<i64>> = sqlx::query_scalar(
                "SELECT projected_sequence FROM hub_session_state WHERE session_id = ?",
            )
            .bind(session.to_db())
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            if seq_of(current.flatten())?.is_some_and(|c| c >= through) {
                return Ok(Vec::new());
            }
            let u = &state.usage;
            sqlx::query(
                "INSERT INTO hub_session_state (session_id, projected_sequence, status_sequence, \
                 activity, input_tokens, output_tokens, cached_input_tokens, reasoning_tokens, \
                 cost_micros, turns, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT (session_id) DO UPDATE SET \
                 projected_sequence = excluded.projected_sequence, \
                 status_sequence = excluded.status_sequence, activity = excluded.activity, \
                 input_tokens = excluded.input_tokens, output_tokens = excluded.output_tokens, \
                 cached_input_tokens = excluded.cached_input_tokens, \
                 reasoning_tokens = excluded.reasoning_tokens, \
                 cost_micros = excluded.cost_micros, turns = excluded.turns, \
                 updated_at = excluded.updated_at",
            )
            .bind(session.to_db())
            .bind(i64_of(through.get())?)
            .bind(opt_seq(state.status_sequence)?)
            .bind(activity)
            .bind(i64_of(u.input_tokens)?)
            .bind(i64_of(u.output_tokens)?)
            .bind(i64_of(u.cached_input_tokens)?)
            .bind(i64_of(u.reasoning_tokens)?)
            .bind(i64_of(u.cost_micros)?)
            .bind(i64_of(u.turns)?)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            self.insert_feed(&mut tx, entries).await
        }
        .await;
        tx.finish(r).await
    }

    async fn append_feed(&self, entries: Vec<NewFeedEntry>) -> PortResult<Vec<FeedEntry>> {
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let mut tx = self.begin_write().await?;
        let r = self.insert_feed(&mut tx, entries).await;
        tx.finish(r).await
    }

    async fn read_feed(
        &self,
        after: Option<u64>,
        through: Option<u64>,
        limit: u32,
    ) -> PortResult<Vec<FeedEntry>> {
        let mut c = self.read_conn().await?;
        let sql = format!(
            "SELECT {FEED_COLUMNS} FROM hub_feed WHERE feed_sequence > ? AND feed_sequence <= ? \
             ORDER BY feed_sequence LIMIT ?"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(i64_of(after.unwrap_or(0))?)
            .bind(through.map_or(Ok(i64::MAX), i64_of)?)
            .bind(i64::from(limit))
            .fetch_all(&mut *c)
            .await
            .map_err(db)?;
        rows.iter().map(feed_row).collect()
    }

    async fn feed_bounds(&self) -> PortResult<FeedBounds> {
        let mut c = self.read_conn().await?;
        let earliest: Option<i64> = sqlx::query_scalar("SELECT MIN(feed_sequence) FROM hub_feed")
            .fetch_one(&mut *c)
            .await
            .map_err(db)?;
        // AUTOINCREMENT keeps the high-water mark even when every row was pruned.
        let head: Option<i64> =
            sqlx::query_scalar("SELECT seq FROM sqlite_sequence WHERE name = 'hub_feed'")
                .fetch_optional(&mut *c)
                .await
                .map_err(db)?;
        Ok(FeedBounds {
            earliest: earliest.map(u64_of).transpose()?,
            head: head.filter(|h| *h > 0).map(u64_of).transpose()?,
        })
    }

    async fn prune_feed(&self, through: u64) -> PortResult<u64> {
        let mut tx = self.begin_write().await?;
        let r = async {
            let done = sqlx::query("DELETE FROM hub_feed WHERE feed_sequence <= ?")
                .bind(i64_of(through)?)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(done.rows_affected())
        }
        .await;
        tx.finish(r).await
    }

    async fn mark_seen(
        &self,
        user: &UserId,
        session: &SessionId,
        sequence: Sequence,
        at: DateTime<Utc>,
    ) -> PortResult<SeenMarker> {
        let mut tx = self.begin_write().await?;
        let r = async {
            let row = sqlx::query(
                "INSERT INTO hub_seen (user_id, session_id, seen_sequence, seen_at) \
                 VALUES (?, ?, ?, ?) ON CONFLICT (user_id, session_id) DO UPDATE SET \
                 seen_at = CASE WHEN excluded.seen_sequence > hub_seen.seen_sequence \
                     THEN excluded.seen_at ELSE hub_seen.seen_at END, \
                 seen_sequence = MAX(hub_seen.seen_sequence, excluded.seen_sequence) \
                 RETURNING seen_sequence, seen_at",
            )
            .bind(user.to_db())
            .bind(session.to_db())
            .bind(i64_of(sequence.get())?)
            .bind(ts(at)?)
            .fetch_one(&mut *tx)
            .await
            .map_err(db)?;
            Ok(SeenMarker {
                session_id: *session,
                sequence: seq_of(Some(row.try_get("seen_sequence").map_err(db)?))?
                    .ok_or_else(|| corrupt("seen sequence"))?,
                at: from_ts(row.try_get("seen_at").map_err(db)?),
            })
        }
        .await;
        tx.finish(r).await
    }

    async fn seen_markers(
        &self,
        user: &UserId,
        sessions: &[SessionId],
    ) -> PortResult<Vec<SeenMarker>> {
        let mut out = Vec::new();
        let mut c = self.read_conn().await?;
        for chunk in sessions.chunks(500) {
            let marks = vec!["?"; chunk.len()].join(", ");
            let sql = format!(
                "SELECT session_id, seen_sequence, seen_at FROM hub_seen \
                 WHERE user_id = ? AND session_id IN ({marks})"
            );
            let mut q = sqlx::query(sqlx::AssertSqlSafe(sql)).bind(user.to_db());
            for s in chunk {
                q = q.bind(s.to_db());
            }
            for row in q.fetch_all(&mut *c).await.map_err(db)? {
                let sid: Vec<u8> = row.try_get("session_id").map_err(db)?;
                out.push(SeenMarker {
                    session_id: SessionId::from_db(&sid)?,
                    sequence: seq_of(Some(row.try_get("seen_sequence").map_err(db)?))?
                        .ok_or_else(|| corrupt("seen sequence"))?,
                    at: from_ts(row.try_get("seen_at").map_err(db)?),
                });
            }
        }
        Ok(out)
    }

    async fn preferences(&self, user: &UserId) -> PortResult<Option<StoredPreferences>> {
        let mut c = self.read_conn().await?;
        let row =
            sqlx::query("SELECT revision, doc, updated_at FROM hub_preferences WHERE user_id = ?")
                .bind(user.to_db())
                .fetch_optional(&mut *c)
                .await
                .map_err(db)?;
        row.map(|r| {
            Ok(StoredPreferences {
                doc: r.try_get("doc").map_err(db)?,
                revision: u64_of(r.try_get("revision").map_err(db)?)?,
                updated_at: from_ts(r.try_get("updated_at").map_err(db)?),
            })
        })
        .transpose()
    }

    async fn put_preferences(
        &self,
        user: &UserId,
        doc: String,
        expected: Option<u64>,
        at: DateTime<Utc>,
    ) -> PortResult<StoredPreferences> {
        let env = self.env();
        if doc.len() > env.max_doc {
            return Err(PortError::Constraint(
                "hub preferences document is too large".to_owned(),
            ));
        }
        let at_ns = ts(at)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let current: Option<i64> =
                sqlx::query_scalar("SELECT revision FROM hub_preferences WHERE user_id = ?")
                    .bind(user.to_db())
                    .fetch_optional(&mut *tx)
                    .await
                    .map_err(db)?;
            let current = current.map(u64_of).transpose()?.unwrap_or(0);
            if let Some(want) = expected
                && want != current
            {
                return Err(PortError::conflict("hub_preferences", want, current));
            }
            let revision = current + 1;
            sqlx::query(
                "INSERT INTO hub_preferences (user_id, revision, doc, updated_at) \
                 VALUES (?, ?, ?, ?) ON CONFLICT (user_id) DO UPDATE SET \
                 revision = excluded.revision, doc = excluded.doc, \
                 updated_at = excluded.updated_at",
            )
            .bind(user.to_db())
            .bind(i64_of(revision)?)
            .bind(&doc)
            .bind(at_ns)
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(StoredPreferences {
                doc: doc.clone(),
                revision,
                updated_at: at,
            })
        }
        .await;
        tx.finish(r).await
    }

    async fn list_approvals(
        &self,
        statuses: &[ApprovalStatus],
        after: Option<(DateTime<Utc>, ApprovalId)>,
        limit: u32,
    ) -> PortResult<Vec<ApprovalRequest>> {
        let mut sql = String::from("SELECT revision, doc FROM approval_requests WHERE 1 = 1");
        let mut binds: Vec<Val> = Vec::new();
        if !statuses.is_empty() {
            sql.push_str(" AND status IN (");
            sql.push_str(&vec!["?"; statuses.len()].join(", "));
            sql.push(')');
            for s in statuses {
                binds.push(Val::Text(s.as_str().to_owned()));
            }
        }
        if let Some((created_at, id)) = after {
            sql.push_str(" AND (created_at > ? OR (created_at = ? AND id > ?))");
            let t = ts(created_at)?;
            binds.push(Val::Int(t));
            binds.push(Val::Int(t));
            binds.push(Val::Blob(id.to_db()));
        }
        sql.push_str(" ORDER BY created_at, id LIMIT ?");
        binds.push(Val::Int(i64::from(limit)));
        let mut c = self.read_conn().await?;
        query_values::<ApprovalRequest>(&mut c, sql, &binds).await
    }
}
