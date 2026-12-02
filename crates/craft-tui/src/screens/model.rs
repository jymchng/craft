//! The model picker (`/model`, Alt+P).
//!
//! Lists what `model.list` reports, one row per model: provider and id,
//! display name, context window and capability tags, the session's current
//! model marked with a check. For a model with the `reasoning` capability
//! ←/→ choose the reasoning effort (`default` clears the override). Enter
//! sends `session.set_model` with only what changed; the daemon validates
//! it and the change applies from the **next** turn (a running turn keeps
//! its model), which the picker says. Esc keeps the model, as Claude Code's
//! "Kept model as …" does.
//!
//! Owns `UiState::controls.model`.

use craft_protocol::dto::{ModelInfo, SessionConfig};
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{AppCommand, ClientAction, ModelChange, NavAction, TuiAction, UiAction};
use crate::components::{rich, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::screens::conversation::blocks::token_count;
use crate::state::controls::EFFORTS;
use crate::state::{AppState, ApplicationCache, NoticeLevel, UiState};

/// The model picker overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct ModelScreen;

/// Rows below the list: effort, a blank row and the key hint.
const FOOTER_ROWS: u16 = 3;

fn config(app: &ApplicationCache) -> Option<&SessionConfig> {
    app.open.as_ref().map(|view| &view.session.configuration)
}

fn models(app: &ApplicationCache) -> &[ModelInfo] {
    app.controls.models.as_deref().unwrap_or(&[])
}

/// True when `model` is the session's configured model.
#[must_use]
pub fn is_current(model: &ModelInfo, config: &SessionConfig) -> bool {
    config.model.as_deref() == Some(model.id.as_str())
        && config
            .provider
            .as_deref()
            .is_none_or(|provider| provider == model.provider_id)
}

/// The row of the session's current model.
#[must_use]
pub fn current_index(app: &ApplicationCache) -> Option<usize> {
    let config = config(app)?;
    models(app).iter().position(|m| is_current(m, config))
}

/// Whether the model accepts a reasoning effort.
#[must_use]
pub fn supports_reasoning(model: &ModelInfo) -> bool {
    model.capabilities.iter().any(|c| c == "reasoning")
}

/// Index into [`EFFORTS`] of the session's effort (0: no override; an
/// effort the picker does not know also shows as the override it is not).
fn session_effort(config: Option<&SessionConfig>) -> usize {
    config
        .and_then(|c| c.reasoning_effort.as_deref())
        .and_then(|effort| EFFORTS.iter().position(|e| *e == effort))
        .unwrap_or(0)
}

/// The effort the picker shows: chosen, else the session's.
fn shown_effort(ui: &UiState, app: &ApplicationCache) -> usize {
    ui.controls
        .model
        .effort
        .unwrap_or_else(|| session_effort(config(app)))
}

/// What Enter on `model` with effort `effort` would change.
#[must_use]
pub fn change_for(
    model: &ModelInfo,
    effort: Option<usize>,
    current: &SessionConfig,
) -> ModelChange {
    let mut change = ModelChange::default();
    if current.provider.as_deref() != Some(model.provider_id.as_str()) {
        change.provider = Some(Some(model.provider_id.clone()));
    }
    if current.model.as_deref() != Some(model.id.as_str()) {
        change.model = Some(Some(model.id.clone()));
    }
    let wanted = if supports_reasoning(model) {
        effort.map(|index| {
            EFFORTS
                .get(index)
                .filter(|_| index > 0)
                .map(|e| (*e).to_owned())
        })
    } else {
        // A model without reasoning cannot keep an effort override.
        current.reasoning_effort.as_ref().map(|_| None)
    };
    if let Some(wanted) = wanted
        && wanted != current.reasoning_effort
    {
        change.effort = Some(wanted);
    }
    change
}

/// "Left/right arrows" in the glyph set of the terminal.
#[must_use]
pub fn arrows(glyphs: crate::themes::Glyphs) -> &'static str {
    if glyphs.up == "↑" {
        "←/→"
    } else {
        "Left/Right"
    }
}

fn context_label(model: &ModelInfo) -> String {
    model.context_window.map_or_else(
        || "context unknown".to_owned(),
        |w| format!("{} context", token_count(w)),
    )
}

impl Screen for ModelScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::MODEL,
            "Select model",
            "choose the model of this session",
        )
        .needs_session()
        .parent(routes::CONVERSATION)
        .unlisted()
    }

    fn on_enter(&self, state: &AppState) -> Vec<TuiAction> {
        let mut actions = vec![TuiAction::screen("place")];
        if state.app.controls.models.is_none() {
            actions.insert(0, TuiAction::Client(ClientAction::LoadModels));
        }
        actions
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let list = models(ctx.app);
        let len = list.len();
        let page = isize::try_from(ctx.page.saturating_sub(usize::from(FOOTER_ROWS) + 1).max(1))
            .unwrap_or(1);
        let picker = &mut ui.controls.model;
        match action {
            UiAction::Screen(name) if name == "place" => {
                picker.effort = None;
                picker.placed = current_index(ctx.app).is_some();
                picker.selected = current_index(ctx.app).unwrap_or(0);
            }
            UiAction::Move(delta) => picker.selected = move_selection(picker.selected, *delta, len),
            UiAction::Page(pages) => {
                picker.selected = move_selection(picker.selected, pages.saturating_mul(page), len);
            }
            UiAction::First => picker.selected = 0,
            UiAction::Last => picker.selected = len.saturating_sub(1),
            UiAction::NextTab | UiAction::PrevTab => {
                let reasoning = list.get(picker.selected).is_some_and(supports_reasoning);
                if reasoning {
                    let current = picker
                        .effort
                        .unwrap_or_else(|| session_effort(config(ctx.app)));
                    let next = if matches!(action, UiAction::NextTab) {
                        (current + 1).min(EFFORTS.len() - 1)
                    } else {
                        current.saturating_sub(1)
                    };
                    picker.effort = Some(next);
                }
            }
            UiAction::Activate => {
                let (Some(model), Some(current)) = (list.get(picker.selected), config(ctx.app))
                else {
                    return Vec::new();
                };
                let change = change_for(model, picker.effort, current);
                return vec![TuiAction::App(AppCommand::SetModel(change))];
            }
            UiAction::Cancel => {
                let kept = config(ctx.app)
                    .and_then(|c| c.model.clone())
                    .unwrap_or_else(|| "the default".to_owned());
                return vec![
                    TuiAction::Navigation(NavAction::Back),
                    TuiAction::notify(NoticeLevel::Info, format!("Kept model as {kept}")),
                ];
            }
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
        let app = &state.app;
        let list = models(app);
        let Some(current) = config(app) else {
            widgets::empty_state(frame, area, "Open a session first.", theme);
            return;
        };
        if app.controls.models.is_none() {
            widgets::empty_state(
                frame,
                area,
                "Loading the models the providers offer...",
                theme,
            );
            return;
        }
        if list.is_empty() {
            widgets::empty_state(frame, area, "The daemon lists no models.", theme);
            return;
        }
        let picker = &state.ui.controls.model;
        let selected = picker.selected.min(list.len() - 1);
        let rows_area = Rect {
            height: area.height.saturating_sub(FOOTER_ROWS).max(1),
            ..area
        };
        let height = usize::from(rows_area.height);
        let start = widgets::window_start(selected, list.len(), height);
        let id_width = list
            .iter()
            .map(|m| rich::width(&m.provider_id) + rich::width(&m.id) + 1)
            .max()
            .unwrap_or(0)
            .min(width / 2);
        let mut lines: Vec<Line<'static>> = Vec::new();
        for (index, model) in list.iter().enumerate().skip(start).take(height) {
            let chosen = index == selected;
            let style = if chosen { theme.selection } else { theme.base };
            let pointer = if chosen { glyphs.pointer } else { " " };
            let mark = if is_current(model, current) {
                glyphs.check
            } else {
                " "
            };
            let mut id = rich::truncate(
                vec![Span::styled(
                    format!("{}/{}", model.provider_id, model.id),
                    style,
                )],
                id_width,
                glyphs.ellipsis,
            );
            rich::pad(&mut id, id_width, style);
            let mut spans = vec![Span::styled(format!("{pointer} {mark} "), style)];
            spans.extend(id);
            let mut facts = Vec::new();
            if model.name != model.id {
                facts.push(model.name.clone());
            }
            facts.push(context_label(model));
            if !model.capabilities.is_empty() {
                facts.push(model.capabilities.join(" "));
            }
            let detail = format!("  {}", facts.join(glyphs.middot));
            spans.push(Span::styled(detail, theme.dim));
            lines.push(Line::from(rich::truncate(spans, width, glyphs.ellipsis)));
        }
        frame.render_widget(Paragraph::new(lines), rows_area);
        if area.height <= FOOTER_ROWS {
            return;
        }
        let footer = Rect {
            y: area.y + area.height - FOOTER_ROWS,
            height: FOOTER_ROWS,
            ..area
        };
        let model = &list[selected];
        let effort_line = if supports_reasoning(model) {
            let effort = EFFORTS
                .get(shown_effort(&state.ui, app))
                .copied()
                .unwrap_or("default");
            Line::from(vec![
                Span::styled("  Effort  ", theme.dim),
                Span::styled(format!("< {effort} >"), theme.accent),
                Span::styled(format!("  ({} to adjust)", arrows(glyphs)), theme.dim),
            ])
        } else {
            Line::styled("  Effort  not supported by this model", theme.dim)
        };
        let mut notes = String::from("  Applies from the next turn");
        if app.controls.models_truncated {
            notes.push_str(" · more models exist than are listed");
        }
        let hint = format!(
            "  {}/{} select{}{} effort{}Enter set{}Esc keep",
            glyphs.up,
            glyphs.down,
            glyphs.middot,
            arrows(glyphs),
            glyphs.middot,
            glyphs.middot
        );
        let footer_lines = vec![
            Line::from(rich::truncate(effort_line.spans, width, glyphs.ellipsis)),
            Line::from(rich::truncate(
                vec![Span::styled(notes, theme.dim)],
                width,
                glyphs.ellipsis,
            )),
            Line::from(rich::truncate(
                vec![Span::styled(hint, theme.dim)],
                width,
                glyphs.ellipsis,
            )),
        ];
        frame.render_widget(Paragraph::new(footer_lines), footer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn model(id: &str, reasoning: bool) -> ModelInfo {
        ModelInfo {
            id: id.to_owned(),
            provider_id: "anthropic".to_owned(),
            name: id.to_owned(),
            context_window: Some(200_000),
            max_output_tokens: None,
            capabilities: if reasoning {
                vec!["reasoning".to_owned()]
            } else {
                Vec::new()
            },
        }
    }

    #[test]
    fn only_what_changed_is_sent() {
        let current = SessionConfig {
            provider: Some("anthropic".into()),
            model: Some("a".into()),
            reasoning_effort: Some("high".into()),
            ..SessionConfig::default()
        };
        assert!(change_for(&model("a", true), None, &current).is_empty());
        let other = change_for(&model("b", true), None, &current);
        assert_eq!(other.model, Some(Some("b".into())));
        assert_eq!(other.provider, None);
        assert_eq!(other.effort, None);
        let effort = change_for(&model("a", true), Some(1), &current);
        assert_eq!(effort.effort, Some(Some("low".into())));
        let cleared = change_for(&model("a", true), Some(0), &current);
        assert_eq!(cleared.effort, Some(None));
        // A model without reasoning drops the override.
        let plain = change_for(&model("c", false), Some(3), &current);
        assert_eq!(plain.effort, Some(None));
    }
}
