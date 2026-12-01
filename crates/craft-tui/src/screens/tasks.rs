//! Background work of the open session: managed processes and child agents
//! (PRD 07 §7, §10).
//!
//! Two lists, switched with Tab:
//!
//! * **Processes** from `process.list`, kept current by `process.*` events:
//!   command, status, exit code.
//! * **Agents**: the session tree from `session.tree` (children and their
//!   children) merged with the delegations seen in the event stream. Enter
//!   opens the selected child session; `/back` returns to the parent with
//!   its composer and scroll position intact.
//!
//! Owns `UiState::tasks`. It never stops or signals anything: it only reads
//! and navigates.

use craft_protocol::dto::{DelegationStatus, ProcessStatus, SessionTreeNode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{ClientAction, NavAction, TuiAction, UiAction};
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::{AppState, ApplicationCache, TasksTab, UiState};

/// The tasks overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct TasksScreen;

/// One row of the agents list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentRow {
    /// Nesting depth below the open session.
    pub depth: usize,
    /// What the agent was asked to do, or the session title.
    pub label: String,
    /// Status as words.
    pub status: String,
    /// It is still working.
    pub active: bool,
    /// The child session, when one exists.
    pub session: Option<String>,
}

fn tree_rows(node: &SessionTreeNode, depth: usize, out: &mut Vec<AgentRow>) {
    for child in &node.children {
        let delegation = child.delegation.as_ref();
        let status = delegation.map_or_else(
            || child.session.status.as_str().replace('_', " "),
            |d| d.status.as_str().replace('_', " "),
        );
        out.push(AgentRow {
            depth,
            label: delegation.map_or_else(
                || child.session.title.clone(),
                |d| d.task_description.clone(),
            ),
            status,
            active: delegation.is_some_and(|d| {
                matches!(
                    d.status,
                    DelegationStatus::Pending | DelegationStatus::Running
                )
            }),
            session: Some(child.session.id.to_string()),
        });
        if out.len() < 500 {
            tree_rows(child, depth + 1, out);
        }
    }
    if node.has_more_children {
        out.push(AgentRow {
            depth,
            label: "more children exist than the server listed".to_owned(),
            status: String::new(),
            active: false,
            session: None,
        });
    }
}

/// The agents of the open session: the session tree when it was loaded,
/// plus delegations the event stream reported that the tree does not list.
#[must_use]
pub fn agent_rows(app: &ApplicationCache) -> Vec<AgentRow> {
    let mut rows = Vec::new();
    if let Some(tree) = &app.tree {
        tree_rows(tree, 0, &mut rows);
    }
    if let Some(view) = &app.open {
        for agent in &view.agents {
            let child = agent.child_session_id.as_ref().map(ToString::to_string);
            let listed = child
                .as_ref()
                .is_some_and(|id| rows.iter().any(|row| row.session.as_ref() == Some(id)));
            if !listed {
                rows.push(AgentRow {
                    depth: 0,
                    label: agent.task_description.clone(),
                    status: agent.status.as_str().replace('_', " "),
                    active: matches!(
                        agent.status,
                        DelegationStatus::Pending | DelegationStatus::Running
                    ),
                    session: child,
                });
            }
        }
    }
    rows
}

fn process_count(app: &ApplicationCache) -> usize {
    app.open.as_ref().map_or(0, |view| view.processes.len())
}

impl Screen for TasksScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::EXECUTIONS,
            "Tasks",
            "processes and child agents of the open session",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::Client(ClientAction::LoadTasks)]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let tasks = &mut ui.tasks;
        let agents = agent_rows(ctx.app);
        let len = match tasks.tab {
            TasksTab::Processes => process_count(ctx.app),
            TasksTab::Agents => agents.len(),
        };
        tasks.selected = tasks.selected.min(len.saturating_sub(1));
        let page = isize::try_from(ctx.page.max(3) - 2).unwrap_or(isize::MAX);
        match action {
            UiAction::Screen(name) if name == "processes" => {
                tasks.tab = TasksTab::Processes;
                tasks.selected = 0;
            }
            UiAction::Screen(name) if name == "agents" => {
                tasks.tab = TasksTab::Agents;
                tasks.selected = 0;
            }
            UiAction::NextTab | UiAction::PrevTab => {
                tasks.tab = match tasks.tab {
                    TasksTab::Processes => TasksTab::Agents,
                    TasksTab::Agents => TasksTab::Processes,
                };
                tasks.selected = 0;
            }
            UiAction::Move(delta) => tasks.selected = move_selection(tasks.selected, *delta, len),
            UiAction::Page(pages) => {
                tasks.selected = move_selection(tasks.selected, pages.saturating_mul(page), len);
            }
            UiAction::First => tasks.selected = 0,
            UiAction::Last => tasks.selected = len.saturating_sub(1),
            UiAction::Activate if tasks.tab == TasksTab::Agents => {
                let target = agents
                    .get(tasks.selected)
                    .and_then(|row| row.session.as_ref())
                    .and_then(|id| id.parse().ok());
                if let Some(session) = target {
                    return vec![TuiAction::Client(ClientAction::OpenChild(session))];
                }
            }
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let state = ctx.state;
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let width = usize::from(area.width);
        let tasks = &state.ui.tasks;
        let agents = agent_rows(&state.app);
        let processes = state
            .view()
            .map(|view| view.processes.as_slice())
            .unwrap_or(&[]);
        let tab = |label: String, active: bool| {
            Span::styled(
                format!(" {label} "),
                if active { theme.selection } else { theme.dim },
            )
        };
        let tabs = Line::from(rich::truncate(
            vec![
                tab(
                    format!("Processes ({})", processes.len()),
                    tasks.tab == TasksTab::Processes,
                ),
                Span::raw(" "),
                tab(
                    format!("Agents ({})", agents.len()),
                    tasks.tab == TasksTab::Agents,
                ),
                Span::styled(
                    "   Tab switches, Enter opens a child, Esc closes",
                    theme.dim,
                ),
            ],
            width,
            glyphs.ellipsis,
        ));
        frame.render_widget(Paragraph::new(tabs), Rect { height: 1, ..area });
        if area.height < 2 {
            return;
        }
        let list = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
        let rows: Vec<String> = match tasks.tab {
            TasksTab::Processes => processes
                .iter()
                .map(|process| {
                    let mut command = process.command.clone();
                    for argument in &process.arguments {
                        command.push(' ');
                        command.push_str(argument);
                    }
                    let mark = match process.status {
                        ProcessStatus::Starting | ProcessStatus::Running => glyphs.running,
                        ProcessStatus::Exited if process.exit_code == Some(0) => glyphs.dot,
                        ProcessStatus::Exited | ProcessStatus::Failed => glyphs.failed,
                        _ => glyphs.cancelled,
                    };
                    let exit = process
                        .exit_code
                        .map(|code| format!(", exit {code}"))
                        .unwrap_or_default();
                    format!("{mark} {command}  [{}{exit}]", process.status)
                })
                .collect(),
            TasksTab::Agents => agents
                .iter()
                .map(|agent| {
                    let mark = if agent.active {
                        glyphs.running
                    } else {
                        glyphs.dot
                    };
                    let indent = "  ".repeat(agent.depth.min(8));
                    let branch = if agent.depth > 0 { glyphs.branch } else { "" };
                    let session = agent
                        .session
                        .as_ref()
                        .map(|id| format!("  {id}"))
                        .unwrap_or_default();
                    format!(
                        "{indent}{branch}{mark} {}  [{}]{session}",
                        agent.label.split_whitespace().collect::<Vec<_>>().join(" "),
                        agent.status
                    )
                })
                .collect(),
        };
        if rows.is_empty() {
            let message = match tasks.tab {
                TasksTab::Processes => "No managed processes in this session.",
                TasksTab::Agents => "This session has not delegated work to child agents.",
            };
            widgets::empty_state(frame, list, message, theme);
            return;
        }
        let selected = tasks.selected.min(rows.len() - 1);
        widgets::list(frame, list, &rows, selected, theme, glyphs);
    }
}
