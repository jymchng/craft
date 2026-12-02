//! `/remember`: save a memory directly, as the user (`memory.save`, origin
//! actor `user`).
//!
//! Claude Code has no `#` quick-add (typing `# text` sends an ordinary
//! prompt); Craft offers this form instead. It holds the text, the type
//! (Left/Right; `project` by default), the scope (`project` by default) and
//! the name (derived from the text unless typed). The description the index
//! shows is the text's first line.
//!
//! When the scope already has an active memory of that name the daemon
//! refuses with `already_exists` and names up to three near-duplicates (no
//! bodies). They are listed under the form: Enter on one updates it instead
//! (its description and body are replaced; its history keeps the old text).
//!
//! Owns `UiState::remember`. Submitting emits `AppCommand::SaveMemory` or
//! `AppCommand::UpdateMemory`; validation stays with the daemon.

use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext};
use crate::actions::{AppCommand, NavAction, TuiAction, UiAction};
use crate::client::MemoryDraft;
use crate::commands::keybindings::KeyScope;
use crate::components::rich;
use crate::navigation::{RouteDefinition, routes};
use crate::state::memory::{
    MAX_NAME_CHARS, MAX_REMEMBER_CHARS, REMEMBER_SCOPES, REMEMBER_TYPES, RememberUi, one_line,
    remember_description, remember_name,
};
use crate::state::{AppState, NoticeLevel, UiState};

/// The `/remember` form.
#[derive(Debug, Clone, Copy, Default)]
pub struct RememberScreen;

/// The fields of the form, in order.
pub const FIELDS: [&str; 5] = ["Remember", "Type", "Scope", "Name", "Save"];
const TEXT: usize = 0;
const TYPE: usize = 1;
const SCOPE: usize = 2;
const NAME: usize = 3;
const SAVE: usize = 4;
/// The row of the first near-duplicate.
pub const FIRST_DUPLICATE: usize = 5;

/// The draft the form stands for, or what is missing.
///
/// # Errors
///
/// A message for the user when there is nothing to save.
pub fn draft(form: &RememberUi) -> Result<MemoryDraft, String> {
    let text = form.text.trim();
    if text.is_empty() {
        return Err("type what to remember first".to_owned());
    }
    let name = remember_name(form);
    if name.is_empty() {
        return Err("give the memory a name (letters or digits)".to_owned());
    }
    Ok(MemoryDraft {
        name,
        memory_type: REMEMBER_TYPES[form.memory_type % REMEMBER_TYPES.len()],
        scope: REMEMBER_SCOPES[form.scope % REMEMBER_SCOPES.len()],
        description: remember_description(text),
        body: text.to_owned(),
    })
}

fn text_field(form: &mut RememberUi) -> Option<(&mut String, usize)> {
    match form.field {
        TEXT => Some((&mut form.text, MAX_REMEMBER_CHARS)),
        NAME => Some((&mut form.name, MAX_NAME_CHARS)),
        _ => None,
    }
}

impl RememberScreen {
    fn edited(form: &mut RememberUi) {
        // What the duplicates were found for has changed.
        form.duplicates.clear();
    }
}

impl Screen for RememberScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::REMEMBER,
            "Remember",
            "save a memory for this project, yourself or this session",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
        .unlisted()
    }

    fn key_scopes(&self, _state: &AppState) -> Vec<KeyScope> {
        vec![KeyScope::component("form")]
    }

    #[allow(clippy::too_many_lines)]
    fn update(
        &self,
        ui: &mut UiState,
        _ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let form = &mut ui.remember;
        let rows = FIRST_DUPLICATE + form.duplicates.len();
        match action {
            UiAction::Screen(name) if name == "remember:new" => *form = RememberUi::default(),
            UiAction::Screen(name) if name == "remember:ready" => {
                if !form.text.trim().is_empty() {
                    form.field = SAVE;
                }
            }
            UiAction::Screen(name) if name.starts_with("remember:type:") => {
                let wanted = name.trim_start_matches("remember:type:");
                if let Some(at) = REMEMBER_TYPES.iter().position(|t| t.as_str() == wanted) {
                    form.memory_type = at;
                }
            }
            UiAction::Move(delta) => {
                form.field = form.field.saturating_add_signed(*delta).min(rows - 1);
            }
            UiAction::NextTab | UiAction::PrevTab => {
                let forward = matches!(action, UiAction::NextTab);
                let step = |value: usize, len: usize| {
                    if forward {
                        (value + 1) % len
                    } else {
                        (value + len - 1) % len
                    }
                };
                match form.field {
                    TYPE => form.memory_type = step(form.memory_type, REMEMBER_TYPES.len()),
                    SCOPE => form.scope = step(form.scope, REMEMBER_SCOPES.len()),
                    _ => return Vec::new(),
                }
                Self::edited(form);
            }
            UiAction::Input(chord) => {
                let Some((field, cap)) = text_field(form) else {
                    return Vec::new();
                };
                match chord.code {
                    KeyCode::Backspace => {
                        field.pop();
                    }
                    _ => match chord.text_char() {
                        Some(c) if !c.is_control() && field.chars().count() < cap => field.push(c),
                        _ => return Vec::new(),
                    },
                }
                Self::edited(form);
            }
            UiAction::Paste(pasted) => {
                let field_index = form.field;
                let Some((field, cap)) = text_field(form) else {
                    return Vec::new();
                };
                let room = cap.saturating_sub(field.chars().count());
                field.extend(
                    pasted
                        .chars()
                        .map(|c| {
                            if c == '\n' && field_index == NAME {
                                ' '
                            } else {
                                c
                            }
                        })
                        .filter(|c| *c == '\n' || !c.is_control())
                        .take(room),
                );
                Self::edited(form);
            }
            UiAction::Activate if form.field < SAVE => form.field += 1,
            UiAction::Activate if form.field == SAVE => {
                if form.saving {
                    return vec![TuiAction::notify(
                        NoticeLevel::Info,
                        "The memory is being saved",
                    )];
                }
                return match draft(form) {
                    Ok(draft) => vec![TuiAction::App(AppCommand::SaveMemory(Box::new(draft)))],
                    Err(problem) => vec![TuiAction::notify(NoticeLevel::Warn, problem)],
                };
            }
            UiAction::Activate => {
                let Some(duplicate) = form.duplicates.get(form.field - FIRST_DUPLICATE) else {
                    return Vec::new();
                };
                let text = form.text.trim();
                if text.is_empty() {
                    return Vec::new();
                }
                return vec![TuiAction::App(AppCommand::UpdateMemory {
                    memory_id: duplicate.memory_id.clone(),
                    expected_revision: duplicate.revision,
                    description: Some(remember_description(text)),
                    body: Some(text.to_owned()),
                })];
            }
            UiAction::Cancel => {
                form.duplicates.clear();
                return vec![TuiAction::Navigation(NavAction::Back)];
            }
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
        let form = &ctx.state.ui.remember;
        let width = usize::from(area.width);
        let derived = remember_name(form);
        let name = if form.name.trim().is_empty() {
            if derived.is_empty() {
                "(from the text)".to_owned()
            } else {
                format!("{derived}  (from the text)")
            }
        } else {
            form.name.clone()
        };
        let values: [String; 5] = [
            one_line(&form.text.replace('\n', " ⏎ "), MAX_REMEMBER_CHARS),
            format!(
                "{}  ({})",
                REMEMBER_TYPES[form.memory_type % REMEMBER_TYPES.len()].as_str(),
                type_hint(form.memory_type)
            ),
            format!(
                "{}  ({})",
                REMEMBER_SCOPES[form.scope % REMEMBER_SCOPES.len()].as_str(),
                scope_hint(form.scope)
            ),
            name,
            if form.saving {
                "saving...".to_owned()
            } else {
                "press Enter to save".to_owned()
            },
        ];
        let label_width = FIELDS.iter().map(|f| f.len()).max().unwrap_or(0);
        let mut lines: Vec<Line<'static>> = FIELDS
            .iter()
            .zip(values)
            .enumerate()
            .map(|(index, (label, value))| {
                let focused = index == form.field;
                let pointer = if focused { glyphs.pointer } else { " " };
                let cursor = if focused && matches!(index, TEXT | NAME) {
                    "_"
                } else {
                    ""
                };
                let choice = if focused && matches!(index, TYPE | SCOPE) {
                    "  (Left/Right changes)"
                } else {
                    ""
                };
                let style = if focused { theme.selection } else { theme.base };
                Line::from(rich::truncate(
                    vec![
                        Span::styled(format!("{pointer} {label:<label_width$}  "), style),
                        Span::styled(format!("{}{cursor}", rich::clean(&value, 1)), theme.base),
                        Span::styled(choice, theme.dim),
                    ],
                    width,
                    glyphs.ellipsis,
                ))
            })
            .collect();
        if !form.duplicates.is_empty() {
            lines.push(Line::default());
            lines.push(Line::from(rich::truncate(
                vec![Span::styled(
                    "Already remembered (Enter on one updates it instead):",
                    theme.warn,
                )],
                width,
                glyphs.ellipsis,
            )));
            for (index, duplicate) in form.duplicates.iter().enumerate() {
                let focused = form.field == FIRST_DUPLICATE + index;
                let pointer = if focused { glyphs.pointer } else { " " };
                let style = if focused { theme.selection } else { theme.base };
                let scope = duplicate.scope.map_or("?", |s| s.as_str());
                let kind = duplicate.memory_type.map_or("?", |t| t.as_str());
                lines.push(Line::from(rich::truncate(
                    vec![
                        Span::styled(
                            format!(
                                "{pointer} {} ({kind}, {scope}, r{})",
                                one_line(&duplicate.name, 64),
                                duplicate.revision
                            ),
                            style,
                        ),
                        Span::styled(
                            format!("  {}", one_line(&duplicate.description, 200)),
                            theme.dim,
                        ),
                    ],
                    width,
                    glyphs.ellipsis,
                )));
            }
        }
        lines.push(Line::default());
        lines.push(Line::from(rich::truncate(
            vec![Span::styled(
                "Up/Down or Tab moves, Enter next field / save, Esc cancels. The agent sees the \
                 first line in its memory index.",
                theme.dim,
            )],
            width,
            glyphs.ellipsis,
        )));
        frame.render_widget(Paragraph::new(lines), area);
    }
}

fn type_hint(index: usize) -> &'static str {
    match REMEMBER_TYPES[index % REMEMBER_TYPES.len()].as_str() {
        "project" => "a fact about this project",
        "feedback" => "how you want the agent to work",
        "user" => "about you",
        _ => "a pointer to an external resource",
    }
}

fn scope_hint(index: usize) -> &'static str {
    match REMEMBER_SCOPES[index % REMEMBER_SCOPES.len()].as_str() {
        "project" => "every session of this project",
        "user" => "you, in every project",
        "workspace" => "sessions of this workspace",
        _ => "this session and its sub-agents",
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_draft_defaults_to_a_project_fact() {
        let form = RememberUi {
            text: "Deploys go through `make release`\nnever by hand".into(),
            ..RememberUi::default()
        };
        let draft = draft(&form).unwrap();
        assert_eq!(draft.name, "deploys-go-through-make-release-never");
        assert_eq!(draft.memory_type.as_str(), "project");
        assert_eq!(draft.scope.as_str(), "project");
        assert_eq!(draft.description, "Deploys go through `make release`");
        assert_eq!(
            draft.body,
            "Deploys go through `make release`\nnever by hand"
        );
        assert!(super::draft(&RememberUi::default()).is_err());
    }
}
