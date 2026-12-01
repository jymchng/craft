//! The event log: atomic append with sequence allocation, fenced writers, idempotency, cursor
//! semantics, the transactional outbox, archival and retention.
//!
//! # Append (one write transaction)
//!
//! 1. validate the batch (session, persistable types, no duplicate ids);
//! 2. fencing: the token must match the stored lease **and** the runtime's current generation,
//!    checked in the same transaction that writes -- a stale worker cannot slip in between;
//! 3. replay: an idempotency key already recorded, or every `event_id` already stored, returns
//!    the original events and writes nothing;
//! 4. optimistic head check (`expected_last_sequence`);
//! 5. allocate sequences with one upsert on `event_streams`
//!    (`head_sequence = head_sequence + n ... RETURNING head_sequence`); the single writer plus
//!    `BEGIN IMMEDIATE` make the read-then-increment gapless and duplicate-free;
//! 6. insert events and their outbox rows, mirror the head into `sessions.last_event_sequence`.
//!
//! Anything that fails rolls the whole transaction back: no sequence is consumed, no outbox row
//! survives.

use std::collections::HashMap;

use chrono::{DateTime, Utc};
use craft_application::ports::{
    AppendOptions, ArchiveReceipt, EventFilter, EventStore, ExpectedSequence, MAX_PAGE_LIMIT,
    OutboxEntry, OutboxId, OutboxStore, PortError, PortResult, cursor_expired, cursor_invalid,
};
use craft_domain::entities::RetentionPeriod;
use craft_domain::events::{Event, EventDurability, EventKind, EventPayload, NewEvent};
use craft_domain::ids::{EventId, ItemId, SessionId, TurnId};
use craft_domain::sequence::Sequence;
use serde_json::{Map, Value};
use sqlx::sqlite::SqliteRow;
use sqlx::{AssertSqlSafe, QueryBuilder, Row, Sqlite, SqliteConnection};

use crate::codec::{DbId, from_ts, ts};
use crate::error::{corrupt, db};
use crate::runtime::validate_fencing;
use crate::store::{Env, SqliteStore};

const COLS: &str = "session_id, sequence, event_id, event_type, schema_version, turn_id, \
    execution_id, runtime_id, runtime_generation, item_id, trace_id, span_id, correlation_id, \
    causation_id, occurred_at, recorded_at, ephemeral, redaction_id, payload";

/// Marker payload left in place of a redacted event's content.
pub(crate) const REDACTED_PAYLOAD: &str = "{\"redacted\":true}";

fn u64_of(v: i64) -> PortResult<u64> {
    u64::try_from(v).map_err(|_| corrupt("counter"))
}

fn i64_of(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

/// The item an event is about (for `AroundEvent` transcript anchors).
fn payload_item_id(p: &EventPayload) -> Option<ItemId> {
    match p {
        EventPayload::ItemCreated(x) => Some(x.item_id),
        EventPayload::ItemStarted(x) => Some(x.item_id),
        EventPayload::ItemUpdated(x) => Some(x.item_id),
        EventPayload::ItemCompleted(x) => Some(x.item_id),
        EventPayload::ItemFailed(x) => Some(x.item_id),
        EventPayload::ItemCancelled(x) => Some(x.item_id),
        EventPayload::ItemDelta(x) => Some(x.item_id),
        EventPayload::MessageCreated(x) => Some(x.message_id),
        EventPayload::MessageUpdated(x) => Some(x.message_id),
        EventPayload::MessageFinalized(x) => Some(x.message_id),
        EventPayload::MessageRedacted(x) => Some(x.message_id),
        _ => None,
    }
}

// ---------------------------------------------------------------------------------------------
// Row <-> Event
// ---------------------------------------------------------------------------------------------

fn ts_json(ns: i64) -> PortResult<Value> {
    serde_json::to_value(from_ts(ns)).map_err(|_| corrupt("timestamp"))
}

pub(crate) fn decode_event(row: &SqliteRow) -> PortResult<Event> {
    let blob = |c: &str| row.try_get::<Vec<u8>, _>(c).map_err(db);
    let opt_blob = |c: &str| row.try_get::<Option<Vec<u8>>, _>(c).map_err(db);
    let text = |c: &str| row.try_get::<String, _>(c).map_err(db);
    let opt_text = |c: &str| row.try_get::<Option<String>, _>(c).map_err(db);
    let int = |c: &str| row.try_get::<i64, _>(c).map_err(db);

    let session = SessionId::from_db(&blob("session_id")?)?;
    let event_id = EventId::from_db(&blob("event_id")?)?;
    let schema_version = int("schema_version")?;
    let redacted = opt_blob("redaction_id")?.is_some();
    let payload: Value = if redacted {
        serde_json::from_str(REDACTED_PAYLOAD).map_err(|_| corrupt("payload"))?
    } else {
        serde_json::from_str(&text("payload")?).map_err(|_| corrupt("event payload"))?
    };

    let mut m = Map::new();
    m.insert("event_id".into(), Value::String(event_id.to_string()));
    m.insert("event_type".into(), Value::String(text("event_type")?));
    // A redacted payload no longer matches its type: present a version this build cannot
    // interpret so it is carried as opaque JSON, then restore the real version below.
    m.insert(
        "schema_version".into(),
        Value::from(if redacted { 1_000_000 } else { schema_version }),
    );
    m.insert("sequence".into(), Value::from(int("sequence")?));
    m.insert("session_id".into(), Value::String(session.to_string()));
    if let Some(b) = opt_blob("turn_id")? {
        m.insert(
            "turn_id".into(),
            Value::String(TurnId::from_db(&b)?.to_string()),
        );
    }
    if let Some(b) = opt_blob("runtime_id")? {
        m.insert(
            "runtime_id".into(),
            Value::String(craft_domain::ids::RuntimeId::from_db(&b)?.to_string()),
        );
    }
    if let Some(g) = row
        .try_get::<Option<i64>, _>("runtime_generation")
        .map_err(db)?
    {
        m.insert("runtime_generation".into(), Value::from(g));
    }
    if let Some(b) = opt_blob("execution_id")? {
        m.insert(
            "execution_id".into(),
            Value::String(craft_domain::ids::ExecutionId::from_db(&b)?.to_string()),
        );
    }
    if let Some(t) = opt_text("trace_id")? {
        m.insert("trace_id".into(), Value::String(t));
    }
    if let Some(s) = opt_text("span_id")? {
        m.insert("span_id".into(), Value::String(s));
    }
    let occurred = ts_json(int("occurred_at")?)?;
    m.insert("timestamp".into(), occurred.clone());
    m.insert("occurred_at".into(), occurred);
    m.insert("recorded_at".into(), ts_json(int("recorded_at")?)?);
    m.insert(
        "correlation_id".into(),
        Value::String(
            craft_domain::ids::CorrelationId::from_db(&blob("correlation_id")?)?.to_string(),
        ),
    );
    m.insert(
        "causation_id".into(),
        Value::String(craft_domain::ids::CausationId::from_db(&blob("causation_id")?)?.to_string()),
    );
    m.insert("payload".into(), payload);

    let mut event: Event =
        serde_json::from_value(Value::Object(m)).map_err(|_| corrupt("event"))?;
    if redacted {
        event.envelope.schema_version =
            u32::try_from(schema_version).map_err(|_| corrupt("schema version"))?;
    }
    Ok(event)
}

struct Encoded {
    session: Vec<u8>,
    sequence: i64,
    event_id: Vec<u8>,
    event_type: String,
    schema_version: i64,
    turn: Option<Vec<u8>>,
    execution: Option<Vec<u8>>,
    runtime: Option<Vec<u8>>,
    generation: Option<i64>,
    item: Option<Vec<u8>>,
    trace: Option<String>,
    span: Option<String>,
    correlation: Vec<u8>,
    causation: Vec<u8>,
    occurred: i64,
    recorded: i64,
    ephemeral: bool,
    payload: String,
}

fn encode(env: Env, e: &NewEvent, sequence: u64, recorded: i64) -> PortResult<Encoded> {
    let payload = e
        .payload
        .to_value()
        .and_then(|v| serde_json::to_string(&v))
        .map_err(|_| PortError::Constraint("event payload cannot be encoded".to_owned()))?;
    if payload.len() > env.max_event_payload {
        return Err(PortError::Constraint(format!(
            "event payload is {} bytes; the limit is {} (store large content as an artifact)",
            payload.len(),
            env.max_event_payload
        )));
    }
    Ok(Encoded {
        session: e.session_id.to_db(),
        sequence: i64_of(sequence),
        event_id: e.event_id.to_db(),
        event_type: e.event_type.as_str().to_owned(),
        schema_version: i64::from(e.schema_version),
        turn: e.turn_id.map(DbId::to_db),
        execution: e.execution_id.map(DbId::to_db),
        runtime: e.runtime_id.map(DbId::to_db),
        generation: e.runtime_generation.map(|g| i64_of(g.get())),
        item: payload_item_id(&e.payload).map(DbId::to_db),
        trace: e.trace_id.map(|t| t.to_string()),
        span: e.span_id.map(|s| s.to_string()),
        correlation: e.correlation_id.to_db(),
        causation: e.causation_id.to_db(),
        occurred: ts(e.timestamp)?,
        recorded,
        ephemeral: e
            .known_type()
            .is_some_and(|t| t.durability() != EventDurability::Durable),
        payload,
    })
}

// ---------------------------------------------------------------------------------------------
// Stream head
// ---------------------------------------------------------------------------------------------

/// `(head_sequence, archived_through)` of a session's stream, if any event was ever appended.
pub(crate) async fn stream_state(
    c: &mut SqliteConnection,
    session: SessionId,
) -> PortResult<Option<(u64, u64)>> {
    let row = sqlx::query(
        "SELECT head_sequence, archived_through FROM event_streams WHERE session_id = ?",
    )
    .bind(session.to_db())
    .fetch_optional(&mut *c)
    .await
    .map_err(db)?;
    row.map(|r| {
        Ok((
            u64_of(r.try_get("head_sequence").map_err(db)?)?,
            u64_of(r.try_get("archived_through").map_err(db)?)?,
        ))
    })
    .transpose()
}

pub(crate) fn earliest_of(state: Option<(u64, u64)>) -> Option<Sequence> {
    state.and_then(|(_, archived)| Sequence::new(archived + 1).ok())
}

/// Reject reads of history that is gone or not there yet.
pub(crate) async fn check_cursor(
    c: &mut SqliteConnection,
    session: SessionId,
    after: Option<Sequence>,
) -> PortResult<()> {
    let state = stream_state(c, session).await?;
    let head = state.and_then(|(h, _)| Sequence::new(h).ok());
    if let Some(a) = after
        && head.is_none_or(|h| a > h)
    {
        return Err(cursor_invalid(a, head));
    }
    if let Some(earliest) = earliest_of(state) {
        let needed = after.map_or(Sequence::FIRST, Sequence::next);
        if needed < earliest {
            return Err(cursor_expired(after, earliest));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------------------------
// Lookups
// ---------------------------------------------------------------------------------------------

/// One event by `(session, sequence)`, hot tier first, then archive.
pub(crate) async fn fetch_event(
    c: &mut SqliteConnection,
    session: SessionId,
    sequence: u64,
    include_archive: bool,
) -> PortResult<Option<Event>> {
    for (table, enabled) in [("events", true), ("events_archive", include_archive)] {
        if !enabled {
            continue;
        }
        let sql = format!("SELECT {COLS} FROM {table} WHERE session_id = ? AND sequence = ?");
        let row = sqlx::query(AssertSqlSafe(sql))
            .bind(session.to_db())
            .bind(i64_of(sequence))
            .fetch_optional(&mut *c)
            .await
            .map_err(db)?;
        if let Some(row) = row {
            return decode_event(&row).map(Some);
        }
    }
    Ok(None)
}

async fn lookup_event_ids(
    c: &mut SqliteConnection,
    ids: &[EventId],
) -> PortResult<HashMap<EventId, (SessionId, u64)>> {
    let mut out = HashMap::new();
    for chunk in ids.chunks(400) {
        let marks = vec!["?"; chunk.len()].join(",");
        let sql = format!(
            "SELECT event_id, session_id, sequence FROM events WHERE event_id IN ({marks}) \
             UNION ALL \
             SELECT event_id, session_id, sequence FROM events_archive WHERE event_id IN ({marks})"
        );
        let mut q = sqlx::query(AssertSqlSafe(sql));
        for _ in 0..2 {
            for id in chunk {
                q = q.bind(id.to_db());
            }
        }
        for row in q.fetch_all(&mut *c).await.map_err(db)? {
            let id = EventId::from_db(&row.try_get::<Vec<u8>, _>("event_id").map_err(db)?)?;
            let sid = SessionId::from_db(&row.try_get::<Vec<u8>, _>("session_id").map_err(db)?)?;
            let seq = u64_of(row.try_get("sequence").map_err(db)?)?;
            out.insert(id, (sid, seq));
        }
    }
    Ok(out)
}

async fn fetch_batch(
    c: &mut SqliteConnection,
    session: SessionId,
    first: u64,
    last: u64,
) -> PortResult<Vec<Event>> {
    let sql = format!(
        "SELECT {COLS} FROM events WHERE session_id = ?1 AND sequence BETWEEN ?2 AND ?3 \
         UNION ALL \
         SELECT {COLS} FROM events_archive WHERE session_id = ?1 AND sequence BETWEEN ?2 AND ?3 \
         ORDER BY sequence"
    );
    let rows = sqlx::query(AssertSqlSafe(sql))
        .bind(session.to_db())
        .bind(i64_of(first))
        .bind(i64_of(last))
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
    rows.iter().map(decode_event).collect()
}

// ---------------------------------------------------------------------------------------------
// Append
// ---------------------------------------------------------------------------------------------

fn validate_batch(session: SessionId, events: &[NewEvent], env: Env) -> PortResult<()> {
    if events.len() > env.max_batch {
        return Err(PortError::Constraint(format!(
            "append batch of {} events exceeds the limit of {}",
            events.len(),
            env.max_batch
        )));
    }
    let mut seen = std::collections::HashSet::with_capacity(events.len());
    for e in events {
        if e.session_id != session {
            return Err(PortError::Constraint(format!(
                "event {} belongs to {}, not {session}",
                e.event_id, e.session_id
            )));
        }
        e.validate().map_err(PortError::from)?;
        if !e.is_persistable() {
            return Err(PortError::Constraint(format!(
                "{} is telemetry-only and must not be written to the event log",
                e.event_type
            )));
        }
        if !seen.insert(e.event_id) {
            return Err(PortError::Constraint(format!(
                "duplicate event id {} in one batch",
                e.event_id
            )));
        }
    }
    Ok(())
}

/// Append inside an open write transaction. See the module documentation for the algorithm.
pub(crate) async fn append(
    c: &mut SqliteConnection,
    env: Env,
    session: SessionId,
    events: Vec<NewEvent>,
    options: &AppendOptions,
    now: DateTime<Utc>,
) -> PortResult<Vec<Event>> {
    if events.is_empty() {
        return Ok(Vec::new());
    }
    validate_batch(session, &events, env)?;

    if let Some(token) = &options.fencing {
        if token.session_id != session {
            return Err(PortError::conflict(
                "execution_lease",
                format!("token for {session}"),
                format!("token for {}", token.session_id),
            ));
        }
        validate_fencing(c, token, now).await?;
        for e in &events {
            if let Some(rt) = e.runtime_id
                && rt != token.runtime_id
            {
                return Err(PortError::conflict(
                    "execution_lease",
                    format!("events of runtime {}", token.runtime_id),
                    format!("event of runtime {rt}"),
                ));
            }
            if let Some(g) = e.runtime_generation {
                g.ensure_current(token.generation)
                    .map_err(PortError::from)?;
            }
        }
    }

    // Replay by idempotency key.
    if let Some(key) = &options.idempotency_key {
        let row = sqlx::query(
            "SELECT first_sequence, last_sequence FROM event_batches \
             WHERE session_id = ? AND idempotency_key = ?",
        )
        .bind(session.to_db())
        .bind(key.as_str())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
        if let Some(row) = row {
            let first = u64_of(row.try_get("first_sequence").map_err(db)?)?;
            let last = u64_of(row.try_get("last_sequence").map_err(db)?)?;
            return fetch_batch(c, session, first, last).await;
        }
    }

    // Replay by event id (at-least-once producers).
    let ids: Vec<EventId> = events.iter().map(|e| e.event_id).collect();
    let known = lookup_event_ids(c, &ids).await?;
    if known.len() == events.len() {
        let mut out = Vec::with_capacity(events.len());
        for e in &events {
            let (sid, seq) = known
                .get(&e.event_id)
                .copied()
                .ok_or_else(|| corrupt("event index"))?;
            if sid != session {
                return Err(PortError::Constraint(
                    "event id already used in another session".to_owned(),
                ));
            }
            out.push(
                fetch_event(c, sid, seq, true)
                    .await?
                    .ok_or_else(|| PortError::Corrupt("indexed event is missing".to_owned()))?,
            );
        }
        return Ok(out);
    }
    if !known.is_empty() {
        return Err(PortError::Constraint(
            "batch partially overlaps already stored events".to_owned(),
        ));
    }

    // Optimistic head check.
    let state = stream_state(c, session).await?;
    let head = state.map(|(h, _)| h);
    match options.expected_last_sequence {
        ExpectedSequence::Any => {}
        ExpectedSequence::Empty => {
            if let Some(h) = head {
                return Err(PortError::conflict(
                    "event_log",
                    "empty log",
                    format!("head {h}"),
                ));
            }
        }
        ExpectedSequence::Exactly(want) => {
            if head != Some(want.get()) {
                return Err(PortError::conflict(
                    "event_log",
                    format!("head {want}"),
                    head.map_or_else(|| "empty log".to_owned(), |h| format!("head {h}")),
                ));
            }
        }
    }

    // Allocate the contiguous range [first, last].
    let n = u64::try_from(events.len()).unwrap_or(u64::MAX);
    let recorded = ts(now)?;
    let new_head: i64 = sqlx::query_scalar(
        "INSERT INTO event_streams (session_id, head_sequence, archived_through, updated_at) \
         VALUES (?1, ?2, 0, ?3) \
         ON CONFLICT (session_id) DO UPDATE \
         SET head_sequence = head_sequence + ?2, updated_at = ?3 \
         RETURNING head_sequence",
    )
    .bind(session.to_db())
    .bind(i64_of(n))
    .bind(recorded)
    .fetch_one(&mut *c)
    .await
    .map_err(db)?;
    let last = u64_of(new_head)?;
    let first = last
        .checked_sub(n - 1)
        .ok_or_else(|| PortError::Corrupt("event head moved backwards".to_owned()))?;

    let encoded: Vec<Encoded> = events
        .iter()
        .zip(first..)
        .map(|(e, s)| encode(env, e, s, recorded))
        .collect::<PortResult<_>>()?;
    for chunk in encoded.chunks(40) {
        let mut qb = QueryBuilder::<Sqlite>::new(format!("INSERT INTO events ({COLS}) "));
        qb.push_values(chunk, |mut b, e| {
            b.push_bind(e.session.clone())
                .push_bind(e.sequence)
                .push_bind(e.event_id.clone())
                .push_bind(e.event_type.clone())
                .push_bind(e.schema_version)
                .push_bind(e.turn.clone())
                .push_bind(e.execution.clone())
                .push_bind(e.runtime.clone())
                .push_bind(e.generation)
                .push_bind(e.item.clone())
                .push_bind(e.trace.clone())
                .push_bind(e.span.clone())
                .push_bind(e.correlation.clone())
                .push_bind(e.causation.clone())
                .push_bind(e.occurred)
                .push_bind(e.recorded)
                .push_bind(i64::from(e.ephemeral))
                .push_bind(Option::<Vec<u8>>::None)
                .push_bind(e.payload.clone());
        });
        qb.build().execute(&mut *c).await.map_err(db)?;

        let mut ob = QueryBuilder::<Sqlite>::new(
            "INSERT INTO outbox (session_id, sequence, attempts, created_at) ",
        );
        ob.push_values(chunk, |mut b, e| {
            b.push_bind(e.session.clone())
                .push_bind(e.sequence)
                .push_bind(0_i64)
                .push_bind(recorded);
        });
        ob.build().execute(&mut *c).await.map_err(db)?;
    }

    sqlx::query("UPDATE sessions SET last_event_sequence = ? WHERE id = ?")
        .bind(new_head)
        .bind(session.to_db())
        .execute(&mut *c)
        .await
        .map_err(db)?;
    if let Some(key) = &options.idempotency_key {
        sqlx::query(
            "INSERT INTO event_batches (session_id, idempotency_key, first_sequence, last_sequence, created_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(session.to_db())
        .bind(key.as_str())
        .bind(i64_of(first))
        .bind(new_head)
        .bind(recorded)
        .execute(&mut *c)
        .await
        .map_err(db)?;
    }

    events
        .into_iter()
        .zip(first..)
        .map(|(e, s)| {
            Sequence::new(s)
                .map(|seq| Event::persisted(e, seq, now))
                .map_err(|_| corrupt("sequence"))
        })
        .collect()
}

// ---------------------------------------------------------------------------------------------
// Filtered reads
// ---------------------------------------------------------------------------------------------

fn push_filter(qb: &mut QueryBuilder<Sqlite>, filter: &EventFilter) {
    if !filter.types.is_empty() {
        qb.push(" AND event_type IN (");
        let mut sep = qb.separated(", ");
        for t in &filter.types {
            sep.push_bind(t.as_str().to_owned());
        }
        qb.push(")");
    }
    if let Some(t) = filter.turn_id {
        qb.push(" AND turn_id = ").push_bind(t.to_db());
    }
    if let Some(x) = filter.execution_id {
        qb.push(" AND execution_id = ").push_bind(x.to_db());
    }
    if filter.exclude_ephemeral {
        qb.push(" AND ephemeral = 0");
    }
}

pub(crate) async fn read_filtered(
    c: &mut SqliteConnection,
    session: SessionId,
    after: Option<Sequence>,
    through: Option<Sequence>,
    limit: u32,
    filter: &EventFilter,
) -> PortResult<Vec<Event>> {
    let limit = limit.clamp(1, MAX_PAGE_LIMIT);
    let mut qb =
        QueryBuilder::<Sqlite>::new(format!("SELECT {COLS} FROM events WHERE session_id = "));
    qb.push_bind(session.to_db());
    qb.push(" AND sequence > ")
        .push_bind(i64_of(after.map_or(0, Sequence::get)));
    if let Some(t) = through {
        qb.push(" AND sequence <= ").push_bind(i64_of(t.get()));
    }
    push_filter(&mut qb, filter);
    qb.push(" ORDER BY sequence LIMIT ")
        .push_bind(i64::from(limit));
    let rows = qb.build().fetch_all(&mut *c).await.map_err(db)?;
    rows.iter().map(decode_event).collect()
}

// ---------------------------------------------------------------------------------------------
// Archive
// ---------------------------------------------------------------------------------------------

async fn archive_through(
    c: &mut SqliteConnection,
    session: SessionId,
    through: Sequence,
    now: DateTime<Utc>,
    action: &'static str,
    policy: Option<String>,
) -> PortResult<ArchiveReceipt> {
    let (head, archived) = stream_state(c, session)
        .await?
        .ok_or_else(|| PortError::not_found("event_log", session))?;
    if through.get() > head {
        return Err(PortError::Constraint(format!(
            "cannot archive through {through}: head is {head}"
        )));
    }
    if through.get() <= archived {
        return Ok(ArchiveReceipt {
            archived: 0,
            earliest_available: earliest_of(Some((head, archived))),
        });
    }
    let session_b = session.to_db();
    sqlx::query(AssertSqlSafe(format!(
        "INSERT INTO events_archive ({COLS}) SELECT {COLS} FROM events \
         WHERE session_id = ? AND sequence <= ?"
    )))
    .bind(session_b.clone())
    .bind(i64_of(through.get()))
    .execute(&mut *c)
    .await
    .map_err(db)?;
    let moved = sqlx::query("DELETE FROM events WHERE session_id = ? AND sequence <= ?")
        .bind(session_b.clone())
        .bind(i64_of(through.get()))
        .execute(&mut *c)
        .await
        .map_err(db)?
        .rows_affected();
    sqlx::query(
        "UPDATE event_streams SET archived_through = ?, updated_at = ? WHERE session_id = ?",
    )
    .bind(i64_of(through.get()))
    .bind(ts(now)?)
    .bind(session_b.clone())
    .execute(&mut *c)
    .await
    .map_err(db)?;
    sqlx::query(
        "INSERT INTO retention (session_id, action, through_sequence, affected, policy, executed_at) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(session_b)
    .bind(action)
    .bind(i64_of(through.get()))
    .bind(i64_of(moved))
    .bind(policy)
    .bind(ts(now)?)
    .execute(&mut *c)
    .await
    .map_err(db)?;
    Ok(ArchiveReceipt {
        archived: moved,
        earliest_available: earliest_of(Some((head, through.get()))),
    })
}

async fn sweep(
    c: &mut SqliteConnection,
    session: SessionId,
    period: RetentionPeriod,
    now: DateTime<Utc>,
) -> PortResult<ArchiveReceipt> {
    let Some((head, archived)) = stream_state(c, session).await? else {
        return Ok(ArchiveReceipt {
            archived: 0,
            earliest_available: None,
        });
    };
    let mut through: Option<u64> = None;
    let mut cursor = archived;
    'scan: loop {
        let rows = sqlx::query(
            "SELECT sequence, recorded_at FROM events WHERE session_id = ? AND sequence > ? \
             ORDER BY sequence LIMIT 1000",
        )
        .bind(session.to_db())
        .bind(i64_of(cursor))
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        if rows.is_empty() {
            break;
        }
        for row in &rows {
            let seq = u64_of(row.try_get("sequence").map_err(db)?)?;
            let recorded = from_ts(row.try_get("recorded_at").map_err(db)?);
            if !period.is_expired(recorded, now) {
                break 'scan;
            }
            through = Some(seq);
            cursor = seq;
        }
    }
    match through.and_then(|t| Sequence::new(t).ok()) {
        Some(t) => {
            let policy = serde_json::to_string(&period).ok();
            archive_through(c, session, t, now, "sweep", policy).await
        }
        None => Ok(ArchiveReceipt {
            archived: 0,
            earliest_available: earliest_of(Some((head, archived))),
        }),
    }
}

// ---------------------------------------------------------------------------------------------
// Port impls
// ---------------------------------------------------------------------------------------------

#[async_trait::async_trait]
impl EventStore for SqliteStore {
    async fn append(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let (session, env, now) = (*session, self.env(), self.now());
        let mut tx = self.begin_write().await?;
        let r = append(&mut tx, env, session, events, &options, now).await;
        tx.finish(r).await
    }

    async fn read_range(
        &self,
        session: &SessionId,
        after: Option<Sequence>,
        through: Option<Sequence>,
        limit: u32,
        filter: &EventFilter,
    ) -> PortResult<Vec<Event>> {
        let mut tx = self.read_tx().await?;
        check_cursor(&mut tx, *session, after).await?;
        read_filtered(&mut tx, *session, after, through, limit, filter).await
    }

    async fn read_by_turn(
        &self,
        session: &SessionId,
        turn: TurnId,
        after: Option<Sequence>,
        limit: u32,
    ) -> PortResult<Vec<Event>> {
        let filter = EventFilter {
            turn_id: Some(turn),
            ..EventFilter::default()
        };
        let mut tx = self.read_tx().await?;
        check_cursor(&mut tx, *session, after).await?;
        read_filtered(&mut tx, *session, after, None, limit, &filter).await
    }

    async fn read_by_type(
        &self,
        session: &SessionId,
        types: &[EventKind],
        after: Option<Sequence>,
        limit: u32,
    ) -> PortResult<Vec<Event>> {
        let filter = EventFilter {
            types: types.to_vec(),
            ..EventFilter::default()
        };
        let mut tx = self.read_tx().await?;
        check_cursor(&mut tx, *session, after).await?;
        read_filtered(&mut tx, *session, after, None, limit, &filter).await
    }

    async fn get(&self, session: &SessionId, sequence: Sequence) -> PortResult<Option<Event>> {
        let mut c = self.read_conn().await?;
        fetch_event(&mut c, *session, sequence.get(), false).await
    }

    async fn get_by_id(&self, event_id: &EventId) -> PortResult<Option<Event>> {
        let mut c = self.read_conn().await?;
        let row = sqlx::query(AssertSqlSafe(format!(
            "SELECT {COLS} FROM events WHERE event_id = ?"
        )))
        .bind(event_id.to_db())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
        row.as_ref().map(decode_event).transpose()
    }

    async fn last_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        let mut c = self.read_conn().await?;
        Ok(stream_state(&mut c, *session)
            .await?
            .and_then(|(h, _)| Sequence::new(h).ok()))
    }

    async fn earliest_available_sequence(
        &self,
        session: &SessionId,
    ) -> PortResult<Option<Sequence>> {
        let mut c = self.read_conn().await?;
        Ok(earliest_of(stream_state(&mut c, *session).await?))
    }

    async fn count(&self, session: &SessionId, filter: &EventFilter) -> PortResult<u64> {
        let mut qb = QueryBuilder::<Sqlite>::new("SELECT COUNT(*) FROM events WHERE session_id = ");
        qb.push_bind(session.to_db());
        push_filter(&mut qb, filter);
        let mut c = self.read_conn().await?;
        let n: i64 = qb
            .build_query_scalar()
            .fetch_one(&mut *c)
            .await
            .map_err(db)?;
        u64_of(n)
    }

    async fn archive_range(
        &self,
        session: &SessionId,
        through: Sequence,
    ) -> PortResult<ArchiveReceipt> {
        let (session, now) = (*session, self.now());
        let mut tx = self.begin_write().await?;
        let r = archive_through(&mut tx, session, through, now, "archive", None).await;
        tx.finish(r).await
    }

    async fn sweep_retention(
        &self,
        session: &SessionId,
        period: RetentionPeriod,
        now: DateTime<Utc>,
    ) -> PortResult<ArchiveReceipt> {
        let session = *session;
        let mut tx = self.begin_write().await?;
        let r = sweep(&mut tx, session, period, now).await;
        tx.finish(r).await
    }
}

#[async_trait::async_trait]
impl OutboxStore for SqliteStore {
    async fn fetch_undelivered(&self, limit: u32) -> PortResult<Vec<OutboxEntry>> {
        let limit = limit.clamp(1, MAX_PAGE_LIMIT);
        let cols = COLS
            .split(", ")
            .map(|c| format!("e.{}", c.trim()))
            .collect::<Vec<_>>()
            .join(", ");
        // The oldest `limit` pending rows are picked first (index `idx_outbox_pending`), then
        // joined to the hot or archive tier by primary key: cost is O(limit), not O(pending).
        let sql = format!(
            "SELECT o.id AS outbox_id, o.attempts AS attempts, {cols} \
               FROM (SELECT id, session_id, sequence, attempts FROM outbox \
                     WHERE delivered_at IS NULL ORDER BY id LIMIT ?1) o \
               JOIN events e ON e.session_id = o.session_id AND e.sequence = o.sequence \
             UNION ALL \
             SELECT o.id AS outbox_id, o.attempts AS attempts, {cols} \
               FROM (SELECT id, session_id, sequence, attempts FROM outbox \
                     WHERE delivered_at IS NULL ORDER BY id LIMIT ?1) o \
               JOIN events_archive e ON e.session_id = o.session_id AND e.sequence = o.sequence \
             ORDER BY outbox_id",
        );
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(AssertSqlSafe(sql))
            .bind(i64::from(limit))
            .fetch_all(&mut *c)
            .await
            .map_err(db)?;
        rows.iter()
            .map(|row| {
                let id: i64 = row.try_get("outbox_id").map_err(db)?;
                let attempts: i64 = row.try_get("attempts").map_err(db)?;
                Ok(OutboxEntry {
                    id: OutboxId(u64_of(id)?),
                    event: decode_event(row)?,
                    attempts: u32::try_from(attempts).unwrap_or(u32::MAX),
                })
            })
            .collect()
    }

    async fn mark_delivered(&self, ids: &[OutboxId]) -> PortResult<u64> {
        if ids.is_empty() {
            return Ok(0);
        }
        let now = ts(self.now())?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let mut changed = 0;
            for chunk in ids.chunks(400) {
                let mut qb = QueryBuilder::<Sqlite>::new("UPDATE outbox SET delivered_at = ");
                qb.push_bind(now)
                    .push(" WHERE delivered_at IS NULL AND id IN (");
                let mut sep = qb.separated(", ");
                for id in chunk {
                    sep.push_bind(i64_of(id.0));
                }
                qb.push(")");
                changed += qb
                    .build()
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?
                    .rows_affected();
            }
            Ok(changed)
        }
        .await;
        tx.finish(r).await
    }

    async fn record_attempt(&self, id: OutboxId) -> PortResult<()> {
        let mut tx = self.begin_write().await?;
        let r = async {
            sqlx::query(
                "UPDATE outbox SET attempts = attempts + 1 WHERE id = ? AND delivered_at IS NULL",
            )
            .bind(i64_of(id.0))
            .execute(&mut *tx)
            .await
            .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn pending_count(&self) -> PortResult<u64> {
        let mut c = self.read_conn().await?;
        let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM outbox WHERE delivered_at IS NULL")
            .fetch_one(&mut *c)
            .await
            .map_err(db)?;
        u64_of(n)
    }
}

impl SqliteStore {
    /// Delete outbox rows delivered before `before`; returns how many. Delivered rows carry no
    /// information the event log does not, so pruning is purely a space measure (run it from the
    /// relay's housekeeping, not from the append path).
    pub async fn purge_delivered_outbox(&self, before: DateTime<Utc>) -> PortResult<u64> {
        let cutoff = ts(before)?;
        let mut tx = self.begin_write().await?;
        let r = async {
            Ok(sqlx::query(
                "DELETE FROM outbox WHERE delivered_at IS NOT NULL AND delivered_at < ?",
            )
            .bind(cutoff)
            .execute(&mut *tx)
            .await
            .map_err(db)?
            .rows_affected())
        }
        .await;
        tx.finish(r).await
    }
}
