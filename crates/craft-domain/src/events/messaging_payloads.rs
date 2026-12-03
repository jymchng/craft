//! Payloads of the messaging family (WP11, `docs/architecture/messaging.md`):
//! `message.sent`, `message.delivered`, `message.idle_watch.subscribed` and
//! `message.idle_watch.fired`.
//!
//! Re-exported from [`super::payloads`]; the evolution rules stated there
//! apply unchanged (additive-optional within a version; no secrets). Message
//! bodies are **not** repeated in events: the body lives on the `message`
//! item (`item.created` carries it once, in the recipient's log).

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::entities::{DeliveryOutcome, MessageSender};
use crate::ids::{ItemId, SessionId, TurnId};

/// `message.sent`: a message was accepted and committed to the recipient's
/// transcript. Appended to the recipient's log (with the `item.created` of
/// the message) and, when the sender is a session, to the sender's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSentPayload {
    /// The message (its item id in the recipient's transcript).
    pub message_id: ItemId,
    /// Who wrote it.
    pub from: MessageSender,
    /// Recipient session.
    pub to_session_id: SessionId,
    /// Recipient turn that carries the message.
    pub turn_id: TurnId,
    /// `queued` (recipient working) or `resumed` (a new turn started).
    pub outcome: DeliveryOutcome,
    /// The message this one answers, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ItemId>,
}

/// `message.delivered`: the recipient's model had the message in its
/// context for the first time. Appended to the recipient's log by the
/// runtime that delivered it; at most once per message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDeliveredPayload {
    /// The message.
    pub message_id: ItemId,
    /// The sender's session, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_session_id: Option<SessionId>,
    /// When it was delivered.
    pub delivered_at: DateTime<Utc>,
}

/// `message.idle_watch.subscribed`: a session asked for one notice when the
/// watched session is next idle. Appended to the **watched** session's log
/// (so its clients can show that someone waits on it) and to the
/// subscriber's log.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdleWatchSubscribedPayload {
    /// Subscription id.
    pub watch_id: String,
    /// The session that is told.
    pub subscriber_session_id: SessionId,
    /// The watched session.
    pub target_session_id: SessionId,
    /// When the subscription lapses without a notice.
    pub expires_at: DateTime<Utc>,
}

/// Why an idle watch ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IdleWatchEnd {
    /// The watched session finished a turn with nothing queued.
    Idle,
    /// The watched session was cancelled.
    Exited,
    /// The subscription lapsed.
    Expired,
    /// The subscriber can no longer receive messages (cancelled, archived
    /// or stopped); no notice was delivered.
    SubscriberGone,
}

/// `message.idle_watch.fired`: an idle watch ended. Appended to the watched
/// session's log.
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
    /// The notice message in the subscriber's transcript, when one was sent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice_message_id: Option<ItemId>,
}
