//! Payloads of the messaging events (WP11): `message.sent`,
//! `message.delivered`, `message.idle_watch.subscribed` and
//! `message.idle_watch.fired`. Self-contained: built from the event alone.
//! Message bodies are not repeated here; the body is on the `message` item
//! (`item.created` in the recipient's log).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::dto::MessageSender;
use crate::ids::{ItemId, SessionId, TurnId};
use crate::methods::MessageOutcome;

wire_enum!(
    /// Why an idle watch ended.
    IdleWatchEnd {
        /// The watched session finished a turn with nothing queued.
        Idle => "idle",
        /// The watched session was cancelled.
        Exited => "exited",
        /// The subscription lapsed.
        Expired => "expired",
        /// The subscriber could not receive the notice.
        SubscriberGone => "subscriber_gone",
    }
);

/// Payload of `message.sent` (in the recipient's log and in the sending
/// session's log).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSentPayload {
    /// The message (item id in the recipient's transcript).
    pub message_id: ItemId,
    /// Who wrote it.
    pub from: MessageSender,
    /// Recipient session.
    pub to_session_id: SessionId,
    /// Recipient turn carrying the message.
    pub turn_id: TurnId,
    /// `queued` or `resumed`.
    pub outcome: MessageOutcome,
    /// The message this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ItemId>,
}

/// Payload of `message.delivered` (in the recipient's log): the recipient's
/// model had the message in its context for the first time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDeliveredPayload {
    /// The message.
    pub message_id: ItemId,
    /// The sending session, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session_id: Option<SessionId>,
    /// When.
    pub delivered_at: DateTime<Utc>,
}

/// Payload of `message.idle_watch.subscribed` (in the watched session's log
/// and the subscriber's).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleWatchSubscribedPayload {
    /// Subscription id.
    pub watch_id: String,
    /// The session that is told.
    pub subscriber_session_id: SessionId,
    /// The watched session.
    pub target_session_id: SessionId,
    /// When it lapses.
    pub expires_at: DateTime<Utc>,
}

/// Payload of `message.idle_watch.fired` (in the watched session's log).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleWatchFiredPayload {
    /// Subscription id.
    pub watch_id: String,
    /// The session that was told.
    pub subscriber_session_id: SessionId,
    /// The watched session.
    pub target_session_id: SessionId,
    /// Why it ended.
    pub reason: IdleWatchEnd,
    /// The notice in the subscriber's transcript, when one was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_message_id: Option<ItemId>,
}
