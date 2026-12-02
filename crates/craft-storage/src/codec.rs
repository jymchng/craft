//! Column encodings: identifiers, timestamps, enum names and bounded JSON documents.
//!
//! * Identifiers are the 16 UUID bytes of the domain id (ADR 0006); the prefixed text form
//!   (`ses_...`) only appears at the edges.
//! * Timestamps are `i64` nanoseconds since the Unix epoch. This keeps full `chrono` precision
//!   (round trips are exact), sorts correctly and is a plain `BIGINT` on PostgreSQL. The range
//!   (1677..2262) is checked; out-of-range values are rejected, not wrapped.
//! * Documents are the serde JSON form of the domain entity; decode errors never echo content.

use chrono::{DateTime, Utc};
use craft_application::ports::{PortError, PortResult};
use craft_domain::ids::{
    ApprovalId, ArtifactId, AttachmentId, CausationId, CheckpointId, ClientId, ConnectionId,
    CorrelationId, DelegationId, EventId, ExecutionId, ExecutorId, ItemId, MemoryId,
    OrganizationId, PolicyId, ProcessId, ProjectId, ProviderInvocationId, RedactionId, ReplayId,
    RuntimeId, SessionId, SnapshotId, ToolExecutionId, TurnId, UserId, WorkerId, WorkspaceId,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use uuid::Uuid;

use crate::error::corrupt;

/// A domain identifier that is stored as 16 bytes.
pub(crate) trait DbId: Sized + Copy + std::fmt::Display {
    /// The 16 UUID bytes.
    fn to_db(self) -> Vec<u8>;
    /// Parse the column value.
    fn from_db(bytes: &[u8]) -> PortResult<Self>;
}

macro_rules! db_ids {
    ($($t:ty),+ $(,)?) => {$(
        impl DbId for $t {
            fn to_db(self) -> Vec<u8> {
                self.as_uuid().as_bytes().to_vec()
            }
            fn from_db(bytes: &[u8]) -> PortResult<Self> {
                Uuid::from_slice(bytes)
                    .map(<$t>::from_uuid)
                    .map_err(|_| corrupt("identifier"))
            }
        }
    )+};
}

db_ids!(
    ApprovalId,
    ArtifactId,
    AttachmentId,
    CausationId,
    CheckpointId,
    ClientId,
    ConnectionId,
    CorrelationId,
    DelegationId,
    EventId,
    ExecutionId,
    ExecutorId,
    ItemId,
    MemoryId,
    OrganizationId,
    PolicyId,
    ProcessId,
    ProjectId,
    ProviderInvocationId,
    RedactionId,
    ReplayId,
    RuntimeId,
    SessionId,
    SnapshotId,
    ToolExecutionId,
    TurnId,
    UserId,
    WorkerId,
    WorkspaceId,
);

/// Encode an optional id as a nullable column value.
pub(crate) fn opt_id<T: DbId>(id: Option<T>) -> Val {
    id.map_or(Val::Null, |i| Val::Blob(i.to_db()))
}

/// Timestamp to column value.
pub(crate) fn ts(t: DateTime<Utc>) -> PortResult<i64> {
    t.timestamp_nanos_opt().ok_or_else(|| {
        PortError::Constraint("timestamp is outside the supported range (1677..2262)".to_owned())
    })
}

/// Optional timestamp to nullable column value.
pub(crate) fn opt_ts(t: Option<DateTime<Utc>>) -> PortResult<Val> {
    match t {
        Some(t) => Ok(Val::Int(ts(t)?)),
        None => Ok(Val::Null),
    }
}

/// Column value to timestamp.
pub(crate) fn from_ts(ns: i64) -> DateTime<Utc> {
    DateTime::from_timestamp_nanos(ns)
}

/// Wire name of a serde enum with unit variants (`"snake_case"` string form).
pub(crate) fn enum_name<T: Serialize>(value: &T) -> PortResult<String> {
    match serde_json::to_value(value) {
        Ok(serde_json::Value::String(s)) => Ok(s),
        Ok(other) => Ok(other.to_string()),
        Err(_) => Err(PortError::Constraint(
            "value cannot be encoded as a name".to_owned(),
        )),
    }
}

/// Serialise a document, enforcing the size bound.
pub(crate) fn to_doc<T: Serialize>(
    entity: &'static str,
    value: &T,
    max: usize,
) -> PortResult<String> {
    let text = serde_json::to_string(value)
        .map_err(|_| PortError::Constraint(format!("{entity} cannot be encoded")))?;
    if text.len() > max {
        return Err(PortError::Constraint(format!(
            "{entity} document is {} bytes; the limit is {max} (store large content as an artifact)",
            text.len()
        )));
    }
    Ok(text)
}

/// Parse a stored document. The serde message is dropped on purpose: it may quote content.
pub(crate) fn from_doc<T: DeserializeOwned>(entity: &'static str, text: &str) -> PortResult<T> {
    serde_json::from_str(text).map_err(|e| {
        tracing::error!(
            entity,
            line = e.line(),
            column = e.column(),
            class = ?e.classify(),
            "stored document failed to decode"
        );
        corrupt(entity)
    })
}

/// A bindable column value.
#[derive(Debug, Clone)]
pub(crate) enum Val {
    Int(i64),
    Text(String),
    Blob(Vec<u8>),
    Null,
}

impl From<i64> for Val {
    fn from(v: i64) -> Self {
        Self::Int(v)
    }
}
impl From<bool> for Val {
    fn from(v: bool) -> Self {
        Self::Int(i64::from(v))
    }
}
impl From<u32> for Val {
    fn from(v: u32) -> Self {
        Self::Int(i64::from(v))
    }
}
impl From<String> for Val {
    fn from(v: String) -> Self {
        Self::Text(v)
    }
}
impl From<&str> for Val {
    fn from(v: &str) -> Self {
        Self::Text(v.to_owned())
    }
}
impl From<Option<String>> for Val {
    fn from(v: Option<String>) -> Self {
        v.map_or(Self::Null, Self::Text)
    }
}
impl From<Vec<u8>> for Val {
    fn from(v: Vec<u8>) -> Self {
        Self::Blob(v)
    }
}

/// `u64` counters as column values, saturating at `i64::MAX`.
pub(crate) fn int_u64(v: u64) -> Val {
    Val::Int(i64::try_from(v).unwrap_or(i64::MAX))
}

/// An ordered set of `(column, value)` pairs for one row.
#[derive(Debug, Default)]
pub(crate) struct Cols(pub Vec<(&'static str, Val)>);

impl Cols {
    pub(crate) fn new() -> Self {
        Self(Vec::with_capacity(16))
    }

    pub(crate) fn push(mut self, name: &'static str, v: impl Into<Val>) -> Self {
        self.0.push((name, v.into()));
        self
    }

    pub(crate) fn id<T: DbId>(self, name: &'static str, id: T) -> Self {
        self.push(name, Val::Blob(id.to_db()))
    }

    pub(crate) fn opt_id<T: DbId>(self, name: &'static str, id: Option<T>) -> Self {
        self.push(name, opt_id(id))
    }

    pub(crate) fn time(self, name: &'static str, t: DateTime<Utc>) -> PortResult<Self> {
        Ok(self.push(name, Val::Int(ts(t)?)))
    }

    pub(crate) fn opt_time(self, name: &'static str, t: Option<DateTime<Utc>>) -> PortResult<Self> {
        Ok(self.push(name, opt_ts(t)?))
    }
}

/// Bind a [`Val`] to a query.
pub(crate) fn bind<'q>(
    q: sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments>,
    v: &'q Val,
) -> sqlx::query::Query<'q, sqlx::Sqlite, sqlx::sqlite::SqliteArguments> {
    match v {
        Val::Int(i) => q.bind(*i),
        Val::Text(s) => q.bind(s.as_str()),
        Val::Blob(b) => q.bind(b.as_slice()),
        Val::Null => q.bind(Option::<i64>::None),
    }
}

#[cfg(test)]
mod tests {
    use chrono::TimeZone;
    use craft_domain::state::SessionStatus;

    use super::*;

    #[test]
    fn ids_round_trip_as_16_bytes_and_reject_other_lengths() {
        let id = SessionId::new();
        let bytes = id.to_db();
        assert_eq!(bytes.len(), 16);
        assert_eq!(SessionId::from_db(&bytes).unwrap(), id);
        assert_eq!(
            SessionId::from_db(&bytes[..15]).unwrap_err(),
            PortError::Corrupt("stored identifier cannot be decoded".to_owned())
        );
        assert!(matches!(opt_id::<SessionId>(None), Val::Null));
        assert!(matches!(opt_id(Some(id)), Val::Blob(b) if b == bytes));
    }

    #[test]
    fn timestamps_round_trip_exactly_and_reject_out_of_range_values() {
        let t = Utc
            .with_ymd_and_hms(2026, 12, 1, 10, 0, 0)
            .unwrap()
            .checked_add_signed(chrono::Duration::nanoseconds(123_456_789))
            .unwrap();
        assert_eq!(from_ts(ts(t).unwrap()), t, "nanosecond precision is kept");
        assert!(matches!(opt_ts(None).unwrap(), Val::Null));
        assert!(matches!(opt_ts(Some(t)).unwrap(), Val::Int(_)));

        let far = Utc.with_ymd_and_hms(2300, 1, 1, 0, 0, 0).unwrap();
        let err = ts(far).unwrap_err();
        assert!(matches!(err, PortError::Constraint(_)), "{err:?}");
        assert!(opt_ts(Some(far)).is_err());
        assert!(Cols::new().time("at", far).is_err());
        assert!(Cols::new().opt_time("at", Some(far)).is_err());
    }

    #[test]
    fn enum_names_use_the_serde_wire_form() {
        assert_eq!(enum_name(&SessionStatus::Running).unwrap(), "running");
        // Non-string serde forms fall back to their JSON text.
        assert_eq!(enum_name(&7u8).unwrap(), "7");
    }

    #[test]
    fn documents_enforce_the_size_bound_and_never_echo_content() {
        let small = serde_json::json!({ "k": "v" });
        assert_eq!(to_doc("session", &small, 64).unwrap(), r#"{"k":"v"}"#);

        let big = serde_json::json!({ "k": "x".repeat(100) });
        let err = to_doc("session", &big, 64).unwrap_err();
        assert!(
            matches!(&err, PortError::Constraint(m) if m.contains("limit is 64")),
            "{err:?}"
        );

        let err = from_doc::<SessionStatus>("session", r#""hunter2-not-a-status""#).unwrap_err();
        assert_eq!(
            err,
            PortError::Corrupt("stored session cannot be decoded".to_owned())
        );
        assert!(!err.to_string().contains("hunter2"));
    }

    #[test]
    fn column_values_convert_from_rust_types() {
        assert!(matches!(Val::from(true), Val::Int(1)));
        assert!(matches!(Val::from(3u32), Val::Int(3)));
        assert!(matches!(Val::from(Some("a".to_owned())), Val::Text(s) if s == "a"));
        assert!(matches!(Val::from(Option::<String>::None), Val::Null));
        assert!(matches!(Val::from(vec![1u8, 2]), Val::Blob(b) if b == [1, 2]));
        assert!(matches!(int_u64(u64::MAX), Val::Int(i64::MAX)), "saturates");
        assert!(matches!(int_u64(5), Val::Int(5)));

        let cols = Cols::new()
            .push("a", "x")
            .id("id", SessionId::new())
            .opt_id::<SessionId>("parent", None);
        let names: Vec<&str> = cols.0.iter().map(|(n, _)| *n).collect();
        assert_eq!(names, ["a", "id", "parent"], "insertion order is kept");
    }
}
