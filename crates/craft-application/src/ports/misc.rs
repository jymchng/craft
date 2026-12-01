//! Usage accounting, configuration documents and idempotency records.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use craft_domain::entities::{UsageRecord, UsageTotals};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ProjectId, ProviderInvocationId, SessionId, TurnId};
use serde::{Deserialize, Serialize};

use super::error::PortResult;
use super::page::{Page, PageRequest, Revision, Versioned};

/// Provider usage and cost records.
#[async_trait]
pub trait UsageRepo: Send + Sync {
    /// Record usage. With `invocation` the call is idempotent per provider
    /// attempt: recording the same attempt twice stores it once (returns
    /// `false` the second time). Without it every call stores a record.
    async fn record(
        &self,
        record: UsageRecord,
        invocation: Option<ProviderInvocationId>,
    ) -> PortResult<bool>;

    /// Aggregate over a session (saturating sums).
    async fn totals_for_session(&self, session: &SessionId) -> PortResult<UsageTotals>;

    /// Aggregate over a turn.
    async fn totals_for_turn(&self, turn: &TurnId) -> PortResult<UsageTotals>;

    /// Records of a session ordered by `(recorded_at, insertion)`.
    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<UsageRecord>>;
}

/// Where a configuration document applies.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(tag = "scope", content = "id", rename_all = "snake_case")]
pub enum ConfigScope {
    /// Installation-wide.
    Global,
    /// One project.
    Project(ProjectId),
    /// One session.
    Session(SessionId),
}

/// Persisted, runtime-mutable configuration documents (distinct from the
/// layered *file* configuration in `craft-config`). Values are JSON and must
/// not contain secrets (credentials are referenced, never stored).
#[async_trait]
pub trait ConfigStore: Send + Sync {
    /// Read a document.
    async fn get(
        &self,
        scope: &ConfigScope,
        key: &str,
    ) -> PortResult<Option<Versioned<serde_json::Value>>>;

    /// Write a document. `expected` is the revision read earlier
    /// (`None` = the document must not exist yet); a mismatch is a conflict.
    async fn put(
        &self,
        scope: &ConfigScope,
        key: &str,
        value: serde_json::Value,
        expected: Option<Revision>,
    ) -> PortResult<Revision>;

    /// Delete a document (idempotent).
    async fn delete(&self, scope: &ConfigScope, key: &str) -> PortResult<()>;

    /// Documents of a scope ordered by key.
    async fn list(
        &self,
        scope: &ConfigScope,
    ) -> PortResult<Vec<(String, Versioned<serde_json::Value>)>>;
}

/// The scope an idempotency key is unique within: keys are chosen by clients,
/// so they are scoped to `(principal, operation)` to prevent one user from
/// colliding with or probing another's keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct IdempotencyScope {
    /// Who is calling (user id string, or `"local"`).
    pub principal: String,
    /// Which operation (`"turn.create"`, `"permission.decide"`, ...).
    pub operation: String,
}

impl IdempotencyScope {
    /// Build a scope.
    pub fn new(principal: impl Into<String>, operation: impl Into<String>) -> Self {
        Self {
            principal: principal.into(),
            operation: operation.into(),
        }
    }
}

/// A stored idempotency record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdempotencyRecord {
    /// Hash of the request that first used the key; a different request with
    /// the same key is a client error.
    pub fingerprint: String,
    /// Recorded response; `None` while the first request is still in flight.
    pub response: Option<serde_json::Value>,
    /// When the key was first seen.
    pub created_at: DateTime<Utc>,
    /// When the record may be purged.
    pub expires_at: DateTime<Utc>,
}

/// Result of [`IdempotencyStore::begin`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdempotencyState {
    /// First sighting: the caller owns the key and must execute the command,
    /// then call `complete` (or `abandon` on failure).
    Started,
    /// Another request with the same key is executing right now.
    InFlight,
    /// The command already ran: replay this recorded response, perform no
    /// side effects.
    Replay(serde_json::Value),
    /// The key was used for a *different* request.
    FingerprintMismatch,
}

/// Idempotency keys with recorded responses and a TTL (PRD 01 §6.6, §8.5).
///
/// `begin` is atomic: of N concurrent callers with the same
/// `(scope, key, fingerprint)` exactly one gets `Started`.
#[async_trait]
pub trait IdempotencyStore: Send + Sync {
    /// Claim the key or learn its state. Expired records are treated as absent.
    async fn begin(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        fingerprint: &str,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> PortResult<IdempotencyState>;

    /// Record the response of the command that `begin` started.
    async fn complete(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        response: serde_json::Value,
        now: DateTime<Utc>,
    ) -> PortResult<()>;

    /// Release an in-flight key whose command failed *before* producing any
    /// effect, so the client may retry. No-op for completed keys.
    async fn abandon(&self, scope: &IdempotencyScope, key: &IdempotencyKey) -> PortResult<()>;

    /// Read a live record.
    async fn get(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        now: DateTime<Utc>,
    ) -> PortResult<Option<IdempotencyRecord>>;

    /// Remove expired records; returns how many.
    async fn purge_expired(&self, now: DateTime<Utc>) -> PortResult<u64>;
}
