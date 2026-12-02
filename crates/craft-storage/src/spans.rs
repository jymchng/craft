//! The local trace store (`spans`, migration 0003).
//!
//! `record` is an upsert that merges with the stored span
//! ([`SpanRecord::merged_with`]) inside one write transaction. Listings are keyset paginated on
//! `(started_at, span_id)` (or `(started_at, trace_id || span_id)` for a session); the cursor is
//! `"<started_at ns>\u{1f}<tie-break text>"`.

use async_trait::async_trait;
use craft_application::ports::{
    MAX_PAGE_LIMIT, Page, PageCursor, PageRequest, PortError, PortResult, SpanStore,
};
use craft_domain::entities::SpanRecord;
use craft_domain::ids::SessionId;
use craft_domain::trace::{SpanId, TraceId};
use sqlx::{AssertSqlSafe, Row, SqliteConnection};

use crate::codec::{DbId, Val, bind, enum_name, from_doc, opt_ts, to_doc, ts};
use crate::error::db;
use crate::store::{Env, SqliteStore};

const ENTITY: &str = "span";
const SEP: char = '\u{1f}';

fn malformed() -> PortError {
    PortError::Constraint("malformed page cursor".to_owned())
}

async fn load_span(
    c: &mut SqliteConnection,
    trace: &TraceId,
    span: &SpanId,
) -> PortResult<Option<(i64, SpanRecord)>> {
    let row = sqlx::query("SELECT revision, doc FROM spans WHERE trace_id = ? AND span_id = ?")
        .bind(trace.to_string())
        .bind(span.to_string())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
    match row {
        None => Ok(None),
        Some(r) => {
            let revision: i64 = r.try_get("revision").map_err(db)?;
            let doc: String = r.try_get("doc").map_err(db)?;
            Ok(Some((revision, from_doc(ENTITY, &doc)?)))
        }
    }
}

async fn write_span(
    c: &mut SqliteConnection,
    env: Env,
    span: &SpanRecord,
    revision: Option<i64>,
) -> PortResult<()> {
    let doc = to_doc(ENTITY, span, env.max_doc)?;
    let session = span.session_id.map(|s| s.to_db());
    let status = enum_name(&span.status)?;
    let started = ts(span.started_at)?;
    let ended = opt_ts(span.ended_at)?;
    let parent = span.parent_span_id.map(|p| p.to_string());
    let trace = span.trace_id.to_string();
    let span_id = span.span_id.to_string();
    let r = if revision.is_none() {
        let q = sqlx::query(
            "INSERT INTO spans (trace_id, span_id, parent_span_id, session_id, name, status, \
             started_at, ended_at, doc) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(trace)
        .bind(span_id)
        .bind(parent)
        .bind(session)
        .bind(span.name.clone())
        .bind(status)
        .bind(started);
        bind(q, &ended).bind(doc).execute(&mut *c).await
    } else {
        let q = sqlx::query(
            "UPDATE spans SET parent_span_id = ?, session_id = ?, name = ?, status = ?, \
             started_at = ?, ended_at = ?, doc = ?, revision = revision + 1 \
             WHERE trace_id = ? AND span_id = ?",
        )
        .bind(parent)
        .bind(session)
        .bind(span.name.clone())
        .bind(status)
        .bind(started);
        bind(q, &ended)
            .bind(doc)
            .bind(trace)
            .bind(span_id)
            .execute(&mut *c)
            .await
    };
    r.map_err(db)?;
    Ok(())
}

/// One keyset page of spans. `tie` is the SQL expression breaking ties on `started_at`.
async fn span_page(
    c: &mut SqliteConnection,
    filter: &str,
    mut binds: Vec<Val>,
    tie: &str,
    page: &PageRequest,
) -> PortResult<Page<SpanRecord>> {
    let limit = page.effective_limit().min(MAX_PAGE_LIMIT as usize);
    let mut filter = filter.to_owned();
    if let Some(cursor) = &page.cursor {
        let (k, t) = cursor.as_str().split_once(SEP).ok_or_else(malformed)?;
        let k = k.parse::<i64>().map_err(|_| malformed())?;
        filter = format!("({filter}) AND (started_at, {tie}) > (?, ?)");
        binds.push(Val::Int(k));
        binds.push(Val::Text(t.to_owned()));
    }
    let sql = format!(
        "SELECT started_at AS k, {tie} AS t, doc FROM spans WHERE {filter} \
         ORDER BY started_at, {tie} LIMIT {n}",
        n = limit + 1
    );
    let mut q = sqlx::query(AssertSqlSafe(sql));
    for v in &binds {
        q = bind(q, v);
    }
    let rows = q.fetch_all(&mut *c).await.map_err(db)?;
    let more = rows.len() > limit;
    let mut items = Vec::with_capacity(rows.len().min(limit));
    let mut last = None;
    for row in rows.iter().take(limit) {
        let k: i64 = row.try_get("k").map_err(db)?;
        let t: String = row.try_get("t").map_err(db)?;
        let doc: String = row.try_get("doc").map_err(db)?;
        items.push(from_doc::<SpanRecord>(ENTITY, &doc)?);
        last = Some((k, t));
    }
    let next_cursor = match (more, last) {
        (true, Some((k, t))) => Some(PageCursor::new(format!("{k}{SEP}{t}"))),
        _ => None,
    };
    Ok(Page { items, next_cursor })
}

#[async_trait]
impl SpanStore for SqliteStore {
    async fn record(&self, span: SpanRecord) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            match load_span(&mut tx, &span.trace_id, &span.span_id).await? {
                None => write_span(&mut tx, env, &span, None).await,
                Some((revision, existing)) => {
                    let merged = existing.merged_with(span);
                    write_span(&mut tx, env, &merged, Some(revision)).await
                }
            }
        }
        .await;
        tx.finish(r).await
    }

    async fn list_trace(
        &self,
        trace: &TraceId,
        page: &PageRequest,
    ) -> PortResult<Page<SpanRecord>> {
        let mut c = self.read_conn().await?;
        span_page(
            &mut c,
            "trace_id = ?",
            vec![Val::Text(trace.to_string())],
            "span_id",
            page,
        )
        .await
    }

    async fn get(&self, span: &SpanId, trace: Option<&TraceId>) -> PortResult<SpanRecord> {
        let mut c = self.read_conn().await?;
        let row = match trace {
            Some(t) => sqlx::query("SELECT doc FROM spans WHERE trace_id = ? AND span_id = ?")
                .bind(t.to_string())
                .bind(span.to_string())
                .fetch_optional(&mut *c)
                .await
                .map_err(db)?,
            None => sqlx::query(
                "SELECT doc FROM spans WHERE span_id = ? ORDER BY started_at, trace_id LIMIT 1",
            )
            .bind(span.to_string())
            .fetch_optional(&mut *c)
            .await
            .map_err(db)?,
        };
        let row = row.ok_or_else(|| PortError::not_found(ENTITY, span))?;
        let doc: String = row.try_get("doc").map_err(db)?;
        from_doc(ENTITY, &doc)
    }

    async fn children(
        &self,
        trace: &TraceId,
        parent: &SpanId,
        limit: u32,
    ) -> PortResult<Vec<SpanRecord>> {
        let mut c = self.read_conn().await?;
        let n = PageRequest::first(limit).effective_limit();
        let rows = sqlx::query(AssertSqlSafe(format!(
            "SELECT doc FROM spans WHERE trace_id = ? AND parent_span_id = ? \
             ORDER BY started_at, span_id LIMIT {n}"
        )))
        .bind(trace.to_string())
        .bind(parent.to_string())
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                let doc: String = r.try_get("doc").map_err(db)?;
                from_doc(ENTITY, &doc)
            })
            .collect()
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<SpanRecord>> {
        let mut c = self.read_conn().await?;
        span_page(
            &mut c,
            "session_id = ?",
            vec![Val::Blob(session.to_db())],
            "(trace_id || span_id)",
            page,
        )
        .await
    }
}
