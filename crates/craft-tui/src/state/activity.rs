//! The structured activity model (PRD 06 §6).
//!
//! Agent activity is not plain text. Every conversation item is presented as
//! an [`Activity`] with a typed [`ActivityKind`] (assistant text, tool call,
//! delegation, approval request, ...) and an [`ActivityState`] (pending,
//! running, completed, failed, cancelled, awaiting approval). The model is a
//! pure function of the [`SessionView`]: the renderer of the visual phase
//! consumes activities and never parses rendered text to infer state.
//!
//! Several activities may be running at once (parallel tool calls, child
//! agents, a streaming message): each item is tracked by its own id, deltas
//! are applied per item, and chronological order is the item sequence.

use craft_protocol::dto::{ApprovalStatus, ItemPayload, ItemStatus};
use craft_protocol::ids::{ItemId, TurnId};

use super::session::{ItemView, LogKey, SessionView, TextPhase};

/// Visual state of an activity (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActivityState {
    /// Announced but not started.
    Pending,
    /// In progress (streaming, executing).
    Running,
    /// Finished successfully.
    Completed,
    /// Finished with an error.
    Failed,
    /// Cancelled or interrupted.
    Cancelled,
    /// Blocked on an approval decision.
    AwaitingApproval,
}

impl ActivityState {
    /// A textual label, so status never depends on colour alone.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Running => "running",
            Self::Completed => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::AwaitingApproval => "awaiting approval",
        }
    }

    /// True while the activity can still change.
    #[must_use]
    pub const fn is_active(self) -> bool {
        matches!(self, Self::Pending | Self::Running | Self::AwaitingApproval)
    }
}

/// What an activity is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityKind {
    /// A message from the user.
    UserMessage,
    /// Assistant text (possibly streaming).
    AssistantText,
    /// A reasoning summary.
    Reasoning,
    /// A tool invocation.
    ToolCall {
        /// Tool name.
        tool: String,
    },
    /// The result of a tool invocation.
    ToolResult {
        /// The tool reported an error.
        is_error: bool,
    },
    /// A shell command.
    Command,
    /// A file read.
    FileRead,
    /// A file change (diff).
    FileChange,
    /// A request for approval.
    ApprovalRequest,
    /// The decision of an approval.
    ApprovalResponse,
    /// Work delegated to a child agent.
    Delegation,
    /// The answer of a child agent.
    AgentResult {
        /// The child succeeded.
        success: bool,
    },
    /// An execution error.
    Error,
    /// A status update or system notification.
    System,
    /// Anything this client has no native presentation for: the raw kind
    /// name is kept and the fallback text is shown.
    Other(String),
}

/// One entry of the conversation timeline.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Activity {
    /// The item this activity presents.
    pub item_id: ItemId,
    /// The turn it belongs to.
    pub turn_id: Option<TurnId>,
    /// What it is.
    pub kind: ActivityKind,
    /// Where it stands.
    pub state: ActivityState,
    /// Short one-line description (tool name and arguments, path, task).
    pub title: String,
    /// Main text: message text, output preview, diff, fallback.
    pub body: String,
    /// The body is still growing.
    pub streaming: bool,
    /// The streamed text is known to be incomplete (a delta was lost or the
    /// local cap was hit); the final text arrives with completion.
    pub partial: bool,
}

fn state_of(status: ItemStatus) -> ActivityState {
    match status {
        ItemStatus::Pending => ActivityState::Pending,
        ItemStatus::InProgress | ItemStatus::Unknown => ActivityState::Running,
        ItemStatus::Completed => ActivityState::Completed,
        ItemStatus::Failed => ActivityState::Failed,
        ItemStatus::Cancelled => ActivityState::Cancelled,
    }
}

fn one_line(text: &str, max: usize) -> String {
    let mut line: String = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > max {
        line = line.chars().take(max.saturating_sub(3)).collect();
        line.push_str("...");
    }
    line
}

impl SessionView {
    /// The activity presenting `view`.
    #[must_use]
    pub fn activity(&self, view: &ItemView) -> Activity {
        let item = &view.item;
        let mut state = state_of(item.status);
        let text = view.text().unwrap_or_default().to_owned();
        let (kind, title, body) = match item.typed_payload() {
            Ok(ItemPayload::UserMessage(_)) => (ActivityKind::UserMessage, String::new(), text),
            Ok(ItemPayload::AssistantMessage(_)) => {
                (ActivityKind::AssistantText, String::new(), text)
            }
            Ok(ItemPayload::ReasoningSummary(p)) => {
                (ActivityKind::Reasoning, String::new(), p.summary)
            }
            Ok(ItemPayload::ToolCall(p)) => {
                let waiting = p.tool_execution_id.as_ref().is_some_and(|id| {
                    self.pending_approvals.iter().any(|a| {
                        a.status == ApprovalStatus::Pending
                            && a.tool_execution_id.as_ref() == Some(id)
                    })
                });
                if waiting && state.is_active() {
                    state = ActivityState::AwaitingApproval;
                }
                let output = p
                    .tool_execution_id
                    .as_ref()
                    .and_then(|id| self.log(&LogKey::Tool(id.to_string())))
                    .map(|log| log.lines.iter().cloned().collect::<Vec<_>>().join("\n"))
                    .unwrap_or_default();
                let title = format!(
                    "{} {}",
                    p.tool_name,
                    one_line(&p.arguments.to_string(), 120)
                );
                (ActivityKind::ToolCall { tool: p.tool_name }, title, output)
            }
            Ok(ItemPayload::ToolResult(p)) => (
                ActivityKind::ToolResult {
                    is_error: p.is_error,
                },
                if p.truncated {
                    "output truncated".to_owned()
                } else {
                    String::new()
                },
                p.output,
            ),
            Ok(ItemPayload::CommandExecution(p)) => {
                let mut title = p.command;
                for argument in &p.arguments {
                    title.push(' ');
                    title.push_str(argument);
                }
                if let Some(code) = p.exit_code {
                    title.push_str(&format!(" (exit {code})"));
                    if code != 0 && state == ActivityState::Completed {
                        state = ActivityState::Failed;
                    }
                }
                (
                    ActivityKind::Command,
                    title,
                    p.output_excerpt.unwrap_or_default(),
                )
            }
            Ok(ItemPayload::FileRead(p)) => (ActivityKind::FileRead, p.path, String::new()),
            Ok(ItemPayload::FileChange(p)) => (
                ActivityKind::FileChange,
                format!(
                    "{} {} (+{} -{})",
                    p.change, p.path, p.additions, p.deletions
                ),
                p.diff.unwrap_or_default(),
            ),
            Ok(ItemPayload::ApprovalRequest(p)) => {
                let pending = self
                    .pending_approvals
                    .iter()
                    .any(|a| a.id == p.approval_id && a.status == ApprovalStatus::Pending);
                if pending {
                    state = ActivityState::AwaitingApproval;
                }
                (ActivityKind::ApprovalRequest, p.summary, String::new())
            }
            Ok(ItemPayload::ApprovalResponse(p)) => {
                (ActivityKind::ApprovalResponse, p.outcome, String::new())
            }
            Ok(ItemPayload::AgentDelegation(p)) => (
                ActivityKind::Delegation,
                one_line(&p.task, 160),
                String::new(),
            ),
            Ok(ItemPayload::AgentResult(p)) => (
                ActivityKind::AgentResult { success: p.success },
                String::new(),
                p.summary,
            ),
            Ok(ItemPayload::Error(p)) => (ActivityKind::Error, format!("{:?}", p.kind), p.message),
            Ok(ItemPayload::StatusUpdate(p)) => {
                (ActivityKind::System, p.phase.unwrap_or_default(), p.message)
            }
            Ok(ItemPayload::CompactionRequest(p)) => (
                ActivityKind::System,
                "compaction".to_owned(),
                p.instructions.map_or_else(
                    || "Compaction requested".to_owned(),
                    |focus| format!("Compaction requested: {focus}"),
                ),
            ),
            Ok(ItemPayload::CompactionSummary(p)) => (
                ActivityKind::System,
                "compaction".to_owned(),
                format!(
                    "Conversation compacted ({} items summarised)",
                    p.covered_items
                ),
            ),
            // Unknown kinds, kinds without a native presentation here, and
            // payloads this client cannot decode all degrade to the fallback
            // text under the raw kind name.
            _ => (
                ActivityKind::Other(item.kind.to_string()),
                String::new(),
                item.fallback_text(),
            ),
        };
        Activity {
            item_id: item.id.clone(),
            turn_id: item.turn_id.clone(),
            kind,
            state,
            title,
            body,
            streaming: view.in_progress() && view.phase == TextPhase::Streaming,
            partial: matches!(view.phase, TextPhase::NeedsRefetch | TextPhase::Capped),
        }
    }

    /// The whole timeline in chronological (item sequence) order.
    #[must_use]
    pub fn activities(&self) -> Vec<Activity> {
        self.items.iter().map(|view| self.activity(view)).collect()
    }

    /// Activities that are pending, running or awaiting approval right now.
    #[must_use]
    pub fn active_activities(&self) -> Vec<Activity> {
        self.items
            .iter()
            .filter(|view| view.in_progress())
            .map(|view| self.activity(view))
            .collect()
    }
}
