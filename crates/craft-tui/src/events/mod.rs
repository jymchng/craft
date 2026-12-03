//! Typed events and typed errors (PRD 06 §5).
//!
//! Everything that *happens* reaches the central event loop as one
//! [`TuiEvent`], in one of seven categories ([`EventCategory`]). The loop hands
//! each event to the dispatcher, which turns it into state transitions and
//! typed actions. Nothing else feeds the UI: there are no callbacks into
//! components and no shared mutable state.
//!
//! Failures travel the same way: a [`TuiFailure`] carries an [`ErrorClass`]
//! (recoverable, connection, authorization, ...) so the dispatcher can decide
//! between a toast, a retry offer, an error banner or a shutdown. Unexpected
//! errors never disappear silently: every failed request ends up in the
//! notification log.

use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_protocol::dto::{Presence, SessionSnapshot};
use craft_protocol::events::{EventEnvelope, FeedBatch};
use craft_protocol::ids::{ItemId, SessionId};
use crossterm::event::KeyEvent;

use crate::client::{ClientResponse, RequestId};

/// The seven event categories of §5.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum EventCategory {
    /// Keys and pastes.
    UserInput,
    /// Durable session events and presence from the server.
    Application,
    /// Connection state changes.
    Connection,
    /// Results of asynchronous client requests.
    Background,
    /// Resize, focus, termination signals.
    Terminal,
    /// The periodic tick.
    Timer,
    /// Events raised by an extension.
    Extension,
}

/// User input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InputEvent {
    /// A key press.
    Key(KeyEvent),
    /// A bracketed paste.
    Paste(String),
    /// The mouse wheel: rows to scroll, negative is up. Only delivered when
    /// mouse reporting is enabled; every scroll also has a key.
    Scroll(i16),
    /// A left click at `(column, row)` of the terminal. Only delivered when
    /// mouse reporting is enabled; every click target also has a key.
    Click(u16, u16),
    /// The text the user wrote in the external editor, or why editing
    /// failed (the draft is then unchanged).
    Edited(Result<String, String>),
}

/// A piece of text that is being produced right now, outside the durable
/// event log (the SDK's unsequenced stream updates). The durable completion
/// event remains authoritative.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveDelta {
    /// The item that grows.
    pub item_id: ItemId,
    /// The field that grows (`text`).
    pub field: String,
    /// Byte offset of `delta` in the field.
    pub offset: u64,
    /// The new text.
    pub delta: String,
}

/// One item of a session's event stream, mirroring the SDK's `SessionEvent`.
#[derive(Debug, Clone, PartialEq)]
pub enum StreamEvent {
    /// A durable event.
    Event(Box<EventEnvelope>),
    /// A live, unsequenced text delta.
    Delta(LiveDelta),
    /// Replay finished; live delivery began.
    Live {
        /// Head sequence at the switch.
        head_sequence: u64,
    },
    /// The connection was lost; the SDK is reconnecting.
    Reconnecting {
        /// Attempt number.
        attempt: u32,
        /// Why.
        cause: String,
    },
    /// The subscription resumed without a gap.
    Reconnected {
        /// Last sequence delivered before the interruption.
        resumed_after: u64,
    },
    /// Replay was impossible: rebuild from this snapshot.
    Resynced(Box<SessionSnapshot>),
    /// The stream ended (with the error, if any).
    Ended(Option<String>),
}

/// Events originating in the Craft application.
#[derive(Debug, Clone, PartialEq)]
pub enum AppEvent {
    /// An item of a session's event stream.
    Session {
        /// The session.
        session_id: SessionId,
        /// The item.
        event: StreamEvent,
    },
    /// `presence.notify`.
    Presence(Box<Presence>),
    /// The daemon-wide feed of the agent hub.
    Feed(FeedEvent),
}

/// What the hub's feed subscription delivers. `generation` is the id of the
/// `ClientRequest::FeedSubscribe` that opened it: events of an older
/// subscription are ignored.
#[derive(Debug, Clone, PartialEq)]
pub enum FeedEvent {
    /// A `feed.notify` batch (replay or live).
    Batch {
        /// The subscription request.
        generation: RequestId,
        /// The batch.
        batch: Box<FeedBatch>,
    },
    /// The server ended the subscription because this client fell behind
    /// (`resync_required`): resume after `after`.
    Resync {
        /// The subscription request.
        generation: RequestId,
        /// Resume after this feed sequence.
        after: u64,
    },
    /// This TUI read the batches too slowly and lost some locally: resume
    /// from the last applied cursor.
    Lagged {
        /// The subscription request.
        generation: RequestId,
    },
    /// The stream ended (the client is closing).
    Ended {
        /// The subscription request.
        generation: RequestId,
    },
}

/// State of the connection to the server.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum ConnectionStatus {
    /// Connected and authenticated.
    #[default]
    Connected,
    /// Reconnecting.
    Reconnecting {
        /// Attempt number.
        attempt: u32,
        /// Why the connection ended.
        cause: String,
    },
    /// The client is closed and will not reconnect.
    Closed {
        /// Why.
        reason: String,
    },
}

/// Terminal-level events.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TerminalEvent {
    /// The terminal was resized to `(columns, rows)`.
    Resize(u16, u16),
    /// The terminal window gained the focus.
    FocusGained,
    /// The terminal window lost the focus.
    FocusLost,
    /// A termination signal arrived or the input stream ended.
    Shutdown,
    /// Something outside the state became ready to be shown (highlighting
    /// results): draw again.
    Redraw,
}

/// An event raised by an extension (delivered to that extension's handler).
#[derive(Debug, Clone, PartialEq)]
pub struct ExtensionEvent {
    /// Extension id.
    pub extension: String,
    /// Event name, defined by the extension.
    pub name: String,
    /// Payload, defined by the extension.
    pub payload: serde_json::Value,
}

/// Everything the event loop reacts to.
#[derive(Debug, Clone, PartialEq)]
pub enum TuiEvent {
    /// User input.
    Input(InputEvent),
    /// Application events.
    Application(AppEvent),
    /// Client connection events.
    Connection(ConnectionStatus),
    /// Background task events: the result of an asynchronous client request.
    Background(ClientResponse),
    /// Terminal events.
    Terminal(TerminalEvent),
    /// Timer events: the wall clock advanced.
    Timer(DateTime<Utc>),
    /// Timer events: the animation clock advanced by this much. Only
    /// scheduled while an animation is active.
    Frame(Duration),
    /// Extension events.
    Extension(ExtensionEvent),
}

impl TuiEvent {
    /// The category of the event.
    #[must_use]
    pub const fn category(&self) -> EventCategory {
        match self {
            Self::Input(_) => EventCategory::UserInput,
            Self::Application(_) => EventCategory::Application,
            Self::Connection(_) => EventCategory::Connection,
            Self::Background(_) => EventCategory::Background,
            Self::Terminal(_) => EventCategory::Terminal,
            Self::Timer(_) | Self::Frame(_) => EventCategory::Timer,
            Self::Extension(_) => EventCategory::Extension,
        }
    }

    /// Shorthand for a key event.
    #[must_use]
    pub const fn key(event: KeyEvent) -> Self {
        Self::Input(InputEvent::Key(event))
    }
}

/// How an error should be treated (§5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorClass {
    /// Transient or local: the user can simply try again.
    Recoverable,
    /// The TUI cannot continue (client closed for good).
    NonRecoverable,
    /// The connection is down or the request timed out.
    Connection,
    /// The caller is not authenticated or not allowed.
    Authorization,
    /// The user's input was invalid.
    InvalidInput,
    /// The application refused or failed the request.
    Application,
    /// An extension misbehaved.
    Extension,
}

/// Finer reason of a failed request; drives specific UI reactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FailureKind {
    /// The server or the negotiated capabilities do not offer the method.
    Unsupported,
    /// The resource does not exist.
    NotFound,
    /// The request conflicts with the current state (already decided, ...).
    Conflict,
    /// The request was cancelled locally.
    Cancelled,
    /// Anything else.
    Other,
}

/// A typed failure.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TuiFailure {
    /// How to treat it.
    pub class: ErrorClass,
    /// Finer reason.
    pub kind: FailureKind,
    /// Message for the user (never contains credentials).
    pub message: String,
    /// JSON-RPC error code of a server refusal (`-32005`, ...).
    pub rpc_code: Option<i64>,
    /// The structured `details` of a server refusal (`details.code`,
    /// `details.reason`, ...). Matching is on these, never on the message.
    pub details: Option<serde_json::Value>,
}

impl TuiFailure {
    /// A failure of the given class and kind.
    #[must_use]
    pub fn new(class: ErrorClass, kind: FailureKind, message: impl Into<String>) -> Self {
        Self {
            class,
            kind,
            message: message.into(),
            rpc_code: None,
            details: None,
        }
    }

    /// The same failure with the server's error code and details.
    #[must_use]
    pub fn with_rpc(mut self, code: i64, details: Option<serde_json::Value>) -> Self {
        self.rpc_code = Some(code);
        self.details = details;
        self
    }

    /// `details.<field>` of a server refusal, when it is a string.
    #[must_use]
    pub fn detail(&self, field: &str) -> Option<&str> {
        self.details.as_ref()?.get(field)?.as_str()
    }

    /// An application failure without a finer reason.
    #[must_use]
    pub fn application(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Application, FailureKind::Other, message)
    }

    /// "Not available on this server".
    #[must_use]
    pub fn unsupported(message: impl Into<String>) -> Self {
        Self::new(ErrorClass::Application, FailureKind::Unsupported, message)
    }

    /// True when the feature does not exist on this server.
    #[must_use]
    pub fn is_unsupported(&self) -> bool {
        self.kind == FailureKind::Unsupported
    }

    /// True when repeating the request may succeed.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self.class, ErrorClass::Recoverable | ErrorClass::Connection)
            && self.kind != FailureKind::Cancelled
    }
}

impl std::fmt::Display for TuiFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}
