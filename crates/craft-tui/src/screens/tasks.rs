//! The background-tasks dialog of the open session (`/tasks`, Ctrl+T, or
//! Enter on the footer pill), Claude Code's `Background` dialog (B10, B11):
//!
//! ```text
//!  3 background tasks
//!  Shells
//!  ❯ ● cargo watch                       running · main
//!  Background agents
//!    ● Research the parser               running · sonnet-5.5
//!    ▲ Fix the flaky test                needs input · general-purpose
//!  ▸ Earlier in this session (4)
//!
//!  ↑/↓ to select · Enter to view · x to stop · f to foreground · Esc to close
//! ```
//!
//! * **Shells**: managed processes of the session (`process.list`, kept
//!   current by `process.*` events). Read-only here: stopping a process and
//!   its output are not wired yet (`process.stop`, `process.logs`).
//! * **Background agents**: working children of the session, in spawn order
//!   (`agent.list`, falling back to the session tree and the event stream).
//!   Enter opens the agent detail view, `x` stops (after a confirmation,
//!   `agent.cancel`), `f` moves a background child to the foreground.
//! * **Earlier in this session (N)**: finished children, collapsed; Enter
//!   on the header expands it, Enter on a row opens its detail view.
//!
//! Owns `UiState::subagents.selected` and `earlier_open`.

use chrono::{DateTime, Utc};
use craft_protocol::dto::{AgentNode, DelegationStatus, Process, ProcessStatus, SessionTreeNode};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{
    AppCommand, ClientAction, NavAction, SubagentCommand, SubagentRead, TuiAction, UiAction,
};
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::screens::subagents::{all_children, background_tasks};
use crate::state::subagents::{agent_type, description, is_active, model, started_at};
use crate::state::{AppState, ApplicationCache, NoticeLevel, UiState};

/// Width at which row titles are cut (Claude Code cuts at 50 columns).
pub const TITLE_WIDTH: usize = 50;

/// The tasks overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct TasksScreen;

/// One row of the dialog.
#[derive(Debug, Clone, PartialEq)]
pub enum TaskRow {
    /// A group title (not selectable).
    Group(&'static str),
    /// A managed process.
    Shell(Process),
    /// A working child agent.
    Agent(AgentNode),
    /// The collapsed or expanded "Earlier in this session (N)" header.
    Earlier(usize),
    /// A finished child agent under "Earlier".
    Finished(AgentNode),
    /// Children the server did not list (from the session tree).
    More,
}

impl TaskRow {
    /// Rows the selection can rest on.
    #[must_use]
    pub const fn selectable(&self) -> bool {
        !matches!(self, Self::Group(_) | Self::More)
    }
}

fn is_running_process(process: &Process) -> bool {
    matches!(
        process.status,
        ProcessStatus::Starting | ProcessStatus::Running
    )
}

/// Children from the session tree that `agent.list` did not report (a
/// server without `agent.list`, or before it answered).
fn tree_children(tree: &SessionTreeNode, known: &[(AgentNode, u32)]) -> Vec<AgentNode> {
    tree.children
        .iter()
        .filter_map(|child| {
            let delegation = child.delegation.clone()?;
            let listed = known.iter().any(|(n, _)| n.delegation.id == delegation.id);
            (!listed).then(|| AgentNode {
                delegation,
                session: Some(child.session.clone()),
                activity: None,
            })
        })
        .collect()
}

/// The rows of the dialog, top to bottom.
#[must_use]
pub fn rows(app: &ApplicationCache, earlier_open: bool) -> Vec<TaskRow> {
    let mut rows = Vec::new();
    let processes: Vec<Process> = app
        .open
        .as_ref()
        .map(|view| view.processes.clone())
        .unwrap_or_default();
    let mut children = all_children(app);
    if let Some(tree) = &app.tree {
        for node in tree_children(tree, &children) {
            children.push((node, 0));
        }
        children.sort_by_key(|(node, _)| started_at(node));
    }
    let (working, finished): (Vec<AgentNode>, Vec<AgentNode>) = children
        .into_iter()
        .map(|(node, _)| node)
        .partition(|node| is_active(node.delegation.status));
    // Running shells first; finished ones only while they are the newest
    // news (no separate history for processes).
    if !processes.is_empty() {
        rows.push(TaskRow::Group("Shells"));
        let mut list = processes;
        list.sort_by_key(|p| !is_running_process(p));
        rows.extend(list.into_iter().map(TaskRow::Shell));
    }
    if !working.is_empty() {
        rows.push(TaskRow::Group("Background agents"));
        rows.extend(working.into_iter().map(TaskRow::Agent));
    }
    if !finished.is_empty() {
        rows.push(TaskRow::Earlier(finished.len()));
        if earlier_open {
            rows.extend(finished.into_iter().map(TaskRow::Finished));
        }
    }
    if app.tree.as_ref().is_some_and(|t| t.has_more_children) || app.subagents.truncated {
        rows.push(TaskRow::More);
    }
    rows
}

fn selectable(rows: &[TaskRow]) -> Vec<usize> {
    rows.iter()
        .enumerate()
        .filter(|(_, row)| row.selectable())
        .map(|(index, _)| index)
        .collect()
}

/// A relative age: `12s ago`, `3m ago`, `15h ago`, `2d ago`.
#[must_use]
pub fn age_label(from: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let seconds = (now - from).num_seconds().max(0);
    if seconds < 60 {
        format!("{seconds}s ago")
    } else if seconds < 3_600 {
        format!("{}m ago", seconds / 60)
    } else if seconds < 86_400 {
        format!("{}h ago", seconds / 3_600)
    } else {
        format!("{}d ago", seconds / 86_400)
    }
}

fn agent_state(node: &AgentNode) -> &'static str {
    match node.delegation.status {
        DelegationStatus::Pending => "pending",
        DelegationStatus::NeedsInput => "needs input",
        DelegationStatus::Completed => "finished",
        DelegationStatus::Failed => "failed",
        DelegationStatus::TimedOut => "timed out",
        DelegationStatus::Cancelled => "stopped",
        _ => "running",
    }
}

fn command(command: SubagentCommand) -> Vec<TuiAction> {
    vec![TuiAction::App(AppCommand::Subagent(command))]
}

fn open_detail(ui: &mut UiState, node: &AgentNode) -> Vec<TuiAction> {
    ui.subagents.detail = Some(node.delegation.id.clone());
    vec![TuiAction::navigate(routes::AGENT_DETAIL)]
}

impl Screen for TasksScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::EXECUTIONS,
            "Background tasks",
            "shells and child agents of the open session",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::Client(ClientAction::Subagents(
            SubagentRead::Tasks,
        ))]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let list = rows(ctx.app, ui.subagents.earlier_open);
        let stops = selectable(&list);
        let len = stops.len();
        let at = ui.subagents.selected.min(len.saturating_sub(1));
        ui.subagents.selected = at;
        let current = stops.get(at).and_then(|index| list.get(*index)).cloned();
        let page = isize::try_from(ctx.page.max(3) - 2).unwrap_or(isize::MAX);
        match action {
            UiAction::Move(delta) => ui.subagents.selected = move_selection(at, *delta, len),
            UiAction::Page(pages) => {
                ui.subagents.selected = move_selection(at, pages.saturating_mul(page), len);
            }
            UiAction::First => ui.subagents.selected = 0,
            UiAction::Last => ui.subagents.selected = len.saturating_sub(1),
            // Compatibility with the earlier two-tab overlay: both names
            // land on the dialog's first row of that kind.
            UiAction::Screen(name) if name == "processes" || name == "agents" => {
                let wanted = |row: &TaskRow| match row {
                    TaskRow::Shell(_) => name == "processes",
                    TaskRow::Agent(_) | TaskRow::Earlier(_) => name == "agents",
                    _ => false,
                };
                if let Some(position) = stops.iter().position(|i| wanted(&list[*i])) {
                    ui.subagents.selected = position;
                }
            }
            UiAction::Activate | UiAction::Screen(_) => {
                let name = match action {
                    UiAction::Screen(name) => name.as_str(),
                    _ => "subagents:open",
                };
                return match (name, current) {
                    ("subagents:open", Some(TaskRow::Agent(node) | TaskRow::Finished(node))) => {
                        open_detail(ui, &node)
                    }
                    ("subagents:open", Some(TaskRow::Earlier(_))) => {
                        ui.subagents.earlier_open = !ui.subagents.earlier_open;
                        Vec::new()
                    }
                    ("subagents:open" | "subagents:stop", Some(TaskRow::Shell(_))) => {
                        vec![TuiAction::notify(
                            NoticeLevel::Info,
                            "Process output and stopping a process are not available here yet \
                             (process.logs, process.stop)",
                        )]
                    }
                    ("subagents:stop", Some(TaskRow::Agent(node))) => {
                        command(SubagentCommand::ConfirmStop(node.delegation.id))
                    }
                    ("subagents:foreground", Some(TaskRow::Agent(node))) => {
                        command(SubagentCommand::Foreground(node.delegation.id))
                    }
                    ("subagents:back", _) => vec![TuiAction::Navigation(NavAction::Back)],
                    _ => Vec::new(),
                };
            }
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    #[allow(clippy::too_many_lines)]
    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let state = ctx.state;
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let width = usize::from(area.width);
        let ui = &state.ui.subagents;
        let list = rows(&state.app, ui.earlier_open);
        let stops = selectable(&list);
        let selected_row = stops.get(ui.selected.min(stops.len().saturating_sub(1)));
        let total = background_tasks(&state.app);
        let mut header = vec![Line::styled(
            format!(
                "{total} background {}",
                if total == 1 { "task" } else { "tasks" }
            ),
            theme.dim,
        )];
        let current = selected_row.and_then(|i| list.get(*i));
        let hint = match current {
            Some(TaskRow::Agent(_)) => {
                "↑/↓ to select · Enter to view · x to stop · f to foreground · Esc to close"
            }
            Some(TaskRow::Earlier(_)) => "↑/↓ to select · Enter to expand · Esc to close",
            _ => "↑/↓ to select · Enter to view · Esc to close",
        };
        if list.is_empty() {
            header.push(Line::default());
            frame.render_widget(Paragraph::new(header), Rect { height: 1, ..area });
            let body = Rect {
                y: area.y + 1,
                height: area.height.saturating_sub(1),
                ..area
            };
            widgets::empty_state(
                frame,
                body,
                "No background tasks: no shells, no child agents.",
                theme,
            );
            return;
        }
        let title_width = TITLE_WIDTH.min(width.saturating_sub(24).max(10));
        let row_line =
            |selected: bool, mark: (&str, ratatui::style::Style), title: String, tail: String| {
                let pointer = if selected {
                    Span::styled(format!("{} ", glyphs.pointer), theme.accent)
                } else {
                    Span::raw("  ")
                };
                let style = if selected {
                    theme.selection
                } else {
                    theme.base
                };
                let mut cell = rich::truncate(
                    vec![Span::styled(rich::clean(&title, 1), style)],
                    title_width,
                    glyphs.ellipsis,
                );
                rich::pad(&mut cell, title_width, theme.base);
                let mut spans = vec![pointer, Span::styled(format!("{} ", mark.0), mark.1)];
                spans.extend(cell);
                spans.push(Span::styled(format!("  {tail}"), theme.dim));
                Line::from(rich::truncate(spans, width, glyphs.ellipsis))
            };
        let mut body: Vec<Line<'static>> = Vec::new();
        let mut selected_line = 0usize;
        for (index, row) in list.iter().enumerate() {
            let selected = selected_row == Some(&index);
            if selected {
                selected_line = body.len();
            }
            match row {
                TaskRow::Group(title) => body.push(Line::from(vec![Span::styled(
                    (*title).to_owned(),
                    theme.accent.add_modifier(Modifier::BOLD),
                )])),
                TaskRow::Shell(process) => {
                    let mut command = process.command.clone();
                    for argument in &process.arguments {
                        command.push(' ');
                        command.push_str(argument);
                    }
                    let (mark, state_words) = match process.status {
                        ProcessStatus::Starting | ProcessStatus::Running => {
                            ((glyphs.dot, theme.ok), "running".to_owned())
                        }
                        ProcessStatus::Exited if process.exit_code == Some(0) => {
                            ((glyphs.dot, theme.dim), "exit 0".to_owned())
                        }
                        ProcessStatus::Exited | ProcessStatus::Failed => (
                            (glyphs.failed, theme.error),
                            process
                                .exit_code
                                .map_or_else(|| "failed".to_owned(), |c| format!("exit {c}")),
                        ),
                        other => ((glyphs.cancelled, theme.warn), other.to_string()),
                    };
                    body.push(row_line(
                        selected,
                        mark,
                        command,
                        format!("{state_words} · main"),
                    ));
                }
                TaskRow::Agent(node) => {
                    let mark = match node.delegation.status {
                        DelegationStatus::NeedsInput => (glyphs.waiting, theme.warn),
                        _ => (glyphs.dot, theme.ok),
                    };
                    let who = model(node).unwrap_or_else(|| agent_type(node));
                    body.push(row_line(
                        selected,
                        mark,
                        description(node),
                        format!("{} · {who}", agent_state(node)),
                    ));
                }
                TaskRow::Earlier(count) => {
                    let arrow = if ui.earlier_open { glyphs.down } else { "▸" };
                    let style = if selected {
                        theme.selection
                    } else {
                        theme.base
                    };
                    let pointer = if selected {
                        Span::styled(format!("{} ", glyphs.pointer), theme.accent)
                    } else {
                        Span::raw("  ")
                    };
                    body.push(Line::from(vec![
                        pointer,
                        Span::styled(format!("{arrow} Earlier in this session ({count})"), style),
                    ]));
                }
                TaskRow::Finished(node) => {
                    let mark = match node.delegation.status {
                        DelegationStatus::Completed => (glyphs.check, theme.dim),
                        DelegationStatus::Cancelled => (glyphs.cancelled, theme.dim),
                        _ => (glyphs.failed, theme.dim),
                    };
                    body.push(row_line(
                        selected,
                        mark,
                        description(node),
                        format!(
                            "{} · {} · started {}",
                            agent_state(node),
                            agent_type(node),
                            age_label(started_at(node), state.now)
                        ),
                    ));
                }
                TaskRow::More => body.push(Line::styled(
                    "  more children exist than the server listed",
                    theme.dim,
                )),
            }
        }
        // Header (count), the list (scrolled to keep the selection), footer.
        let rows_available = usize::from(area.height).saturating_sub(header.len() + 2);
        let start = widgets::window_start(selected_line, body.len(), rows_available.max(1));
        let mut lines = header;
        if start > 0 {
            lines.push(Line::styled(
                format!("  {} {start} more", glyphs.up),
                theme.dim,
            ));
        } else {
            lines.push(Line::default());
        }
        let end = (start + rows_available).min(body.len());
        let hidden_below = body.len() - end;
        lines.extend(body.into_iter().skip(start).take(end - start));
        if hidden_below > 0 {
            lines.push(Line::styled(
                format!("  {} {hidden_below} more", glyphs.down),
                theme.dim,
            ));
        }
        while lines.len() + 1 < usize::from(area.height) {
            lines.push(Line::default());
        }
        lines.push(Line::styled(rich::clean(hint, 1), theme.dim));
        lines.truncate(usize::from(area.height));
        frame.render_widget(Paragraph::new(lines), area);
    }
}
