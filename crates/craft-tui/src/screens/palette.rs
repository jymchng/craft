//! The command palette: every command, searchable (PRD 07 §6.7).
//!
//! An overlay on the command registry. Typing filters with the registry's
//! fuzzy search; with an empty query the commands used most recently come
//! first. Each row shows the title, the slash name and the key that runs the
//! command in the conversation. Commands that cannot run right now stay
//! listed, dimmed, with the reason (a missing session, a capability the
//! server did not negotiate, a capability Craft does not have yet).
//!
//! Owns `UiState::palette`. Activating a row closes the palette and asks the
//! dispatcher to run the command (`UiAction::RunCommand`).

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{NavAction, TuiAction, UiAction};
use crate::commands::keybindings::{KeyScope, KeybindingRegistry};
use crate::commands::{CommandCategory, CommandDefinition, CommandId, CommandRegistry};
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::ui::MAX_FIELD_CHARS;
use crate::state::{AppState, UiState};
use crossterm::event::KeyCode;

/// The command palette.
#[derive(Debug, Clone, Copy, Default)]
pub struct PaletteScreen;

/// One row of the palette.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaletteRow {
    /// The command.
    pub id: CommandId,
    /// Title.
    pub title: String,
    /// `/name` when the command can be typed.
    pub slash: String,
    /// The key that runs it, if one is bound.
    pub shortcut: String,
    /// Why it cannot run right now.
    pub unavailable: Option<String>,
    /// It was used recently (shown first for an empty query).
    pub recent: bool,
}

fn row(
    command: &CommandDefinition,
    keys: &KeybindingRegistry,
    unavailable: Option<String>,
    recent: bool,
) -> PaletteRow {
    let scopes = [
        KeyScope::Global,
        KeyScope::component("composer"),
        KeyScope::screen(routes::CONVERSATION),
    ];
    PaletteRow {
        id: command.id.clone(),
        title: command.title.clone(),
        slash: command
            .slash
            .as_ref()
            .map(|name| format!("/{name}"))
            .unwrap_or_default(),
        shortcut: keys
            .chord_for(&command.id, &scopes)
            .map(|chord| chord.to_string())
            .unwrap_or_default(),
        unavailable,
        recent,
    }
}

/// The rows for `query`: best match first; for an empty query the recently
/// used commands, then the rest in registration order. Commands that cannot
/// run are last.
#[must_use]
pub fn rows(
    commands: &CommandRegistry,
    keys: &KeybindingRegistry,
    state: &AppState,
    query: &str,
) -> Vec<PaletteRow> {
    let recents = &state.ui.recent_commands;
    if !query.trim().is_empty() {
        return commands
            .search(state, query)
            .into_iter()
            .map(|found| {
                row(
                    found.command,
                    keys,
                    found.unavailable,
                    recents.contains(&found.command.id),
                )
            })
            .collect();
    }
    let listed = |command: &&CommandDefinition| {
        command.category != CommandCategory::Interface && !command.reserved
    };
    let mut first: Vec<PaletteRow> = recents
        .iter()
        .filter_map(|id| commands.get(id))
        .filter(listed)
        .map(|command| row(command, keys, command.availability(state).err(), true))
        .collect();
    let mut available = Vec::new();
    let mut blocked = Vec::new();
    for command in commands.commands().iter().filter(listed) {
        if recents.contains(&command.id) {
            continue;
        }
        match command.availability(state).err() {
            None => available.push(row(command, keys, None, false)),
            reason => blocked.push(row(command, keys, reason, false)),
        }
    }
    first.extend(available);
    first.extend(blocked);
    first
}

impl Screen for PaletteScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::PALETTE,
            "Commands",
            "search and run any command",
        )
        .parent(routes::CONVERSATION)
    }

    fn key_scopes(&self, _state: &AppState) -> Vec<KeyScope> {
        vec![KeyScope::component("palette")]
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::screen("reset")]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        // The number of rows depends on availability, which needs the whole
        // state; the selection is clamped again when drawing and activating.
        let upper = ctx
            .commands
            .commands()
            .iter()
            .filter(|c| c.category != CommandCategory::Interface)
            .count();
        let page = isize::try_from(ctx.page.max(3) - 2).unwrap_or(isize::MAX);
        let palette = &mut ui.palette;
        match action {
            UiAction::Screen(name) if name == "reset" => {
                palette.query.clear();
                palette.selected = 0;
            }
            UiAction::Move(delta) => {
                palette.selected = move_selection(palette.selected, *delta, upper);
            }
            UiAction::Page(pages) => {
                palette.selected =
                    move_selection(palette.selected, pages.saturating_mul(page), upper);
            }
            UiAction::Input(chord) => match chord.code {
                KeyCode::Backspace => {
                    palette.query.pop();
                    palette.selected = 0;
                }
                _ => {
                    if let Some(c) = chord.text_char()
                        && !c.is_control()
                        && palette.query.chars().count() < MAX_FIELD_CHARS
                    {
                        palette.query.push(c);
                        palette.selected = 0;
                    }
                }
            },
            UiAction::Paste(pasted) => {
                let room = MAX_FIELD_CHARS.saturating_sub(palette.query.chars().count());
                palette
                    .query
                    .extend(pasted.chars().filter(|c| !c.is_control()).take(room));
                palette.selected = 0;
            }
            UiAction::Activate => {
                // The dispatcher resolves the selected row: it has the state
                // the availability check needs.
                return vec![
                    TuiAction::Navigation(NavAction::Back),
                    TuiAction::screen("palette:run"),
                ];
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
        let theme = ctx.theme;
        let glyphs = ctx.glyphs;
        let palette = &ctx.state.ui.palette;
        let width = usize::from(area.width);
        let input = Line::from(rich::truncate(
            vec![
                Span::styled(format!("{} ", glyphs.prompt), theme.prompt),
                Span::styled(format!("{}_", palette.query), theme.base),
                Span::styled(
                    if palette.query.is_empty() {
                        "  type to search, Enter runs, Esc closes"
                    } else {
                        ""
                    },
                    theme.dim,
                ),
            ],
            width,
            glyphs.ellipsis,
        ));
        frame.render_widget(Paragraph::new(input), Rect { height: 1, ..area });
        if area.height < 2 {
            return;
        }
        let list = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
        let rows = rows(ctx.commands, ctx.keys, ctx.state, &palette.query);
        if rows.is_empty() {
            widgets::empty_state(frame, list, "No command matches.", theme);
            return;
        }
        let selected = palette.selected.min(rows.len() - 1);
        let height = usize::from(list.height);
        let start = widgets::window_start(selected, rows.len(), height);
        let name_width = rows
            .iter()
            .map(|r| rich::width(&r.title))
            .max()
            .unwrap_or(0)
            .min(width / 2);
        let wide = width >= 80;
        let lines: Vec<Line<'static>> = rows
            .iter()
            .enumerate()
            .skip(start)
            .take(height)
            .map(|(index, row)| {
                let focused = index == selected;
                let style = if row.unavailable.is_some() {
                    theme.dim
                } else if focused {
                    theme.selection
                } else {
                    theme.base
                };
                let pointer = if focused { glyphs.pointer } else { " " };
                let mut title = rich::truncate(
                    vec![Span::styled(row.title.clone(), style)],
                    name_width,
                    glyphs.ellipsis,
                );
                rich::pad(&mut title, name_width, style);
                let mut spans = vec![Span::styled(format!("{pointer} "), style)];
                spans.extend(title);
                let mut facts = Vec::new();
                if !row.slash.is_empty() {
                    facts.push(row.slash.clone());
                }
                if !row.shortcut.is_empty() {
                    facts.push(row.shortcut.clone());
                }
                if row.recent && palette.query.is_empty() {
                    facts.push("recent".to_owned());
                }
                // Narrow terminals show the details of the selected row only.
                if wide || focused {
                    if !facts.is_empty() {
                        spans.push(Span::styled(
                            format!("  {}", facts.join(glyphs.middot)),
                            theme.dim,
                        ));
                    }
                    if let Some(reason) = &row.unavailable {
                        spans.push(Span::styled(format!("  ({reason})"), theme.dim));
                    }
                }
                Line::from(rich::truncate(spans, width, glyphs.ellipsis))
            })
            .collect();
        frame.render_widget(Paragraph::new(lines), list);
    }
}
