//! `/agents`: the agent types a child can be delegated to.
//!
//! The protocol has no method that lists agent definitions (there is no
//! `agent.definitions.list`; gap recorded in `docs/tui/claude-code-parity.md`).
//! The overlay therefore shows the daemon's documented built-in types
//! (`AgentRegistry::builtin_agent_types`, `docs/architecture/orchestration.md`
//! §0.6) and, from the server, every type the children of this session
//! actually run as (`AgentNode.activity.agent_type`). It says so on screen.

use std::collections::BTreeSet;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::actions::{ClientAction, NavAction, SubagentRead, TuiAction, UiAction};
use crate::components::{rich, text};
use crate::navigation::{RouteDefinition, routes};
use crate::screens::{RenderContext, Screen, UpdateContext, move_selection};
use crate::state::subagents::agent_type;
use crate::state::{AppState, ApplicationCache, UiState};

/// The built-in agent types of the daemon with what they are for.
pub const BUILTIN_TYPES: [(&str, &str); 4] = [
    ("default", "the parent's own profile and tools"),
    (
        "general-purpose",
        "all tools; the fallback when no type is named",
    ),
    ("explore", "read-only: searches and reads the workspace"),
    ("plan", "read-only: investigates and plans before changes"),
];

/// Why the list is not the server's: shown under it.
pub const GAP_NOTE: &str = "The server has no method that lists agent definitions \
     (agent.definitions.list), and custom definitions (.claude/agents/*.md, .agents/) are not \
     loaded by the daemon yet: the built-in types are the daemon's documented set.";

/// One row of the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRow {
    /// The type name, as `delegate { subagent_type }` takes it.
    pub name: String,
    /// What it is for, or where it was seen.
    pub detail: String,
    /// Built in (else: seen in a child of this session).
    pub builtin: bool,
}

/// The rows: built-in types, then other types the children run as.
#[must_use]
pub fn rows(app: &ApplicationCache) -> Vec<TypeRow> {
    let mut rows: Vec<TypeRow> = BUILTIN_TYPES
        .iter()
        .map(|(name, detail)| TypeRow {
            name: (*name).to_owned(),
            detail: (*detail).to_owned(),
            builtin: true,
        })
        .collect();
    let seen: BTreeSet<String> = app
        .subagents
        .nodes
        .iter()
        .filter(|n| {
            n.activity
                .as_ref()
                .and_then(|a| a.agent_type.as_ref())
                .is_some()
        })
        .map(agent_type)
        .collect();
    for name in seen {
        if rows.iter().any(|r| r.name == name) {
            continue;
        }
        rows.push(TypeRow {
            name,
            detail: "reported by the server for a child of this session".to_owned(),
            builtin: false,
        });
    }
    rows
}

/// The `/agents` overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct AgentTypesScreen;

impl Screen for AgentTypesScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::AGENT_TYPES,
            "Agent types",
            "the agent types a child can be delegated to",
        )
        .parent(routes::CONVERSATION)
    }

    fn on_enter(&self, state: &AppState) -> Vec<TuiAction> {
        if state.view().is_some() {
            vec![TuiAction::Client(ClientAction::Subagents(
                SubagentRead::List,
            ))]
        } else {
            Vec::new()
        }
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let len = rows(ctx.app).len();
        let selected = &mut ui.subagents.types_selected;
        match action {
            UiAction::Move(delta) => *selected = move_selection(*selected, *delta, len),
            UiAction::First => *selected = 0,
            UiAction::Last => *selected = len.saturating_sub(1),
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let width = usize::from(area.width);
        let list = rows(&ctx.state.app);
        let selected = ctx
            .state
            .ui
            .subagents
            .types_selected
            .min(list.len().saturating_sub(1));
        let name_width = list.iter().map(|r| rich::width(&r.name)).max().unwrap_or(0);
        let mut lines: Vec<Line<'static>> = Vec::new();
        let heading = |lines: &mut Vec<Line<'static>>, title: &str| {
            lines.push(Line::from(vec![Span::styled(
                title.to_owned(),
                theme.accent,
            )]));
        };
        heading(&mut lines, "Built-in");
        let mut custom_heading = false;
        for (index, row) in list.iter().enumerate() {
            if !row.builtin && !custom_heading {
                custom_heading = true;
                heading(&mut lines, "In use in this session");
            }
            let mark = if index == selected {
                format!("{} ", glyphs.pointer)
            } else {
                "  ".to_owned()
            };
            let style = if index == selected {
                theme.selection
            } else {
                theme.base
            };
            let pad = " ".repeat(name_width.saturating_sub(rich::width(&row.name)) + 2);
            lines.push(Line::from(rich::truncate(
                vec![
                    Span::styled(format!("{mark}{}{pad}", row.name), style),
                    Span::styled(row.detail.clone(), theme.dim),
                ],
                width,
                glyphs.ellipsis,
            )));
        }
        lines.push(Line::default());
        for row in text::wrap(GAP_NOTE, width.max(1)) {
            lines.push(Line::styled(row, theme.dim));
        }
        lines.push(Line::default());
        lines.push(Line::styled(
            text::truncate(
                "The agent delegates with its delegate tool (subagent_type); Esc closes",
                width,
                glyphs.ellipsis,
            ),
            theme.dim,
        ));
        frame.render_widget(Paragraph::new(lines), area);
    }
}
