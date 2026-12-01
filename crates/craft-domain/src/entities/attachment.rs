//! Attachment and Client (PRD §3.2, §5.9, §10.2).
//!
//! An attachment is a *temporary* association between a client connection and
//! a session. It never owns the session or its runtime: dropping an
//! attachment must not cancel anything.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::authz::{AccessLevel, Operation};
use crate::errors::{ConflictError, DomainResult, UnauthorizedError, ValidationError};
use crate::ids::{AttachmentId, ClientId, ConnectionId, SessionId, UserId};
use crate::sequence::Sequence;

/// A client attached to a session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// Identity.
    pub id: AttachmentId,
    /// Session being observed/controlled.
    pub session_id: SessionId,
    /// Client instance.
    pub client_id: ClientId,
    /// Acting user.
    pub user_id: UserId,
    /// Transport connection.
    pub connection_id: ConnectionId,
    /// Granted access.
    pub access_level: AccessLevel,
    /// Highest event sequence the client acknowledged (replay cursor).
    #[serde(default)]
    pub last_acknowledged_sequence: Option<Sequence>,
    /// When the attachment was created.
    pub connected_at: DateTime<Utc>,
    /// Last activity.
    pub last_seen_at: DateTime<Utc>,
    /// When the client detached (explicitly or by disconnect).
    #[serde(default)]
    pub detached_at: Option<DateTime<Utc>>,
}

impl Attachment {
    /// Create an attachment resuming after `resume_from` (the client's last
    /// acknowledged sequence, if any).
    #[must_use]
    pub fn new(
        session_id: SessionId,
        client_id: ClientId,
        user_id: UserId,
        connection_id: ConnectionId,
        access_level: AccessLevel,
        resume_from: Option<Sequence>,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: AttachmentId::new(),
            session_id,
            client_id,
            user_id,
            connection_id,
            access_level,
            last_acknowledged_sequence: resume_from,
            connected_at: now,
            last_seen_at: now,
            detached_at: None,
        }
    }

    /// Whether the attachment is currently connected.
    #[must_use]
    pub const fn is_connected(&self) -> bool {
        self.detached_at.is_none()
    }

    /// Authorize `op` for this attachment's access level.
    pub fn authorize(&self, op: Operation) -> Result<(), UnauthorizedError> {
        self.access_level.authorize(op)
    }

    /// Record activity.
    pub fn touch(&mut self, now: DateTime<Utc>) {
        if now > self.last_seen_at {
            self.last_seen_at = now;
        }
    }

    /// Acknowledge events up to `seq`.
    ///
    /// * Acknowledging beyond `session_last` (which the client cannot have
    ///   seen) is rejected.
    /// * Acknowledging at or below the current cursor is a harmless no-op
    ///   (acks may arrive out of order or be redelivered); returns `false`.
    pub fn acknowledge(
        &mut self,
        seq: Sequence,
        session_last: Option<Sequence>,
        now: DateTime<Utc>,
    ) -> DomainResult<bool> {
        if !self.is_connected() {
            return Err(ConflictError::InvalidState {
                entity: "attachment",
                state: "detached".to_owned(),
            }
            .into());
        }
        if session_last.is_none_or(|last| seq > last) {
            return Err(ValidationError::new(
                "sequence",
                "cannot acknowledge an event beyond the session's last sequence",
            )
            .into());
        }
        self.touch(now);
        if self
            .last_acknowledged_sequence
            .is_some_and(|cur| seq <= cur)
        {
            return Ok(false);
        }
        self.last_acknowledged_sequence = Some(seq);
        Ok(true)
    }

    /// Detach. Idempotent; detaching never affects the session or runtime.
    /// Returns whether the attachment was connected before.
    pub fn detach(&mut self, now: DateTime<Utc>) -> bool {
        if self.detached_at.is_some() {
            return false;
        }
        self.detached_at = Some(now);
        true
    }
}

/// Kind of client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientType {
    /// Terminal UI.
    Tui,
    /// Web app.
    Web,
    /// Mobile app.
    Mobile,
    /// Desktop app.
    Desktop,
    /// IDE integration.
    Ide,
    /// Command-line client.
    Cli,
    /// External SDK consumer.
    Sdk,
    /// Automation / scripts.
    Automation,
}

/// Presentation/interaction capabilities a client advertises.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientCapability {
    /// Renders Markdown.
    Markdown,
    /// Displays images.
    Images,
    /// Renders diffs.
    Diffs,
    /// Embeds a terminal emulator.
    Terminal,
    /// Can show notifications.
    Notifications,
    /// Can resolve approvals interactively.
    Approvals,
    /// Handles live event streaming.
    Streaming,
}

/// A set of [`ClientCapability`] values.
pub type CapabilitySet = BTreeSet<ClientCapability>;

/// A connected client (PRD §10.2).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Client {
    /// Identity.
    pub id: ClientId,
    /// Authenticated user.
    pub user_id: UserId,
    /// Kind of client.
    pub client_type: ClientType,
    /// Client software version (free-form, e.g. `0.1.0`).
    pub client_version: String,
    /// Protocol version spoken by the client.
    pub protocol_version: u32,
    /// Advertised capabilities. Unknown capabilities must be ignored, never
    /// assumed.
    #[serde(default)]
    pub capabilities: CapabilitySet,
    /// Current connection.
    pub connection_id: ConnectionId,
    /// When connected.
    pub connected_at: DateTime<Utc>,
    /// Last activity.
    pub last_seen_at: DateTime<Utc>,
}

impl Client {
    /// Register a client connection.
    pub fn new(
        user_id: UserId,
        client_type: ClientType,
        client_version: impl Into<String>,
        protocol_version: u32,
        capabilities: CapabilitySet,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let client_version = client_version.into();
        if client_version.is_empty() || client_version.len() > 64 {
            return Err(ValidationError::new("client_version", "must be 1-64 characters").into());
        }
        Ok(Self {
            id: ClientId::new(),
            user_id,
            client_type,
            client_version,
            protocol_version,
            capabilities,
            connection_id: ConnectionId::new(),
            connected_at: now,
            last_seen_at: now,
        })
    }

    /// Whether the client advertised `cap`.
    #[must_use]
    pub fn supports(&self, cap: ClientCapability) -> bool {
        self.capabilities.contains(&cap)
    }

    /// Record activity.
    pub fn touch(&mut self, now: DateTime<Utc>) {
        if now > self.last_seen_at {
            self.last_seen_at = now;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use chrono::Duration;

    fn attachment(level: AccessLevel) -> Attachment {
        Attachment::new(
            SessionId::new(),
            ClientId::new(),
            UserId::new(),
            ConnectionId::new(),
            level,
            None,
            test_epoch(),
        )
    }

    fn seq(n: u64) -> Sequence {
        Sequence::new(n).unwrap()
    }

    #[test]
    fn acknowledge_is_monotonic_and_bounded() {
        let mut a = attachment(AccessLevel::Observer);
        let now = test_epoch() + Duration::seconds(1);
        assert!(
            a.acknowledge(seq(1), None, now).is_err(),
            "nothing to ack yet"
        );
        assert!(
            a.acknowledge(seq(5), Some(seq(4)), now).is_err(),
            "beyond head"
        );
        assert!(a.acknowledge(seq(3), Some(seq(4)), now).unwrap());
        assert!(
            !a.acknowledge(seq(2), Some(seq(4)), now).unwrap(),
            "older ack is a no-op"
        );
        assert!(
            !a.acknowledge(seq(3), Some(seq(4)), now).unwrap(),
            "duplicate ack"
        );
        assert_eq!(a.last_acknowledged_sequence, Some(seq(3)));
        assert!(a.acknowledge(seq(4), Some(seq(4)), now).unwrap());
    }

    #[test]
    fn detach_is_idempotent_and_blocks_acks() {
        let mut a = attachment(AccessLevel::Editor);
        assert!(a.is_connected());
        assert!(a.detach(test_epoch()));
        assert!(!a.detach(test_epoch() + Duration::seconds(5)));
        assert_eq!(a.detached_at, Some(test_epoch()));
        assert!(!a.is_connected());
        assert!(a.acknowledge(seq(1), Some(seq(1)), test_epoch()).is_err());
    }

    #[test]
    fn authorization_follows_access_level() {
        let a = attachment(AccessLevel::Observer);
        assert!(a.authorize(Operation::Subscribe).is_ok());
        assert!(a.authorize(Operation::Interrupt).is_err());
        let o = attachment(AccessLevel::Owner);
        assert!(o.authorize(Operation::Delete).is_ok());
    }

    #[test]
    fn resume_cursor_is_preserved() {
        let a = Attachment::new(
            SessionId::new(),
            ClientId::new(),
            UserId::new(),
            ConnectionId::new(),
            AccessLevel::Observer,
            Some(seq(42)),
            test_epoch(),
        );
        assert_eq!(a.last_acknowledged_sequence, Some(seq(42)));
    }

    #[test]
    fn touch_never_goes_backwards() {
        let mut a = attachment(AccessLevel::Observer);
        a.touch(test_epoch() + Duration::seconds(10));
        a.touch(test_epoch());
        assert_eq!(a.last_seen_at, test_epoch() + Duration::seconds(10));
    }

    #[test]
    fn client_capabilities() {
        let caps: CapabilitySet = [ClientCapability::Markdown, ClientCapability::Approvals]
            .into_iter()
            .collect();
        let c = Client::new(
            UserId::new(),
            ClientType::Mobile,
            "1.2.3",
            1,
            caps,
            test_epoch(),
        )
        .unwrap();
        assert!(c.supports(ClientCapability::Approvals));
        assert!(!c.supports(ClientCapability::Terminal));
        assert!(
            Client::new(
                UserId::new(),
                ClientType::Tui,
                "",
                1,
                CapabilitySet::new(),
                test_epoch()
            )
            .is_err()
        );
        let j = serde_json::to_string(&c).unwrap();
        assert_eq!(serde_json::from_str::<Client>(&j).unwrap(), c);
    }

    #[test]
    fn client_types_wire_names() {
        assert_eq!(serde_json::to_string(&ClientType::Tui).unwrap(), "\"tui\"");
        assert_eq!(
            serde_json::to_string(&ClientType::Automation).unwrap(),
            "\"automation\""
        );
    }
}
