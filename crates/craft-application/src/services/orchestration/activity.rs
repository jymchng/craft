//! What a client needs to render a running child (Claude Code's subagent
//! row: elapsed, tokens, tool count, last tool, a progress line) and the
//! usage roll-up of a session tree.
//!
//! Everything here is **derived from durable state** (turn usage, the
//! child's event log and transcript), so a reconnecting client that re-reads
//! `agent.list` sees exactly what a live client saw. Every read is bounded.

use chrono::{DateTime, Utc};
use craft_domain::entities::{ItemKind, ItemPayload, Session, WorkspaceKind};
use craft_domain::events::{EventKind, EventType};
use craft_domain::ids::SessionId;
use craft_domain::state::SessionStatus;

use super::{ChildView, OrchestrationService};
use crate::ports::{EventFilter, PageRequest, TranscriptAnchor, TranscriptFilter};
use crate::services::context::ServiceContext;
use crate::services::error::ServiceResult;

/// Bound of the turns summed per session.
const USAGE_TURNS: u32 = 200;
/// Bound of the descendants rolled up.
const TREE_SESSIONS: usize = 500;
/// Transcript items scanned for the last tool and progress line.
const RECENT_ITEMS: u32 = 16;
/// Longest progress line.
const ACTIVITY_TEXT_CHARS: usize = 160;
/// Page size and page bound when counting a child's tool calls.
const PROGRESS_PAGE: u32 = 500;
const PROGRESS_PAGES: u32 = 200;

/// Token and cost usage of a set of sessions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TreeUsage {
    /// Tokens.
    pub total_tokens: u64,
    /// Cost in micro-USD.
    pub cost_micro_usd: u64,
    /// Sessions counted (excluding the root of the roll-up).
    pub sessions: u32,
    /// Of those, the ones still working (`created`, `queued`, `running`,
    /// `waiting_for_*`, `recovering`).
    pub active_sessions: u32,
}

/// Live facts of one child (see the module docs).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ChildActivity {
    /// Tokens of the child's own turns.
    pub total_tokens: u64,
    /// Cost of the child's own turns, in micro-USD.
    pub cost_micro_usd: u64,
    /// The child **and** all its descendants (tokens, cost).
    pub tree: TreeUsage,
    /// First start of a turn of this delegation.
    pub started_at: Option<DateTime<Utc>>,
    /// The child's own worktree (path, branch).
    pub worktree: Option<(String, Option<String>)>,
    /// Non-terminal delegations of the child.
    pub active_children: u32,
    /// Direct child sessions of the child.
    pub child_count: u32,
    /// Of those, the ones still working.
    pub live_children: u32,
    /// Tool executions the child started (all its turns).
    pub tool_call_count: u64,
    /// Name of the child's most recent tool call.
    pub last_tool: Option<String>,
    /// First line of the child's most recent assistant message (untrusted,
    /// control characters removed, at most 160 characters).
    pub last_activity_text: Option<String>,
}

/// Whether a session status counts as live work.
#[must_use]
pub fn is_live(status: SessionStatus) -> bool {
    matches!(
        status,
        SessionStatus::Created
            | SessionStatus::Queued
            | SessionStatus::Running
            | SessionStatus::WaitingForApproval
            | SessionStatus::WaitingForInput
            | SessionStatus::Recovering
    )
}

/// Tokens and cost of one session's turns (bounded).
pub(crate) async fn session_usage(
    ctx: &ServiceContext,
    session: &SessionId,
) -> ServiceResult<(u64, u64)> {
    let turns = ctx
        .ports
        .turns
        .list_by_session(session, &PageRequest::first(USAGE_TURNS))
        .await?
        .items;
    let mut tokens = 0u64;
    let mut cost = 0u64;
    for t in &turns {
        tokens = tokens.saturating_add(t.value.token_usage.total());
        cost = cost.saturating_add(t.value.cost_micro_usd);
    }
    Ok((tokens, cost))
}

/// Usage of every descendant of `root` (excluding `root`), bounded.
pub(crate) async fn descendants_usage(
    ctx: &ServiceContext,
    root: &SessionId,
) -> ServiceResult<TreeUsage> {
    let mut out = TreeUsage::default();
    let all: Vec<Session> = ctx.ports.sessions.descendants(root, None).await?;
    for s in all.iter().take(TREE_SESSIONS) {
        let (t, c) = session_usage(ctx, &s.id).await?;
        out.total_tokens = out.total_tokens.saturating_add(t);
        out.cost_micro_usd = out.cost_micro_usd.saturating_add(c);
        out.sessions = out.sessions.saturating_add(1);
        if is_live(s.status) {
            out.active_sessions = out.active_sessions.saturating_add(1);
        }
    }
    Ok(out)
}

fn first_line(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let clean: String = line
        .chars()
        .filter(|c| !c.is_control())
        .take(ACTIVITY_TEXT_CHARS)
        .collect();
    (!clean.is_empty()).then_some(clean)
}

impl OrchestrationService {
    /// The live facts of the child of `view` (no authorization: the caller
    /// already authorized the view).
    pub async fn child_activity(&self, view: &ChildView) -> ServiceResult<ChildActivity> {
        let ctx = &self.ctx;
        let child = &view.child.value;
        let d = &view.delegation;
        let turns = ctx
            .ports
            .turns
            .list_by_session(&child.id, &PageRequest::first(USAGE_TURNS))
            .await?
            .items;
        let mut out = ChildActivity::default();
        for t in &turns {
            out.total_tokens = out.total_tokens.saturating_add(t.value.token_usage.total());
            out.cost_micro_usd = out.cost_micro_usd.saturating_add(t.value.cost_micro_usd);
        }
        out.started_at = turns
            .iter()
            .filter_map(|t| t.value.started_at)
            .filter(|s| *s >= d.created_at)
            .min();
        out.worktree = match ctx.ports.workspaces.get(&child.workspace_id).await {
            Ok(ws) if ws.kind == WorkspaceKind::GitWorktree => {
                Some((ws.working_directory.clone(), ws.git_branch.clone()))
            }
            _ => None,
        };
        out.active_children = u32::try_from(
            ctx.ports
                .delegations
                .list_active_by_parent(&child.id)
                .await?
                .len(),
        )
        .unwrap_or(u32::MAX);
        let direct = ctx.ports.sessions.descendants(&child.id, Some(1)).await?;
        out.child_count = u32::try_from(direct.len()).unwrap_or(u32::MAX);
        out.live_children =
            u32::try_from(direct.iter().filter(|s| is_live(s.status)).count()).unwrap_or(u32::MAX);
        let below = descendants_usage(ctx, &child.id).await?;
        out.tree = TreeUsage {
            total_tokens: out.total_tokens.saturating_add(below.total_tokens),
            cost_micro_usd: out.cost_micro_usd.saturating_add(below.cost_micro_usd),
            sessions: below.sessions,
            active_sessions: below.active_sessions,
        };
        out.tool_call_count = ctx
            .ports
            .events
            .count(
                &child.id,
                &EventFilter {
                    types: vec![EventKind::Known(EventType::ToolExecutionStarted)],
                    ..EventFilter::default()
                },
            )
            .await?;
        let recent = ctx
            .ports
            .transcript
            .page(
                &child.id,
                TranscriptAnchor::Latest,
                RECENT_ITEMS,
                &TranscriptFilter {
                    kinds: vec![ItemKind::ToolCall, ItemKind::AssistantMessage],
                    ..TranscriptFilter::default()
                },
            )
            .await?;
        for item in recent.items.iter().rev() {
            match &item.payload {
                ItemPayload::ToolCall(c) if out.last_tool.is_none() => {
                    out.last_tool = Some(c.tool_id.to_string());
                }
                ItemPayload::AssistantMessage(m) if out.last_activity_text.is_none() => {
                    out.last_activity_text = first_line(m.content.text());
                }
                _ => {}
            }
            if out.last_tool.is_some() && out.last_activity_text.is_some() {
                break;
            }
        }
        Ok(out)
    }

    /// Usage of every descendant of `session` (its children, their children,
    /// ...), for `session.usage { include_children }`. No authorization: the
    /// caller authorized `session`.
    pub async fn descendants_usage(&self, session: &SessionId) -> ServiceResult<TreeUsage> {
        descendants_usage(&self.ctx, session).await
    }

    /// The `agent.progress` update for a child's durable
    /// `tool.execution.started` event (`None` when the session is not the
    /// child of an active delegation).
    ///
    /// # Contract (explicitly ephemeral, ADR 0015)
    ///
    /// `agent.progress` is **not** durable: it is offered to the live
    /// watchers of the **parent** session through `stream.notify` and
    /// forgotten. Its `stream_seq` (per delegation) is the child's durable
    /// count of started tool calls at that point, so it is monotonic, has no
    /// holes while a watcher keeps up, survives daemon restarts and repeats
    /// for a redelivered outbox batch (receivers drop the duplicate). A gap
    /// tells the client to re-read `agent.list`, whose `activity` is
    /// derived from the same durable state. Durable lifecycle facts stay
    /// durable events (`agent.delegated`, `agent.completed`, `agent.failed`).
    pub async fn progress_for(
        &self,
        event: &craft_domain::events::Event,
    ) -> ServiceResult<Option<crate::ports::EphemeralEvent>> {
        let craft_domain::events::EventPayload::ToolExecutionStarted(p) = event.payload() else {
            return Ok(None);
        };
        let child = event.session_id();
        let Some(d) = self.ctx.ports.delegations.find_by_child(&child).await? else {
            return Ok(None);
        };
        if !d.is_active() {
            return Ok(None);
        }
        let count = self.tool_starts_through(&child, event.sequence).await?;
        let payload = craft_domain::events::EventPayload::AgentProgress(
            craft_domain::events::payloads::AgentProgressPayload {
                delegation_id: d.id,
                message: format!("Running {}", p.tool_id),
                percent: None,
                tool_call_count: Some(count),
                last_tool: Some(p.tool_id.to_string()),
            },
        );
        let cmd = self.ctx.system_command("orchestration.progress");
        let ev = self.ctx.event(&cmd, d.parent_session_id, payload)?;
        Ok(Some(crate::ports::EphemeralEvent::new(ev, count.max(1))))
    }

    /// The child's started tool calls up to and including `through` (the
    /// position of a `tool.execution.started`), so a redelivered event gets
    /// the same number. Falls back to the current total when older events
    /// are no longer in hot storage.
    async fn tool_starts_through(
        &self,
        child: &SessionId,
        through: craft_domain::sequence::Sequence,
    ) -> ServiceResult<u64> {
        let filter = EventFilter {
            types: vec![EventKind::Known(EventType::ToolExecutionStarted)],
            ..EventFilter::default()
        };
        let events = &self.ctx.ports.events;
        let mut after = None;
        let mut n = 0u64;
        for _ in 0..PROGRESS_PAGES {
            let page = match events
                .read_range(child, after, Some(through), PROGRESS_PAGE, &filter)
                .await
            {
                Ok(p) => p,
                Err(_) => return Ok(events.count(child, &filter).await?),
            };
            n = n.saturating_add(u64::try_from(page.len()).unwrap_or(u64::MAX));
            match page.last() {
                Some(last) if page.len() == PROGRESS_PAGE as usize => after = Some(last.sequence),
                _ => return Ok(n),
            }
        }
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_line_is_trimmed_cleaned_and_bounded() {
        assert_eq!(
            first_line("\n\n  Reading files\nmore").as_deref(),
            Some("Reading files")
        );
        assert_eq!(first_line("a\u{1b}[31mb").as_deref(), Some("a[31mb"));
        assert_eq!(first_line(&"x".repeat(500)).unwrap().chars().count(), 160);
        assert_eq!(first_line("  \n "), None);
    }
}
