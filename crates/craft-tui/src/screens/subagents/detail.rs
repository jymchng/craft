//! The agent detail view (Claude Code B12): one child's facts, its last
//! tool calls, its prompt, and the keys to view, stop or foreground it.
//!
//! ```text
//!   general-purpose · 58m 25s · 128.3k tokens · 30 tools · Sonnet 5.5
//!
//!   Progress
//!     Bash(cargo test …)
//!   › Edit(src/lib.rs)
//!   Prompt
//!     <the delegation's task, two lines>
//!
//!   ← to go back · Enter to view · x to stop · f to foreground · Esc to close
//! ```
//!
//! Fed by `agent.inspect` (re-read every [`INSPECT_EVERY_SECS`] while the
//! view is open and the child works; never while it is closed) and by the
//! `agent.list` row of the delegation until the first inspection answers.
//!
//! [`INSPECT_EVERY_SECS`]: crate::state::subagents::INSPECT_EVERY_SECS

use craft_protocol::dto::{AgentNode, ItemPayload};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::actions::{
    AppCommand, ClientAction, NavAction, SubagentCommand, SubagentRead, TuiAction, UiAction,
};
use crate::commands::keybindings::KeyScope;
use crate::components::{rich, text, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::screens::conversation::blocks::{compact_args, token_count};
use crate::screens::{RenderContext, Screen, UpdateContext};
use crate::state::subagents::{
    INSPECT_ITEMS, PROGRESS_ROWS, agent_type, clock_label, description, elapsed, is_active, model,
    tokens,
};
use crate::state::{AppState, ApplicationCache, UiState};

/// The agent detail overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct AgentDetailScreen;

/// The delegation shown, with the freshest facts: the inspection when it
/// belongs to it, else the `agent.list` row.
#[must_use]
pub fn shown(app: &ApplicationCache, ui: &UiState) -> Option<AgentNode> {
    let id = ui.subagents.detail.as_ref()?;
    app.subagents
        .inspect
        .as_ref()
        .filter(|i| &i.agent.delegation.id == id)
        .map(|i| i.agent.clone())
        .or_else(|| app.subagents.node(id).cloned())
}

/// The last tool calls of the child, oldest first (at most
/// [`PROGRESS_ROWS`]), and how many tool calls the inspection saw (with
/// `true` when the inspection was full, so there may be more).
#[must_use]
pub fn progress(app: &ApplicationCache, ui: &UiState) -> (Vec<String>, usize, bool) {
    let Some(inspect) = app
        .subagents
        .inspect
        .as_ref()
        .filter(|i| Some(&i.agent.delegation.id) == ui.subagents.detail.as_ref())
    else {
        return (Vec::new(), 0, false);
    };
    let calls: Vec<String> = inspect
        .recent_items
        .iter()
        .filter_map(|item| match item.typed_payload() {
            Ok(ItemPayload::ToolCall(call)) => Some(format!(
                "{}({})",
                call.tool_name,
                compact_args(&call.arguments)
            )),
            Ok(ItemPayload::CommandExecution(command)) => {
                Some(format!("Bash({})", command.command))
            }
            _ => None,
        })
        .collect();
    let count = calls.len();
    let full = inspect.recent_items.len() >= INSPECT_ITEMS;
    let skip = count.saturating_sub(PROGRESS_ROWS);
    (calls.into_iter().skip(skip).collect(), count, full)
}

/// The stats line: `<type> · <elapsed> · <tokens> tokens · <tools> tools ·
/// <model>` (and the worktree branch when the child has one).
#[must_use]
pub fn stats_line(
    app: &ApplicationCache,
    ui: &UiState,
    node: &AgentNode,
    now: chrono::DateTime<chrono::Utc>,
) -> String {
    let mut parts = vec![agent_type(node), clock_label(elapsed(node, now))];
    if let Some(used) = tokens(node) {
        parts.push(format!("{} tokens", token_count(used)));
    }
    let (_, calls, full) = progress(app, ui);
    if calls > 0 || app.subagents.inspect.is_some() {
        parts.push(format!(
            "{calls}{} {}",
            if full { "+" } else { "" },
            if calls == 1 && !full { "tool" } else { "tools" }
        ));
    }
    if let Some(model) = model(node) {
        parts.push(model);
    }
    if let Some(branch) = node
        .activity
        .as_ref()
        .and_then(|a| a.worktree.as_ref())
        .and_then(|w| w.branch.clone())
    {
        parts.push(branch);
    }
    parts.join(" · ")
}

fn status_words(node: &AgentNode) -> Option<String> {
    use craft_protocol::dto::DelegationStatus as S;
    let error = node
        .delegation
        .result
        .as_ref()
        .and_then(|r| r.error.as_ref())
        .map(|e| format!(": {}", e.message))
        .unwrap_or_default();
    match node.delegation.status {
        S::Pending => Some("pending".to_owned()),
        S::NeedsInput => Some("needs input (an approval or a question is waiting)".to_owned()),
        S::Completed => Some("finished".to_owned()),
        S::Failed => Some(format!("failed{error}")),
        S::TimedOut => Some(format!("timed out{error}")),
        S::Cancelled => Some(format!("stopped{error}")),
        _ => None,
    }
}

impl Screen for AgentDetailScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::AGENT_DETAIL,
            "Agent",
            "one child agent: progress, prompt; view, stop or foreground it",
        )
        .needs_session()
        .parent(routes::EXECUTIONS)
        .unlisted()
    }

    fn key_scopes(&self, _state: &AppState) -> Vec<KeyScope> {
        vec![
            KeyScope::screen(routes::AGENT_DETAIL),
            KeyScope::component("list"),
        ]
    }

    fn on_enter(&self, state: &AppState) -> Vec<TuiAction> {
        state
            .ui
            .subagents
            .detail
            .clone()
            .map(|id| {
                vec![TuiAction::Client(ClientAction::Subagents(
                    SubagentRead::Inspect(id),
                ))]
            })
            .unwrap_or_default()
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let Some(id) = ui.subagents.detail.clone() else {
            return vec![TuiAction::Navigation(NavAction::Back)];
        };
        let command = |c: SubagentCommand| vec![TuiAction::App(AppCommand::Subagent(c))];
        match action {
            UiAction::Activate => command(SubagentCommand::View(id)),
            UiAction::Screen(name) => match name.as_str() {
                "subagents:open" => command(SubagentCommand::View(id)),
                "subagents:back" => vec![TuiAction::Navigation(NavAction::Back)],
                "subagents:stop" => command(SubagentCommand::ConfirmStop(id)),
                "subagents:foreground" => command(SubagentCommand::Foreground(id)),
                _ => Vec::new(),
            },
            UiAction::Cancel => {
                // Esc closes the dialog altogether (Claude Code: "Esc to
                // close"); ← goes back to the list.
                let _ = ctx;
                vec![TuiAction::navigate(routes::CONVERSATION)]
            }
            _ => Vec::new(),
        }
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let state = ctx.state;
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let width = usize::from(area.width);
        let Some(node) = shown(&state.app, &state.ui) else {
            widgets::empty_state(frame, area, "Loading the agent...", theme);
            return;
        };
        let mut lines: Vec<Line<'static>> = Vec::new();
        let line =
            |spans: Vec<Span<'static>>| Line::from(rich::truncate(spans, width, glyphs.ellipsis));
        lines.push(line(vec![Span::styled(
            rich::clean(&description(&node), 1),
            theme.base.add_modifier(Modifier::BOLD),
        )]));
        lines.push(line(vec![Span::styled(
            stats_line(&state.app, &state.ui, &node, state.now),
            theme.dim,
        )]));
        if let Some(words) = status_words(&node) {
            let style = if is_active(node.delegation.status) {
                theme.warn
            } else {
                theme.dim
            };
            lines.push(line(vec![Span::styled(words, style)]));
        }
        if let Some(inspect) = state
            .app
            .subagents
            .inspect
            .as_ref()
            .filter(|i| i.agent.delegation.id == node.delegation.id)
        {
            for approval in inspect.pending_approvals.iter().take(2) {
                lines.push(line(vec![Span::styled(
                    format!(
                        "{} waiting for approval: {}",
                        glyphs.waiting,
                        text::sanitize(&approval.action_description)
                    ),
                    theme.warn,
                )]));
            }
        }
        lines.push(Line::default());
        lines.push(line(vec![Span::styled("Progress", theme.accent)]));
        let (calls, _, _) = progress(&state.app, &state.ui);
        if calls.is_empty() {
            let note = if state.app.subagents.inspect.is_some() {
                "  no tool calls yet"
            } else {
                "  loading..."
            };
            lines.push(line(vec![Span::styled(note, theme.dim)]));
        }
        let newest = calls.len().saturating_sub(1);
        for (index, call) in calls.iter().enumerate() {
            let mark = if index == newest { "› " } else { "  " };
            lines.push(line(vec![
                Span::styled(mark.to_owned(), theme.accent),
                Span::styled(rich::clean(call, 1), theme.base),
            ]));
        }
        lines.push(line(vec![Span::styled("Prompt", theme.accent)]));
        let prompt = text::wrap(
            &text::sanitize(&node.delegation.task_description),
            width.saturating_sub(2).max(1),
        );
        let cut = prompt.len() > 2;
        for (index, row) in prompt.iter().take(2).enumerate() {
            let mut row = format!("  {row}");
            if cut && index == 1 {
                row.push_str(glyphs.ellipsis);
            }
            lines.push(line(vec![Span::styled(row, theme.base)]));
        }
        if let Some(result) = &node.delegation.result {
            lines.push(line(vec![Span::styled("Result", theme.accent)]));
            for row in text::wrap(
                &text::sanitize(&result.summary),
                width.saturating_sub(2).max(1),
            )
            .into_iter()
            .take(3)
            {
                lines.push(line(vec![Span::styled(format!("  {row}"), theme.base)]));
            }
        }
        let footer = if is_active(node.delegation.status) {
            "← to go back · Enter to view · x to stop · f to foreground · Esc to close"
        } else {
            "← to go back · Enter to view · Esc to close"
        };
        let rows = usize::from(area.height);
        if lines.len() + 2 > rows {
            lines.truncate(rows.saturating_sub(2));
        }
        while lines.len() + 1 < rows {
            lines.push(Line::default());
        }
        lines.push(line(vec![Span::styled(footer, theme.dim)]));
        frame.render_widget(Paragraph::new(lines), area);
    }
}
