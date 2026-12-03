//! State of the child-agent surfaces: the agent panel under the composer,
//! the footer pill, the background-tasks dialog, the agent detail view and
//! messaging a child (Claude Code's subagent display, see
//! `docs/research/tui/claude-code-subagents.md` §3).
//!
//! Two halves with different owners, like the rest of the state:
//!
//! * [`SubagentsCache`] is application state: the answer of
//!   `agent.list { recursive }` for the *panel session* (replaced whole on
//!   every answer, never patched, so it is idempotent like Claude Code's
//!   `background_tasks_changed`) and the answer of `agent.inspect` for the
//!   detail view. Written only by the response reducer.
//! * [`SubagentsUi`] is presentation state: which footer row has the focus,
//!   the panel's scroll, the dialog's selection, the delegation shown in
//!   the detail view and the child whose transcript is being viewed.
//!
//! The *panel session* is the open session, except while the user views a
//! child opened from the panel: then it stays the parent, so the panel keeps
//! listing the siblings with the viewed row marked (Claude Code B13).
//!
//! Every number shown comes from the server (`AgentNode.activity`) or from
//! server timestamps and the state's wall clock: nothing is estimated.

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use craft_protocol::dto::{AgentNode, DelegationStatus, SessionStatus};
use craft_protocol::ids::{DelegationId, SessionId};
use craft_protocol::methods::{AgentDefinitionsListResult, AgentInspectResult};

/// Delegations kept from `agent.list`.
pub const MAX_NODES: usize = 500;
/// Child rows the panel shows before `↓ N more` (Claude Code B6).
pub const PANEL_ROWS: usize = 5;
/// Seconds a failed or stopped child stays in the panel (Claude Code A25).
pub const FAILED_RETENTION_SECS: i64 = 30;
/// Tool calls listed under "Progress" in the detail view (Claude Code B12).
pub const PROGRESS_ROWS: usize = 5;
/// Items `agent.inspect` returns at most (`docs/api/requests.md`).
pub const INSPECT_ITEMS: usize = 20;
/// Seconds between two `agent.inspect` reads while the detail view is open.
pub const INSPECT_EVERY_SECS: i64 = 2;

/// Delegations that are still working (including a child that waits for an
/// approval or input).
#[must_use]
pub const fn is_active(status: DelegationStatus) -> bool {
    matches!(
        status,
        DelegationStatus::Pending | DelegationStatus::Running | DelegationStatus::NeedsInput
    )
}

/// Delegations that ended without success (kept in the panel for a while).
#[must_use]
pub const fn is_unsuccessful(status: DelegationStatus) -> bool {
    matches!(
        status,
        DelegationStatus::Failed | DelegationStatus::Cancelled | DelegationStatus::TimedOut
    )
}

/// Everything the daemon said about the children of the panel session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SubagentsCache {
    /// The session whose children are listed (the panel session).
    pub session: Option<SessionId>,
    /// `agent.list { recursive: true }`, as last answered.
    pub nodes: Vec<AgentNode>,
    /// The list was answered at least once for `session`.
    pub loaded: bool,
    /// The server listed more delegations than were kept.
    pub truncated: bool,
    /// When the list was last asked for (polling while the panel shows
    /// running children).
    pub listed_at: Option<DateTime<Utc>>,
    /// An `agent.*` event arrived while a list was in flight: ask again
    /// when it answers.
    pub list_again: bool,
    /// The server cannot list delegations (`agent.list` missing or
    /// refused): the panel falls back to the event stream's delegations.
    pub list_error: Option<String>,
    /// `agent.inspect` of the delegation shown in the detail view.
    pub inspect: Option<AgentInspectResult>,
    /// When the inspection was last asked for.
    pub inspected_at: Option<DateTime<Utc>>,
    /// Delegations the user stopped from this client (Claude Code A43: a
    /// child you stopped yourself is not messaged back to life).
    pub stopped: Vec<DelegationId>,
    /// `agent.definitions.list`, as last answered (`/agents`).
    pub definitions: Option<AgentDefinitionsListResult>,
    /// Why the definitions could not be listed (an older server without
    /// `agent.definitions.list`): `/agents` falls back to the built-in set.
    pub definitions_error: Option<String>,
    /// Bumped on every change (render memo keys).
    pub revision: u64,
}

impl SubagentsCache {
    /// Forgets everything and starts listing `session`.
    pub fn reset(&mut self, session: Option<SessionId>) {
        let revision = self.revision.wrapping_add(1);
        *self = Self {
            session,
            revision,
            ..Self::default()
        };
    }

    /// Replaces the listed delegations (`agent.list` is a full set).
    pub fn replace(&mut self, mut nodes: Vec<AgentNode>, truncated: bool) {
        let cut = nodes.len() > MAX_NODES;
        nodes.truncate(MAX_NODES);
        self.nodes = nodes;
        self.truncated = truncated || cut;
        self.loaded = true;
        self.list_error = None;
        self.revision = self.revision.wrapping_add(1);
    }

    /// Replaces or inserts one delegation (`agent.cancel`, `agent.delegate`).
    pub fn upsert(&mut self, node: AgentNode) {
        match self
            .nodes
            .iter_mut()
            .find(|n| n.delegation.id == node.delegation.id)
        {
            Some(slot) => *slot = node,
            None => {
                if self.nodes.len() < MAX_NODES {
                    self.nodes.push(node);
                }
            }
        }
        self.revision = self.revision.wrapping_add(1);
    }

    /// The delegation `id`, if listed.
    #[must_use]
    pub fn node(&self, id: &DelegationId) -> Option<&AgentNode> {
        self.nodes.iter().find(|n| &n.delegation.id == id)
    }

    /// The newest delegation whose child is `session`, if listed.
    #[must_use]
    pub fn node_of_child(&self, session: &SessionId) -> Option<&AgentNode> {
        self.nodes
            .iter()
            .filter(|n| n.delegation.child_session_id.as_ref() == Some(session))
            .max_by_key(|n| n.delegation.created_at)
    }

    /// The direct children of the panel session, oldest first (Claude Code
    /// B21: by start time, never by activity). A child delegated to again
    /// (a resumed agent) is listed once, by its newest delegation.
    #[must_use]
    pub fn children(&self) -> Vec<&AgentNode> {
        let Some(parent) = &self.session else {
            return Vec::new();
        };
        let mut newest: BTreeMap<String, &AgentNode> = BTreeMap::new();
        for node in self
            .nodes
            .iter()
            .filter(|n| &n.delegation.parent_session_id == parent)
        {
            let key = node
                .delegation
                .child_session_id
                .as_ref()
                .map_or_else(|| node.delegation.id.to_string(), ToString::to_string);
            // The newest delegation wins; on equal times a working one,
            // then the one listed later.
            let rank = |n: &AgentNode| (n.delegation.created_at, is_active(n.delegation.status));
            match newest.get(&key) {
                Some(seen) if rank(seen) > rank(node) => {}
                _ => {
                    newest.insert(key, node);
                }
            }
        }
        let mut list: Vec<&AgentNode> = newest.into_values().collect();
        list.sort_by(|a, b| {
            started_at(a)
                .cmp(&started_at(b))
                .then_with(|| a.delegation.id.as_str().cmp(b.delegation.id.as_str()))
        });
        list
    }

    /// Non-terminal delegations below `node`'s child (Claude Code's `(+N)`).
    #[must_use]
    pub fn live_descendants(&self, node: &AgentNode) -> u32 {
        let Some(child) = &node.delegation.child_session_id else {
            return 0;
        };
        let mut count = 0u32;
        let mut frontier = vec![child.clone()];
        let mut steps = 0usize;
        while let Some(parent) = frontier.pop() {
            steps += 1;
            if steps > MAX_NODES {
                break;
            }
            for below in self
                .nodes
                .iter()
                .filter(|n| n.delegation.parent_session_id == parent)
            {
                if is_active(below.delegation.status) {
                    count = count.saturating_add(1);
                }
                if let Some(next) = &below.delegation.child_session_id {
                    frontier.push(next.clone());
                }
            }
        }
        // A server that reports the count of a child that was not listed
        // recursively still gets its marker.
        count.max(
            node.activity
                .as_ref()
                .and_then(|a| a.active_children)
                .unwrap_or(0),
        )
    }

    /// Every terminal delegation of the panel session, oldest first (the
    /// tasks dialog's "Earlier in this session").
    #[must_use]
    pub fn finished(&self) -> Vec<&AgentNode> {
        let mut list: Vec<&AgentNode> = self
            .children()
            .into_iter()
            .filter(|n| !is_active(n.delegation.status))
            .collect();
        list.sort_by_key(|n| started_at(n));
        list
    }
}

/// Which footer row has the keyboard focus.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PanelFocus {
    /// The composer has it.
    #[default]
    None,
    /// The `N background tasks` pill.
    Pill,
    /// A panel row: 0 is `main`, then the children in panel order.
    Row(usize),
}

/// The child whose transcript is shown in the main view (opened from the
/// panel, the dialog or the detail view).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewedChild {
    /// The child session.
    pub session: SessionId,
    /// Its delegation.
    pub delegation: DelegationId,
    /// The session the panel lists (the parent).
    pub parent: SessionId,
    /// Agent type, for `Message @<type>…`.
    pub agent_type: String,
    /// The child's title.
    pub description: String,
}

/// Presentation state of the child-agent surfaces. Owner: the conversation
/// screen (panel focus), the tasks and detail screens, and the dispatcher's
/// subagent handlers.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentsUi {
    /// Footer focus.
    pub focus: PanelFocus,
    /// First child row shown in the panel.
    pub scroll: usize,
    /// Selected row of the tasks dialog.
    pub selected: usize,
    /// "Earlier in this session" is expanded in the dialog.
    pub earlier_open: bool,
    /// The delegation shown in the detail view.
    pub detail: Option<DelegationId>,
    /// Selected row of the agent-types overlay.
    pub types_selected: usize,
    /// The child shown in the main view, while it is shown.
    pub viewing: Option<ViewedChild>,
}

/// When a child started: the activity clock, else the delegation's creation.
#[must_use]
pub fn started_at(node: &AgentNode) -> DateTime<Utc> {
    node.activity
        .as_ref()
        .and_then(|a| a.started_at)
        .unwrap_or(node.delegation.created_at)
}

/// The agent type of a child (`general-purpose` when the server names none,
/// the built-in fallback type of the `delegate` tool).
#[must_use]
pub fn agent_type(node: &AgentNode) -> String {
    node.activity
        .as_ref()
        .and_then(|a| a.agent_type.clone())
        .or_else(|| {
            node.delegation
                .assigned_agent_id
                .as_ref()
                .map(ToString::to_string)
        })
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| "agent".to_owned())
}

/// The child's short title: the delegation's description, else the child
/// session's title, else the first line of the task.
#[must_use]
pub fn description(node: &AgentNode) -> String {
    let one_line = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
    node.activity
        .as_ref()
        .and_then(|a| a.description.clone())
        .or_else(|| node.session.as_ref().map(|s| s.title.clone()))
        .filter(|d| !d.trim().is_empty())
        .map_or_else(
            || {
                one_line(
                    node.delegation
                        .task_description
                        .lines()
                        .next()
                        .unwrap_or(""),
                )
            },
            |d| one_line(&d),
        )
}

/// The child's model, when the server names one.
#[must_use]
pub fn model(node: &AgentNode) -> Option<String> {
    node.activity.as_ref().and_then(|a| a.model.clone())
}

/// Tokens the child used so far, when known.
#[must_use]
pub fn tokens(node: &AgentNode) -> Option<u64> {
    node.activity.as_ref().and_then(|a| a.total_tokens)
}

/// How long a child has been working (running) or worked (finished).
#[must_use]
pub fn elapsed(node: &AgentNode, now: DateTime<Utc>) -> Duration {
    let end = if is_active(node.delegation.status) {
        now
    } else {
        node.delegation.completed_at.unwrap_or(now)
    };
    (end - started_at(node)).max(Duration::zero())
}

/// Elapsed time the way Claude Code's panel writes it: `14s`, `58m 25s`,
/// `3h 31m 17s`.
#[must_use]
pub fn clock_label(elapsed: Duration) -> String {
    let seconds = elapsed.num_seconds().max(0);
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3_600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!(
            "{}h {}m {}s",
            seconds / 3_600,
            (seconds % 3_600) / 60,
            seconds % 60
        )
    }
}

/// What a child is doing, as the panel's activity cell says it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChildState {
    /// Working: counters are shown.
    Working,
    /// The child waits for an approval or input (`needs_input`).
    NeedsInput,
    /// The child's own turn ended, but its children still work.
    WaitingOn(u32),
    /// Finished well.
    Done,
    /// Failed or timed out.
    Failed,
    /// Stopped (cancelled).
    Stopped,
}

/// The state of a child row.
#[must_use]
pub fn child_state(node: &AgentNode, descendants: u32) -> ChildState {
    match node.delegation.status {
        DelegationStatus::NeedsInput => ChildState::NeedsInput,
        DelegationStatus::Completed => ChildState::Done,
        DelegationStatus::Failed | DelegationStatus::TimedOut => ChildState::Failed,
        DelegationStatus::Cancelled => ChildState::Stopped,
        DelegationStatus::Pending | DelegationStatus::Running => {
            let session = node.session.as_ref().map(|s| s.status);
            let waiting_for_person = matches!(
                session,
                Some(SessionStatus::WaitingForApproval | SessionStatus::WaitingForInput)
            );
            let idle = matches!(
                session,
                Some(
                    SessionStatus::Created
                        | SessionStatus::Completed
                        | SessionStatus::Interrupted
                        | SessionStatus::Failed
                )
            );
            if waiting_for_person {
                ChildState::NeedsInput
            } else if idle && descendants > 0 {
                ChildState::WaitingOn(descendants)
            } else {
                ChildState::Working
            }
        }
        // A status a newer server added: shown as working, never hidden.
        _ => ChildState::Working,
    }
}

/// True when the panel lists `node` at `now`: working children, failed or
/// stopped ones for [`FAILED_RETENTION_SECS`], and the child being viewed.
/// A successful child leaves at once (Claude Code A25).
#[must_use]
pub fn shown_in_panel(node: &AgentNode, now: DateTime<Utc>, viewing: Option<&ViewedChild>) -> bool {
    let status = node.delegation.status;
    if viewing.is_some_and(|v| v.delegation == node.delegation.id) {
        return true;
    }
    if is_active(status) {
        return true;
    }
    is_unsuccessful(status)
        && node
            .delegation
            .completed_at
            .is_some_and(|at| now - at < Duration::seconds(FAILED_RETENTION_SECS))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use serde_json::json;

    pub(crate) fn node(id: &str, parent: &str, child: &str, status: &str, at: &str) -> AgentNode {
        serde_json::from_value(json!({
            "delegation": {
                "id": id, "parent_session_id": parent, "child_session_id": child,
                "task_description": format!("task {id}"), "status": status, "created_at": at,
            },
            "session": {
                "id": child, "title": format!("Title {id}"), "status": "running",
                "execution_mode": "background", "updated_at": at,
            },
            "activity": {"agent_type": "general-purpose", "started_at": at},
        }))
        .unwrap()
    }

    fn cache(nodes: Vec<AgentNode>) -> SubagentsCache {
        let mut cache = SubagentsCache::default();
        cache.reset(Some("ses_p".parse().unwrap()));
        cache.replace(nodes, false);
        cache
    }

    #[test]
    fn children_are_ordered_by_start_and_nested_ones_count_as_descendants() {
        let c = cache(vec![
            node("dlg_b", "ses_p", "ses_b", "running", "2026-12-01T10:00:05Z"),
            node("dlg_a", "ses_p", "ses_a", "running", "2026-12-01T10:00:01Z"),
            node("dlg_n", "ses_a", "ses_n", "running", "2026-12-01T10:00:09Z"),
            node("dlg_m", "ses_n", "ses_m", "pending", "2026-12-01T10:00:10Z"),
            node(
                "dlg_d",
                "ses_a",
                "ses_d",
                "completed",
                "2026-12-01T10:00:11Z",
            ),
        ]);
        let children = c.children();
        let ids: Vec<&str> = children.iter().map(|n| n.delegation.id.as_str()).collect();
        assert_eq!(ids, ["dlg_a", "dlg_b"]);
        assert_eq!(c.live_descendants(children[0]), 2);
        assert_eq!(c.live_descendants(children[1]), 0);
    }

    #[test]
    fn a_resumed_child_is_one_row_with_its_newest_delegation() {
        let c = cache(vec![
            node(
                "dlg_1",
                "ses_p",
                "ses_a",
                "completed",
                "2026-12-01T10:00:01Z",
            ),
            node("dlg_2", "ses_p", "ses_a", "running", "2026-12-01T10:05:00Z"),
        ]);
        let children = c.children();
        assert_eq!(children.len(), 1);
        assert_eq!(children[0].delegation.id.as_str(), "dlg_2");
    }

    #[test]
    fn labels_follow_claude_code() {
        assert_eq!(clock_label(Duration::seconds(14)), "14s");
        assert_eq!(clock_label(Duration::seconds(58 * 60 + 25)), "58m 25s");
        assert_eq!(
            clock_label(Duration::seconds(3 * 3600 + 31 * 60 + 17)),
            "3h 31m 17s"
        );
    }

    #[test]
    fn failed_children_stay_thirty_seconds_and_finished_ones_leave() {
        let now: DateTime<Utc> = "2026-12-01T10:01:00Z".parse().unwrap();
        let mut failed = node("dlg_f", "ses_p", "ses_f", "failed", "2026-12-01T10:00:00Z");
        failed.delegation.completed_at = Some("2026-12-01T10:00:40Z".parse().unwrap());
        assert!(shown_in_panel(&failed, now, None));
        failed.delegation.completed_at = Some("2026-12-01T10:00:20Z".parse().unwrap());
        assert!(!shown_in_panel(&failed, now, None));
        let mut done = node(
            "dlg_d",
            "ses_p",
            "ses_d",
            "completed",
            "2026-12-01T10:00:00Z",
        );
        done.delegation.completed_at = Some("2026-12-01T10:00:59Z".parse().unwrap());
        assert!(!shown_in_panel(&done, now, None));
        let viewing = ViewedChild {
            session: "ses_d".parse().unwrap(),
            delegation: "dlg_d".parse().unwrap(),
            parent: "ses_p".parse().unwrap(),
            agent_type: "general-purpose".to_owned(),
            description: "d".to_owned(),
        };
        assert!(shown_in_panel(&done, now, Some(&viewing)));
    }

    #[test]
    fn a_child_whose_turn_ended_but_whose_children_work_is_waiting() {
        let mut n = node("dlg_a", "ses_p", "ses_a", "running", "2026-12-01T10:00:00Z");
        n.session.as_mut().unwrap().status = SessionStatus::Completed;
        assert_eq!(child_state(&n, 2), ChildState::WaitingOn(2));
        assert_eq!(child_state(&n, 0), ChildState::Working);
        n.delegation.status = DelegationStatus::NeedsInput;
        assert_eq!(child_state(&n, 2), ChildState::NeedsInput);
    }
}
