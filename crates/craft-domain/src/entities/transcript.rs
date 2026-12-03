//! Transcript view of items (PRD 04 §5).
//!
//! A transcript *message* is an [`Item`](super::Item) (ADR 0010): one concept,
//! one identifier ([`MessageId`](crate::ids::MessageId) is an alias of
//! [`ItemId`](crate::ids::ItemId)). This module only adds the *views* PRD 04
//! asks for: a [`TranscriptEntryKind`] classification (which entries clients
//! render as conversation) and the [`MessageLifecycle`] names of the item
//! status machine.
//!
//! Runtime-internal events are **not** transcript entries: the transcript may
//! *reference* events, but only items appear in it.

use serde::{Deserialize, Serialize};

use super::item::ItemKind;
use crate::state::ItemStatus;

/// What a transcript entry is, from a renderer's point of view (PRD 04 §5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranscriptEntryKind {
    /// Message from the user (text, images, attachments).
    UserMessage,
    /// Message from the assistant.
    AssistantMessage,
    /// System message. Reserved: no [`ItemKind`] maps here yet.
    SystemMessage,
    /// Developer message. Reserved: no [`ItemKind`] maps here yet.
    DeveloperMessage,
    /// Safe summary of model reasoning (never raw reasoning).
    ReasoningSummary,
    /// A tool call (including shell commands, file reads and file changes).
    ToolCall,
    /// The result of a tool call (including search results).
    ToolResult,
    /// Work handed to a child agent.
    AgentHandoff,
    /// Activity or result coming from a child agent.
    SubagentActivity,
    /// An approval was requested.
    ApprovalRequest,
    /// An approval was decided.
    ApprovalResult,
    /// Execution or turn status shown inline.
    ExecutionStatus,
    /// An error.
    Error,
    /// A provider/execution retry notice. Reserved for projections.
    Retry,
    /// A checkpoint marker. Reserved for projections.
    Checkpoint,
    /// A replay annotation. Reserved for projections.
    ReplayAnnotation,
    /// A message from another session, an agent or the daemon (WP11);
    /// never the user speaking.
    SessionMessage,
}

impl TranscriptEntryKind {
    /// Whether the entry is a conversational message (as opposed to
    /// activity or status).
    #[must_use]
    pub const fn is_conversational(self) -> bool {
        matches!(
            self,
            Self::UserMessage
                | Self::AssistantMessage
                | Self::SystemMessage
                | Self::DeveloperMessage
        )
    }
}

impl ItemKind {
    /// How a renderer classifies items of this kind.
    #[must_use]
    pub const fn transcript_entry_kind(self) -> TranscriptEntryKind {
        match self {
            Self::UserMessage | Self::ImageInput | Self::Attachment => {
                TranscriptEntryKind::UserMessage
            }
            Self::AssistantMessage => TranscriptEntryKind::AssistantMessage,
            Self::ReasoningSummary => TranscriptEntryKind::ReasoningSummary,
            Self::ToolCall | Self::CommandExecution | Self::FileRead | Self::FileChange => {
                TranscriptEntryKind::ToolCall
            }
            Self::ToolResult | Self::SearchResult => TranscriptEntryKind::ToolResult,
            Self::ApprovalRequest => TranscriptEntryKind::ApprovalRequest,
            Self::ApprovalResponse => TranscriptEntryKind::ApprovalResult,
            Self::AgentDelegation => TranscriptEntryKind::AgentHandoff,
            Self::AgentResult => TranscriptEntryKind::SubagentActivity,
            Self::Error => TranscriptEntryKind::Error,
            Self::Message => TranscriptEntryKind::SessionMessage,
            Self::StatusUpdate | Self::CompactionRequest | Self::CompactionSummary => {
                TranscriptEntryKind::ExecutionStatus
            }
        }
    }
}

/// The PRD 04 §5.3 message lifecycle, as a view over [`ItemStatus`].
///
/// Serialized names are the PRD names (`created`, `streaming`, ...). The
/// authoritative state machine is [`ItemStatus`]; `Cancelled` has no PRD
/// counterpart and is presented as `Interrupted`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MessageLifecycle {
    /// Message exists.
    Created,
    /// Content is streaming.
    Streaming,
    /// Content is final.
    Finalized,
    /// Streaming stopped early (interruption or cancellation).
    Interrupted,
    /// Failed.
    Failed,
    /// Content withdrawn by an explicit redaction record.
    Redacted,
}

impl From<ItemStatus> for MessageLifecycle {
    fn from(s: ItemStatus) -> Self {
        match s {
            ItemStatus::Created => Self::Created,
            ItemStatus::InProgress => Self::Streaming,
            ItemStatus::Completed => Self::Finalized,
            ItemStatus::Interrupted | ItemStatus::Cancelled => Self::Interrupted,
            ItemStatus::Failed => Self::Failed,
            ItemStatus::Redacted => Self::Redacted,
        }
    }
}

impl ItemStatus {
    /// The PRD 04 message lifecycle name of this status.
    #[must_use]
    pub fn message_lifecycle(self) -> MessageLifecycle {
        self.into()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::StateMachine;

    #[test]
    fn every_item_kind_maps_to_an_entry_kind() {
        for k in ItemKind::ALL {
            let e = k.transcript_entry_kind();
            // Reserved kinds are never produced from items.
            assert!(!matches!(
                e,
                TranscriptEntryKind::SystemMessage
                    | TranscriptEntryKind::DeveloperMessage
                    | TranscriptEntryKind::Retry
                    | TranscriptEntryKind::Checkpoint
                    | TranscriptEntryKind::ReplayAnnotation
            ));
        }
        assert!(
            ItemKind::UserMessage
                .transcript_entry_kind()
                .is_conversational()
        );
        assert!(
            !ItemKind::ToolCall
                .transcript_entry_kind()
                .is_conversational()
        );
    }

    #[test]
    fn lifecycle_covers_every_status() {
        for &s in ItemStatus::ALL {
            let l: MessageLifecycle = s.into();
            let name = serde_json::to_value(l).unwrap();
            assert!(name.is_string());
        }
        assert_eq!(
            ItemStatus::InProgress.message_lifecycle(),
            MessageLifecycle::Streaming
        );
        assert_eq!(
            ItemStatus::Completed.message_lifecycle(),
            MessageLifecycle::Finalized
        );
        assert_eq!(
            ItemStatus::Cancelled.message_lifecycle(),
            MessageLifecycle::Interrupted
        );
        assert_eq!(
            ItemStatus::Redacted.message_lifecycle(),
            MessageLifecycle::Redacted
        );
    }

    #[test]
    fn wire_names_match_the_prd() {
        for (l, n) in [
            (MessageLifecycle::Created, "created"),
            (MessageLifecycle::Streaming, "streaming"),
            (MessageLifecycle::Finalized, "finalized"),
            (MessageLifecycle::Interrupted, "interrupted"),
            (MessageLifecycle::Failed, "failed"),
            (MessageLifecycle::Redacted, "redacted"),
        ] {
            assert_eq!(serde_json::to_value(l).unwrap(), n);
        }
    }
}
