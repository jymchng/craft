//! Turns (duplicate protection, the single-active-turn lease), items and the transcript read
//! model.
//!
//! * `UNIQUE (session_id, ordinal)` and `UNIQUE (session_id, idempotency_key)` make duplicate
//!   creation impossible even without the explicit checks; the checks exist to return the
//!   port's distinct outcomes (`Duplicate`, `AlreadyExists`).
//! * `ux_turns_one_active` (partial unique index on the executing statuses) is the database-level
//!   backstop of "one active turn per session"; `acquire_turn_lease` checks the same condition
//!   first so callers get a `Conflict` that names the occupant.
//! * Streaming text: an item is **one row**. [`ItemRepo::update_streaming_snapshot`] rewrites
//!   that row (never one row per token) and is idempotent: an older or equal snapshot changes
//!   nothing and does not bump the revision.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    CreateTurnOutcome, ItemRepo, MAX_PAGE_LIMIT, Page, PageRequest, PortError, PortResult,
    Revision, SortDirection, TranscriptAnchor, TranscriptFilter, TranscriptPage, TranscriptStore,
    TurnRepo, Versioned,
};
use craft_domain::entities::{
    FencingToken, Item, PartialStreamPolicy, RedactionRecord, Session, TextSnapshot, Turn,
};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ItemId, SessionId, TurnId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::TurnStatus;
use sqlx::SqliteConnection;

use crate::codec::{DbId, Val, enum_name};
use crate::error::db;
use crate::recovery::insert_redaction;
use crate::runtime::validate_fencing;
use crate::store::{Env, SqliteStore};
use crate::stored::{
    KeyKind, Keyset, exists, insert, keyset_page, load, overwrite, query_docs, query_values,
    revision_of, upsert,
};
use sqlx::AssertSqlSafe;

const EXECUTING: &str = "status IN ('running', 'waiting_for_approval', 'waiting_for_input')";

/// Another turn of the session that occupies the execution slot.
pub(crate) async fn executing_turn(
    c: &mut SqliteConnection,
    session: SessionId,
    except: Option<TurnId>,
) -> PortResult<Option<Versioned<Turn>>> {
    let mut sql = format!("SELECT revision, doc FROM turns WHERE session_id = ? AND {EXECUTING}");
    let mut binds = vec![Val::Blob(session.to_db())];
    if let Some(e) = except {
        sql.push_str(" AND id <> ?");
        binds.push(Val::Blob(e.to_db()));
    }
    sql.push_str(" LIMIT 1");
    Ok(query_docs::<Turn>(c, sql, &binds).await?.pop())
}

async fn turn_ordinal_taken(
    c: &mut SqliteConnection,
    session: SessionId,
    ordinal: Ordinal,
    except: Option<TurnId>,
) -> PortResult<bool> {
    let taken: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT id FROM turns WHERE session_id = ? AND ordinal = ? LIMIT 1")
            .bind(session.to_db())
            .bind(i64::try_from(ordinal.get()).unwrap_or(i64::MAX))
            .fetch_optional(&mut *c)
            .await
            .map_err(db)?;
    Ok(match (taken, except) {
        (None, _) => false,
        (Some(id), Some(e)) => id != e.to_db(),
        (Some(_), None) => true,
    })
}

/// Create-or-replace a turn as the unit of work does.
pub(crate) async fn put_turn(
    c: &mut SqliteConnection,
    env: Env,
    turn: &Turn,
    precondition: craft_application::ports::Precondition,
) -> PortResult<Revision> {
    use craft_application::ports::Precondition;
    if !exists::<Session>(c, turn.session_id).await? {
        return Err(PortError::not_found("session", turn.session_id));
    }
    let stored = revision_of::<Turn>(c, turn.id).await?;
    match (precondition, stored) {
        (Precondition::None, _) | (Precondition::MustNotExist, None) => {}
        (Precondition::MustNotExist, Some(_)) => {
            return Err(PortError::already_exists("turn", turn.id));
        }
        (Precondition::Revision(_), None) => return Err(PortError::not_found("turn", turn.id)),
        (Precondition::Revision(want), Some(have)) if want == have => {}
        (Precondition::Revision(want), Some(have)) => {
            return Err(PortError::conflict("turn", want, have));
        }
    }
    if turn_ordinal_taken(c, turn.session_id, turn.ordinal, Some(turn.id)).await? {
        return Err(PortError::already_exists(
            "turn",
            format!("{} ordinal {}", turn.session_id, turn.ordinal),
        ));
    }
    if turn.status.is_executing()
        && let Some(other) = executing_turn(c, turn.session_id, Some(turn.id)).await?
    {
        return Err(PortError::conflict(
            "turn",
            "no other executing turn",
            format!("turn {} is {}", other.value.id, other.value.status),
        ));
    }
    upsert(c, env, turn).await
}

#[async_trait]
impl TurnRepo for SqliteStore {
    async fn create(&self, turn: Turn) -> PortResult<CreateTurnOutcome> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            if !exists::<Session>(&mut tx, turn.session_id).await? {
                return Err(PortError::not_found("session", turn.session_id));
            }
            if let Some(key) = &turn.idempotency_key
                && let Some(existing) = find_by_key(&mut tx, turn.session_id, key).await?
            {
                return Ok(CreateTurnOutcome::Duplicate(existing));
            }
            if exists::<Turn>(&mut tx, turn.id).await? {
                return Err(PortError::already_exists("turn", turn.id));
            }
            if turn_ordinal_taken(&mut tx, turn.session_id, turn.ordinal, None).await? {
                return Err(PortError::already_exists(
                    "turn",
                    format!("{} ordinal {}", turn.session_id, turn.ordinal),
                ));
            }
            let revision = insert(&mut tx, env, &turn).await?;
            Ok(CreateTurnOutcome::Created(Versioned::new(revision, turn)))
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &TurnId) -> PortResult<Versioned<Turn>> {
        let mut c = self.read_conn().await?;
        load::<Turn>(&mut c, *id).await
    }

    async fn find_by_idempotency_key(
        &self,
        session: &SessionId,
        key: &IdempotencyKey,
    ) -> PortResult<Option<Versioned<Turn>>> {
        let mut c = self.read_conn().await?;
        find_by_key(&mut c, *session, key).await
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Turn>>> {
        let mut c = self.read_conn().await?;
        keyset_page::<Turn>(
            &mut c,
            Keyset {
                table: "turns",
                key: "ordinal",
                kind: KeyKind::Int,
                filter: "session_id = ?".to_owned(),
                binds: vec![Val::Blob(session.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await
    }

    async fn active_turn(&self, session: &SessionId) -> PortResult<Option<Versioned<Turn>>> {
        let mut c = self.read_conn().await?;
        executing_turn(&mut c, *session, None).await
    }

    async fn update(&self, turn: Turn, expected: Revision) -> PortResult<Versioned<Turn>> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = load::<Turn>(&mut tx, turn.id).await?;
            if current.revision != expected {
                return Err(PortError::conflict("turn", expected, current.revision));
            }
            if turn.status.is_executing()
                && let Some(other) = executing_turn(&mut tx, turn.session_id, Some(turn.id)).await?
            {
                return Err(PortError::conflict(
                    "turn",
                    "no other executing turn",
                    format!("turn {} is {}", other.value.id, other.value.status),
                ));
            }
            let next = expected.next();
            overwrite(&mut tx, env, &turn, next).await?;
            Ok(Versioned::new(next, turn))
        }
        .await;
        tx.finish(r).await
    }

    async fn acquire_turn_lease(
        &self,
        turn: &TurnId,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<Versioned<Turn>> {
        let (turn_id, token, env) = (*turn, *token, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            // 1. The lease must be the caller's and live.
            validate_fencing(&mut tx, &token, now).await?;
            // 2. The turn must be queued in the token's session.
            let current = load::<Turn>(&mut tx, turn_id).await?;
            if current.value.session_id != token.session_id {
                return Err(PortError::conflict(
                    "turn",
                    format!("turn of {}", token.session_id),
                    format!("turn of {}", current.value.session_id),
                ));
            }
            if current.value.status != TurnStatus::Queued {
                return Err(PortError::conflict(
                    "turn",
                    "status queued",
                    current.value.status,
                ));
            }
            // 3. No other turn may occupy the slot.
            if let Some(other) = executing_turn(&mut tx, token.session_id, Some(turn_id)).await? {
                return Err(PortError::conflict(
                    "turn",
                    "no other executing turn",
                    format!("turn {} is {}", other.value.id, other.value.status),
                ));
            }
            // 4. Start the turn and take the session slot.
            let mut updated = current.value;
            updated
                .start(token.runtime_id, now)
                .map_err(PortError::from)?;
            let next = current.revision.next();
            overwrite(&mut tx, env, &updated, next).await?;
            let session = load::<Session>(&mut tx, token.session_id).await?;
            let mut s = session.value;
            s.current_turn_id = Some(turn_id);
            s.updated_at = now;
            overwrite(&mut tx, env, &s, session.revision.next()).await?;
            Ok(Versioned::new(next, updated))
        }
        .await;
        tx.finish(r).await
    }
}

async fn find_by_key(
    c: &mut SqliteConnection,
    session: SessionId,
    key: &IdempotencyKey,
) -> PortResult<Option<Versioned<Turn>>> {
    Ok(query_docs::<Turn>(
        c,
        "SELECT revision, doc FROM turns WHERE session_id = ? AND idempotency_key = ?".to_owned(),
        &[
            Val::Blob(session.to_db()),
            Val::Text(key.as_str().to_owned()),
        ],
    )
    .await?
    .pop())
}

// ---------------------------------------------------------------------------------------------
// Items
// ---------------------------------------------------------------------------------------------

async fn item_ordinal_taken(c: &mut SqliteConnection, item: &Item) -> PortResult<bool> {
    let taken: Option<Vec<u8>> =
        sqlx::query_scalar("SELECT id FROM items WHERE session_id = ? AND ordinal = ? LIMIT 1")
            .bind(item.session_id.to_db())
            .bind(i64::try_from(item.ordinal.get()).unwrap_or(i64::MAX))
            .fetch_optional(&mut *c)
            .await
            .map_err(db)?;
    Ok(taken.is_some_and(|id| id != item.id.to_db()))
}

/// Create-or-replace an item keeping `(session, ordinal)` unique.
pub(crate) async fn put_item(
    c: &mut SqliteConnection,
    env: Env,
    item: &Item,
) -> PortResult<Revision> {
    if item_ordinal_taken(c, item).await? {
        return Err(PortError::already_exists(
            "item",
            format!("{} ordinal {}", item.session_id, item.ordinal),
        ));
    }
    upsert(c, env, item).await
}

#[async_trait]
impl ItemRepo for SqliteStore {
    async fn next_ordinal(&self, session: &SessionId) -> PortResult<Ordinal> {
        let mut c = self.read_conn().await?;
        let max: i64 =
            sqlx::query_scalar("SELECT COALESCE(MAX(ordinal), 0) FROM items WHERE session_id = ?")
                .bind(session.to_db())
                .fetch_one(&mut *c)
                .await
                .map_err(db)?;
        Ordinal::new(u64::try_from(max).unwrap_or(0) + 1)
            .map_err(|e| PortError::Constraint(e.to_string()))
    }

    async fn append(&self, item: Item) -> PortResult<Versioned<Item>> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            if !exists::<Session>(&mut tx, item.session_id).await? {
                return Err(PortError::not_found("session", item.session_id));
            }
            if exists::<Item>(&mut tx, item.id).await? {
                return Err(PortError::already_exists("item", item.id));
            }
            let revision = put_item(&mut tx, env, &item).await?;
            Ok(Versioned::new(revision, item))
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &ItemId) -> PortResult<Versioned<Item>> {
        let mut c = self.read_conn().await?;
        load::<Item>(&mut c, *id).await
    }

    async fn update(&self, item: Item, expected: Revision) -> PortResult<Versioned<Item>> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = load::<Item>(&mut tx, item.id).await?;
            if current.revision != expected {
                return Err(PortError::conflict("item", expected, current.revision));
            }
            // A settled item never goes back to a live status.
            if current.value.status.is_settled() && !item.status.is_settled() {
                return Err(PortError::conflict(
                    "item",
                    "settled item stays settled",
                    format!("update to {}", item.status),
                ));
            }
            let revision = put_item(&mut tx, env, &item).await?;
            Ok(Versioned::new(revision, item))
        }
        .await;
        tx.finish(r).await
    }

    async fn update_streaming_snapshot(
        &self,
        id: &ItemId,
        snapshot: TextSnapshot,
    ) -> PortResult<Versioned<Item>> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = load::<Item>(&mut tx, id).await?;
            let mut item = current.value;
            let text = item
                .payload
                .streaming_text_mut()
                .ok_or_else(|| PortError::Constraint("item does not stream text".to_owned()))?;
            if text.adopt_snapshot(snapshot).map_err(PortError::from)? {
                let next = current.revision.next();
                overwrite(&mut tx, env, &item, next).await?;
                Ok(Versioned::new(next, item))
            } else {
                Ok(Versioned::new(current.revision, item))
            }
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<Item>> {
        let mut c = self.read_conn().await?;
        query_values::<Item>(
            &mut c,
            "SELECT revision, doc FROM items WHERE turn_id = ? ORDER BY ordinal".to_owned(),
            &[Val::Blob(turn.to_db())],
        )
        .await
    }

    async fn redact(&self, id: &ItemId, record: &RedactionRecord) -> PortResult<Versioned<Item>> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = load::<Item>(&mut tx, id).await?;
            let mut item = current.value;
            item.redact(record).map_err(PortError::from)?;
            let next = current.revision.next();
            overwrite(&mut tx, env, &item, next).await?;
            insert_redaction(&mut tx, env, record).await?;
            Ok(Versioned::new(next, item))
        }
        .await;
        tx.finish(r).await
    }
}

// ---------------------------------------------------------------------------------------------
// Transcript read model
// ---------------------------------------------------------------------------------------------

fn transcript_filter(f: &TranscriptFilter) -> PortResult<(String, Vec<Val>)> {
    let mut sql = String::new();
    let mut binds = Vec::new();
    if !f.kinds.is_empty() {
        sql.push_str(&format!(
            " AND kind IN ({})",
            vec!["?"; f.kinds.len()].join(", ")
        ));
        for k in &f.kinds {
            binds.push(Val::Text(enum_name(k)?));
        }
    }
    if let Some(x) = f.execution_id {
        sql.push_str(" AND execution_id = ?");
        binds.push(Val::Blob(x.to_db()));
    }
    if let Some(t) = f.turn_id {
        sql.push_str(" AND turn_id = ?");
        binds.push(Val::Blob(t.to_db()));
    }
    Ok((sql, binds))
}

struct Scope<'a> {
    session: SessionId,
    filter_sql: &'a str,
    filter_binds: &'a [Val],
}

impl Scope<'_> {
    async fn items(
        &self,
        c: &mut SqliteConnection,
        cond: &str,
        extra: Option<i64>,
        descending: bool,
        limit: usize,
    ) -> PortResult<Vec<Item>> {
        let order = if descending { "DESC" } else { "ASC" };
        let sql = format!(
            "SELECT revision, doc FROM items WHERE session_id = ?{}{cond} ORDER BY ordinal {order} LIMIT {limit}",
            self.filter_sql
        );
        let mut binds = vec![Val::Blob(self.session.to_db())];
        binds.extend(self.filter_binds.iter().cloned());
        if let Some(e) = extra {
            binds.push(Val::Int(e));
        }
        let mut items = query_values::<Item>(c, sql, &binds).await?;
        if descending {
            items.reverse();
        }
        Ok(items)
    }

    async fn any(&self, c: &mut SqliteConnection, cond: &str, ordinal: i64) -> PortResult<bool> {
        let sql = format!(
            "SELECT 1 FROM items WHERE session_id = ?{}{cond} LIMIT 1",
            self.filter_sql
        );
        let mut q = sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql)).bind(self.session.to_db());
        for v in self.filter_binds {
            q = bind_scalar(q, v);
        }
        Ok(q.bind(ordinal)
            .fetch_optional(&mut *c)
            .await
            .map_err(db)?
            .is_some())
    }

    async fn ordinal_of(&self, c: &mut SqliteConnection, item: ItemId) -> PortResult<i64> {
        let sql = format!(
            "SELECT ordinal FROM items WHERE session_id = ? AND id = ?{}",
            self.filter_sql
        );
        let mut q = sqlx::query_scalar::<_, i64>(AssertSqlSafe(sql))
            .bind(self.session.to_db())
            .bind(item.to_db());
        for v in self.filter_binds {
            q = bind_scalar(q, v);
        }
        q.fetch_optional(&mut *c)
            .await
            .map_err(db)?
            .ok_or_else(|| PortError::not_found("item", item))
    }

    /// `limit / 2` items before `target`, then `target` and the rest after it.
    async fn around(
        &self,
        c: &mut SqliteConnection,
        target: i64,
        limit: usize,
    ) -> PortResult<Vec<Item>> {
        let mut before = self
            .items(c, " AND ordinal < ?", Some(target), true, limit / 2)
            .await?;
        let rest = limit.saturating_sub(before.len());
        let after = self
            .items(c, " AND ordinal >= ?", Some(target), false, rest)
            .await?;
        before.extend(after);
        Ok(before)
    }
}

fn bind_scalar<'q>(
    q: sqlx::query::QueryScalar<'q, sqlx::Sqlite, i64, sqlx::sqlite::SqliteArguments>,
    v: &'q Val,
) -> sqlx::query::QueryScalar<'q, sqlx::Sqlite, i64, sqlx::sqlite::SqliteArguments> {
    match v {
        Val::Int(i) => q.bind(*i),
        Val::Text(s) => q.bind(s.as_str()),
        Val::Blob(b) => q.bind(b.as_slice()),
        Val::Null => q.bind(Option::<i64>::None),
    }
}

#[async_trait]
impl TranscriptStore for SqliteStore {
    async fn page(
        &self,
        session: &SessionId,
        anchor: TranscriptAnchor,
        limit: u32,
        filter: &TranscriptFilter,
    ) -> PortResult<TranscriptPage> {
        let limit = limit.clamp(1, MAX_PAGE_LIMIT) as usize;
        let (fsql, fbinds) = transcript_filter(filter)?;
        let scope = Scope {
            session: *session,
            filter_sql: &fsql,
            filter_binds: &fbinds,
        };
        let mut tx = self.read_tx().await?;
        if !exists::<Session>(&mut tx, *session).await? {
            return Err(PortError::not_found("session", *session));
        }
        let items = match anchor {
            TranscriptAnchor::Latest => scope.items(&mut tx, "", None, true, limit).await?,
            TranscriptAnchor::After(o) => {
                let o = i64::try_from(o.get()).unwrap_or(i64::MAX);
                scope
                    .items(&mut tx, " AND ordinal > ?", Some(o), false, limit)
                    .await?
            }
            TranscriptAnchor::Before(o) => {
                let o = i64::try_from(o.get()).unwrap_or(i64::MAX);
                scope
                    .items(&mut tx, " AND ordinal < ?", Some(o), true, limit)
                    .await?
            }
            TranscriptAnchor::AroundItem(id) => {
                let target = scope.ordinal_of(&mut tx, id).await?;
                scope.around(&mut tx, target, limit).await?
            }
            TranscriptAnchor::AroundEvent(seq) => {
                let item: Option<Vec<u8>> = sqlx::query_scalar(
                    "SELECT item_id FROM ( \
                       SELECT item_id, sequence FROM events \
                       WHERE session_id = ?1 AND sequence <= ?2 AND item_id IS NOT NULL \
                       UNION ALL \
                       SELECT item_id, sequence FROM events_archive \
                       WHERE session_id = ?1 AND sequence <= ?2 AND item_id IS NOT NULL) \
                     ORDER BY sequence DESC LIMIT 1",
                )
                .bind(session.to_db())
                .bind(i64::try_from(seq.get()).unwrap_or(i64::MAX))
                .fetch_optional(&mut *tx)
                .await
                .map_err(db)?;
                let item = item
                    .ok_or_else(|| PortError::not_found("item for event", seq))
                    .and_then(|b| ItemId::from_db(&b))?;
                let target = scope.ordinal_of(&mut tx, item).await?;
                scope.around(&mut tx, target, limit).await?
            }
        };
        let (has_more_before, has_more_after) = match (items.first(), items.last()) {
            (Some(first), Some(last)) => (
                scope
                    .any(
                        &mut tx,
                        " AND ordinal < ?",
                        i64::try_from(first.ordinal.get()).unwrap_or(i64::MAX),
                    )
                    .await?,
                scope
                    .any(
                        &mut tx,
                        " AND ordinal > ?",
                        i64::try_from(last.ordinal.get()).unwrap_or(i64::MAX),
                    )
                    .await?,
            ),
            _ => match anchor {
                TranscriptAnchor::After(o) => (
                    scope
                        .any(
                            &mut tx,
                            " AND ordinal <= ?",
                            i64::try_from(o.get()).unwrap_or(i64::MAX),
                        )
                        .await?,
                    false,
                ),
                TranscriptAnchor::Before(o) => (
                    false,
                    scope
                        .any(
                            &mut tx,
                            " AND ordinal >= ?",
                            i64::try_from(o.get()).unwrap_or(i64::MAX),
                        )
                        .await?,
                ),
                _ => (false, false),
            },
        };
        Ok(TranscriptPage {
            items,
            has_more_before,
            has_more_after,
        })
    }

    async fn count(&self, session: &SessionId) -> PortResult<u64> {
        let mut c = self.read_conn().await?;
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM items WHERE session_id = ?")
            .bind(session.to_db())
            .fetch_one(&mut *c)
            .await
            .map_err(db)?;
        Ok(u64::try_from(n).unwrap_or(0))
    }

    fn partial_stream_policy(&self) -> PartialStreamPolicy {
        self.inner.policy
    }
}
