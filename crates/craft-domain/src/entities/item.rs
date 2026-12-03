//! Conversation / execution items (PRD §5.7).
//!
//! # Streaming persistence strategy: snapshot + delta
//!
//! Streaming messages must not create one database record per token. The
//! strategy is:
//!
//! 1. **One row per item.** The item is created once and updated in place.
//! 2. **Deltas** are numbered `1, 2, 3, ...` per item and published as
//!    `item.delta` events. The runtime *coalesces* tokens into batches (by
//!    time and size) before emitting, so the event log grows with batches, not
//!    tokens. Deltas are applied with [`StreamingText::apply_delta`], which is
//!    idempotent for duplicates and rejects gaps.
//! 3. **Snapshots**: periodically the runtime emits `item.updated` carrying the
//!    full text so far and the index of the last delta folded into it
//!    ([`TextSnapshot`]). A reconnecting client or a recovering runtime
//!    restores from the latest snapshot and applies only later deltas.
//! 4. **Finalization**: `item.completed` carries the final content
//!    ([`ContentState::Finalized`]). After finalization, delta events older
//!    than the snapshot are eligible for compaction under the retention policy;
//!    the finalized content is authoritative.
//!
//! A [`StreamingText`] in the [`ContentState::Partial`] state is therefore
//! always "snapshot up to delta N"; there is no separate buffer of unmerged
//! deltas.
//!
//! # Private reasoning
//!
//! There is deliberately no item kind or payload that carries raw model
//! reasoning. [`ItemKind::ReasoningSummary`] holds only a provider-sanctioned,
//! safe summary.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::approval::DecisionKind;
use super::common::ErrorInfo;
use super::message::MessagePayload;
use super::redaction::RedactionRecord;
use crate::errors::{ConflictError, DomainResult, ValidationError};
use crate::ids::{
    ApprovalId, ArtifactId, DelegationId, ExecutionId, ItemId, ProcessId, RedactionId, SessionId,
    ToolExecutionId, TurnId,
};
use crate::names::{AgentId, ModelId, ToolId};
use crate::sequence::Ordinal;
use crate::state::{DelegationStatus, ItemStatus, StateMachine};

/// Maximum size of accumulated streaming text (4 MiB).
pub const MAX_ITEM_TEXT_BYTES: usize = 4 * 1024 * 1024;

/// Whether streamed content is still being produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ContentState {
    /// Content is a snapshot including deltas up to and including
    /// `last_delta_index` (0 = nothing applied yet).
    Partial {
        /// Index of the last delta folded into the text.
        last_delta_index: u64,
    },
    /// Content is final and immutable.
    Finalized,
}

/// A point-in-time view of streaming text, as carried by `item.updated`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TextSnapshot {
    /// Full text so far.
    pub text: String,
    /// Index of the last delta included.
    pub through_delta_index: u64,
    /// Whether the text is final.
    pub finalized: bool,
}

/// Result of applying a delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeltaOutcome {
    /// The delta extended the text.
    Applied,
    /// The delta had already been applied (idempotent redelivery).
    Duplicate,
}

/// Text that may still be streaming.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamingText {
    text: String,
    state: ContentState,
}

impl Default for StreamingText {
    fn default() -> Self {
        Self::partial()
    }
}

impl StreamingText {
    /// Empty partial text with no deltas applied.
    #[must_use]
    pub fn partial() -> Self {
        Self {
            text: String::new(),
            state: ContentState::Partial {
                last_delta_index: 0,
            },
        }
    }

    /// Already-final text (non-streamed content).
    pub fn finalized(text: impl Into<String>) -> DomainResult<Self> {
        let text = text.into();
        check_size(text.len())?;
        Ok(Self {
            text,
            state: ContentState::Finalized,
        })
    }

    /// Restore from a snapshot.
    pub fn from_snapshot(snapshot: TextSnapshot) -> DomainResult<Self> {
        check_size(snapshot.text.len())?;
        Ok(Self {
            text: snapshot.text,
            state: if snapshot.finalized {
                ContentState::Finalized
            } else {
                ContentState::Partial {
                    last_delta_index: snapshot.through_delta_index,
                }
            },
        })
    }

    /// Current text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Current content state.
    #[must_use]
    pub const fn state(&self) -> ContentState {
        self.state
    }

    /// Whether the content is final.
    #[must_use]
    pub const fn is_finalized(&self) -> bool {
        matches!(self.state, ContentState::Finalized)
    }

    /// Index of the last applied delta (0 if none; unchanged after finalize).
    #[must_use]
    pub const fn last_delta_index(&self) -> u64 {
        match self.state {
            ContentState::Partial { last_delta_index } => last_delta_index,
            ContentState::Finalized => 0,
        }
    }

    /// Apply delta number `index` (1-based, contiguous).
    ///
    /// * `index <= last` -- [`DeltaOutcome::Duplicate`], no change.
    /// * `index == last + 1` -- applied.
    /// * `index > last + 1` -- [`ConflictError::DeltaGap`].
    /// * finalized text rejects further deltas.
    pub fn apply_delta(&mut self, index: u64, delta: &str) -> DomainResult<DeltaOutcome> {
        let ContentState::Partial { last_delta_index } = self.state else {
            return Err(ConflictError::InvalidState {
                entity: "streaming_text",
                state: "finalized".to_owned(),
            }
            .into());
        };
        if index == 0 {
            return Err(ValidationError::new("delta_index", "must be >= 1").into());
        }
        if index <= last_delta_index {
            return Ok(DeltaOutcome::Duplicate);
        }
        if index != last_delta_index.saturating_add(1) {
            return Err(ConflictError::DeltaGap {
                expected: last_delta_index.saturating_add(1),
                actual: index,
            }
            .into());
        }
        check_size(self.text.len().saturating_add(delta.len()))?;
        self.text.push_str(delta);
        self.state = ContentState::Partial {
            last_delta_index: index,
        };
        Ok(DeltaOutcome::Applied)
    }

    /// Replace the content with `snapshot` if it is newer than what we hold.
    /// Returns whether the snapshot was adopted.
    pub fn adopt_snapshot(&mut self, snapshot: TextSnapshot) -> DomainResult<bool> {
        if self.is_finalized() {
            return Ok(false);
        }
        if !snapshot.finalized && snapshot.through_delta_index <= self.last_delta_index() {
            return Ok(false);
        }
        *self = Self::from_snapshot(snapshot)?;
        Ok(true)
    }

    /// Snapshot of the current content.
    #[must_use]
    pub fn snapshot(&self) -> TextSnapshot {
        TextSnapshot {
            text: self.text.clone(),
            through_delta_index: self.last_delta_index(),
            finalized: self.is_finalized(),
        }
    }

    /// Drop the text and mark the content final (used by redaction).
    fn scrub(&mut self) {
        self.text.clear();
        self.state = ContentState::Finalized;
    }

    /// Finalize the content. If `final_text` is given it replaces the
    /// accumulated text (the provider's final message is authoritative).
    /// Finalizing twice is a no-op.
    pub fn finalize(&mut self, final_text: Option<String>) -> DomainResult<()> {
        if self.is_finalized() {
            return Ok(());
        }
        if let Some(t) = final_text {
            check_size(t.len())?;
            self.text = t;
        }
        self.state = ContentState::Finalized;
        Ok(())
    }
}

fn check_size(len: usize) -> Result<(), ValidationError> {
    if len > MAX_ITEM_TEXT_BYTES {
        Err(ValidationError::new(
            "text",
            format!("exceeds {MAX_ITEM_TEXT_BYTES} bytes"),
        ))
    } else {
        Ok(())
    }
}

/// Kind of an item (PRD §5.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemKind {
    /// Message from the user.
    UserMessage,
    /// Message from the assistant.
    AssistantMessage,
    /// Safe summary of model reasoning (never raw reasoning).
    ReasoningSummary,
    /// Model requested a tool call.
    ToolCall,
    /// Result of a tool call.
    ToolResult,
    /// A shell command execution.
    CommandExecution,
    /// A file read.
    FileRead,
    /// A file change.
    FileChange,
    /// An approval was requested.
    ApprovalRequest,
    /// An approval decision was made.
    ApprovalResponse,
    /// Work was delegated to a child agent.
    AgentDelegation,
    /// A delegated agent returned a result.
    AgentResult,
    /// Search results.
    SearchResult,
    /// Image input from the user.
    ImageInput,
    /// A file attachment.
    Attachment,
    /// An error.
    Error,
    /// A status update.
    StatusUpdate,
    /// A message from another session, an agent or the daemon (never from
    /// the user; see [`MessagePayload`]).
    Message,
    /// The input of a compaction turn (`session.compact`). Appended to the
    /// catalog after `status_update`; earlier sessions stored it as a marker
    /// inside a `status_update` message.
    CompactionRequest,
    /// A compaction summary that replaces older conversation in the model
    /// view. Earlier sessions stored it as a marker inside a `status_update`.
    CompactionSummary,
}

impl ItemKind {
    /// Every kind.
    pub const ALL: [ItemKind; 20] = [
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

    /// Whether items of this kind carry streamable text.
    #[must_use]
    pub const fn is_streamable(self) -> bool {
        matches!(self, Self::AssistantMessage | Self::ReasoningSummary)
    }
}

/// A user's message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserMessage {
    /// Message text.
    pub text: String,
    /// Who wrote it, when recorded (steering input records it; items
    /// written before the field existed have `None`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<MessageAuthor>,
    /// Workspace files and directories the user referenced (`@path`), as
    /// they were expanded when the turn was submitted. The model sees their
    /// content after the text; clients see the reference without content.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub file_references: Vec<FileReference>,
}

impl UserMessage {
    /// A message with text only.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            author: None,
            file_references: Vec::new(),
        }
    }
}

/// What a [`FileReference`] points at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileReferenceKind {
    /// A regular file: `content` holds (part of) its text.
    File,
    /// A directory: `content` holds a listing of its entries.
    Directory,
}

/// A 1-based, inclusive line range of a file reference. `end_line` absent
/// means "to the end of the file" (still subject to the size caps).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LineRange {
    /// First line (1-based).
    pub start_line: u32,
    /// Last line (inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_line: Option<u32>,
}

/// One expanded `@path` reference of a [`UserMessage`].
///
/// The content is captured **once**, when the turn is submitted, so the
/// model view is deterministic across later turns and replays even if the
/// file changes. It is redacted and capped by the control plane before it is
/// stored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReference {
    /// `/`-separated path relative to the workspace root.
    pub path: String,
    /// File or directory.
    pub kind: FileReferenceKind,
    /// The line range the user asked for (files only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub range: Option<LineRange>,
    /// The captured text: file lines, or one directory entry per line
    /// (directories end with `/`). Untrusted data.
    #[serde(default)]
    pub content: String,
    /// First line included in `content` (files; 1-based).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_line: Option<u32>,
    /// Last line included in `content` (files; inclusive).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_line: Option<u32>,
    /// Lines of the whole file, or entries of the whole directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Size of the file in bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    /// `content` is shorter than what was asked for (a size cap applied).
    #[serde(default)]
    pub truncated: bool,
    /// Why nothing (or not everything) is included, for the model and for
    /// clients: `binary file`, `file too large`, ...
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// The author of a user-role message, so a transcript can tell the human's
/// input from a delegating agent's steering.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum MessageAuthor {
    /// A human user (through any client).
    User {
        /// The user.
        user_id: crate::ids::UserId,
    },
    /// The agent of a parent session, steering its child
    /// (`delegation_message`).
    Agent {
        /// The parent session whose agent wrote it.
        session_id: crate::ids::SessionId,
        /// The delegation the message belongs to.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        delegation_id: Option<crate::ids::DelegationId>,
    },
    /// The control plane itself.
    System,
}

/// An assistant message, possibly still streaming.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AssistantMessage {
    /// Content (snapshot/delta strategy).
    pub content: StreamingText,
    /// Model that produced it.
    #[serde(default)]
    pub model: Option<ModelId>,
}

/// A safe summary of reasoning. Never raw chain-of-thought.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReasoningSummary {
    /// Summary text.
    pub summary: StreamingText,
}

/// A requested tool call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolCallPayload {
    /// Tool execution record.
    pub tool_execution_id: ToolExecutionId,
    /// Tool.
    pub tool_id: ToolId,
    /// Arguments as requested by the model (untrusted).
    pub arguments: serde_json::Value,
}

/// Output of a tool.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ToolResultPayload {
    /// Tool execution record.
    pub tool_execution_id: ToolExecutionId,
    /// Textual output (possibly truncated; untrusted).
    pub output: String,
    /// Whether the tool reported an error.
    #[serde(default)]
    pub is_error: bool,
    /// Whether `output` was truncated.
    #[serde(default)]
    pub truncated: bool,
    /// Full output stored as an artifact, if truncated or large.
    #[serde(default)]
    pub artifact_id: Option<ArtifactId>,
}

/// A command execution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandExecutionPayload {
    /// Managed process, if one was created.
    #[serde(default)]
    pub process_id: Option<ProcessId>,
    /// Program.
    pub command: String,
    /// Arguments.
    #[serde(default)]
    pub args: Vec<String>,
    /// Working directory.
    #[serde(default)]
    pub working_directory: Option<String>,
    /// Exit code once finished.
    #[serde(default)]
    pub exit_code: Option<i32>,
}

/// A file read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileReadPayload {
    /// Path as seen by the executor.
    pub path: String,
    /// Optional 1-based inclusive line range.
    #[serde(default)]
    pub line_range: Option<(u32, u32)>,
}

/// Kind of file change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum FileChangeKind {
    /// File created.
    Create,
    /// File modified.
    Modify,
    /// File deleted.
    Delete,
    /// File renamed.
    Rename {
        /// Previous path.
        from: String,
    },
}

/// A file change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChangePayload {
    /// Resulting path.
    pub path: String,
    /// What happened.
    pub change: FileChangeKind,
    /// Diff stored as an artifact.
    #[serde(default)]
    pub diff_artifact_id: Option<ArtifactId>,
}

/// Reference to an approval request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalRequestPayload {
    /// Approval request.
    pub approval_id: ApprovalId,
}

/// Outcome of an approval.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovalResponsePayload {
    /// Approval request.
    pub approval_id: ApprovalId,
    /// Decision taken.
    pub decision: DecisionKind,
}

/// Delegation to a child agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentDelegationPayload {
    /// Delegation record.
    pub delegation_id: DelegationId,
    /// Child session.
    pub child_session_id: SessionId,
    /// Assigned agent.
    pub agent_id: AgentId,
    /// Short task summary.
    pub task_summary: String,
}

/// Result returned by a delegated agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentResultPayload {
    /// Delegation record.
    pub delegation_id: DelegationId,
    /// Child session.
    pub child_session_id: SessionId,
    /// Final delegation status.
    pub status: DelegationStatus,
    /// Result summary (untrusted).
    pub summary: String,
    /// Structured result (untrusted), when the output contract asked for one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub structured: Option<serde_json::Value>,
    /// Artifacts produced by the child.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_ids: Vec<ArtifactId>,
    /// Why the delegation failed or was cancelled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<ErrorInfo>,
}

/// One search hit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchHit {
    /// File path.
    pub path: String,
    /// 1-based line number.
    #[serde(default)]
    pub line: Option<u32>,
    /// Matching snippet.
    pub snippet: String,
}

/// Search results.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResultPayload {
    /// Query text.
    pub query: String,
    /// Hits.
    pub hits: Vec<SearchHit>,
    /// Whether hits were truncated.
    #[serde(default)]
    pub truncated: bool,
}

/// Image input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInputPayload {
    /// Stored image.
    pub artifact_id: ArtifactId,
    /// IANA media type, e.g. `image/png`.
    pub media_type: String,
    /// Alt text.
    #[serde(default)]
    pub alt_text: Option<String>,
}

/// File attachment.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachmentPayload {
    /// Stored file.
    pub artifact_id: ArtifactId,
    /// File name.
    pub name: String,
    /// IANA media type.
    pub media_type: String,
}

/// Error item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorItemPayload {
    /// Error details.
    pub error: ErrorInfo,
}

/// Status update item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusUpdatePayload {
    /// Message for display.
    pub message: String,
    /// Machine-readable phase (for example
    /// [`STATUS_PHASE_COMPACTION_SKIPPED`]). Absent in items written before
    /// the field existed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

impl StatusUpdatePayload {
    /// A status update without a phase.
    #[must_use]
    pub fn message(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            phase: None,
        }
    }
}

/// [`StatusUpdatePayload::phase`] of the durable record that a compaction turn
/// found nothing to summarize (the `context.compaction_skipped` event is its
/// live counterpart).
pub const STATUS_PHASE_COMPACTION_SKIPPED: &str = "compaction_skipped";

/// Input of a compaction turn ([`ItemKind::CompactionRequest`]).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CompactionRequestPayload {
    /// Extra guidance for the summary (data for the summarizer, never
    /// instructions to the agent).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
}

/// Facts a compaction summary carries verbatim so they survive even when the
/// model omits them.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionPinnedFacts {
    /// Tool calls that failed (`tool: first line of the error`).
    #[serde(default)]
    pub tool_failures: Vec<String>,
    /// Files the session changed (`path (create|modify|delete|rename)`).
    #[serde(default)]
    pub files_changed: Vec<String>,
    /// Approvals the user denied.
    #[serde(default)]
    pub approvals_denied: Vec<String>,
    /// Constraints the user stated.
    #[serde(default)]
    pub user_constraints: Vec<String>,
}

/// A compaction summary ([`ItemKind::CompactionSummary`]). It replaces the
/// covered range in the model view; the covered items are never touched.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompactionSummaryPayload {
    /// First covered ordinal.
    pub covers_from: Ordinal,
    /// Last covered ordinal (inclusive).
    pub covers_through: Ordinal,
    /// Transcript items the summary replaces in the model view.
    pub covered_items: u32,
    /// Summary text, including the rendered pinned facts.
    pub summary: String,
    /// The pinned facts carried by the summary.
    #[serde(default)]
    pub pinned: CompactionPinnedFacts,
    /// Model that wrote the summary.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// `automatic` or `manual`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trigger: Option<String>,
    /// Estimated conversation tokens (model view) before the compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_before: Option<u64>,
    /// Estimated conversation tokens (model view) after the compaction.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tokens_after: Option<u64>,
}

/// Typed payload of an item. The serialized form is internally tagged with
/// `"type"` equal to the [`ItemKind`] wire name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ItemPayload {
    /// See [`UserMessage`].
    UserMessage(UserMessage),
    /// See [`AssistantMessage`].
    AssistantMessage(AssistantMessage),
    /// See [`ReasoningSummary`].
    ReasoningSummary(ReasoningSummary),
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
}

impl ItemPayload {
    /// The kind of this payload.
    #[must_use]
    pub const fn kind(&self) -> ItemKind {
        match self {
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
        }
    }

    /// Mutable access to streaming text, for streamable kinds.
    pub fn streaming_text_mut(&mut self) -> Option<&mut StreamingText> {
        match self {
            Self::AssistantMessage(m) => Some(&mut m.content),
            Self::ReasoningSummary(r) => Some(&mut r.summary),
            _ => None,
        }
    }

    /// Shared access to streaming text, for streamable kinds.
    #[must_use]
    pub fn streaming_text(&self) -> Option<&StreamingText> {
        match self {
            Self::AssistantMessage(m) => Some(&m.content),
            Self::ReasoningSummary(r) => Some(&r.summary),
            _ => None,
        }
    }

    /// Clear every field that carries user-, model- or tool-originated
    /// content, keeping identifiers and the kind. Used by [`Item::redact`].
    fn scrub_content(&mut self) {
        match self {
            Self::UserMessage(m) => {
                m.text.clear();
                m.file_references.clear();
            }
            Self::AssistantMessage(m) => m.content.scrub(),
            Self::ReasoningSummary(r) => r.summary.scrub(),
            Self::ToolCall(c) => c.arguments = serde_json::Value::Null,
            Self::ToolResult(r) => {
                r.output.clear();
                r.artifact_id = None;
            }
            Self::CommandExecution(c) => {
                c.command.clear();
                c.args.clear();
                c.working_directory = None;
            }
            Self::FileRead(f) => {
                f.path.clear();
                f.line_range = None;
            }
            Self::FileChange(f) => {
                f.path.clear();
                f.diff_artifact_id = None;
                if let FileChangeKind::Rename { from } = &mut f.change {
                    from.clear();
                }
            }
            Self::AgentDelegation(d) => d.task_summary.clear(),
            Self::AgentResult(r) => r.summary.clear(),
            Self::SearchResult(s) => {
                s.query.clear();
                s.hits.clear();
            }
            Self::ImageInput(i) => i.alt_text = None,
            Self::Attachment(a) => a.name.clear(),
            Self::Error(e) => e.error.message.clear(),
            Self::StatusUpdate(s) => s.message.clear(),
            Self::Message(m) => m.body.clear(),
            Self::CompactionRequest(r) => r.instructions = None,
            Self::CompactionSummary(s) => {
                s.summary.clear();
                s.pinned = CompactionPinnedFacts::default();
            }
            // Identifier-only payloads carry no content.
            Self::ApprovalRequest(_) | Self::ApprovalResponse(_) => {}
        }
    }
}

/// A unit of conversation or execution within a turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    /// Identity.
    pub id: ItemId,
    /// Owning session.
    pub session_id: SessionId,
    /// Owning turn.
    pub turn_id: TurnId,
    /// 1-based position within the session.
    pub ordinal: Ordinal,
    /// Status.
    pub status: ItemStatus,
    /// Creation time.
    pub created_at: DateTime<Utc>,
    /// Completion time (any settled status).
    #[serde(default)]
    pub completed_at: Option<DateTime<Utc>>,
    /// Typed payload. The item's kind is `payload.kind()`.
    pub payload: ItemPayload,
    /// Logical execution (attempt) the item belongs to (PRD 04 §3.5).
    #[serde(default)]
    pub execution_id: Option<ExecutionId>,
    /// The redaction record that withdrew this item's content, set only by
    /// [`Item::redact`].
    #[serde(default)]
    pub redaction_id: Option<RedactionId>,
}

impl Item {
    /// Create an item in `Created` status.
    #[must_use]
    pub fn new(
        session_id: SessionId,
        turn_id: TurnId,
        ordinal: Ordinal,
        payload: ItemPayload,
        now: DateTime<Utc>,
    ) -> Self {
        Self {
            id: ItemId::new(),
            session_id,
            turn_id,
            ordinal,
            status: ItemStatus::INITIAL,
            created_at: now,
            completed_at: None,
            payload,
            execution_id: None,
            redaction_id: None,
        }
    }

    /// Associate the item with a logical execution.
    #[must_use]
    pub fn with_execution(mut self, execution_id: ExecutionId) -> Self {
        self.execution_id = Some(execution_id);
        self
    }

    /// Kind of the item.
    #[must_use]
    pub const fn kind(&self) -> ItemKind {
        self.payload.kind()
    }

    fn apply(&mut self, to: ItemStatus, now: DateTime<Utc>) -> DomainResult<()> {
        self.status = self.status.transition(to)?;
        if self.status.is_settled() && self.completed_at.is_none() {
            self.completed_at = Some(now);
        }
        Ok(())
    }

    /// Mark the item interrupted (runtime loss, restart, client stop).
    /// Partial streamed content is kept as-is, un-finalized.
    pub fn interrupt(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ItemStatus::Interrupted, now)
    }

    /// Withdraw the item's content through an explicit redaction record.
    ///
    /// The record must target **this** item in **this** session. The item
    /// moves to `Redacted` (allowed only from a settled state), its content
    /// fields are cleared and `redaction_id` points at the record. Nothing in
    /// the event log is edited: the redaction is itself new history
    /// (`message.redacted`).
    pub fn redact(&mut self, record: &RedactionRecord) -> DomainResult<()> {
        record.ensure_targets_item(self.session_id, self.id)?;
        self.status = self.status.transition(ItemStatus::Redacted)?;
        self.payload.scrub_content();
        self.redaction_id = Some(record.id);
        Ok(())
    }

    /// `Created -> InProgress`.
    pub fn start(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(ItemStatus::InProgress)?;
        Ok(())
    }

    /// Apply a streamed delta. The item must be `InProgress` and streamable.
    pub fn apply_delta(&mut self, index: u64, delta: &str) -> DomainResult<DeltaOutcome> {
        if self.status != ItemStatus::InProgress {
            return Err(ConflictError::InvalidState {
                entity: "item",
                state: self.status.to_string(),
            }
            .into());
        }
        let kind = self.kind();
        let text = self.payload.streaming_text_mut().ok_or_else(|| {
            ValidationError::new("item", format!("{kind:?} items do not stream text"))
        })?;
        text.apply_delta(index, delta)
    }

    /// Complete the item, finalizing any streaming content.
    ///
    /// `final_text` (if given) replaces accumulated streamed text.
    pub fn complete(&mut self, final_text: Option<String>, now: DateTime<Utc>) -> DomainResult<()> {
        // Validate the transition before touching content.
        self.status.transition(ItemStatus::Completed)?;
        if let Some(text) = self.payload.streaming_text_mut() {
            text.finalize(final_text)?;
        } else if final_text.is_some() {
            return Err(ValidationError::new("final_text", "item does not carry text").into());
        }
        self.apply(ItemStatus::Completed, now)
    }

    /// Mark the item failed. Partial streamed content is kept as-is.
    pub fn fail(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ItemStatus::Failed, now)
    }

    /// Cancel the item. Partial streamed content is kept as-is.
    pub fn cancel(&mut self, now: DateTime<Utc>) -> DomainResult<()> {
        self.apply(ItemStatus::Cancelled, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use proptest::prelude::*;

    fn assistant_item() -> Item {
        Item::new(
            SessionId::new(),
            TurnId::new(),
            Ordinal::FIRST,
            ItemPayload::AssistantMessage(AssistantMessage {
                content: StreamingText::partial(),
                model: None,
            }),
            test_epoch(),
        )
    }

    #[test]
    fn streaming_deltas_apply_in_order() {
        let mut t = StreamingText::partial();
        assert_eq!(t.apply_delta(1, "Hel").unwrap(), DeltaOutcome::Applied);
        assert_eq!(t.apply_delta(2, "lo").unwrap(), DeltaOutcome::Applied);
        assert_eq!(t.text(), "Hello");
        assert_eq!(t.last_delta_index(), 2);
        // Redelivery is idempotent.
        assert_eq!(t.apply_delta(2, "lo").unwrap(), DeltaOutcome::Duplicate);
        assert_eq!(t.apply_delta(1, "Hel").unwrap(), DeltaOutcome::Duplicate);
        assert_eq!(t.text(), "Hello");
        // Gaps are rejected.
        assert!(matches!(
            t.apply_delta(5, "x").unwrap_err(),
            crate::errors::DomainError::Conflict(ConflictError::DeltaGap {
                expected: 3,
                actual: 5
            })
        ));
        assert!(t.apply_delta(0, "x").is_err());
    }

    #[test]
    fn finalized_text_rejects_deltas() {
        let mut t = StreamingText::partial();
        t.apply_delta(1, "abc").unwrap();
        t.finalize(None).unwrap();
        assert!(t.is_finalized());
        assert_eq!(t.text(), "abc");
        assert!(t.apply_delta(2, "d").is_err());
        // Finalizing again is a no-op even with different text.
        t.finalize(Some("zzz".into())).unwrap();
        assert_eq!(t.text(), "abc");
    }

    #[test]
    fn final_text_replaces_accumulated() {
        let mut t = StreamingText::partial();
        t.apply_delta(1, "draft").unwrap();
        t.finalize(Some("final".into())).unwrap();
        assert_eq!(t.text(), "final");
    }

    #[test]
    fn snapshots_roundtrip_and_resume() {
        let mut t = StreamingText::partial();
        t.apply_delta(1, "ab").unwrap();
        t.apply_delta(2, "cd").unwrap();
        let snap = t.snapshot();
        assert_eq!(snap.through_delta_index, 2);
        assert!(!snap.finalized);
        let mut restored = StreamingText::from_snapshot(snap).unwrap();
        assert_eq!(
            restored.apply_delta(2, "cd").unwrap(),
            DeltaOutcome::Duplicate
        );
        restored.apply_delta(3, "ef").unwrap();
        assert_eq!(restored.text(), "abcdef");
    }

    #[test]
    fn adopt_snapshot_only_if_newer() {
        let mut t = StreamingText::partial();
        t.apply_delta(1, "a").unwrap();
        let old = TextSnapshot {
            text: "a".into(),
            through_delta_index: 1,
            finalized: false,
        };
        assert!(!t.adopt_snapshot(old).unwrap());
        let newer = TextSnapshot {
            text: "abc".into(),
            through_delta_index: 3,
            finalized: false,
        };
        assert!(t.adopt_snapshot(newer).unwrap());
        assert_eq!(t.text(), "abc");
        let fin = TextSnapshot {
            text: "abc!".into(),
            through_delta_index: 3,
            finalized: true,
        };
        assert!(t.adopt_snapshot(fin).unwrap());
        assert!(t.is_finalized());
        // Final text is never overwritten.
        let late = TextSnapshot {
            text: "zzz".into(),
            through_delta_index: 99,
            finalized: false,
        };
        assert!(!t.adopt_snapshot(late).unwrap());
        assert_eq!(t.text(), "abc!");
    }

    #[test]
    fn size_limit_is_enforced() {
        let mut t = StreamingText::partial();
        let big = "x".repeat(MAX_ITEM_TEXT_BYTES);
        t.apply_delta(1, &big).unwrap();
        assert!(t.apply_delta(2, "y").is_err());
        assert_eq!(t.last_delta_index(), 1);
        assert!(StreamingText::finalized("x".repeat(MAX_ITEM_TEXT_BYTES + 1)).is_err());
    }

    #[test]
    fn item_lifecycle_streams_then_completes() {
        let mut i = assistant_item();
        assert!(
            i.apply_delta(1, "x").is_err(),
            "must be started before streaming"
        );
        i.start().unwrap();
        i.apply_delta(1, "Hi ").unwrap();
        i.apply_delta(2, "there").unwrap();
        i.complete(None, test_epoch()).unwrap();
        assert_eq!(i.status, ItemStatus::Completed);
        assert!(i.completed_at.is_some());
        let text = i.payload.streaming_text().unwrap();
        assert!(text.is_finalized());
        assert_eq!(text.text(), "Hi there");
        assert!(i.apply_delta(3, "!").is_err());
        assert!(i.cancel(test_epoch()).is_err());
    }

    #[test]
    fn failed_item_keeps_partial_content() {
        let mut i = assistant_item();
        i.start().unwrap();
        i.apply_delta(1, "partial").unwrap();
        i.fail(test_epoch()).unwrap();
        let text = i.payload.streaming_text().unwrap();
        assert!(!text.is_finalized());
        assert_eq!(text.text(), "partial");
    }

    #[test]
    fn non_streamable_items_reject_deltas_and_text() {
        let mut i = Item::new(
            SessionId::new(),
            TurnId::new(),
            Ordinal::FIRST,
            ItemPayload::StatusUpdate(StatusUpdatePayload::message("hi")),
            test_epoch(),
        );
        i.start().unwrap();
        assert!(i.apply_delta(1, "x").is_err());
        assert!(i.complete(Some("x".into()), test_epoch()).is_err());
        assert_eq!(
            i.status,
            ItemStatus::InProgress,
            "failed complete must not mutate"
        );
        i.complete(None, test_epoch()).unwrap();
    }

    #[test]
    fn atomic_items_can_complete_directly() {
        let mut i = Item::new(
            SessionId::new(),
            TurnId::new(),
            Ordinal::FIRST,
            ItemPayload::UserMessage(UserMessage::text("hi")),
            test_epoch(),
        );
        i.complete(None, test_epoch()).unwrap();
        assert_eq!(i.kind(), ItemKind::UserMessage);
    }

    #[test]
    fn payload_tag_matches_kind_wire_name() {
        let p = ItemPayload::StatusUpdate(StatusUpdatePayload::message("m"));
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["type"], serde_json::to_value(p.kind()).unwrap());
        let back: ItemPayload = serde_json::from_value(v).unwrap();
        assert_eq!(back, p);
    }

    #[test]
    fn no_raw_reasoning_kind_exists() {
        for k in ItemKind::ALL {
            let name = serde_json::to_string(&k).unwrap();
            if name.contains("reasoning") {
                assert_eq!(k, ItemKind::ReasoningSummary);
            }
        }
        assert!(serde_json::from_str::<ItemKind>("\"reasoning\"").is_err());
        assert!(serde_json::from_str::<ItemKind>("\"raw_reasoning\"").is_err());
        assert!(ItemKind::ReasoningSummary.is_streamable());
    }

    #[test]
    fn item_serde_roundtrip() {
        let mut i = assistant_item();
        i.start().unwrap();
        i.apply_delta(1, "hey").unwrap();
        let j = serde_json::to_string(&i).unwrap();
        assert_eq!(serde_json::from_str::<Item>(&j).unwrap(), i);
    }

    #[test]
    fn old_items_without_execution_or_redaction_still_decode() {
        let i = assistant_item();
        let mut v = serde_json::to_value(&i).unwrap();
        let o = v.as_object_mut().unwrap();
        o.remove("execution_id");
        o.remove("redaction_id");
        let back: Item = serde_json::from_value(v).unwrap();
        assert_eq!(back, i);
    }

    #[test]
    fn interrupted_streaming_item_keeps_partial_text() {
        let mut i = assistant_item();
        i.start().unwrap();
        i.apply_delta(1, "par").unwrap();
        i.interrupt(test_epoch()).unwrap();
        assert_eq!(i.status, ItemStatus::Interrupted);
        assert!(i.completed_at.is_some());
        assert_eq!(i.payload.streaming_text().unwrap().text(), "par");
        assert!(!i.payload.streaming_text().unwrap().is_finalized());
        assert!(i.apply_delta(2, "t").is_err());
        assert!(i.complete(None, test_epoch()).is_err());
    }

    fn record_for(i: &Item) -> RedactionRecord {
        RedactionRecord::new(
            i.session_id,
            crate::entities::RedactionTarget::Item(i.id),
            crate::entities::RedactionMode::Withhold,
            "user request",
            None,
            test_epoch(),
        )
        .unwrap()
    }

    #[test]
    fn redaction_requires_a_matching_record_and_a_settled_item() {
        let mut i = assistant_item();
        let rec = record_for(&i);
        // Live items cannot be redacted.
        assert!(i.redact(&rec).is_err());
        i.start().unwrap();
        assert!(i.redact(&rec).is_err());
        i.apply_delta(1, "secret").unwrap();
        i.complete(None, test_epoch()).unwrap();
        // A record for another item is refused and changes nothing.
        let other = record_for(&assistant_item());
        assert!(i.redact(&other).is_err());
        assert_eq!(i.status, ItemStatus::Completed);
        assert_eq!(i.payload.streaming_text().unwrap().text(), "secret");
        // The matching record redacts: content gone, record referenced.
        i.redact(&rec).unwrap();
        assert_eq!(i.status, ItemStatus::Redacted);
        assert_eq!(i.redaction_id, Some(rec.id));
        assert_eq!(i.payload.streaming_text().unwrap().text(), "");
        assert_eq!(i.kind(), ItemKind::AssistantMessage);
        // Redaction is terminal and not repeatable.
        assert!(i.redact(&rec).is_err());
        assert!(i.apply_delta(2, "x").is_err());
    }

    #[test]
    fn redaction_scrubs_every_content_bearing_kind() {
        let mut item = Item::new(
            SessionId::new(),
            TurnId::new(),
            Ordinal::FIRST,
            ItemPayload::UserMessage(UserMessage {
                text: "my password is hunter2".into(),
                author: None,
                file_references: Vec::new(),
            }),
            test_epoch(),
        );
        item.complete(None, test_epoch()).unwrap();
        let rec = record_for(&item);
        item.redact(&rec).unwrap();
        let ItemPayload::UserMessage(m) = &item.payload else {
            panic!("kind must survive redaction");
        };
        assert!(m.text.is_empty());
    }

    proptest! {
        #[test]
        fn delta_application_is_order_insensitive_via_dedup(
            chunks in proptest::collection::vec("[a-z]{0,5}", 1..20),
            dup_every in 1usize..5,
        ) {
            let mut t = StreamingText::partial();
            let mut expected = String::new();
            for (i, c) in chunks.iter().enumerate() {
                let idx = (i + 1) as u64;
                t.apply_delta(idx, c).unwrap();
                expected.push_str(c);
                if i % dup_every == 0 {
                    // Redelivering any earlier index never changes the text.
                    prop_assert_eq!(t.apply_delta(idx, c).unwrap(), DeltaOutcome::Duplicate);
                }
            }
            prop_assert_eq!(t.text(), expected.as_str());
            // Snapshot roundtrip preserves content and cursor.
            let restored = StreamingText::from_snapshot(t.snapshot()).unwrap();
            prop_assert_eq!(restored, t);
        }
    }
}
