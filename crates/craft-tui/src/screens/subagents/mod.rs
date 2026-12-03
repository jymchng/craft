//! The child-agent surfaces of the conversation (Claude Code's subagent
//! display, `docs/research/tui/claude-code-subagents.md` §3.3, §3.4):
//!
//! * the **footer pill** under the composer:
//!   `← N agents · M background tasks · ↓ to manage`;
//! * the **agent panel** under the pill: a `● main` row, then one row per
//!   child, `◯ <type> (+N) <activity> … <elapsed> · ↓ <tokens> tokens`, five
//!   rows, then `↓ N more`, ordered by start time;
//! * the [`detail`] view and the [`types`] overlay (`/agents`); the tasks
//!   dialog is [`crate::screens::tasks`].
//!
//! Everything here is pure: rows are derived from the application cache
//! (`agent.list`, falling back to the delegations of the event stream) and
//! the wall clock of the state. The glyphs are static; only the elapsed and
//! token digits change from one second to the next, so an idle panel paints
//! nothing and a running one repaints a few cells once per second (the
//! dispatcher decides when, see `dispatch::subagents`).

pub mod detail;
pub mod types;

use chrono::{DateTime, Utc};
use craft_protocol::dto::{AgentNode, ProcessStatus};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, UpdateContext};
use crate::actions::{AppCommand, ClientAction, SubagentCommand, TuiAction};
use crate::components::rich;
use crate::navigation::routes;
use crate::screens::conversation::blocks::token_count;
use crate::state::subagents::{
    ChildState, PANEL_ROWS, PanelFocus, SubagentsUi, ViewedChild, agent_type, child_state,
    clock_label, description, elapsed, is_active, shown_in_panel, tokens,
};
use crate::state::{ApplicationCache, UiState};
use crate::themes::{Glyphs, Theme};

/// Marker of a child row that is not viewed (Claude Code's `◯`).
pub const RING: &str = "◯";
/// ASCII fallback of [`RING`].
pub const RING_ASCII: &str = "o";
/// Marker of the selected panel row (Claude Code's `❯`).
pub const SELECTED: &str = "❯";

/// One child row of the panel.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelChild {
    /// The delegation and its child session.
    pub node: AgentNode,
    /// Live descendants (`(+N)`).
    pub descendants: u32,
    /// What the row says.
    pub state: ChildState,
}

/// The session whose children the panel lists.
#[must_use]
pub fn panel_session(app: &ApplicationCache) -> Option<&craft_protocol::ids::SessionId> {
    app.subagents
        .session
        .as_ref()
        .or_else(|| app.open.as_ref().map(|v| &v.session.id))
}

/// Every child of the panel session that the panel lists at `now`, oldest
/// first. Uses `agent.list`; before it answered (or when the server cannot
/// list delegations) the delegations of the open session's event stream.
#[must_use]
pub fn children(app: &ApplicationCache, ui: &SubagentsUi, now: DateTime<Utc>) -> Vec<PanelChild> {
    all_children(app)
        .into_iter()
        .filter(|(node, _)| shown_in_panel(node, now, ui.viewing.as_ref()))
        .map(|(node, descendants)| PanelChild {
            state: child_state(&node, descendants),
            node,
            descendants,
        })
        .collect()
}

/// Every direct child of the panel session with its live descendants,
/// oldest first, finished ones included.
#[must_use]
pub fn all_children(app: &ApplicationCache) -> Vec<(AgentNode, u32)> {
    let cache = &app.subagents;
    if cache.loaded {
        return cache
            .children()
            .into_iter()
            .map(|node| (node.clone(), cache.live_descendants(node)))
            .collect();
    }
    // Fallback: what the event stream of the open session reported.
    let Some(view) = app.open.as_ref() else {
        return Vec::new();
    };
    if panel_session(app) != Some(&view.session.id) {
        return Vec::new();
    }
    let mut list: Vec<(AgentNode, u32)> = view
        .agents
        .iter()
        .filter(|d| d.parent_session_id == view.session.id)
        .map(|delegation| {
            (
                AgentNode {
                    delegation: delegation.clone(),
                    session: None,
                    activity: None,
                },
                0,
            )
        })
        .collect();
    list.sort_by_key(|(node, _)| node.delegation.created_at);
    list
}

/// Background work of the open session: running processes plus working
/// child agents (descendants included), Claude Code's `N background tasks`.
#[must_use]
pub fn background_tasks(app: &ApplicationCache) -> usize {
    let processes = app.open.as_ref().map_or(0, |view| {
        view.processes
            .iter()
            .filter(|p| matches!(p.status, ProcessStatus::Starting | ProcessStatus::Running))
            .count()
    });
    let agents = if app.subagents.loaded {
        app.subagents
            .nodes
            .iter()
            .filter(|n| is_active(n.delegation.status))
            .count()
    } else {
        all_children(app)
            .iter()
            .filter(|(n, _)| is_active(n.delegation.status))
            .count()
    };
    processes + agents
}

/// Other sessions that need the user (Claude Code's `← N agents`, the hub
/// hint). One count for the whole client: the hub's per-principal attention
/// ([`crate::state::hub::attention_count`]), so the pill, the status row
/// and the hub agree. Zero when Left does not open the hub.
#[must_use]
pub fn needing_attention(state: &crate::state::AppState) -> usize {
    if !state.ui.prefs.left_opens_hub {
        return 0;
    }
    crate::state::hub::attention_count(&state.app, &state.ui.hub, state.session_id())
}

/// True while the pill row is shown under the composer. It then carries the
/// `← N agents` hint, and the status row does not repeat it.
#[must_use]
pub fn pill_shown(state: &crate::state::AppState) -> bool {
    let prompting = crate::screens::conversation::prompt::current(state).is_some();
    footer_rows(&state.app, &state.ui, state.now, u16::MAX, prompting).0 > 0
}

/// The rows the footer takes: `(pill, panel)`. `body` is the height of the
/// conversation area. Nothing while an approval prompt takes the composer's
/// place or no session is open.
#[must_use]
pub fn footer_rows(
    app: &ApplicationCache,
    ui: &UiState,
    now: DateTime<Utc>,
    body: u16,
    prompting: bool,
) -> (u16, u16) {
    if prompting || app.open.is_none() {
        return (0, 0);
    }
    let children = children(app, &ui.subagents, now).len();
    let tasks = background_tasks(app);
    // The pill (with the `← N agents` hint in it) is there while the
    // session has background work: a hint alone costs no row.
    let pill = u16::from(tasks > 0 || children > 0);
    if children == 0 {
        return (pill, 0);
    }
    let cap = panel_capacity(body);
    if cap == 0 {
        return (pill, 0);
    }
    let shown = children.min(cap);
    let more = u16::from(children > shown);
    (pill, 1 + u16::try_from(shown).unwrap_or(u16::MAX) + more)
}

/// Child rows the panel may show in a body of `body` rows: at most
/// [`PANEL_ROWS`], fewer on short terminals so the transcript keeps room.
#[must_use]
pub fn panel_capacity(body: u16) -> usize {
    PANEL_ROWS.min(usize::from(body.saturating_sub(12) / 2))
}

/// The first child row shown, keeping `selected` (a child index) visible.
#[must_use]
pub fn window_start(scroll: usize, selected: Option<usize>, len: usize, cap: usize) -> usize {
    let cap = cap.max(1);
    let mut start = scroll.min(len.saturating_sub(cap));
    if let Some(selected) = selected {
        if selected < start {
            start = selected;
        } else if selected >= start + cap {
            start = selected + 1 - cap;
        }
    }
    start
}

fn ring(ctx: &RenderContext<'_>) -> &'static str {
    if ctx.state.ui.terminal.capabilities.unicode {
        RING
    } else {
        RING_ASCII
    }
}

/// The type cell: `general-purpose (+1)`.
fn type_cell(child: &PanelChild) -> String {
    let mut text = agent_type(&child.node);
    if child.descendants > 0 {
        text.push_str(&format!(" (+{})", child.descendants));
    }
    text
}

/// The activity cell and the right-aligned counters of a child row.
fn activity_and_counters(child: &PanelChild, now: DateTime<Utc>) -> (String, String) {
    let title = description(&child.node);
    let clock = clock_label(elapsed(&child.node, now));
    let used = tokens(&child.node).map(|t| format!("↓ {} tokens", token_count(t)));
    match child.state {
        ChildState::Working => {
            let right = match used {
                Some(used) => format!("{clock} · {used}"),
                None => clock,
            };
            (title, right)
        }
        // A child blocked on a person or on its own children shows a state
        // text and no counters (Claude Code B7).
        ChildState::NeedsInput => (format!("needs input · {title}"), String::new()),
        ChildState::WaitingOn(n) => (
            format!(
                "waiting on {n} {} · {title}",
                if n == 1 { "agent" } else { "agents" }
            ),
            String::new(),
        ),
        ChildState::Done => (format!("done · {title}"), clock),
        ChildState::Failed => (format!("failed · {title}"), clock),
        ChildState::Stopped => (format!("stopped · {title}"), clock),
    }
}

fn marker(ctx: &RenderContext<'_>, child: &PanelChild, viewed: bool) -> (&'static str, Style) {
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    if viewed {
        return (glyphs.dot, theme.ok.add_modifier(Modifier::BOLD));
    }
    match child.state {
        ChildState::NeedsInput => (glyphs.waiting, theme.warn),
        ChildState::Failed => (glyphs.failed, theme.error),
        ChildState::Stopped => (glyphs.cancelled, theme.warn),
        _ => (ring(ctx), theme.dim),
    }
}

/// The pill line: `← N agents · M background tasks · ↓ to manage`, with the
/// hint of the focused row instead of `↓ to manage` while the footer has
/// the focus.
#[must_use]
pub fn pill_line(ctx: &RenderContext<'_>, width: usize) -> Line<'static> {
    let state = ctx.state;
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let focus = state.ui.subagents.focus;
    let tasks = background_tasks(&state.app);
    let attention = needing_attention(state);
    let dot = glyphs.middot;
    let mut spans: Vec<Span<'static>> = Vec::new();
    let push = |spans: &mut Vec<Span<'static>>, span: Span<'static>| {
        if !spans.is_empty() {
            spans.push(Span::styled(dot.to_owned(), theme.dim));
        }
        spans.push(span);
    };
    if attention > 0 {
        let left = if state.ui.terminal.capabilities.unicode {
            "←"
        } else {
            "<-"
        };
        push(
            &mut spans,
            Span::styled(
                format!(
                    "{left} {attention} {}",
                    if attention == 1 { "agent" } else { "agents" }
                ),
                theme.dim,
            ),
        );
    }
    let pill_style = if focus == PanelFocus::Pill {
        theme.selection.add_modifier(Modifier::REVERSED)
    } else {
        theme.dim
    };
    if tasks > 0 || focus == PanelFocus::Pill {
        push(
            &mut spans,
            Span::styled(
                format!(
                    "{tasks} background {}",
                    if tasks == 1 { "task" } else { "tasks" }
                ),
                pill_style,
            ),
        );
    }
    let hint = match focus {
        PanelFocus::None => format!("{} to manage", glyphs.down),
        PanelFocus::Pill => "enter to view tasks".to_owned(),
        PanelFocus::Row(0) => "↑/↓ to select · enter to view main · esc to return".to_owned(),
        PanelFocus::Row(_) => {
            "↑/↓ to select · enter to view · x to stop · f to foreground · esc to return".to_owned()
        }
    };
    push(&mut spans, Span::styled(hint, theme.dim));
    let mut line = vec![Span::raw("  ")];
    line.extend(spans);
    Line::from(rich::truncate(line, width, glyphs.ellipsis))
}

/// The panel lines: `● main`, then the visible child rows, then `↓ N more`.
#[must_use]
pub fn panel_lines(ctx: &RenderContext<'_>, width: usize, rows: u16) -> Vec<Line<'static>> {
    let state = ctx.state;
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let now = state.now;
    let ui = &state.ui.subagents;
    let list = children(&state.app, ui, now);
    if list.is_empty() || rows == 0 {
        return Vec::new();
    }
    let has_more_row = list.len() + 1 > usize::from(rows);
    let cap = usize::from(rows)
        .saturating_sub(1 + usize::from(has_more_row))
        .max(1);
    let selected = match ui.focus {
        PanelFocus::Row(index) if index > 0 => Some(index - 1),
        _ => None,
    };
    let start = window_start(ui.scroll, selected, list.len(), cap);
    let end = (start + cap).min(list.len());
    let viewing = ui.viewing.as_ref();
    let mut lines = Vec::new();
    // `main`: bold; `●` while it is the viewed session.
    let main_selected = ui.focus == PanelFocus::Row(0);
    let main_viewed = viewing.is_none();
    let mut main = vec![
        selection_mark(main_selected, theme),
        Span::styled(
            if main_viewed {
                glyphs.dot.to_owned()
            } else {
                ring(ctx).to_owned()
            },
            if main_viewed {
                theme.ok.add_modifier(Modifier::BOLD)
            } else {
                theme.dim
            },
        ),
        Span::styled(" main", theme.base.add_modifier(Modifier::BOLD)),
    ];
    if start > 0 {
        main.push(Span::styled(
            format!("  {} {start} more", glyphs.up),
            theme.dim,
        ));
    }
    lines.push(Line::from(rich::truncate(main, width, glyphs.ellipsis)));
    let visible = &list[start..end];
    let type_width = visible
        .iter()
        .map(|c| rich::width(&type_cell(c)))
        .max()
        .unwrap_or(0);
    for (offset, child) in visible.iter().enumerate() {
        let index = start + offset;
        let viewed = viewing.is_some_and(|v| v.delegation == child.node.delegation.id);
        lines.push(child_line(
            ctx,
            child,
            ChildLine {
                selected: selected == Some(index),
                viewed,
                type_width,
                width,
                now,
            },
        ));
    }
    let hidden = list.len() - end;
    if hidden > 0 {
        lines.push(Line::from(vec![Span::styled(
            format!("    {} {hidden} more", glyphs.down),
            theme.dim,
        )]));
    }
    lines.truncate(usize::from(rows));
    lines
}

fn selection_mark(selected: bool, theme: &Theme) -> Span<'static> {
    if selected {
        Span::styled(format!("{SELECTED} "), theme.accent)
    } else {
        Span::raw("  ")
    }
}

#[derive(Debug, Clone, Copy)]
struct ChildLine {
    selected: bool,
    viewed: bool,
    type_width: usize,
    width: usize,
    now: DateTime<Utc>,
}

fn child_line(ctx: &RenderContext<'_>, child: &PanelChild, how: ChildLine) -> Line<'static> {
    let theme = ctx.theme;
    let glyphs: Glyphs = ctx.glyphs;
    let (mark, mark_style) = marker(ctx, child, how.viewed);
    let text_style = if how.viewed {
        theme.base.add_modifier(Modifier::BOLD)
    } else {
        theme.dim
    };
    let mut kind = type_cell(child);
    let pad = how.type_width.saturating_sub(rich::width(&kind));
    kind.push_str(&" ".repeat(pad));
    let (activity, right) = activity_and_counters(child, how.now);
    let mut left = vec![
        selection_mark(how.selected, theme),
        Span::styled(mark.to_owned(), mark_style),
        Span::raw(" "),
        Span::styled(kind, text_style),
        Span::raw(" "),
    ];
    let right_width = rich::width(&right);
    let room = how
        .width
        .saturating_sub(rich::spans_width(&left) + right_width + usize::from(right_width > 0) * 2);
    left.extend(rich::truncate(
        vec![Span::styled(rich::clean(&activity, 1), text_style)],
        room,
        glyphs.ellipsis,
    ));
    if right_width > 0 {
        let used = rich::spans_width(&left);
        let gap = how.width.saturating_sub(used + right_width).max(1);
        left.push(Span::raw(" ".repeat(gap)));
        left.push(Span::styled(right, text_style));
    }
    Line::from(rich::truncate(left, how.width, glyphs.ellipsis))
}

/// Draws the pill and the panel into `area` (pill first).
pub fn render_footer(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect, pill: u16) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let width = usize::from(area.width);
    let mut lines = Vec::new();
    if pill > 0 {
        lines.push(pill_line(ctx, width));
    }
    let rows = area.height.saturating_sub(pill);
    lines.extend(panel_lines(ctx, width, rows));
    frame.render_widget(Paragraph::new(lines), area);
}

/// The viewed child, when the open session is the one opened from the
/// panel.
#[must_use]
pub fn viewed_child<'a>(app: &ApplicationCache, ui: &'a UiState) -> Option<&'a ViewedChild> {
    let open = app.open.as_ref().map(|v| &v.session.id)?;
    ui.subagents.viewing.as_ref().filter(|v| &v.session == open)
}

/// Reduces a footer key (`subagents:*`) while the conversation has the
/// focus. Returns follow-up actions.
#[must_use]
pub fn update(ui: &mut UiState, ctx: &UpdateContext<'_>, name: &str) -> Vec<TuiAction> {
    let list = children(ctx.app, &ui.subagents, ctx.now);
    let last_row = list.len();
    let panel = &mut ui.subagents;
    let cap = panel_capacity(u16::try_from(ctx.page).unwrap_or(u16::MAX)).max(1);
    let mut actions = Vec::new();
    match (name, panel.focus) {
        ("subagents:down", PanelFocus::Pill) if !list.is_empty() => {
            panel.focus = PanelFocus::Row(0);
        }
        ("subagents:down", PanelFocus::Row(index)) => {
            panel.focus = PanelFocus::Row((index + 1).min(last_row));
        }
        ("subagents:up", PanelFocus::Row(0)) => panel.focus = PanelFocus::Pill,
        ("subagents:up", PanelFocus::Row(index)) => panel.focus = PanelFocus::Row(index - 1),
        ("subagents:up" | "subagents:escape", PanelFocus::Pill)
        | ("subagents:escape", PanelFocus::Row(_)) => panel.focus = PanelFocus::None,
        ("subagents:open", PanelFocus::Pill) => {
            panel.focus = PanelFocus::None;
            actions.push(TuiAction::navigate(routes::EXECUTIONS));
        }
        ("subagents:open", PanelFocus::Row(0)) => {
            panel.focus = PanelFocus::None;
            if viewed_child(ctx.app, ui).is_some() {
                actions.push(TuiAction::Client(ClientAction::Back));
            }
        }
        ("subagents:open", PanelFocus::Row(index)) => {
            if let Some(child) = list.get(index - 1) {
                panel.focus = PanelFocus::None;
                actions.push(command(SubagentCommand::View(
                    child.node.delegation.id.clone(),
                )));
            }
        }
        ("subagents:stop", PanelFocus::Row(index)) if index > 0 => {
            if let Some(child) = list.get(index - 1) {
                actions.push(command(SubagentCommand::ConfirmStop(
                    child.node.delegation.id.clone(),
                )));
            }
        }
        ("subagents:foreground", PanelFocus::Row(index)) if index > 0 => {
            if let Some(child) = list.get(index - 1) {
                actions.push(command(SubagentCommand::Foreground(
                    child.node.delegation.id.clone(),
                )));
            }
        }
        _ => {}
    }
    // Keep the selected child visible.
    if let PanelFocus::Row(index) = ui.subagents.focus
        && index > 0
    {
        ui.subagents.scroll = window_start(ui.subagents.scroll, Some(index - 1), last_row, cap);
    }
    actions
}

fn command(command: SubagentCommand) -> TuiAction {
    TuiAction::App(AppCommand::Subagent(command))
}
