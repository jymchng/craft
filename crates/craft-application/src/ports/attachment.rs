//! Client registry and client-to-session attachments.
//!
//! Attachments are *observers*: creating, acknowledging or removing one never
//! changes execution state (ADR 0002).

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{Attachment, Client};
use craft_domain::ids::{AttachmentId, ClientId, SessionId, UserId};
use craft_domain::sequence::Sequence;

use super::error::PortResult;

/// Registered client connections.
#[async_trait]
pub trait ClientRepo: Send + Sync {
    /// Register or replace a client record.
    async fn put(&self, client: Client) -> PortResult<()>;

    /// Fetch by id.
    async fn get(&self, id: &ClientId) -> PortResult<Client>;

    /// Record activity.
    async fn touch(&self, id: &ClientId, now: DateTime<Utc>) -> PortResult<()>;

    /// Remove (disconnect). Idempotent.
    async fn remove(&self, id: &ClientId) -> PortResult<()>;

    /// Clients of a user, ordered by `(connected_at, id)`.
    async fn list_by_user(&self, user: &UserId) -> PortResult<Vec<Client>>;
}

/// Attachments of clients to sessions.
#[async_trait]
pub trait AttachmentRepo: Send + Sync {
    /// Store a new attachment. At most one *connected* attachment per
    /// `(session, client)`: a second one is
    /// [`PortError::AlreadyExists`](super::PortError::AlreadyExists).
    async fn create(&self, attachment: Attachment) -> PortResult<()>;

    /// Fetch by id.
    async fn get(&self, id: &AttachmentId) -> PortResult<Attachment>;

    /// The connected attachment of `client` to `session`, if any.
    async fn find_connected(
        &self,
        session: &SessionId,
        client: &ClientId,
    ) -> PortResult<Option<Attachment>>;

    /// Attachments of a session; `connected_only` hides detached ones.
    async fn list_by_session(
        &self,
        session: &SessionId,
        connected_only: bool,
    ) -> PortResult<Vec<Attachment>>;

    /// Acknowledge events up to `seq` atomically via
    /// [`Attachment::acknowledge`] against the session's stored head: the
    /// stored cursor never moves backwards, acks beyond the head are rejected,
    /// redelivered acks are no-ops. Returns the attachment and whether the
    /// cursor advanced.
    async fn acknowledge(
        &self,
        id: &AttachmentId,
        seq: Sequence,
        now: DateTime<Utc>,
    ) -> PortResult<(Attachment, bool)>;

    /// Detach (idempotent). Returns whether it was connected before.
    async fn detach(&self, id: &AttachmentId, now: DateTime<Utc>) -> PortResult<bool>;
}
