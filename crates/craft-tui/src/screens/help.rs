//! Help: keyboard shortcuts and commands, generated from the live registries
//! (PRD 06 §14.3). There is no hand-maintained key list anywhere, so a user
//! override or an extension binding shows up here automatically.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext};
use crate::actions::{NavAction, TuiAction, UiAction};
use crate::commands::keybindings::KeybindingRegistry;
use crate::commands::{CommandCategory, CommandRegistry};
use crate::components::editor::EDITING_KEYS;
use crate::components::text;
use crate::navigation::{RouteDefinition, routes};
use crate::state::{AppState, UiState};

/// The help overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct HelpScreen;

/// The help content as plain lines: every binding of every scope (with the
/// title of the command it runs), then every slash command with its
/// arguments, description and whether it is available right now.
///
/// The number of lines does not depend on `state` (it only adds availability
/// notes), so the reducer can clamp the scroll offset without it.
#[must_use]
pub fn help_lines(
    commands: &CommandRegistry,
    keys: &KeybindingRegistry,
    state: Option<&AppState>,
) -> Vec<String> {
    let mut lines = Vec::new();
    // Which key inserts a new line depends on what the terminal reports.
    let shift_enter = match state.map(|s| s.ui.prefs.shift_enter) {
        Some(true) => "Shift+Enter also works: this terminal reports it distinctly.",
        Some(false) => {
            "Shift+Enter is not distinguishable from Enter in this terminal: it submits."
        }
        None => "Shift+Enter works where the terminal reports it distinctly.",
    };
    lines.push("New line".to_owned());
    lines.push("  Ctrl+J, Alt+Enter, or a backslash followed by Enter.".to_owned());
    lines.push(format!("  {shift_enter}"));
    lines.push(String::new());
    lines.push("Keys: editing text in the composer".to_owned());
    for (keys, effect) in EDITING_KEYS {
        lines.push(format!("  {keys:<38} {effect}"));
    }
    lines.push(String::new());
    for scope in keys.scopes() {
        lines.push(format!("Keys: {scope}"));
        for binding in keys.in_scope(&scope) {
            let title = commands.get(&binding.command).map_or_else(
                || format!("{} (unknown command)", binding.command),
                |c| c.title.clone(),
            );
            lines.push(format!("  {:<14} {title}", binding.chord.to_string()));
        }
        lines.push(String::new());
    }
    lines.push("Commands".to_owned());
    for command in commands.commands() {
        let Some(slash) = &command.slash else {
            continue;
        };
        if command.category == CommandCategory::Interface {
            continue;
        }
        let mut usage = format!("/{slash}");
        if !command.arguments.is_empty() {
            usage.push(' ');
            usage.push_str(&command.arguments);
        }
        let mut description = if command.description.is_empty() {
            command.title.clone()
        } else {
            command.description.clone()
        };
        if command.reserved {
            description.push_str(" (reserved, not available yet)");
        } else if let Some(missing) = &command.missing {
            description.push_str(&format!(" (not available yet: Craft needs {missing})"));
        } else if let Some(Err(reason)) = state.map(|s| command.availability(s)) {
            description.push_str(&format!(" (unavailable: {reason})"));
        }
        lines.push(format!("  {usage:<34} {description}"));
    }
    if !keys.conflicts().is_empty() {
        lines.push(String::new());
        lines.push("Keybinding conflicts".to_owned());
        for conflict in keys.conflicts() {
            lines.push(format!("  {conflict}"));
        }
    }
    lines
}

impl Screen for HelpScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(routes::HELP, "Help", "keyboard shortcuts and commands")
            .parent(routes::CONVERSATION)
            .shortcut("f1")
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let help = &mut ui.help;
        let page = ctx.page.max(2) - 1;
        let limit = help_lines(ctx.commands, ctx.keys, None)
            .len()
            .saturating_sub(ctx.page);
        match action {
            UiAction::Move(delta) => help.scroll = help.scroll.saturating_add_signed(*delta),
            UiAction::Page(pages) => {
                let delta = pages.saturating_mul(isize::try_from(page).unwrap_or(isize::MAX));
                help.scroll = help.scroll.saturating_add_signed(delta);
            }
            UiAction::First => help.scroll = 0,
            UiAction::Last => help.scroll = limit,
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        help.scroll = help.scroll.min(limit);
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let lines = help_lines(ctx.commands, ctx.keys, Some(ctx.state));
        let height = usize::from(area.height);
        let start = ctx
            .state
            .ui
            .help
            .scroll
            .min(lines.len().saturating_sub(height));
        let visible: Vec<Line<'_>> = lines
            .iter()
            .skip(start)
            .take(height)
            .map(|line| {
                let style = if line.starts_with(' ') {
                    ctx.theme.base
                } else {
                    ctx.theme.accent
                };
                Line::styled(
                    text::truncate(line, usize::from(area.width), ctx.glyphs.ellipsis),
                    style,
                )
            })
            .collect();
        frame.render_widget(Paragraph::new(visible), area);
    }
}
