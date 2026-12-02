//! Durable API token records.
//!
//! The server mints bearer tokens (`auth.token.create`) and imports the
//! token references declared in the configuration (`[server.auth] token`).
//! This port only **stores** what the server computed: the record never holds
//! a token or a secret, only a per-record random salt and the digest of
//! `salt || secret`. Hashing, constant-time comparison and every
//! authorization decision belong to the server (`craft-server::auth`).
//!
//! Contract (the `api_token` contract suite checks it):
//!
//! * [`create`](ApiTokenRepo::create) refuses an existing id with
//!   [`PortError::AlreadyExists`](super::PortError::AlreadyExists);
//! * [`put`](ApiTokenRepo::put) creates or replaces a whole record (used for
//!   configuration-declared tokens, whose secret may change between starts);
//! * [`revoke`](ApiTokenRepo::revoke) is idempotent: it sets `revoked_at` once
//!   and reports whether this call did it; a revoked record stays (audit) and
//!   is never reactivated by `revoke`;
//! * [`record_use`](ApiTokenRepo::record_use) only moves `last_used_at`
//!   forward;
//! * records survive a restart of the backend unchanged.

use std::collections::BTreeSet;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::UserId;

use super::error::PortResult;

/// Where a token came from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ApiTokenSource {
    /// Minted through the API (`auth.token.create`).
    Api,
    /// Imported from a configuration credential reference at startup. The
    /// reference is a stable, non-secret name (for example
    /// `server.auth.token`), unique among configuration tokens.
    Config {
        /// The configuration path that declared the token.
        reference: String,
    },
}

impl ApiTokenSource {
    /// Stable label: `api` or `config`.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Api => "api",
            Self::Config { .. } => "config",
        }
    }
}

/// One stored token: metadata plus credential digest, never the token.
#[derive(Clone, PartialEq, Eq)]
pub struct ApiTokenRecord {
    /// Record id, `tok_<32 hex>` (public; shown to clients).
    pub id: String,
    /// The user the token acts as.
    pub user_id: UserId,
    /// Human label.
    pub name: String,
    /// Granted scopes.
    pub scopes: BTreeSet<String>,
    /// Where the token came from.
    pub source: ApiTokenSource,
    /// Random per-record salt (at least 16 bytes).
    pub salt: Vec<u8>,
    /// Digest of `salt || secret` (32 bytes).
    pub digest: Vec<u8>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Expiry (exclusive), if any.
    pub expires_at: Option<DateTime<Utc>>,
    /// When the token was revoked, if it was.
    pub revoked_at: Option<DateTime<Utc>>,
    /// Last successful authentication (coarse: the server may record it at a
    /// reduced resolution).
    pub last_used_at: Option<DateTime<Utc>>,
}

impl std::fmt::Debug for ApiTokenRecord {
    /// Never prints the salt or the digest.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApiTokenRecord")
            .field("id", &self.id)
            .field("user_id", &self.user_id)
            .field("name", &self.name)
            .field("scopes", &self.scopes)
            .field("source", &self.source)
            .field("created_at", &self.created_at)
            .field("expires_at", &self.expires_at)
            .field("revoked_at", &self.revoked_at)
            .field("last_used_at", &self.last_used_at)
            .finish_non_exhaustive()
    }
}

impl ApiTokenRecord {
    /// Whether the token may authenticate at `now` (not revoked, not
    /// expired; expiry is exclusive).
    #[must_use]
    pub fn is_active(&self, now: DateTime<Utc>) -> bool {
        self.revoked_at.is_none() && self.expires_at.is_none_or(|t| t > now)
    }
}

/// Durable storage of API token records. See the [module documentation](self).
#[async_trait]
pub trait ApiTokenRepo: Send + Sync {
    /// Insert a new record;
    /// [`PortError::AlreadyExists`](super::PortError::AlreadyExists) when the
    /// id is taken.
    async fn create(&self, record: ApiTokenRecord) -> PortResult<()>;

    /// Create or replace the record with `record.id`.
    async fn put(&self, record: ApiTokenRecord) -> PortResult<()>;

    /// Fetch one record; [`PortError::NotFound`](super::PortError::NotFound)
    /// when it does not exist.
    async fn get(&self, id: &str) -> PortResult<ApiTokenRecord>;

    /// Every record (revoked and expired ones included), ordered by
    /// `(created_at, id)`. Token tables are small: this is how the server
    /// loads its verification cache at startup.
    async fn list(&self) -> PortResult<Vec<ApiTokenRecord>>;

    /// Mark the record revoked at `at`. Returns whether this call revoked it
    /// (`false`: it already was). [`PortError::NotFound`](super::PortError::NotFound)
    /// when it does not exist.
    async fn revoke(&self, id: &str, at: DateTime<Utc>) -> PortResult<bool>;

    /// Move `last_used_at` forward to `at` (never backwards).
    /// [`PortError::NotFound`](super::PortError::NotFound) when the record
    /// does not exist.
    async fn record_use(&self, id: &str, at: DateTime<Utc>) -> PortResult<()>;
}
