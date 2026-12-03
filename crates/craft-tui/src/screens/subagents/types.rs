//! `/agents`: the agent types a child can be delegated to.
//!
//! The list comes from `agent.definitions.list` with the open session's
//! workspace: built-in, user (`~/.claude/agents`, `~/.agents/agents`) and
//! project (`.claude/agents`, `.agents/agents`) definitions, as the daemon
//! resolved them. Types the children of this session run as
//! (`AgentNode.activity.agent_type`) that the list does not name are added.
//! An older server without the method gets the daemon's documented built-in
//! types (`docs/architecture/orchestration.md` §0.6), and the overlay says so.

use std::collections::BTreeSet;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::actions::{ClientAction, NavAction, SubagentRead, TuiAction, UiAction};
use crate::components::{rich, text};
use crate::navigation::{RouteDefinition, routes};
use crate::screens::{RenderContext, Screen, UpdateContext, move_selection};
use craft_protocol::dto::AgentDefinitionSource;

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

/// Why the list is not the server's: shown under it when the server cannot
/// list agent definitions.
pub const GAP_NOTE: &str = "This server cannot list agent definitions \
     (agent.definitions.list): the built-in types are the daemon's documented set, and custom \
     definitions (.claude/agents/*.md, .agents/agents/) are not shown.";

/// The groups of the overlay, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TypeGroup {
    /// Compiled into craft.
    Builtin,
    /// The user's or the workspace's definition files.
    Custom,
    /// Seen in a child of this session, not listed by the server.
    InUse,
}

impl TypeGroup {
    /// The heading of the group.
    #[must_use]
    pub const fn heading(self) -> &'static str {
        match self {
            Self::Builtin => "Built-in",
            Self::Custom => "Custom",
            Self::InUse => "In use in this session",
        }
    }
}

/// One row of the overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeRow {
    /// The type name, as `delegate { subagent_type }` takes it.
    pub name: String,
    /// What it is for, or where it was seen.
    pub detail: String,
    /// Built in (else: a custom definition or seen in a child).
    pub builtin: bool,
    /// The group the row is shown under.
    pub group: TypeGroup,
}

/// The rows: built-in types, custom definitions, then other types the
/// children run as.
#[must_use]
pub fn rows(app: &ApplicationCache) -> Vec<TypeRow> {
    let mut rows: Vec<TypeRow> = match &app.subagents.definitions {
        Some(listed) => {
            let mut rows = vec![TypeRow {
                name: BUILTIN_TYPES[0].0.to_owned(),
                detail: BUILTIN_TYPES[0].1.to_owned(),
                builtin: true,
                group: TypeGroup::Builtin,
            }];
            for def in &listed.agents {
                if def.name == BUILTIN_TYPES[0].0 {
                    continue;
                }
                let builtin = def.source == AgentDefinitionSource::Builtin;
                let mut detail = def.description.clone();
                match def.source {
                    AgentDefinitionSource::User => detail.push_str(" (user)"),
                    AgentDefinitionSource::Project if def.trusted => {
                        detail.push_str(" (project)");
                    }
                    AgentDefinitionSource::Project => {
                        detail.push_str(" (project, untrusted: read-only tools)");
                    }
                    AgentDefinitionSource::Builtin | AgentDefinitionSource::Unknown => {}
                }
                rows.push(TypeRow {
                    name: def.name.clone(),
                    detail,
                    builtin,
                    group: if builtin {
                        TypeGroup::Builtin
                    } else {
                        TypeGroup::Custom
                    },
                });
            }
            rows.sort_by_key(|r| r.group);
            rows
        }
        None => BUILTIN_TYPES
            .iter()
            .map(|(name, detail)| TypeRow {
                name: (*name).to_owned(),
                detail: (*detail).to_owned(),
                builtin: true,
                group: TypeGroup::Builtin,
            })
            .collect(),
    };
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
            group: TypeGroup::InUse,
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
        let mut actions = vec![TuiAction::Client(ClientAction::Subagents(
            SubagentRead::Definitions,
        ))];
        if state.view().is_some() {
            actions.push(TuiAction::Client(ClientAction::Subagents(
                SubagentRead::List,
            )));
        }
        actions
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
        let mut group = None;
        for (index, row) in list.iter().enumerate() {
            if group != Some(row.group) {
                group = Some(row.group);
                heading(&mut lines, row.group.heading());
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
        if ctx.state.app.subagents.definitions.is_none()
            && ctx.state.app.subagents.definitions_error.is_some()
        {
            lines.push(Line::default());
            for row in text::wrap(GAP_NOTE, width.max(1)) {
                lines.push(Line::styled(row, theme.dim));
            }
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
