//! Agent and session messaging (WP11, `docs/architecture/messaging.md`):
//! `session.peers`, `session.message.send` and `session.notify_when_idle`.
//!
//! A message is a durable `message` item in the **recipient's** transcript
//! (item kind `message`), never a user message: the recipient's model is told
//! who wrote it and that it cannot approve anything. A working recipient
//! reads it at its next tool round (`queued`); an idle or finished one starts
//! a new turn with it (`resumed`); a stopped, cancelled or archived one
//! refuses it (`session_conflict` with `details.reason`).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::is_false;
use crate::dto::SessionStatus;
use crate::ids::{ItemId, SessionId, TurnId};

wire_enum!(
    /// How a session relates to the asking session.
    MessageRelation {
        /// The asking session's parent.
        Parent => "parent",
        /// A child of the asking session.
        Child => "child",
        /// Shares the asking session's parent.
        Sibling => "sibling",
        /// Any other session.
        Peer => "peer",
    }
);

wire_enum!(
    /// What a send did at the recipient.
    MessageOutcome {
        /// The recipient was working: it reads the message at its next tool
        /// round (or when its queued turn starts).
        Queued => "queued",
        /// The recipient was idle or finished: a new turn started with it.
        Resumed => "resumed",
    }
);

/// A session as discovery lists it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PeerSession {
    /// Session id.
    pub session_id: SessionId,
    /// Short id: the last eight hex characters of the id (an address form).
    pub short_id: String,
    /// Name (the session title).
    pub name: String,
    /// `name [short_id]`, the address other sessions use.
    pub address: String,
    /// Execution status.
    pub status: SessionStatus,
    /// Relation to the asking session (absent for itself).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<MessageRelation>,
    /// Parent session, for children.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    /// When the session was created.
    pub started_at: DateTime<Utc>,
    /// Last activity.
    pub last_activity_at: DateTime<Utc>,
}

/// Params of `session.peers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPeersParams {
    /// The asking session.
    pub session_id: SessionId,
}

/// Result of `session.peers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionPeersResult {
    /// The asking session itself (not a target).
    #[serde(rename = "self")]
    pub own: PeerSession,
    /// Every other session the caller may see (archived excluded), most
    /// recently active first.
    pub peers: Vec<PeerSession>,
    /// More sessions exist than listed.
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
}

/// Params of `session.message.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessageSendParams {
    /// The sending session (the caller acts for it). Absent: the caller
    /// sends as a person without a session (such a message cannot be
    /// answered).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Recipient: a session id, short id, `name [short_id]`, name, or
    /// `parent`. May be omitted when `reply_to` is given.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    /// Plain text (size-capped by the daemon's `[messaging]` limits).
    pub body: String,
    /// A message in the sending session's transcript this one answers; the
    /// reply goes to its sender.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ItemId>,
    /// Also subscribe the sending session to one notice when the recipient
    /// is next idle.
    #[serde(default, skip_serializing_if = "is_false")]
    pub notify_when_idle: bool,
}

/// A one-shot idle subscription.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleWatch {
    /// Subscription id.
    pub watch_id: String,
    /// The session that is told.
    pub subscriber_session_id: SessionId,
    /// The watched session.
    pub target: PeerSession,
    /// When it lapses without a notice.
    pub expires_at: DateTime<Utc>,
    /// `false` when an identical subscription already existed.
    pub created: bool,
}

/// Result of `session.message.send`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMessageSendResult {
    /// The message: its item id in the recipient's transcript.
    pub message_id: ItemId,
    /// The recipient.
    pub recipient: PeerSession,
    /// The recipient turn that carries the message.
    pub turn_id: TurnId,
    /// `queued` or `resumed`.
    pub outcome: MessageOutcome,
    /// Unread messages now waiting at the recipient.
    pub queue_depth: u32,
    /// The idle subscription, when `notify_when_idle` was set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_watch: Option<IdleWatch>,
}

/// Params of `session.notify_when_idle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionNotifyWhenIdleParams {
    /// The session that is told (a notice message starts a turn there).
    pub session_id: SessionId,
    /// The watched session (any address form `session.message.send`
    /// accepts).
    pub target: String,
}

/// Result of `session.notify_when_idle`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionNotifyWhenIdleResult {
    /// The subscription.
    pub watch: IdleWatch,
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn send_params_are_minimal_on_the_wire() {
        let p: SessionMessageSendParams = serde_json::from_value(json!({
            "to": "beta",
            "body": "hello"
        }))
        .unwrap();
        assert!(p.session_id.is_none() && p.reply_to.is_none() && !p.notify_when_idle);
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v, json!({"to": "beta", "body": "hello"}));
    }

    #[test]
    fn unknown_outcomes_and_relations_are_tolerated() {
        let o: MessageOutcome = serde_json::from_value(json!("refused")).unwrap();
        assert_eq!(o, MessageOutcome::Unknown);
        let r: MessageRelation = serde_json::from_value(json!("teammate")).unwrap();
        assert_eq!(r, MessageRelation::Unknown);
    }
}
