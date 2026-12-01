//! `transcript.*` methods (PRD 04 section 5).
//!
//! The transcript is the canonical, user-facing record of a session. Positions
//! are session **event sequence numbers**, so transcript order is consistent
//! with the event log across agents and executions, and a client can keep a
//! transcript current with `after_sequence` plus the live event stream.

use serde::{Deserialize, Serialize};

use super::is_false;
use crate::dto::{TranscriptEntry, TranscriptEntryKind};
use crate::ids::{AgentId, EventId, ExecutionId, MessageId, SessionId, TurnId};
use crate::pagination::{PageInfo, PageRequest, SortDirection};

/// Entries before and after the anchor returned for `around_*` anchors when
/// `window` is absent.
pub const DEFAULT_TRANSCRIPT_WINDOW: u32 = 25;

/// Error for an inconsistent combination of transcript anchors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TranscriptAnchorError {
    /// More than one positioning parameter was given.
    #[error(
        "at most one of after_sequence, from/to_sequence, around_message_id, around_event_id and latest may be set"
    )]
    Conflict,
    /// `from_sequence` is greater than `to_sequence`.
    #[error("from_sequence ({from}) is greater than to_sequence ({to})")]
    InvertedRange {
        /// Lower bound.
        from: u64,
        /// Upper bound.
        to: u64,
    },
}

/// The validated positioning of a `transcript.get` request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TranscriptAnchor {
    /// From the beginning of the transcript.
    Start,
    /// Entries created or changed after an event sequence (incremental sync).
    After(u64),
    /// Entries whose position lies in the inclusive range.
    Range {
        /// First sequence.
        from: u64,
        /// Last sequence (unbounded when absent).
        to: Option<u64>,
    },
    /// A window around a message.
    AroundMessage(MessageId),
    /// A window around the entry that an event created or changed.
    AroundEvent(EventId),
    /// The most recent entries.
    Latest,
}

/// Params of `transcript.get`.
///
/// Positioning parameters are mutually exclusive ([`Self::anchor`]); filters
/// combine with AND. With neither, the transcript is read from the start. A
/// `cursor` continues a previous query and is only valid with identical
/// anchor and filters (`-32007` otherwise).
///
/// **Agents**: by default the result is the *conversational* transcript of the
/// session's root agent, with concise `agent_handoff` / `subagent_activity`
/// entries that reference child agents. Child messages are never merged in
/// implicitly: pass `agent_id` for one agent's own transcript, or
/// `include_child_agents` for an interleaved view of all agents.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptGetParams {
    /// Session.
    pub session_id: SessionId,
    /// Incremental sync: entries with `sequence > after_sequence` or
    /// `updated_sequence > after_sequence` (new entries and updates such as
    /// finalization and redaction), ordered by the sequence that changed them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_sequence: Option<u64>,
    /// Inclusive lower bound of a sequence range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_sequence: Option<u64>,
    /// Inclusive upper bound of a sequence range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_sequence: Option<u64>,
    /// Window around a message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub around_message_id: Option<MessageId>,
    /// Window around the entry that an event created or changed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub around_event_id: Option<EventId>,
    /// The most recent entries, returned in ascending order.
    #[serde(default, skip_serializing_if = "is_false")]
    pub latest: bool,
    /// Entries before and after the anchor for `around_*` (default
    /// [`DEFAULT_TRANSCRIPT_WINDOW`]; the server clamps it).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<u32>,
    /// Only this agent's own entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Interleave the entries of child agents (unified view). Ignored with
    /// `agent_id`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub include_child_agents: bool,
    /// Only this execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Only this turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Only these entry kinds; empty means all.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kinds: Vec<TranscriptEntryKind>,
    /// Order within the page (default ascending; `latest` is always ascending).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order: Option<SortDirection>,
    /// Pagination.
    #[serde(flatten)]
    pub page: PageRequest,
}

impl TranscriptGetParams {
    /// Params that read `session_id` from the start with default paging.
    #[must_use]
    pub fn new(session_id: SessionId) -> Self {
        Self {
            session_id,
            after_sequence: None,
            from_sequence: None,
            to_sequence: None,
            around_message_id: None,
            around_event_id: None,
            latest: false,
            window: None,
            agent_id: None,
            include_child_agents: false,
            execution_id: None,
            turn_id: None,
            kinds: Vec::new(),
            order: None,
            page: PageRequest::default(),
        }
    }

    /// The validated positioning.
    ///
    /// # Errors
    ///
    /// [`TranscriptAnchorError`] when several positioning parameters are given
    /// or the range is inverted. Servers report it as `-32003 validation`.
    pub fn anchor(&self) -> Result<TranscriptAnchor, TranscriptAnchorError> {
        let range = self.from_sequence.is_some() || self.to_sequence.is_some();
        let count = usize::from(self.after_sequence.is_some())
            + usize::from(range)
            + usize::from(self.around_message_id.is_some())
            + usize::from(self.around_event_id.is_some())
            + usize::from(self.latest);
        if count > 1 {
            return Err(TranscriptAnchorError::Conflict);
        }
        if let Some(after) = self.after_sequence {
            return Ok(TranscriptAnchor::After(after));
        }
        if range {
            let from = self.from_sequence.unwrap_or(1);
            if let Some(to) = self.to_sequence
                && from > to
            {
                return Err(TranscriptAnchorError::InvertedRange { from, to });
            }
            return Ok(TranscriptAnchor::Range {
                from,
                to: self.to_sequence,
            });
        }
        if let Some(id) = &self.around_message_id {
            return Ok(TranscriptAnchor::AroundMessage(id.clone()));
        }
        if let Some(id) = &self.around_event_id {
            return Ok(TranscriptAnchor::AroundEvent(id.clone()));
        }
        if self.latest {
            return Ok(TranscriptAnchor::Latest);
        }
        Ok(TranscriptAnchor::Start)
    }

    /// The `around_*` window after applying the default.
    #[must_use]
    pub fn effective_window(&self) -> u32 {
        self.window.unwrap_or(DEFAULT_TRANSCRIPT_WINDOW)
    }
}

/// Result of `transcript.get`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptGetResult {
    /// Entries in the requested order.
    pub entries: Vec<TranscriptEntry>,
    /// The session's event head when the page was read. Subscribe with
    /// `after_sequence = head_event_sequence` to continue live without gaps or
    /// duplicates.
    pub head_event_sequence: u64,
    /// More entries exist before the first returned one.
    #[serde(default)]
    pub has_more_before: bool,
    /// More entries exist after the last returned one.
    #[serde(default)]
    pub has_more_after: bool,
    /// Cursor for the entries before this page (`around_*` and `latest`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_cursor: Option<String>,
    /// Pagination (`next_cursor` continues after this page).
    #[serde(flatten)]
    pub page: PageInfo,
}

/// Params of `transcript.get_message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TranscriptGetMessageParams {
    /// Session.
    pub session_id: SessionId,
    /// Entry.
    pub message_id: MessageId,
}

/// Result of `transcript.get_message`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptGetMessageResult {
    /// The entry in its current state (redacted entries are returned with
    /// `state: redacted` and no content).
    pub entry: TranscriptEntry,
}
