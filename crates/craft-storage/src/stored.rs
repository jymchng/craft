//! Generic CRUD over "document" tables and keyset pagination.
//!
//! Every aggregate that is not the event log is stored as one row: an `id`, a `revision`, a few
//! typed columns derived from the entity (for constraints, joins and indexes) and the entity
//! itself as a bounded JSON `doc`. [`Stored`] describes that projection; the functions here are
//! the only code that builds INSERT/UPDATE statements for those tables.
//!
//! All functions take a bare `&mut SqliteConnection` so they work identically inside a write
//! transaction (the unit of work) and on a pooled read connection.

use craft_application::ports::{
    MAX_PAGE_LIMIT, Page, PageCursor, PageRequest, PortError, PortResult, Revision, SortDirection,
    Versioned,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, Row, SqliteConnection};

use crate::codec::{Cols, DbId, Val, bind, from_doc, to_doc};
use crate::error::{db, map_db};
use crate::store::Env;

/// A domain entity persisted as one document row.
pub(crate) trait Stored: Serialize + DeserializeOwned {
    /// Identifier type.
    type Id: DbId;
    /// Table name (a compile-time constant; it is interpolated into SQL).
    const TABLE: &'static str;
    /// Entity name used in errors.
    const ENTITY: &'static str;
    /// The entity's id.
    fn id(&self) -> Self::Id;
    /// Typed columns (everything except `id`, `revision`, `doc`).
    fn cols(&self) -> PortResult<Cols>;
    /// Extra columns to select next to `revision, doc` (with a leading comma), for
    /// [`post_load`](Self::post_load).
    const EXTRA: &'static str = "";
    /// Adjust the decoded entity from extra columns (columns that are the source of truth for a
    /// field the document may hold stale).
    fn post_load(&mut self, _row: &SqliteRow) -> PortResult<()> {
        Ok(())
    }
}

fn revision_from(raw: i64) -> PortResult<Revision> {
    u64::try_from(raw)
        .ok()
        .filter(|r| *r >= 1)
        .map(Revision::from_raw)
        .ok_or_else(|| PortError::Corrupt("stored revision is invalid".to_owned()))
}

fn revision_to_i64(r: Revision) -> i64 {
    i64::try_from(r.get()).unwrap_or(i64::MAX)
}

/// Decode `(revision, doc)` columns of `row`.
pub(crate) fn decode_row<T: Stored>(row: &SqliteRow) -> PortResult<Versioned<T>> {
    let revision: i64 = row.try_get("revision").map_err(db)?;
    let doc: String = row.try_get("doc").map_err(db)?;
    let mut value = from_doc::<T>(T::ENTITY, &doc)?;
    value.post_load(row)?;
    Ok(Versioned::new(revision_from(revision)?, value))
}

/// Fetch by id.
pub(crate) async fn load_opt<T: Stored>(
    c: &mut SqliteConnection,
    id: T::Id,
) -> PortResult<Option<Versioned<T>>> {
    let sql = format!(
        "SELECT revision, doc{} FROM {} WHERE id = ?",
        T::EXTRA,
        T::TABLE
    );
    let row = sqlx::query(AssertSqlSafe(sql))
        .bind(id.to_db())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
    row.as_ref().map(decode_row::<T>).transpose()
}

/// Fetch by id or `NotFound`.
pub(crate) async fn load<T: Stored>(
    c: &mut SqliteConnection,
    id: T::Id,
) -> PortResult<Versioned<T>> {
    load_opt::<T>(c, id)
        .await?
        .ok_or_else(|| PortError::not_found(T::ENTITY, id))
}

/// Current revision, if the row exists.
pub(crate) async fn revision_of<T: Stored>(
    c: &mut SqliteConnection,
    id: T::Id,
) -> PortResult<Option<Revision>> {
    let sql = format!("SELECT revision FROM {} WHERE id = ?", T::TABLE);
    let raw: Option<i64> = sqlx::query_scalar(AssertSqlSafe(sql))
        .bind(id.to_db())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
    raw.map(revision_from).transpose()
}

/// Does a row with this id exist?
pub(crate) async fn exists<T: Stored>(c: &mut SqliteConnection, id: T::Id) -> PortResult<bool> {
    Ok(revision_of::<T>(c, id).await?.is_some())
}

/// `INSERT` a new row at [`Revision::INITIAL`]; any uniqueness violation is
/// [`PortError::AlreadyExists`] for this entity.
pub(crate) async fn insert<T: Stored>(
    c: &mut SqliteConnection,
    env: Env,
    value: &T,
) -> PortResult<Revision> {
    insert_at(c, env, value, Revision::INITIAL).await
}

async fn insert_at<T: Stored>(
    c: &mut SqliteConnection,
    env: Env,
    value: &T,
    revision: Revision,
) -> PortResult<Revision> {
    let id = value.id();
    let cols = value.cols()?;
    let doc = to_doc(T::ENTITY, value, env.max_doc)?;
    let mut names = String::from("id, revision, doc");
    let mut marks = String::from("?, ?, ?");
    for (n, _) in &cols.0 {
        names.push_str(", ");
        names.push_str(n);
        marks.push_str(", ?");
    }
    let sql = format!("INSERT INTO {} ({names}) VALUES ({marks})", T::TABLE);
    let mut q = sqlx::query(AssertSqlSafe(sql))
        .bind(id.to_db())
        .bind(revision_to_i64(revision))
        .bind(doc);
    for (_, v) in &cols.0 {
        q = bind(q, v);
    }
    match q.execute(&mut *c).await {
        Ok(_) => Ok(revision),
        Err(sqlx::Error::Database(d)) if d.is_unique_violation() => {
            Err(PortError::already_exists(T::ENTITY, id))
        }
        Err(e) => Err(map_db(&e)),
    }
}

/// `UPDATE` the row to `revision` (the caller has already verified the preconditions inside the
/// same transaction). A uniqueness violation of a secondary key is `AlreadyExists`.
pub(crate) async fn overwrite<T: Stored>(
    c: &mut SqliteConnection,
    env: Env,
    value: &T,
    revision: Revision,
) -> PortResult<()> {
    let id = value.id();
    let cols = value.cols()?;
    let doc = to_doc(T::ENTITY, value, env.max_doc)?;
    let mut sets = String::from("revision = ?, doc = ?");
    for (n, _) in &cols.0 {
        sets.push_str(", ");
        sets.push_str(n);
        sets.push_str(" = ?");
    }
    let sql = format!("UPDATE {} SET {sets} WHERE id = ?", T::TABLE);
    let mut q = sqlx::query(AssertSqlSafe(sql))
        .bind(revision_to_i64(revision))
        .bind(doc);
    for (_, v) in &cols.0 {
        q = bind(q, v);
    }
    match q.bind(id.to_db()).execute(&mut *c).await {
        Ok(r) if r.rows_affected() == 1 => Ok(()),
        Ok(_) => Err(PortError::not_found(T::ENTITY, id)),
        Err(sqlx::Error::Database(d)) if d.is_unique_violation() => {
            Err(PortError::already_exists(T::ENTITY, id))
        }
        Err(e) => Err(map_db(&e)),
    }
}

/// Insert or replace without a revision check; returns the new revision.
pub(crate) async fn upsert<T: Stored>(
    c: &mut SqliteConnection,
    env: Env,
    value: &T,
) -> PortResult<Revision> {
    match revision_of::<T>(c, value.id()).await? {
        None => insert(c, env, value).await,
        Some(current) => {
            let next = current.next();
            overwrite(c, env, value, next).await?;
            Ok(next)
        }
    }
}

/// Run a `SELECT revision, doc ...` and decode every row.
pub(crate) async fn query_docs<T: Stored>(
    c: &mut SqliteConnection,
    sql: String,
    binds: &[Val],
) -> PortResult<Vec<Versioned<T>>> {
    let mut q = sqlx::query(AssertSqlSafe(sql));
    for v in binds {
        q = bind(q, v);
    }
    let rows = q.fetch_all(&mut *c).await.map_err(db)?;
    rows.iter().map(decode_row::<T>).collect()
}

/// Like [`query_docs`] without revisions.
pub(crate) async fn query_values<T: Stored>(
    c: &mut SqliteConnection,
    sql: String,
    binds: &[Val],
) -> PortResult<Vec<T>> {
    Ok(query_docs::<T>(c, sql, binds)
        .await?
        .into_iter()
        .map(|v| v.value)
        .collect())
}

// ---------------------------------------------------------------------------------------------
// Keyset pagination
// ---------------------------------------------------------------------------------------------

const CURSOR_SEP: char = '\u{1f}';

/// Type of the sort key column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KeyKind {
    Int,
    Text,
}

/// A keyset-paginated listing of one document table.
pub(crate) struct Keyset<'a> {
    pub table: &'static str,
    /// Sort key column (ties are broken by `id`).
    pub key: &'a str,
    pub kind: KeyKind,
    /// `WHERE` fragment without the keyword (`"1 = 1"` for none); `?` placeholders for `binds`.
    pub filter: String,
    pub binds: Vec<Val>,
    pub direction: SortDirection,
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write as _;
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

fn unhex(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) || !s.is_ascii() {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).ok())
        .collect()
}

fn malformed_cursor() -> PortError {
    PortError::Constraint("malformed page cursor".to_owned())
}

/// Fetch one page. The cursor is `"<key>\u{1f}<hex id>"` of the last returned row.
pub(crate) async fn keyset_page<T: Stored>(
    c: &mut SqliteConnection,
    spec: Keyset<'_>,
    page: &PageRequest,
) -> PortResult<Page<Versioned<T>>> {
    let limit = page.effective_limit().min(MAX_PAGE_LIMIT as usize);
    let (cmp, order) = match spec.direction {
        SortDirection::Ascending => (">", "ASC"),
        SortDirection::Descending => ("<", "DESC"),
    };
    let mut binds = spec.binds;
    let mut filter = spec.filter;
    if let Some(cursor) = &page.cursor {
        let (k, id) = cursor
            .as_str()
            .rsplit_once(CURSOR_SEP)
            .ok_or_else(malformed_cursor)?;
        let key = match spec.kind {
            KeyKind::Int => Val::Int(k.parse::<i64>().map_err(|_| malformed_cursor())?),
            KeyKind::Text => Val::Text(k.to_owned()),
        };
        let id = unhex(id)
            .filter(|b| b.len() == 16)
            .ok_or_else(malformed_cursor)?;
        filter = format!("({filter}) AND ({}, id) {cmp} (?, ?)", spec.key);
        binds.push(key);
        binds.push(Val::Blob(id));
    }
    let sql = format!(
        "SELECT {key} AS k, id, revision, doc{extra} FROM {table} WHERE {filter} \
         ORDER BY {key} {order}, id {order} LIMIT {n}",
        key = spec.key,
        extra = T::EXTRA,
        table = spec.table,
        n = limit + 1,
    );
    let mut q = sqlx::query(AssertSqlSafe(sql));
    for v in &binds {
        q = bind(q, v);
    }
    let rows = q.fetch_all(&mut *c).await.map_err(db)?;
    let more = rows.len() > limit;
    let mut items = Vec::with_capacity(rows.len().min(limit));
    let mut last: Option<(String, Vec<u8>)> = None;
    for row in rows.iter().take(limit) {
        let key = match spec.kind {
            KeyKind::Int => row.try_get::<i64, _>("k").map_err(db)?.to_string(),
            KeyKind::Text => row.try_get::<String, _>("k").map_err(db)?,
        };
        let id: Vec<u8> = row.try_get("id").map_err(db)?;
        items.push(decode_row::<T>(row)?);
        last = Some((key, id));
    }
    let next_cursor = match (more, last) {
        (true, Some((k, id))) => Some(PageCursor::new(format!("{k}{CURSOR_SEP}{}", hex(&id)))),
        _ => None,
    };
    Ok(Page { items, next_cursor })
}
