//! Messages between sessions and agents (WP11, `docs/architecture/messaging.md`).
//!
//! A message is a durable [`Item`](super::Item) of kind `message` in the
//! **recipient's** transcript. Its item id is the message id: replies name it
//! in `reply_to`, and `message.sent` / `message.delivered` events refer to it.
//! A message is never a user message: the runtime renders it to the model in
//! one envelope that says who sent it and that it is not the user speaking,
//! and nothing in a message can approve a prompt or grant a permission.
//!
//! The sender's name is untrusted display text written at send time; the
//! sender's session id and the relation are filled in by the daemon.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::{DomainResult, ValidationError};
use crate::ids::{ItemId, SessionId};

/// Hard upper bound of a message body (configuration may lower it).
pub const MAX_MESSAGE_BODY_BYTES: usize = 256 * 1024;

/// Longest sender display name kept on a message.
pub const MAX_SENDER_NAME_CHARS: usize = 120;

/// Hex characters of a session's short id (the tail of its UUID; the head
/// of a UUIDv7 is a timestamp and collides between sessions created together).
pub const SHORT_ID_LEN: usize = 8;

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SenderKind {
    /// A person through a client, not acting as any session.
    User,
    /// A client acting for a session (`session.message.send` with a sender
    /// session).
    Session,
    /// A session's model, through the `send_message` tool.
    Agent,
    /// The daemon itself (idle notices).
    System,
}

impl SenderKind {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Session => "session",
            Self::Agent => "agent",
            Self::System => "system",
        }
    }
}

/// How the sender relates to the recipient in the session tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageRelation {
    /// The sender is the recipient's parent.
    Parent,
    /// The sender is a child of the recipient.
    Child,
    /// Sender and recipient share a parent.
    Sibling,
    /// Any other session.
    Peer,
}

impl MessageRelation {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Parent => "parent",
            Self::Child => "child",
            Self::Sibling => "sibling",
            Self::Peer => "peer",
        }
    }
}

/// The sender of a message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSender {
    /// What kind of sender.
    pub kind: SenderKind,
    /// The sending session; absent for `user` senders. Replies go here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Display name at send time (untrusted text; never used for a
    /// decision).
    pub name: String,
}

/// What a message item carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum MessageType {
    /// Text one session or agent wrote to another.
    #[default]
    Message,
    /// A one-shot notice that a watched session went idle
    /// (`notify_when_idle`).
    IdleNotice,
}

/// A message in the recipient's transcript.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePayload {
    /// Who wrote it.
    pub from: MessageSender,
    /// Recipient session (the session whose transcript holds the item).
    pub to: SessionId,
    /// Message text (plain text; untrusted).
    pub body: String,
    /// The message this one answers (an item id in the **sender's**
    /// transcript).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ItemId>,
    /// When the recipient's model first had the message in its context.
    /// `None` while the message waits to be delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<DateTime<Utc>>,
    /// Sender relation to the recipient, when the two are related.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<MessageRelation>,
    /// Agent-to-agent chain depth since the last user input (loop guard).
    #[serde(default)]
    pub hops: u32,
    /// Ordinary message or idle notice.
    #[serde(default, skip_serializing_if = "is_default_type")]
    pub message_type: MessageType,
}

fn is_default_type(t: &MessageType) -> bool {
    *t == MessageType::Message
}

impl MessagePayload {
    /// Validate the body and sender name against the hard caps.
    pub fn validate(&self) -> DomainResult<()> {
        if self.body.trim().is_empty() {
            return Err(ValidationError::new("body", "must not be blank").into());
        }
        if self.body.len() > MAX_MESSAGE_BODY_BYTES {
            return Err(ValidationError::new(
                "body",
                format!("must be at most {MAX_MESSAGE_BODY_BYTES} bytes"),
            )
            .into());
        }
        if self.from.name.chars().count() > MAX_SENDER_NAME_CHARS {
            return Err(ValidationError::new(
                "from.name",
                format!("must be at most {MAX_SENDER_NAME_CHARS} characters"),
            )
            .into());
        }
        Ok(())
    }

    /// Whether the message still waits for the recipient's model.
    #[must_use]
    pub const fn is_pending(&self) -> bool {
        self.delivered_at.is_none()
    }

    /// First line of the body (previews always show it).
    #[must_use]
    pub fn first_line(&self) -> &str {
        self.body.lines().next().unwrap_or("")
    }
}

/// Outcome of a send: what happened at the recipient.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryOutcome {
    /// The recipient was working: the message waits for its next tool
    /// round (or the start of its queued turn).
    Queued,
    /// The recipient was idle or finished: a new turn started with the
    /// message as its input.
    Resumed,
}

impl DeliveryOutcome {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Resumed => "resumed",
        }
    }
}

/// A pending one-shot `notify_when_idle` subscription, kept on the
/// **watched** session until it fires or expires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleWatch {
    /// Subscription id (stable; the idempotency key of its notice).
    pub id: String,
    /// The session told when the watched session is next idle.
    pub subscriber: SessionId,
    /// When the subscription was made.
    pub created_at: DateTime<Utc>,
    /// After this instant the subscription is dropped without a notice.
    pub expires_at: DateTime<Utc>,
}

/// The short id of a session: the last [`SHORT_ID_LEN`] hex characters of
/// its UUID.
#[must_use]
pub fn short_session_id(id: &SessionId) -> String {
    let simple = id.as_uuid().simple().to_string();
    simple[simple.len() - SHORT_ID_LEN..].to_owned()
}

/// Truncate a sender name to [`MAX_SENDER_NAME_CHARS`], dropping control
/// characters.
#[must_use]
pub fn clean_sender_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_SENDER_NAME_CHARS)
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.is_empty() {
        "unnamed".to_owned()
    } else {
        trimmed.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> MessagePayload {
        MessagePayload {
            from: MessageSender {
                kind: SenderKind::Agent,
                session_id: Some(SessionId::new()),
                name: "api-worker".into(),
            },
            to: SessionId::new(),
            body: "first\nsecond".into(),
            reply_to: None,
            delivered_at: None,
            relation: Some(MessageRelation::Child),
            hops: 1,
            message_type: MessageType::Message,
        }
    }

    #[test]
    fn round_trips_and_omits_defaults() {
        let p = sample();
        let v = serde_json::to_value(&p).unwrap();
        assert!(v.get("message_type").is_none());
        assert!(v.get("delivered_at").is_none());
        assert_eq!(v["from"]["kind"], "agent");
        let back: MessagePayload = serde_json::from_value(v).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn validates_body() {
        let mut p = sample();
        assert!(p.validate().is_ok());
        p.body = "  ".into();
        assert!(p.validate().is_err());
        p.body = "x".repeat(MAX_MESSAGE_BODY_BYTES + 1);
        assert!(p.validate().is_err());
    }

    #[test]
    fn first_line_and_short_id() {
        assert_eq!(sample().first_line(), "first");
        let id = SessionId::new();
        let s = short_session_id(&id);
        assert_eq!(s.len(), SHORT_ID_LEN);
        assert!(id.as_uuid().simple().to_string().ends_with(&s));
    }

    #[test]
    fn sender_names_are_cleaned() {
        assert_eq!(clean_sender_name("a\u{7}b"), "ab");
        assert_eq!(clean_sender_name("   "), "unnamed");
        assert_eq!(
            clean_sender_name(&"n".repeat(500)).chars().count(),
            MAX_SENDER_NAME_CHARS
        );
    }
}
