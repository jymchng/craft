//! Child agents in the dispatcher: the panel's data and its refresh policy,
//! stopping, viewing, foregrounding and messaging a child.
//!
//! Like the rest of the dispatcher this is pure: handlers check UI-level
//! preconditions and emit requests; the server decides (a refused message
//! or stop comes back as a typed failure).
//!
//! Refresh policy (no polling while nothing shows children):
//!
//! * `agent.list { recursive }` of the panel session when a session is
//!   opened, after every `agent.*` event of the open session (one request in
//!   flight; an event meanwhile asks again when it answers), and every
//!   `refresh_secs` while the panel shows a working child;
//! * `agent.inspect` when the detail view opens and every
//!   [`INSPECT_EVERY_SECS`] while it is open on a working child;
//! * redraws: once per second while a working row's elapsed time is on
//!   screen, and when a failed row's 30 seconds run out. An idle panel
//!   (no working child) costs no redraw at all.

use chrono::{DateTime, Duration, Utc};
use craft_protocol::dto::{DelegationStatus, ExecutionMode};
use craft_protocol::ids::{DelegationId, SessionId};

use super::Cx;
use crate::actions::{
    AppCommand, ClientAction, SubagentCommand, SubagentRead, TuiAction, UiAction,
};
use crate::client::subagents::route_for;
use crate::client::{
    ClientRequest, MessageOutcome, ResponseData, SessionOp, SubagentRequest, SubagentResponse,
};
use crate::events::{FailureKind, TuiFailure};
use crate::navigation::routes;
use crate::screens::conversation::prompt;
use crate::screens::subagents::{self as panel, viewed_child};
use crate::state::subagents::{
    ChildState, FAILED_RETENTION_SECS, INSPECT_EVERY_SECS, PanelFocus, ViewedChild, agent_type,
    description, is_active,
};
use crate::state::{NOT_AVAILABLE, NoticeLevel};

/// `-32601`: the server does not implement the method.
const METHOD_NOT_FOUND: i64 = -32601;

impl Cx<'_> {
    /// The session whose children the panel lists.
    fn panel_session(&self) -> Option<SessionId> {
        panel::panel_session(&self.state.app).cloned()
    }

    /// Asks for `agent.list` of the panel session (or remembers to ask again
    /// when one is in flight).
    fn list_agents(&mut self) {
        let Some(session_id) = self.panel_session() else {
            return;
        };
        if self.state.app.subagents.session.is_none() {
            self.state.app.subagents.reset(Some(session_id.clone()));
        }
        self.state.app.subagents.listed_at = Some(self.state.now);
        let request = ClientRequest::Subagent(SubagentRequest::List { session_id });
        if self.request(request).is_none() {
            self.state.app.subagents.list_again = true;
        }
    }

    /// The reads of the child-agent surfaces.
    pub(super) fn subagent_read(&mut self, read: SubagentRead) {
        match read {
            SubagentRead::List => self.list_agents(),
            SubagentRead::Inspect(delegation_id) => {
                self.state.app.subagents.inspected_at = Some(self.state.now);
                self.request(ClientRequest::Subagent(SubagentRequest::Inspect {
                    delegation_id,
                }));
            }
            SubagentRead::Tasks => {
                if let Some(session_id) = self.open_id() {
                    self.request(ClientRequest::ListProcesses {
                        session_id: session_id.clone(),
                    });
                    self.request(ClientRequest::SessionTree { session_id });
                }
                self.list_agents();
            }
            SubagentRead::Definitions => {
                let session_id = self.open_id();
                self.request(ClientRequest::Subagent(SubagentRequest::Definitions {
                    session_id,
                }));
            }
        }
    }

    /// A delegation by id: the list, else the inspection.
    fn delegation(&self, id: &DelegationId) -> Option<craft_protocol::dto::AgentNode> {
        let cache = &self.state.app.subagents;
        cache
            .node(id)
            .cloned()
            .or_else(|| {
                cache
                    .inspect
                    .as_ref()
                    .filter(|i| &i.agent.delegation.id == id)
                    .map(|i| i.agent.clone())
            })
            .or_else(|| {
                panel::all_children(&self.state.app)
                    .into_iter()
                    .map(|(node, _)| node)
                    .find(|node| &node.delegation.id == id)
            })
    }

    /// Commands on child agents.
    pub(super) fn subagent_command(&mut self, command: SubagentCommand) {
        match command {
            SubagentCommand::ConfirmStop(id) => self.confirm_stop(&id),
            SubagentCommand::Stop(id) => {
                let stopped = &mut self.state.app.subagents.stopped;
                if !stopped.contains(&id) {
                    stopped.push(id.clone());
                    if stopped.len() > crate::state::subagents::MAX_NODES {
                        stopped.remove(0);
                    }
                }
                self.request(ClientRequest::Subagent(SubagentRequest::Cancel {
                    delegation_id: id,
                }));
            }
            SubagentCommand::View(id) => self.view_child(&id),
            SubagentCommand::Foreground(id) => {
                let Some(node) = self.delegation(&id) else {
                    self.notify(NoticeLevel::Info, "That agent is no longer listed");
                    return;
                };
                if !is_active(node.delegation.status) {
                    self.notify(
                        NoticeLevel::Info,
                        "Only a working agent can be moved to the foreground; Enter views it",
                    );
                    return;
                }
                let background = node
                    .session
                    .as_ref()
                    .is_some_and(|s| s.execution_mode == ExecutionMode::Background);
                if let (true, Some(child)) = (background, node.delegation.child_session_id.clone())
                {
                    self.request(ClientRequest::SessionOp {
                        session_id: child,
                        op: SessionOp::SetMode(ExecutionMode::Foreground),
                    });
                }
                self.view_child(&id);
            }
            SubagentCommand::Message(text) => self.message_child(text),
        }
    }

    fn confirm_stop(&mut self, id: &DelegationId) {
        let Some(node) = self.delegation(id) else {
            self.notify(NoticeLevel::Info, "That agent is no longer listed");
            return;
        };
        if !is_active(node.delegation.status) {
            self.notify(
                NoticeLevel::Info,
                format!("\"{}\" already finished", description(&node)),
            );
            return;
        }
        self.push(UiAction::Confirm {
            title: "Stop agent?".to_owned(),
            message: format!(
                "\"{}\" ({}) stops now; its own children stop with it. Its session and \
                 everything it did so far are kept.",
                description(&node),
                agent_type(&node)
            ),
            action: Box::new(TuiAction::App(AppCommand::Subagent(SubagentCommand::Stop(
                id.clone(),
            )))),
        });
    }

    /// Shows the child's transcript in the main view. The panel keeps
    /// listing the parent's children; `main` (or `/back`) returns.
    fn view_child(&mut self, id: &DelegationId) {
        let Some(node) = self.delegation(id) else {
            self.notify(NoticeLevel::Info, "That agent is no longer listed");
            return;
        };
        let Some(child) = node.delegation.child_session_id.clone() else {
            self.notify(
                NoticeLevel::Info,
                "The agent has no session yet; try again in a moment",
            );
            return;
        };
        let parent = self
            .panel_session()
            .unwrap_or_else(|| node.delegation.parent_session_id.clone());
        let from_child = viewed_child(&self.state.app, &self.state.ui).is_some();
        self.state.ui.subagents.viewing = Some(ViewedChild {
            session: child.clone(),
            delegation: id.clone(),
            parent,
            agent_type: agent_type(&node),
            description: description(&node),
        });
        self.state.ui.subagents.focus = PanelFocus::None;
        if self.state.session_id() == Some(&child) {
            self.state.ui.navigation.go(routes::CONVERSATION.into());
        } else if from_child {
            // From one child to a sibling: `/back` still returns to the
            // parent, not to the sibling.
            self.open_session(child);
            self.state.ui.navigation.go(routes::CONVERSATION.into());
        } else {
            self.push(ClientAction::OpenChild(child));
        }
    }

    /// True while the open session is a child viewed from the panel: the
    /// composer then messages that child.
    pub(super) fn viewing_child(&self) -> bool {
        viewed_child(&self.state.app, &self.state.ui).is_some()
    }

    /// Sends `text` to the viewed child by the route its state allows.
    fn message_child(&mut self, text: String) {
        let Some(viewed) = viewed_child(&self.state.app, &self.state.ui).cloned() else {
            self.push(AppCommand::SendMessage(text));
            return;
        };
        let node = self.delegation(&viewed.delegation).or_else(|| {
            self.state
                .app
                .subagents
                .node_of_child(&viewed.session)
                .cloned()
        });
        let running = self
            .state
            .view()
            .and_then(|v| v.running_turn())
            .map(|t| t.id.clone());
        let status = node.as_ref().map_or_else(
            || {
                if running.is_some() {
                    DelegationStatus::Running
                } else {
                    DelegationStatus::Completed
                }
            },
            |n| n.delegation.status,
        );
        let stopped_here = self
            .state
            .app
            .subagents
            .stopped
            .contains(&viewed.delegation);
        let route = if stopped_here {
            None
        } else {
            route_for(status, running)
        };
        let Some(route) = route else {
            if self.state.ui.conversation.composer.is_empty() {
                self.state.ui.conversation.composer.set_text(&text);
            }
            self.notify(
                NoticeLevel::Warn,
                format!(
                    "@{} was stopped and does not take messages; delegate a new task instead \
                     (your text was kept)",
                    viewed.agent_type
                ),
            );
            return;
        };
        let key = self.state.client.mint_key();
        let request = ClientRequest::Subagent(SubagentRequest::Message {
            parent_session_id: viewed.parent.clone(),
            child_session_id: viewed.session.clone(),
            delegation_id: viewed.delegation.clone(),
            route,
            key,
            text: text.clone(),
        });
        if self.request(request).is_none() {
            self.state.ui.conversation.composer.set_text(&text);
            self.notify(
                NoticeLevel::Error,
                "Too many requests are pending; try again",
            );
        }
    }

    /// Down on an empty composer: the footer pill takes the focus (Claude
    /// Code B9). Returns whether it did.
    pub(super) fn focus_footer(&mut self) -> bool {
        let state = &*self.state;
        if !self.on_conversation()
            || state.ui.overlays.dialog.is_some()
            || !state.ui.conversation.composer.is_empty()
        {
            return false;
        }
        let (pill, _) = footer(state);
        if pill == 0 {
            return false;
        }
        self.state.ui.subagents.focus = PanelFocus::Pill;
        true
    }

    /// Wall-clock tick: polls what is shown and says whether the screen
    /// changed (a working row's elapsed time, a failed row leaving).
    pub(super) fn subagents_tick(&mut self, before: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        let second = before.timestamp() != now.timestamp();
        let route = self.state.ui.navigation.current().as_str().to_owned();
        let mut redraw = false;
        let (_, panel_rows) = footer(self.state);
        if self.on_conversation() && panel_rows > 0 {
            let rows = panel::children(&self.state.app, &self.state.ui.subagents, now);
            let working = rows.iter().any(|r| r.state == ChildState::Working);
            redraw |= second && working;
            // A failed or stopped row leaves when its 30 seconds are up.
            redraw |= rows.iter().any(|r| {
                r.node.delegation.completed_at.is_some_and(|at| {
                    let gone = at + Duration::seconds(FAILED_RETENTION_SECS);
                    before < gone && now >= gone
                })
            });
            let active = rows.iter().any(|r| is_active(r.node.delegation.status));
            let interval = Duration::seconds(self.state.ui.prefs.refresh_secs.max(1));
            let due = self
                .state
                .app
                .subagents
                .listed_at
                .is_none_or(|at| now - at >= interval);
            if active && due {
                self.list_agents();
            }
        }
        if route == routes::AGENT_DETAIL
            && let Some(id) = self.state.ui.subagents.detail.clone()
        {
            let active = self
                .delegation(&id)
                .is_some_and(|n| is_active(n.delegation.status));
            redraw |= second && active;
            let due = self
                .state
                .app
                .subagents
                .inspected_at
                .is_none_or(|at| now - at >= Duration::seconds(INSPECT_EVERY_SECS));
            if active && due {
                self.subagent_read(SubagentRead::Inspect(id));
            }
        }
        redraw
    }

    /// The footer focus exists only while the footer is shown.
    pub(super) fn settle_subagents(&mut self) {
        let focus = self.state.ui.subagents.focus;
        if focus == PanelFocus::None {
            return;
        }
        let (pill, panel_rows) = footer(self.state);
        // A confirmation over the footer keeps its focus; an approval
        // prompt hides the footer (no pill).
        let shown = self.on_conversation() && pill > 0;
        let rows = panel::children(&self.state.app, &self.state.ui.subagents, self.state.now).len();
        self.state.ui.subagents.focus = match focus {
            _ if !shown => PanelFocus::None,
            PanelFocus::Row(_) if panel_rows == 0 => PanelFocus::Pill,
            PanelFocus::Row(index) => PanelFocus::Row(index.min(rows)),
            other => other,
        };
    }
}

/// The footer rows `(pill, panel)` of the conversation right now.
fn footer(state: &crate::state::AppState) -> (u16, u16) {
    let (width, height) = state.ui.terminal.size;
    let notices = crate::layouts::notice_lines(state, usize::from(width)).len();
    let body = crate::layouts::shell(
        ratatui::layout::Rect::new(0, 0, width, height),
        u16::try_from(notices).unwrap_or(0),
    )
    .body
    .height;
    let prompting = prompt::current(state).is_some();
    panel::footer_rows(&state.app, &state.ui, state.now, body, prompting)
}

/// A session event was applied: an `agent.*` event changes the panel.
pub(super) fn after_event(cx: &mut Cx<'_>, event_type: &str, live: bool) {
    if live && event_type.starts_with("agent.") {
        cx.list_agents();
    }
}

/// A session was opened. Entering a child from the panel keeps the parent's
/// panel; returning to the parent ends the child view; any other session
/// starts a fresh panel.
pub(super) fn session_changed(cx: &mut Cx<'_>, session: &SessionId) {
    let ui = &mut cx.state.ui.subagents;
    ui.focus = PanelFocus::None;
    match ui.viewing.clone() {
        Some(viewing) if &viewing.session == session => {
            cx.list_agents();
            return;
        }
        Some(viewing) if &viewing.parent == session => ui.viewing = None,
        Some(_) => ui.viewing = None,
        None => {}
    }
    if cx.state.app.subagents.session.as_ref() != Some(session) {
        cx.state.app.subagents.reset(Some(session.clone()));
        let ui = &mut cx.state.ui.subagents;
        ui.scroll = 0;
        ui.selected = 0;
        ui.detail = None;
        ui.earlier_open = false;
    }
    cx.list_agents();
}

/// Reduces a successful child-agent answer. Returns the pair when it is not
/// one.
pub(super) fn on_success(
    cx: &mut Cx<'_>,
    request: ClientRequest,
    data: ResponseData,
) -> Option<(ClientRequest, ResponseData)> {
    let (request, response) = match (request, data) {
        (ClientRequest::Subagent(request), ResponseData::Subagent(response)) => (request, response),
        other => return Some(other),
    };
    match (request, response) {
        (SubagentRequest::List { session_id }, SubagentResponse::Listed { nodes, truncated }) => {
            let cache = &mut cx.state.app.subagents;
            if cache.session.as_ref() == Some(&session_id) {
                let same = cache.loaded && cache.nodes == nodes && cache.truncated == truncated;
                if same {
                    cx.unchanged = true;
                } else {
                    cache.replace(nodes, truncated);
                }
                refresh_viewing(cx);
            }
            if std::mem::take(&mut cx.state.app.subagents.list_again) {
                cx.list_agents();
            }
        }
        (SubagentRequest::Inspect { delegation_id }, SubagentResponse::Inspected(result)) => {
            if cx.state.ui.subagents.detail.as_ref() == Some(&delegation_id) {
                let cache = &mut cx.state.app.subagents;
                if cache.node(&delegation_id).is_some() {
                    cache.upsert(result.agent.clone());
                }
                cache.inspect = Some(*result);
                cache.revision = cache.revision.wrapping_add(1);
            }
        }
        (SubagentRequest::Definitions { .. }, SubagentResponse::Definitions(result)) => {
            let cache = &mut cx.state.app.subagents;
            if cache.definitions.as_ref() == Some(&*result) {
                cx.unchanged = true;
            } else {
                cache.definitions = Some(*result);
                cache.definitions_error = None;
                cache.revision = cache.revision.wrapping_add(1);
            }
        }
        (SubagentRequest::Cancel { .. }, SubagentResponse::Cancelled(node)) => {
            let text = format!("Stopped \"{}\"", description(&node));
            cx.state.app.subagents.upsert(*node);
            cx.notify(NoticeLevel::Info, text);
            cx.list_agents();
        }
        (SubagentRequest::Message { delegation_id, .. }, SubagentResponse::Messaged(outcome)) => {
            let who = cx
                .state
                .ui
                .subagents
                .viewing
                .as_ref()
                .map_or_else(|| "agent".to_owned(), |v| v.agent_type.clone());
            match outcome {
                MessageOutcome::Queued => cx.notify(
                    NoticeLevel::Info,
                    format!("Message queued for delivery to @{who} at its next tool round"),
                ),
                MessageOutcome::Resumed(node) => {
                    if let Some(viewing) = cx.state.ui.subagents.viewing.as_mut()
                        && viewing.delegation == delegation_id
                    {
                        viewing.delegation = node.delegation.id.clone();
                    }
                    cx.state.app.subagents.upsert(*node);
                    cx.notify(NoticeLevel::Info, format!("Resuming agent @{who}"));
                }
            }
            cx.list_agents();
        }
        (request, _) => cx.notify(
            NoticeLevel::Error,
            format!("internal error: unexpected response to {}", request.label()),
        ),
    }
    None
}

/// Keeps the viewed child's type and title current.
fn refresh_viewing(cx: &mut Cx<'_>) {
    let Some(viewing) = cx.state.ui.subagents.viewing.clone() else {
        return;
    };
    let node = cx
        .state
        .app
        .subagents
        .node(&viewing.delegation)
        .or_else(|| cx.state.app.subagents.node_of_child(&viewing.session))
        .cloned();
    if let (Some(node), Some(slot)) = (node, cx.state.ui.subagents.viewing.as_mut()) {
        slot.agent_type = agent_type(&node);
        slot.description = description(&node);
        slot.delegation = node.delegation.id;
    }
}

fn missing(failure: &TuiFailure) -> bool {
    failure.rpc_code == Some(METHOD_NOT_FOUND)
        || (failure.is_unsupported() && failure.rpc_code.is_none())
}

/// Reduces a failed child-agent request. Returns whether "retry" may repeat
/// it.
pub(super) fn on_failure(
    cx: &mut Cx<'_>,
    request: &SubagentRequest,
    failure: &TuiFailure,
    level: NoticeLevel,
    message: String,
) -> bool {
    let now = cx.state.now;
    match request {
        SubagentRequest::List { session_id } => {
            // The panel falls back to the event stream's delegations; the
            // log keeps the reason.
            if cx.state.app.subagents.session.as_ref() == Some(session_id) {
                let reason = if missing(failure) {
                    format!("listing child agents is {NOT_AVAILABLE} (agent.list)")
                } else {
                    failure.message.clone()
                };
                cx.state.app.subagents.list_error = Some(reason);
            }
            cx.state.ui.notifications.log_only(level, message, now);
            cx.state.app.subagents.list_again = false;
            false
        }
        SubagentRequest::Inspect { .. } => {
            cx.state.ui.notifications.log_only(level, message, now);
            false
        }
        SubagentRequest::Definitions { .. } => {
            // `/agents` falls back to the built-in types; the log keeps why.
            let reason = if missing(failure) {
                format!("listing agent definitions is {NOT_AVAILABLE} (agent.definitions.list)")
            } else {
                failure.message.clone()
            };
            let cache = &mut cx.state.app.subagents;
            cache.definitions_error = Some(reason);
            cache.revision = cache.revision.wrapping_add(1);
            cx.state.ui.notifications.log_only(level, message, now);
            false
        }
        SubagentRequest::Cancel { delegation_id } => {
            cx.state
                .app
                .subagents
                .stopped
                .retain(|id| id != delegation_id);
            let text = if failure.kind == FailureKind::Conflict {
                "The agent already finished".to_owned()
            } else if missing(failure) {
                format!("Stopping an agent is {NOT_AVAILABLE} (agent.cancel)")
            } else {
                format!("Agent not stopped: {}", failure.message)
            };
            cx.notify(NoticeLevel::Warn, text);
            cx.list_agents();
            failure.is_retryable()
        }
        SubagentRequest::Message { text, .. } => {
            let composer = &mut cx.state.ui.conversation.composer;
            if composer.is_empty() {
                composer.set_text(text);
            }
            let reason = if failure.kind == FailureKind::Conflict {
                "the agent is busy with another delegation; wait for it to finish".to_owned()
            } else if missing(failure) {
                format!("messaging an agent is {NOT_AVAILABLE}")
            } else {
                failure.message.clone()
            };
            cx.notify(
                level,
                format!("Message not delivered: {reason}. Your text was kept"),
            );
            cx.list_agents();
            false
        }
    }
}

#[cfg(test)]
mod tests;
