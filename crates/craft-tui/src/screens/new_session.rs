//! The new-session form (PRD 07 §10): title, workspace, project, execution
//! mode and an optional first message.
//!
//! The workspace is chosen from `workspace.list` (Left/Right cycles; a
//! workspace also determines the project). Without a workspace a project id
//! can be typed. The first message is not part of `session.create`: it is
//! sent as the first turn once the new session is open.
//!
//! Owns `UiState::new_session`. Submitting emits `AppCommand::CreateSession`;
//! validation of ids and permissions stays with the server.

use craft_protocol::methods::SessionCreateParams;
use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext};
use crate::actions::{AppCommand, ClientAction, NavAction, TuiAction, UiAction};
use crate::commands::keybindings::KeyScope;
use crate::components::rich;
use crate::navigation::{RouteDefinition, routes};
use crate::state::ui::MAX_FIELD_CHARS;
use crate::state::{AppState, ApplicationCache, NewSessionUi, NoticeLevel, UiState};
use crossterm::event::KeyCode;

/// The new-session form.
#[derive(Debug, Clone, Copy, Default)]
pub struct NewSessionScreen;

/// The fields of the form, in order.
pub const FIELDS: [&str; 6] = [
    "Title",
    "Workspace",
    "Project",
    "Mode",
    "First message",
    "Create",
];
const TITLE: usize = 0;
const WORKSPACE: usize = 1;
const PROJECT: usize = 2;
const MODE: usize = 3;
const MESSAGE: usize = 4;
const CREATE: usize = 5;

fn text_field(form: &mut NewSessionUi) -> Option<&mut String> {
    match form.field {
        TITLE => Some(&mut form.title),
        PROJECT => Some(&mut form.project),
        MESSAGE => Some(&mut form.message),
        _ => None,
    }
}

/// The parameters the form stands for, or what is wrong with it.
///
/// # Errors
///
/// A message for the user when a typed id is not well-formed.
pub fn params(form: &NewSessionUi, app: &ApplicationCache) -> Result<SessionCreateParams, String> {
    let mut params = SessionCreateParams {
        title: (!form.title.trim().is_empty()).then(|| form.title.trim().to_owned()),
        execution_mode: Some(form.mode()),
        ..SessionCreateParams::default()
    };
    match form
        .workspace
        .checked_sub(1)
        .and_then(|i| app.workspaces.get(i))
    {
        Some(workspace) => {
            params.workspace_id = Some(workspace.id.clone());
            params.project_id = Some(workspace.project_id.clone());
        }
        None if !form.project.trim().is_empty() => {
            params.project_id = Some(
                form.project
                    .trim()
                    .parse()
                    .map_err(|e| format!("`{}` is not a project id: {e}", form.project.trim()))?,
            );
        }
        None => {}
    }
    Ok(params)
}

impl Screen for NewSessionScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::NEW_SESSION,
            "New session",
            "create a session: workspace, mode, first message",
        )
        .parent(routes::SESSIONS)
    }

    fn key_scopes(&self, _state: &AppState) -> Vec<KeyScope> {
        vec![KeyScope::component("form")]
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::Client(ClientAction::LoadWorkspaces)]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let choices = ctx.app.workspaces.len() + 1;
        let form = &mut ui.new_session;
        form.workspace = form.workspace.min(choices - 1);
        match action {
            UiAction::Move(delta) => {
                form.field = form
                    .field
                    .saturating_add_signed(*delta)
                    .min(FIELDS.len() - 1);
            }
            UiAction::NextTab | UiAction::PrevTab => {
                let forward = matches!(action, UiAction::NextTab);
                match form.field {
                    WORKSPACE => {
                        form.workspace = if forward {
                            (form.workspace + 1) % choices
                        } else {
                            (form.workspace + choices - 1) % choices
                        };
                    }
                    MODE => form.background = !form.background,
                    _ => {}
                }
            }
            UiAction::Input(chord) => match chord.code {
                KeyCode::Backspace => {
                    if let Some(field) = text_field(form) {
                        field.pop();
                    }
                }
                KeyCode::Char(' ') if form.field == MODE && chord.modifiers.is_empty() => {
                    form.background = !form.background;
                }
                _ => {
                    if let (Some(c), Some(field)) = (chord.text_char(), text_field(form))
                        && !c.is_control()
                        && field.chars().count() < MAX_FIELD_CHARS * 10
                    {
                        field.push(c);
                    }
                }
            },
            UiAction::Paste(pasted) => {
                if let Some(field) = text_field(form) {
                    let room = (MAX_FIELD_CHARS * 10).saturating_sub(field.chars().count());
                    field.extend(
                        pasted
                            .chars()
                            .map(|c| if c == '\n' { ' ' } else { c })
                            .filter(|c| !c.is_control())
                            .take(room),
                    );
                }
            }
            UiAction::Activate if form.field < CREATE => form.field += 1,
            UiAction::Activate => {
                return match params(form, ctx.app) {
                    Ok(params) => {
                        let message = form.message.trim().to_owned();
                        *form = NewSessionUi::default();
                        ui.conversation.pending_initial = (!message.is_empty()).then_some(message);
                        vec![TuiAction::App(AppCommand::CreateSession(Box::new(params)))]
                    }
                    Err(problem) => vec![TuiAction::notify(NoticeLevel::Warn, problem)],
                };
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
        let state = ctx.state;
        let form = &state.ui.new_session;
        let width = usize::from(area.width);
        let workspace = form
            .workspace
            .checked_sub(1)
            .and_then(|index| state.app.workspaces.get(index));
        let values: [String; 6] = [
            form.title.clone(),
            workspace.map_or_else(
                || format!("(none)  {} known", state.app.workspaces.len()),
                |w| format!("{}  {}", w.name, w.working_directory),
            ),
            workspace.map_or_else(
                || form.project.clone(),
                |w| format!("{} (from the workspace)", w.project_id),
            ),
            if form.background {
                "background".to_owned()
            } else {
                "foreground".to_owned()
            },
            form.message.clone(),
            "press Enter to create the session".to_owned(),
        ];
        let label_width = FIELDS.iter().map(|f| f.len()).max().unwrap_or(0);
        let mut lines: Vec<Line<'static>> = FIELDS
            .iter()
            .zip(values)
            .enumerate()
            .map(|(index, (label, value))| {
                let focused = index == form.field;
                let pointer = if focused { glyphs.pointer } else { " " };
                let editable = matches!(index, TITLE | PROJECT | MESSAGE)
                    && !(index == PROJECT && workspace.is_some());
                let cursor = if focused && editable { "_" } else { "" };
                let choice = if focused && matches!(index, WORKSPACE | MODE) {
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
        lines.push(Line::default());
        lines.push(Line::from(rich::truncate(
            vec![Span::styled(
                "Up/Down or Tab moves, Enter next field / create, Esc cancels",
                theme.dim,
            )],
            width,
            glyphs.ellipsis,
        )));
        frame.render_widget(Paragraph::new(lines), area);
    }
}
