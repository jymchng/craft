use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    ArtifactRef, EntityRef, ErrorSummary, ExecutionStatus, RedactionMode, default_schema_version,
};
use crate::ids::{
    AgentId, DelegationId, EventId, ExecutionId, ItemId, MessageId, SessionId, TurnId,
};

wire_enum!(
    /// Kind of a transcript entry (PRD 04 section 5.2). The transcript holds
    /// user-facing records; internal runtime events stay in the event log and
    /// are only *referenced* from entries.
    TranscriptEntryKind {
        /// A message written by a user.
        UserMessage => "user_message",
        /// A message written by the assistant.
        AssistantMessage => "assistant_message",
        /// A system message.
        SystemMessage => "system_message",
        /// A developer message.
        DeveloperMessage => "developer_message",
        /// A tool call requested by the model.
        ToolCall => "tool_call",
        /// The result of a tool call.
        ToolResult => "tool_result",
        /// A handoff from one agent to another.
        AgentHandoff => "agent_handoff",
        /// Concise activity of a sub-agent (the child's own transcript is
        /// addressed with `agent_id`).
        SubagentActivity => "subagent_activity",
        /// A permission or approval request.
        ApprovalRequest => "approval_request",
        /// The decision on an approval request.
        ApprovalResult => "approval_result",
        /// An execution status change.
        ExecutionStatus => "execution_status",
        /// An error.
        Error => "error",
        /// A retry (of a provider call or an execution).
        Retry => "retry",
        /// A checkpoint marker.
        Checkpoint => "checkpoint",
        /// An annotation added by a replay.
        ReplayAnnotation => "replay_annotation",
        /// A message from another session, an agent or the daemon (WP11);
        /// never the user speaking.
        SessionMessage => "session_message",
    }
);

wire_enum!(
    /// Lifecycle state of a message (PRD 04 section 5.3). The id is stable across
    /// all states; one entry is never created per streamed token.
    MessageState {
        /// Created, no content yet.
        Created => "created",
        /// Content is being streamed; `content` holds the latest persisted
        /// partial content, if any.
        Streaming => "streaming",
        /// Final, authoritative content.
        Finalized => "finalized",
        /// Production was interrupted; `content` holds the partial content that
        /// was persisted and `partial` is true.
        Interrupted => "interrupted",
        /// Production failed; see `error`.
        Failed => "failed",
        /// Content was redacted; see `redaction`.
        Redacted => "redacted",
    }
);

impl MessageState {
    /// Whether the state can still change through streaming.
    #[must_use]
    pub const fn is_in_progress(self) -> bool {
        matches!(self, Self::Created | Self::Streaming)
    }
}

wire_enum!(
    /// Author role of a message.
    MessageRole {
        /// A user.
        User => "user",
        /// The assistant.
        Assistant => "assistant",
        /// The system.
        System => "system",
        /// A developer instruction.
        Developer => "developer",
        /// A tool.
        Tool => "tool",
    }
);

wire_enum!(
    /// Modality of a content part.
    ContentKind {
        /// Plain text.
        Text => "text",
        /// Structured JSON data.
        Structured => "structured",
        /// An image.
        Image => "image",
        /// A file.
        File => "file",
        /// Audio.
        Audio => "audio",
        /// Video.
        Video => "video",
        /// A tool call (name and arguments in `data`).
        ToolCall => "tool_call",
        /// A tool result.
        ToolResult => "tool_result",
    }
);

/// One part of a message's content.
///
/// Large or non-textual payloads are carried as an [`ArtifactRef`]. Not every
/// client renders every modality: producers SHOULD set `fallback_text` on every
/// non-text part (for example `[image: screenshot.png, 1280x720]`), and
/// clients render [`ContentPart::display_text`] when they cannot render the
/// part natively or the kind is `unknown`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ContentPart {
    /// Modality.
    pub kind: ContentKind,
    /// Text, for `text` parts and inline short content.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Structured data (tool call arguments, structured output).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
    /// Reference to the content in artifact storage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactRef>,
    /// Plain-text stand-in for clients that cannot render the part.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_text: Option<String>,
}

impl ContentPart {
    /// A text part.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            kind: ContentKind::Text,
            text: Some(text.into()),
            data: None,
            artifact: None,
            fallback_text: None,
        }
    }

    /// A text rendering of the part that never fails: `text`, else
    /// `fallback_text`, else a placeholder naming the modality and artifact.
    #[must_use]
    pub fn display_text(&self) -> String {
        if let Some(text) = &self.text {
            return text.clone();
        }
        if let Some(fallback) = &self.fallback_text {
            return fallback.clone();
        }
        let kind = self.kind.as_str();
        match &self.artifact {
            Some(artifact) => {
                let label = artifact
                    .name
                    .as_deref()
                    .unwrap_or_else(|| artifact.artifact_id.as_str());
                format!("[{kind}: {label}]")
            }
            None => format!("[{kind}]"),
        }
    }
}

/// Reference to an agent and, for sub-agents, its own session and execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentRef {
    /// Agent id (`agt_...`).
    pub agent_id: AgentId,
    /// The agent's own session, when it runs as a child session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// The agent's execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Display name or role label.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// Parent/child relationship details of `agent_handoff` and `subagent_activity`
/// entries (PRD 04 section 5.6). The parent transcript carries these concise
/// entries; the child's messages are fetched separately by `agent_id`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct HandoffInfo {
    /// Delegation record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_id: Option<DelegationId>,
    /// Why the child was spawned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The delegated task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<String>,
    /// Input context given to the child (messages, artifacts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input_context: Vec<EntityRef>,
    /// Status of the child's execution.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_status: Option<ExecutionStatus>,
    /// Concise result of the handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result_summary: Option<String>,
}

/// Record of a redaction applied to an entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RedactionInfo {
    /// When it was applied.
    pub redacted_at: DateTime<Utc>,
    /// How content was treated.
    pub mode: RedactionMode,
    /// Stated reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// A canonical transcript record, identical for every client (TUI, web, mobile,
/// IDE, debugger, replay views). All sequence numbers live in the session's
/// event sequence space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptEntry {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Stable entry id (`msg_...`).
    pub id: MessageId,
    /// Owning session.
    pub session_id: SessionId,
    /// Kind.
    pub kind: TranscriptEntryKind,
    /// Lifecycle state.
    pub state: MessageState,
    /// Author role, for message kinds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<MessageRole>,
    /// Execution the entry belongs to. A session can contain several.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub execution_id: Option<ExecutionId>,
    /// Turn.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Agent that authored or is the subject of the entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_id: Option<AgentId>,
    /// Parent agent, for entries produced by a sub-agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_agent: Option<AgentRef>,
    /// Child agent, for handoff and sub-agent entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_agent: Option<AgentRef>,
    /// Handoff details.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff: Option<HandoffInfo>,
    /// Durable position: the event sequence at which the entry was created.
    /// Total order of the transcript (not timestamps).
    pub sequence: u64,
    /// Event sequence of the newest event that changed the entry (equals
    /// `sequence` when it never changed). Drives incremental synchronization.
    pub updated_sequence: u64,
    /// Content parts. Absent for redacted entries and at `minimal` capture.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub content: Vec<ContentPart>,
    /// Plain-text rendering of the whole entry for clients that cannot render
    /// the parts (always safe to show).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_text: Option<String>,
    /// True when `content` is partial: the entry is still streaming or was
    /// interrupted or failed before finalization.
    #[serde(default, skip_serializing_if = "is_false")]
    pub partial: bool,
    /// The legacy conversation item this entry corresponds to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<ItemId>,
    /// Events that created or changed the entry (bounded; oldest first).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub event_ids: Vec<EventId>,
    /// Related records: tool invocation, provider invocation, approval,
    /// checkpoint, replay, span.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<EntityRef>,
    /// Failure details for `error` entries and `failed` messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorSummary>,
    /// Redaction record, for `redacted` entries.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redaction: Option<RedactionInfo>,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Time of the last change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<DateTime<Utc>>,
    /// Time of finalization.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finalized_at: Option<DateTime<Utc>>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl TranscriptEntry {
    /// A text rendering that never fails: a redaction marker for redacted
    /// entries, else the concatenated [`ContentPart::display_text`] of the parts,
    /// else `fallback_text`, else a placeholder naming the kind.
    #[must_use]
    pub fn display_text(&self) -> String {
        if self.state == MessageState::Redacted {
            return "[redacted]".to_owned();
        }
        if !self.content.is_empty() {
            return self
                .content
                .iter()
                .map(ContentPart::display_text)
                .collect::<Vec<_>>()
                .join("\n");
        }
        match &self.fallback_text {
            Some(text) => text.clone(),
            None => format!("[{}]", self.kind.as_str()),
        }
    }
}
