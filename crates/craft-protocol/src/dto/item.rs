use std::fmt;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

use super::default_schema_version;
use crate::error::ErrorKind;
use crate::ids::{
    ApprovalId, ArtifactId, DelegationId, ItemId, ProcessId, SessionId, ToolExecutionId, TurnId,
    UserId,
};

/// The kind of an [`Item`] (PRD §5.7). Open-ended: kinds introduced by newer
/// servers deserialize to [`ItemKind::Other`] preserving their wire name.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ItemKind {
    /// A message written by a user.
    UserMessage,
    /// A message written by the assistant.
    AssistantMessage,
    /// A safe, user-presentable reasoning summary (never raw private reasoning).
    ReasoningSummary,
    /// A tool invocation requested by the model.
    ToolCall,
    /// The result of a tool invocation.
    ToolResult,
    /// A shell command execution.
    CommandExecution,
    /// A file read.
    FileRead,
    /// A file modification.
    FileChange,
    /// A permission request.
    ApprovalRequest,
    /// A decision on a permission request.
    ApprovalResponse,
    /// A delegation to a child agent.
    AgentDelegation,
    /// The result of a delegation.
    AgentResult,
    /// A search result set.
    SearchResult,
    /// An image supplied as input.
    ImageInput,
    /// A file attachment.
    Attachment,
    /// An error.
    Error,
    /// A status update.
    StatusUpdate,
    /// A message from another session, an agent or the daemon (WP11);
    /// never the user speaking.
    Message,
    /// The input of a compaction turn (`session.compact`).
    CompactionRequest,
    /// A compaction summary replacing older conversation in the model view.
    CompactionSummary,
    /// A kind this client version does not know. Holds the wire string.
    Other(String),
}

impl ItemKind {
    /// All kinds defined by this protocol revision.
    pub const KNOWN: [Self; 20] = [
        Self::UserMessage,
        Self::AssistantMessage,
        Self::ReasoningSummary,
        Self::ToolCall,
        Self::ToolResult,
        Self::CommandExecution,
        Self::FileRead,
        Self::FileChange,
        Self::ApprovalRequest,
        Self::ApprovalResponse,
        Self::AgentDelegation,
        Self::AgentResult,
        Self::SearchResult,
        Self::ImageInput,
        Self::Attachment,
        Self::Error,
        Self::StatusUpdate,
        Self::Message,
        Self::CompactionRequest,
        Self::CompactionSummary,
    ];

    /// The wire string (`snake_case`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        match self {
            Self::UserMessage => "user_message",
            Self::AssistantMessage => "assistant_message",
            Self::ReasoningSummary => "reasoning_summary",
            Self::ToolCall => "tool_call",
            Self::ToolResult => "tool_result",
            Self::CommandExecution => "command_execution",
            Self::FileRead => "file_read",
            Self::FileChange => "file_change",
            Self::ApprovalRequest => "approval_request",
            Self::ApprovalResponse => "approval_response",
            Self::AgentDelegation => "agent_delegation",
            Self::AgentResult => "agent_result",
            Self::SearchResult => "search_result",
            Self::ImageInput => "image_input",
            Self::Attachment => "attachment",
            Self::Error => "error",
            Self::StatusUpdate => "status_update",
            Self::Message => "message",
            Self::CompactionRequest => "compaction_request",
            Self::CompactionSummary => "compaction_summary",
            Self::Other(s) => s,
        }
    }

    /// Parses a wire string; unknown strings become [`ItemKind::Other`].
    #[must_use]
    pub fn from_wire(s: &str) -> Self {
        Self::KNOWN
            .iter()
            .find(|k| k.as_str() == s)
            .cloned()
            .unwrap_or_else(|| Self::Other(s.to_owned()))
    }

    /// Whether this protocol revision defines the kind.
    #[must_use]
    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Other(_))
    }
}

impl fmt::Display for ItemKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl Serialize for ItemKind {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for ItemKind {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Ok(Self::from_wire(&s))
    }
}

wire_enum!(
    /// Lifecycle state of an item.
    ItemStatus {
        /// Created but not started.
        Pending => "pending",
        /// Being produced (streaming deltas may be arriving).
        InProgress => "in_progress",
        /// Final; content is authoritative.
        Completed => "completed",
        /// Finished with an error.
        Failed => "failed",
        /// Cancelled.
        Cancelled => "cancelled",
    }
);

impl ItemStatus {
    /// Whether the item content is final.
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// A serialized, kind-independent representation of an item that any client can
/// display even if it does not understand the item's `kind` (PRD §24.4).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RawRepresentation {
    /// Media type of `content`, for example `text/plain`, `text/markdown` or
    /// `application/json`.
    pub media_type: String,
    /// The serialized content.
    pub content: String,
}

/// An individual unit of conversation or execution.
///
/// `payload` is the typed, kind-specific JSON object (see [`ItemPayload`] for
/// the schema of each known kind). `raw` is a ready-to-display serialization
/// the server SHOULD always provide so clients that cannot render `kind` (or
/// lack the needed capability) can still show the item.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// Representation schema version.
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// Item id (`itm_...`).
    pub id: ItemId,
    /// Owning session.
    pub session_id: SessionId,
    /// Owning turn, when the item belongs to one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_id: Option<TurnId>,
    /// Item kind.
    pub kind: ItemKind,
    /// Lifecycle state.
    pub status: ItemStatus,
    /// Position of the item within the session (monotonic, gap-free per session).
    pub sequence: u64,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Completion time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completed_at: Option<DateTime<Utc>>,
    /// Kind-specific payload.
    #[serde(default)]
    pub payload: Value,
    /// Serialized fallback representation.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub raw: Option<RawRepresentation>,
}

impl Item {
    /// Decodes [`Item::payload`] according to [`Item::kind`].
    ///
    /// Unknown kinds decode to [`ItemPayload::Other`] and never fail.
    ///
    /// # Errors
    ///
    /// Returns the serde error when the payload does not match the schema of a
    /// *known* kind.
    pub fn typed_payload(&self) -> Result<ItemPayload, serde_json::Error> {
        ItemPayload::decode(&self.kind, &self.payload)
    }

    /// Text suitable for display when the client cannot render the item
    /// natively: the `raw` content if present, otherwise the compact payload JSON.
    #[must_use]
    pub fn fallback_text(&self) -> String {
        self.raw
            .as_ref()
            .map_or_else(|| self.payload.to_string(), |r| r.content.clone())
    }
}

// ---------------------------------------------------------------------------
// Typed payloads
// ---------------------------------------------------------------------------

/// Payload of [`ItemKind::UserMessage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct UserMessagePayload {
    /// Message text.
    pub text: String,
    /// Attached artifacts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<ArtifactId>,
    /// Author.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author_id: Option<UserId>,
    /// Who wrote the message, when recorded: a user, the agent of a parent
    /// session steering this child, or the system.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<MessageAuthor>,
    /// Workspace files and directories the message referenced
    /// (`turn.start` `input.references`), as the daemon expanded them into
    /// the model context. The content itself is not on the wire.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_references: Vec<FileReferenceInfo>,
}

wire_enum!(
    /// What a file reference points at.
    FileReferenceKind {
        /// A regular file.
        File => "file",
        /// A directory (the model saw a listing).
        Directory => "directory",
    }
);

/// A 1-based, inclusive line range.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LineRange {
    /// First line (1-based).
    pub start_line: u32,
    /// Last line (inclusive); absent means "to the end of the file".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
}

/// One expanded file reference of a user message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReferenceInfo {
    /// `/`-separated path relative to the workspace root.
    pub path: String,
    /// File or directory.
    pub kind: FileReferenceKind,
    /// The range the user asked for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<LineRange>,
    /// First line the model saw (files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_line: Option<u32>,
    /// Last line the model saw (files).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_line: Option<u32>,
    /// Lines of the whole file, or entries of the whole directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// File size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// The model saw less than was asked for (a size cap applied).
    #[serde(default, skip_serializing_if = "crate::methods::is_false")]
    pub truncated: bool,
    /// Why content is missing or partial (`binary file`, `file too large`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The author of a user-role message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAuthor {
    /// `user`, `agent` or `system` (other values from newer servers).
    pub kind: String,
    /// The user, for `user`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user_id: Option<UserId>,
    /// The parent session whose agent wrote it, for `agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<crate::ids::SessionId>,
    /// The delegation, for `agent`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delegation_id: Option<crate::ids::DelegationId>,
}

/// Payload of [`ItemKind::AssistantMessage`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AssistantMessagePayload {
    /// Final or accumulated text (final once the item is completed).
    pub text: String,
    /// Model that produced the message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// Payload of [`ItemKind::ReasoningSummary`]. Contains only safe summaries,
/// never raw private reasoning.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReasoningSummaryPayload {
    /// Safe summary text.
    pub summary: String,
}

/// Payload of [`ItemKind::ToolCall`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolCallPayload {
    /// Provider-assigned call id.
    pub tool_call_id: String,
    /// Tool name.
    pub tool_name: String,
    /// Arguments (already validated against the tool's input schema).
    #[serde(default)]
    pub arguments: Value,
    /// Server-side execution record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
}

/// Payload of [`ItemKind::ToolResult`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolResultPayload {
    /// The call this result answers.
    pub tool_call_id: String,
    /// Whether the tool reported failure.
    #[serde(default)]
    pub is_error: bool,
    /// Redacted output (possibly truncated; see `truncated`).
    #[serde(default)]
    pub output: String,
    /// True when `output` was truncated; full output is available as an artifact.
    #[serde(default)]
    pub truncated: bool,
    /// Server-side execution record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_execution_id: Option<ToolExecutionId>,
}

/// Payload of [`ItemKind::CommandExecution`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CommandExecutionPayload {
    /// Executable or shell command line.
    pub command: String,
    /// Arguments when `command` is an executable.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arguments: Vec<String>,
    /// Working directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_directory: Option<String>,
    /// Exit code once finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    /// Tail of the output (redacted).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub output_excerpt: Option<String>,
    /// Managed process, if the command runs as one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_id: Option<ProcessId>,
}

/// Payload of [`ItemKind::FileRead`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReadPayload {
    /// Path as seen by the executor.
    pub path: String,
    /// First line read (1-based).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_line: Option<u64>,
    /// Last line read (inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u64>,
}

wire_enum!(
    /// How a file changed.
    FileChangeKind {
        /// Created.
        Created => "created",
        /// Modified.
        Modified => "modified",
        /// Deleted.
        Deleted => "deleted",
        /// Renamed or moved.
        Renamed => "renamed",
    }
);

/// Payload of [`ItemKind::FileChange`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChangePayload {
    /// Path after the change.
    pub path: String,
    /// Previous path for renames.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    /// Change kind.
    pub change: FileChangeKind,
    /// Unified diff, when available. Requires `rich_diff` for native rendering;
    /// other clients display [`Item::raw`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub diff: Option<String>,
    /// Added line count.
    #[serde(default)]
    pub additions: u64,
    /// Removed line count.
    #[serde(default)]
    pub deletions: u64,
}

/// Payload of [`ItemKind::ApprovalRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequestPayload {
    /// The approval being requested; fetch with `permission.get`.
    pub approval_id: ApprovalId,
    /// One-line description of the action.
    pub summary: String,
}

/// Payload of [`ItemKind::ApprovalResponse`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalResponsePayload {
    /// The decided approval.
    pub approval_id: ApprovalId,
    /// `approved`, `rejected` or `expired`.
    pub outcome: String,
    /// Deciding user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decided_by: Option<UserId>,
}

/// Payload of [`ItemKind::AgentDelegation`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDelegationPayload {
    /// Delegation record.
    pub delegation_id: DelegationId,
    /// Child session executing the task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<SessionId>,
    /// Task description.
    pub task: String,
}

/// Payload of [`ItemKind::AgentResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentResultPayload {
    /// Delegation record.
    pub delegation_id: DelegationId,
    /// Child session that produced the result.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub child_session_id: Option<SessionId>,
    /// Whether the delegation succeeded.
    pub success: bool,
    /// Result summary.
    #[serde(default)]
    pub summary: String,
    /// Final delegation status (`completed`, `failed`, `cancelled`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<super::DelegationStatus>,
    /// Structured result (untrusted), when the output contract asked for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<serde_json::Value>,
    /// Artifacts produced by the child.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<crate::ids::ArtifactId>,
}

/// One hit of a [`SearchResultPayload`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    /// File path or URL.
    pub location: String,
    /// 1-based line, when applicable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
    /// Matching excerpt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub snippet: Option<String>,
}

/// Payload of [`ItemKind::SearchResult`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResultPayload {
    /// The query.
    pub query: String,
    /// Hits (possibly truncated).
    #[serde(default)]
    pub hits: Vec<SearchHit>,
}

/// Payload of [`ItemKind::ImageInput`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInputPayload {
    /// Stored image.
    pub artifact_id: ArtifactId,
    /// Media type, for example `image/png`.
    pub media_type: String,
    /// Alternative text for clients that cannot render images.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt_text: Option<String>,
}

/// Payload of [`ItemKind::Attachment`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentPayload {
    /// Stored file.
    pub artifact_id: ArtifactId,
    /// Original file name.
    pub file_name: String,
    /// Media type, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    /// Size in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
}

/// Payload of [`ItemKind::Error`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ErrorItemPayload {
    /// Taxonomy kind.
    pub kind: ErrorKind,
    /// Redacted message.
    pub message: String,
}

/// Payload of [`ItemKind::StatusUpdate`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusUpdatePayload {
    /// Status text, for example `Running cargo test`.
    pub message: String,
    /// Machine-readable phase, for example `planning`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

wire_enum!(
    /// Who wrote a [`MessagePayload`].
    MessageSenderKind {
        /// A person through a client, not acting for a session.
        User => "user",
        /// A client acting for a session.
        Session => "session",
        /// A session's model (the `send_message` tool).
        Agent => "agent",
        /// The daemon (idle notices).
        System => "system",
    }
);

wire_enum!(
    /// What a [`MessagePayload`] carries.
    MessageType {
        /// Text a session or agent wrote.
        Message => "message",
        /// A one-shot notice that a watched session went idle.
        IdleNotice => "idle_notice",
    }
);

fn default_message_type() -> MessageType {
    MessageType::Message
}

fn is_plain_message(t: &MessageType) -> bool {
    *t == MessageType::Message
}

/// Sender of a [`MessagePayload`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageSender {
    /// What kind of sender.
    pub kind: MessageSenderKind,
    /// The sending session (replies go here); absent for `user` senders.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_id: Option<SessionId>,
    /// Display name at send time (untrusted text).
    pub name: String,
}

/// Payload of [`ItemKind::Message`]: a message in the recipient's
/// transcript. The item id is the message id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePayload {
    /// Who wrote it.
    pub from: MessageSender,
    /// Recipient session.
    pub to: SessionId,
    /// Plain text (untrusted).
    pub body: String,
    /// The message (item id in the sender's transcript) this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<ItemId>,
    /// When the recipient's model first had it in context; absent while it
    /// waits to be delivered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub delivered_at: Option<DateTime<Utc>>,
    /// Sender relation to the recipient (`parent`, `child`, `sibling`,
    /// `peer`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relation: Option<String>,
    /// Agent-to-agent chain depth since the last user input.
    #[serde(default)]
    pub hops: u32,
    /// `message` (default) or `idle_notice`.
    #[serde(
        default = "default_message_type",
        skip_serializing_if = "is_plain_message"
    )]
    pub message_type: MessageType,
}

/// Payload of [`ItemKind::CompactionRequest`]: the input of a compaction
/// turn.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompactionRequestPayload {
    /// Guidance for the summary, as given to `session.compact`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// Payload of [`ItemKind::CompactionSummary`]. The covered items stay in the
/// transcript; the summary only replaces them in the model view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionSummaryPayload {
    /// Summary text (model-written, plus the pinned facts).
    pub summary: String,
    /// First covered item `sequence`.
    pub covers_from: u64,
    /// Last covered item `sequence` (inclusive).
    pub covers_through: u64,
    /// Items the summary replaces in the model view.
    pub covered_items: u32,
    /// `manual` (`session.compact`) or `automatic`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    /// Estimated conversation tokens before the compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<u64>,
    /// Estimated conversation tokens after the compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_after: Option<u64>,
    /// Model that wrote the summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// [`StatusUpdatePayload::phase`] of the durable record that a compaction
/// turn found nothing to summarize (`message` says why).
pub const STATUS_PHASE_COMPACTION_SKIPPED: &str = "compaction_skipped";

/// Typed view of an item payload, one variant per [`ItemKind`].
#[derive(Debug, Clone, PartialEq)]
#[non_exhaustive]
pub enum ItemPayload {
    /// See [`UserMessagePayload`].
    UserMessage(UserMessagePayload),
    /// See [`AssistantMessagePayload`].
    AssistantMessage(AssistantMessagePayload),
    /// See [`ReasoningSummaryPayload`].
    ReasoningSummary(ReasoningSummaryPayload),
    /// See [`ToolCallPayload`].
    ToolCall(ToolCallPayload),
    /// See [`ToolResultPayload`].
    ToolResult(ToolResultPayload),
    /// See [`CommandExecutionPayload`].
    CommandExecution(CommandExecutionPayload),
    /// See [`FileReadPayload`].
    FileRead(FileReadPayload),
    /// See [`FileChangePayload`].
    FileChange(FileChangePayload),
    /// See [`ApprovalRequestPayload`].
    ApprovalRequest(ApprovalRequestPayload),
    /// See [`ApprovalResponsePayload`].
    ApprovalResponse(ApprovalResponsePayload),
    /// See [`AgentDelegationPayload`].
    AgentDelegation(AgentDelegationPayload),
    /// See [`AgentResultPayload`].
    AgentResult(AgentResultPayload),
    /// See [`SearchResultPayload`].
    SearchResult(SearchResultPayload),
    /// See [`ImageInputPayload`].
    ImageInput(ImageInputPayload),
    /// See [`AttachmentPayload`].
    Attachment(AttachmentPayload),
    /// See [`ErrorItemPayload`].
    Error(ErrorItemPayload),
    /// See [`StatusUpdatePayload`].
    StatusUpdate(StatusUpdatePayload),
    /// See [`MessagePayload`].
    Message(MessagePayload),
    /// See [`CompactionRequestPayload`].
    CompactionRequest(CompactionRequestPayload),
    /// See [`CompactionSummaryPayload`].
    CompactionSummary(CompactionSummaryPayload),
    /// Payload of a kind this version does not know: the raw JSON.
    Other(Value),
}

impl ItemPayload {
    /// Decodes `payload` according to `kind`.
    ///
    /// # Errors
    ///
    /// Returns the serde error if a *known* kind's payload is malformed.
    pub fn decode(kind: &ItemKind, payload: &Value) -> Result<Self, serde_json::Error> {
        let v = payload.clone();
        Ok(match kind {
            ItemKind::UserMessage => Self::UserMessage(serde_json::from_value(v)?),
            ItemKind::AssistantMessage => Self::AssistantMessage(serde_json::from_value(v)?),
            ItemKind::ReasoningSummary => Self::ReasoningSummary(serde_json::from_value(v)?),
            ItemKind::ToolCall => Self::ToolCall(serde_json::from_value(v)?),
            ItemKind::ToolResult => Self::ToolResult(serde_json::from_value(v)?),
            ItemKind::CommandExecution => Self::CommandExecution(serde_json::from_value(v)?),
            ItemKind::FileRead => Self::FileRead(serde_json::from_value(v)?),
            ItemKind::FileChange => Self::FileChange(serde_json::from_value(v)?),
            ItemKind::ApprovalRequest => Self::ApprovalRequest(serde_json::from_value(v)?),
            ItemKind::ApprovalResponse => Self::ApprovalResponse(serde_json::from_value(v)?),
            ItemKind::AgentDelegation => Self::AgentDelegation(serde_json::from_value(v)?),
            ItemKind::AgentResult => Self::AgentResult(serde_json::from_value(v)?),
            ItemKind::SearchResult => Self::SearchResult(serde_json::from_value(v)?),
            ItemKind::ImageInput => Self::ImageInput(serde_json::from_value(v)?),
            ItemKind::Attachment => Self::Attachment(serde_json::from_value(v)?),
            ItemKind::Error => Self::Error(serde_json::from_value(v)?),
            ItemKind::StatusUpdate => Self::StatusUpdate(serde_json::from_value(v)?),
            ItemKind::Message => Self::Message(serde_json::from_value(v)?),
            ItemKind::CompactionRequest => Self::CompactionRequest(serde_json::from_value(v)?),
            ItemKind::CompactionSummary => Self::CompactionSummary(serde_json::from_value(v)?),
            ItemKind::Other(_) => Self::Other(v),
        })
    }

    /// The kind this payload belongs to; `None` for [`ItemPayload::Other`].
    #[must_use]
    pub fn kind(&self) -> Option<ItemKind> {
        Some(match self {
            Self::UserMessage(_) => ItemKind::UserMessage,
            Self::AssistantMessage(_) => ItemKind::AssistantMessage,
            Self::ReasoningSummary(_) => ItemKind::ReasoningSummary,
            Self::ToolCall(_) => ItemKind::ToolCall,
            Self::ToolResult(_) => ItemKind::ToolResult,
            Self::CommandExecution(_) => ItemKind::CommandExecution,
            Self::FileRead(_) => ItemKind::FileRead,
            Self::FileChange(_) => ItemKind::FileChange,
            Self::ApprovalRequest(_) => ItemKind::ApprovalRequest,
            Self::ApprovalResponse(_) => ItemKind::ApprovalResponse,
            Self::AgentDelegation(_) => ItemKind::AgentDelegation,
            Self::AgentResult(_) => ItemKind::AgentResult,
            Self::SearchResult(_) => ItemKind::SearchResult,
            Self::ImageInput(_) => ItemKind::ImageInput,
            Self::Attachment(_) => ItemKind::Attachment,
            Self::Error(_) => ItemKind::Error,
            Self::StatusUpdate(_) => ItemKind::StatusUpdate,
            Self::Message(_) => ItemKind::Message,
            Self::CompactionRequest(_) => ItemKind::CompactionRequest,
            Self::CompactionSummary(_) => ItemKind::CompactionSummary,
            Self::Other(_) => return None,
        })
    }

    /// Encodes back to a JSON value.
    ///
    /// # Errors
    ///
    /// Serialization of these plain data types does not fail in practice.
    pub fn encode(&self) -> Result<Value, serde_json::Error> {
        match self {
            Self::UserMessage(p) => serde_json::to_value(p),
            Self::AssistantMessage(p) => serde_json::to_value(p),
            Self::ReasoningSummary(p) => serde_json::to_value(p),
            Self::ToolCall(p) => serde_json::to_value(p),
            Self::ToolResult(p) => serde_json::to_value(p),
            Self::CommandExecution(p) => serde_json::to_value(p),
            Self::FileRead(p) => serde_json::to_value(p),
            Self::FileChange(p) => serde_json::to_value(p),
            Self::ApprovalRequest(p) => serde_json::to_value(p),
            Self::ApprovalResponse(p) => serde_json::to_value(p),
            Self::AgentDelegation(p) => serde_json::to_value(p),
            Self::AgentResult(p) => serde_json::to_value(p),
            Self::SearchResult(p) => serde_json::to_value(p),
            Self::ImageInput(p) => serde_json::to_value(p),
            Self::Attachment(p) => serde_json::to_value(p),
            Self::Error(p) => serde_json::to_value(p),
            Self::StatusUpdate(p) => serde_json::to_value(p),
            Self::Message(p) => serde_json::to_value(p),
            Self::CompactionRequest(p) => serde_json::to_value(p),
            Self::CompactionSummary(p) => serde_json::to_value(p),
            Self::Other(v) => Ok(v.clone()),
        }
    }
}
