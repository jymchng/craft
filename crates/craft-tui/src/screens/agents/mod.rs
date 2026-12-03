//! The agent hub: every session of the daemon at a glance
//! (`docs/tui/agent-hub-research.md` §10, phase 0).
//!
//! A second [`Presentation::Primary`] screen next to the conversation: it
//! replaces the conversation instead of floating above it. `Left` twice on
//! an empty composer detaches from the open session and shows the hub;
//! `Enter` or `Right` on a row attaches again through the ordinary open
//! path; `Esc` returns to the conversation the hub was reached from (or
//! leaves when it was opened directly with `craft agents`).
//!
//! Contract (see [`Screen`]): the screen owns `UiState::hub` (selection,
//! dispatch input, peek, filter, rename, local preference edits) and emits
//! typed actions for everything else: opening a session, dispatching,
//! renaming, stopping, archiving, deciding approvals and saving the
//! principal's preferences (pins, manual order, folded groups) are executed
//! by the dispatcher. Rows are derived by `state::hub::rows` from server
//! data only.
//!
//! The dispatch input has the focus, so printable keys are text. List
//! commands are non-printing keys or `Alt`/`Ctrl` chords; `Space`, `Right`,
//! `Home`, `End` and `?` act on the list only while the input is empty.

pub mod layout;
mod render;

use crossterm::event::KeyCode;
use ratatui::Frame;
use ratatui::layout::Rect;

use super::{Presentation, RenderContext, Screen, UpdateContext};
use crate::actions::{
    AppCommand, ClientAction, NavAction, NavTarget, SystemAction, TuiAction, UiAction,
};
use crate::commands::keybindings::{KeyChord, KeyScope};
use crate::navigation::{RouteDefinition, routes};
use crate::screens::conversation::prompt;
use crate::state::hub::{
    self, HubGroup, HubKey, HubLine, HubOrigin, HubRow, PrefEdit, STOP_WINDOW_MS,
};
use crate::state::ui::MAX_FIELD_CHARS;
use crate::state::{AppState, NoticeLevel, UiState};

/// The agent hub screen.
#[derive(Debug, Clone, Copy, Default)]
pub struct AgentsScreen;

/// Whether the approval prompt shows its whole subject in `area` (the
/// hub's prompt region). Approving from the hub requires it.
#[must_use]
pub fn prompt_fits(ctx: &RenderContext<'_>, area: Rect) -> bool {
    prompt::wanted_rows(ctx, area.width).is_none_or(|(full, _)| full <= area.height)
}

/// What the screen's update works on: the rows, the lines and the selected
/// line for the current state.
struct View<'a> {
    rows: Vec<HubRow<'a>>,
    lines: Vec<HubLine>,
    selected: usize,
    page: usize,
}

impl<'a> View<'a> {
    fn new(ui: &UiState, ctx: &UpdateContext<'a>) -> Self {
        let rows = hub::rows_of(ctx.app, &ui.hub);
        let height = u16::try_from(ctx.page).unwrap_or(u16::MAX);
        let body = Rect::new(0, 0, ui.terminal.size.0, height);
        let (lines, selected, _) = layout::list_view(ui, &rows, body);
        let page = usize::from(layout::current(ui, body).list.height).max(2) - 1;
        Self {
            rows,
            lines,
            selected,
            page,
        }
    }

    fn key(&self, index: usize) -> Option<HubKey> {
        self.lines.get(index).and_then(|line| line.key(&self.rows))
    }

    fn row(&self) -> Option<&HubRow<'a>> {
        match self.lines.get(self.selected) {
            Some(HubLine::Row(index)) => self.rows.get(*index),
            _ => None,
        }
    }

    /// The selectable line `steps` selectable lines away (clamped). With
    /// `rows_only` (the peek is open) headers are skipped: the peek moves
    /// from session to session.
    fn step(&self, steps: isize, rows_only: bool) -> Option<HubKey> {
        let selectable: Vec<usize> = (0..self.lines.len())
            .filter(|i| match self.lines.get(*i) {
                Some(HubLine::Row(_)) => true,
                Some(HubLine::Note(_)) | None => false,
                Some(_) => !rows_only,
            })
            .collect();
        let current = selectable
            .iter()
            .position(|i| *i >= self.selected)
            .unwrap_or(0);
        // From a line that is skipped, the first step lands on the next row.
        let on_skipped = !selectable.contains(&self.selected);
        let steps = if on_skipped && steps > 0 {
            steps - 1
        } else {
            steps
        };
        let target = current
            .saturating_add_signed(steps)
            .min(selectable.len().saturating_sub(1));
        selectable.get(target).and_then(|i| self.key(*i))
    }

    fn edge(&self, last: bool) -> Option<HubKey> {
        let mut indexes = 0..self.lines.len();
        let found = if last {
            indexes.rfind(|i| self.key(*i).is_some())
        } else {
            indexes.find(|i| self.key(*i).is_some())
        };
        found.and_then(|i| self.key(i))
    }

    /// The next (`forward`) or previous group header, staying put at the
    /// first and last one.
    fn group_jump(&self, forward: bool) -> Option<HubKey> {
        let header = |i: &usize| matches!(self.lines.get(*i), Some(HubLine::Header { .. }));
        let found = if forward {
            (self.selected + 1..self.lines.len()).find(header)
        } else {
            (0..self.selected).rev().find(header)
        };
        found.and_then(|i| self.key(i))
    }
}

fn push_char(field: &mut String, c: char) {
    if !c.is_control() && field.chars().count() < MAX_FIELD_CHARS {
        field.push(c);
    }
}

/// Typing into a one-line field (filter, rename).
fn edit_field(field: &mut String, chord: KeyChord) {
    match chord.code {
        KeyCode::Backspace => {
            field.pop();
        }
        _ => {
            if let Some(c) = chord.text_char() {
                push_char(field, c);
            }
        }
    }
}

impl AgentsScreen {
    fn open(row: &HubRow<'_>) -> Vec<TuiAction> {
        vec![TuiAction::open_session(
            routes::CONVERSATION,
            row.session.id.clone(),
        )]
    }

    /// `Enter`: dispatch the input, or act on the selected line.
    fn enter(ui: &mut UiState, view: &View<'_>) -> Vec<TuiAction> {
        if let Some(text) = ui.hub.input.take() {
            return vec![TuiAction::App(AppCommand::Dispatch(text))];
        }
        match view.lines.get(view.selected) {
            Some(HubLine::Header { group, .. }) => {
                let group = *group;
                ui.hub.toggle_collapsed(group);
                ui.hub.selected = Some(HubKey::Header(group));
                vec![TuiAction::Client(ClientAction::SaveHubPreferences)]
            }
            Some(HubLine::More { .. }) => {
                ui.hub.idle_unfolded = true;
                Vec::new()
            }
            Some(HubLine::Row(_)) => view.row().map(Self::open).unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// `Shift+Up` / `Shift+Down`: move the selected row one place within its
    /// group. The new order of the whole group becomes the manual order
    /// (the pin order in `Pinned`), saved for every client of the principal.
    fn reorder(ui: &mut UiState, view: &View<'_>, up: bool) -> Vec<TuiAction> {
        let Some(row) = view.row().filter(|row| row.depth == 0) else {
            return vec![TuiAction::notify(
                NoticeLevel::Info,
                "Select a session row to move it",
            )];
        };
        let group = row.group;
        let id = row.session.id.clone();
        let mut ids: Vec<_> = view
            .rows
            .iter()
            .filter(|r| r.group == group && r.depth == 0)
            .map(|r| r.session.id.clone())
            .collect();
        let Some(index) = ids.iter().position(|s| s == &id) else {
            return Vec::new();
        };
        let target = if up {
            index.checked_sub(1)
        } else {
            Some(index + 1).filter(|t| *t < ids.len())
        };
        let Some(target) = target else {
            return Vec::new();
        };
        ids.swap(index, target);
        let edit = if group == HubGroup::Pinned {
            PrefEdit::PinOrder(ids)
        } else {
            PrefEdit::Order(ids)
        };
        ui.hub.prefs.edit(edit);
        ui.hub.selected = Some(HubKey::Row(id));
        vec![TuiAction::Client(ClientAction::SaveHubPreferences)]
    }

    /// `Space`: open or close the peek panel of the selected row; on a row
    /// waiting for an approval the approval prompt opens with it.
    fn peek(ui: &mut UiState, ctx: &UpdateContext<'_>, view: &View<'_>) -> Vec<TuiAction> {
        if ui.hub.peek {
            ui.hub.peek = false;
            return Vec::new();
        }
        let Some(row) = view.row() else {
            return vec![TuiAction::notify(
                NoticeLevel::Info,
                "Select a session row to peek at it",
            )];
        };
        let mut actions = vec![TuiAction::Client(ClientAction::PeekSession(
            row.session.id.clone(),
        ))];
        if ctx.client.caps.approve
            && let Some(approval) = row.approvals.first()
        {
            actions.push(TuiAction::Ui(UiAction::ShowApproval(approval.id.clone())));
        }
        actions
    }

    /// `Alt+x`: a running row is interrupted first (a second press within
    /// two seconds archives); an idle row is archived after a confirmation.
    fn stop(ui: &mut UiState, ctx: &UpdateContext<'_>, view: &View<'_>) -> Vec<TuiAction> {
        let Some(row) = view.row() else {
            return vec![TuiAction::notify(
                NoticeLevel::Info,
                "Select a session row to stop or archive it",
            )];
        };
        let id = row.session.id.clone();
        let archive = TuiAction::confirm(
            "Archive session?",
            format!(
                "\"{}\" leaves the active lists; its history is kept and the sessions browser \
                 still finds it.",
                row.session.title
            ),
            TuiAction::App(AppCommand::Archive(id.clone())),
        );
        let armed = ui
            .hub
            .stop_armed
            .as_ref()
            .is_some_and(|(armed, until)| armed == &id && ctx.now <= *until);
        let working = row.state_group == HubGroup::Running
            || matches!(
                row.session.status,
                craft_protocol::dto::SessionStatus::WaitingForApproval
                    | craft_protocol::dto::SessionStatus::WaitingForInput
            );
        if armed || !working {
            ui.hub.stop_armed = None;
            return vec![archive];
        }
        ui.hub.stop_armed = Some((
            id.clone(),
            ctx.now + chrono::Duration::milliseconds(STOP_WINDOW_MS),
        ));
        vec![
            TuiAction::App(AppCommand::Stop(id)),
            TuiAction::notify(
                NoticeLevel::Info,
                "Interrupt requested; Alt+X again within 2 s archives the session",
            ),
        ]
    }

    /// `Esc`: close the peek, clear the filter, clear the input, then return
    /// to the conversation the hub was reached from or leave.
    fn cancel(ui: &mut UiState) -> Vec<TuiAction> {
        let hub = &mut ui.hub;
        if hub.peek {
            hub.peek = false;
            return Vec::new();
        }
        if hub.filtering || hub.filtered() {
            hub.filtering = false;
            hub.filter.clear();
            return Vec::new();
        }
        if !hub.input.is_empty() {
            let text = hub.input.text();
            hub.input.remember(&text);
            hub.input.clear();
            return Vec::new();
        }
        if hub.stop_armed.take().is_some() {
            return Vec::new();
        }
        match (hub.origin, hub.came_from.clone()) {
            (HubOrigin::Conversation, Some(session)) => vec![TuiAction::Navigation(NavAction::To(
                NavTarget::session(routes::CONVERSATION, session),
            ))],
            (HubOrigin::Conversation, None) => vec![TuiAction::navigate(routes::CONVERSATION)],
            (HubOrigin::Direct, _) => vec![TuiAction::System(SystemAction::Quit)],
        }
    }

    fn select(ui: &mut UiState, key: Option<HubKey>) -> Vec<TuiAction> {
        let Some(key) = key else {
            return Vec::new();
        };
        let peeked = match (&key, ui.hub.peek) {
            (HubKey::Row(id), true) if ui.hub.selected.as_ref() != Some(&key) => Some(id.clone()),
            _ => None,
        };
        ui.hub.selected = Some(key);
        peeked
            .map(|id| vec![TuiAction::Client(ClientAction::PeekSession(id))])
            .unwrap_or_default()
    }

    /// Keys while a title is edited in place.
    fn renaming(ui: &mut UiState, action: &UiAction) -> Vec<TuiAction> {
        let Some((session, title)) = ui.hub.rename.as_mut() else {
            return Vec::new();
        };
        match action {
            UiAction::Input(chord) => edit_field(title, *chord),
            UiAction::Paste(text) => text.chars().for_each(|c| push_char(title, c)),
            UiAction::Screen(name) if name == "hub:peek" => push_char(title, ' '),
            UiAction::Screen(name) if name == "hub:help" => push_char(title, '?'),
            UiAction::Screen(name) if name == "hub:enter" => {
                let session_id = session.clone();
                let title = title.clone();
                ui.hub.rename = None;
                return vec![TuiAction::App(AppCommand::RenameSession {
                    session_id,
                    title,
                })];
            }
            UiAction::Cancel => ui.hub.rename = None,
            _ => {}
        }
        Vec::new()
    }

    /// Keys while the filter field has the focus.
    fn filtering(ui: &mut UiState, action: &UiAction) -> Option<Vec<TuiAction>> {
        let hub = &mut ui.hub;
        match action {
            UiAction::Input(chord) => edit_field(&mut hub.filter, *chord),
            UiAction::Paste(text) => text.chars().for_each(|c| push_char(&mut hub.filter, c)),
            UiAction::Screen(name) if name == "hub:peek" => push_char(&mut hub.filter, ' '),
            UiAction::Screen(name) if name == "hub:help" => push_char(&mut hub.filter, '?'),
            UiAction::Screen(name) if name == "hub:enter" => hub.filtering = false,
            UiAction::Cancel => {
                hub.filtering = false;
                hub.filter.clear();
            }
            // Moving the selection works while filtering.
            _ => return None,
        }
        Some(Vec::new())
    }
}

impl Screen for AgentsScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::AGENTS,
            "Agents",
            "every session at a glance: what needs you, what runs, what is idle",
        )
    }

    fn presentation(&self) -> Presentation {
        Presentation::Primary
    }

    fn key_scopes(&self, _state: &AppState) -> Vec<KeyScope> {
        // No list scope: printable keys are text for the dispatch input.
        vec![KeyScope::screen(routes::AGENTS)]
    }

    fn on_enter(&self, state: &AppState) -> Vec<TuiAction> {
        let mut actions = vec![TuiAction::Client(ClientAction::HubPoll)];
        if state.app.workspaces.is_empty() {
            actions.push(TuiAction::Client(ClientAction::LoadWorkspaces));
        }
        actions
    }

    #[allow(clippy::too_many_lines)]
    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        if ui.hub.rename.is_some() {
            return Self::renaming(ui, action);
        }
        if ui.hub.filtering
            && let Some(actions) = Self::filtering(ui, action)
        {
            return actions;
        }
        let view = View::new(ui, ctx);
        let input_empty = ui.hub.input.is_empty();
        let page = isize::try_from(view.page).unwrap_or(isize::MAX);
        match action {
            UiAction::Input(chord) => {
                ui.hub.input.handle_key(*chord);
            }
            UiAction::Paste(text) => {
                let fitted = ui.hub.input.insert_str(text);
                if !fitted {
                    return vec![TuiAction::notify(
                        NoticeLevel::Warn,
                        "The pasted text was truncated to the input limit",
                    )];
                }
            }
            UiAction::Move(delta) => {
                let peek = ui.hub.peek;
                return Self::select(ui, view.step(*delta, peek));
            }
            UiAction::Page(pages) => {
                return Self::select(ui, view.step(pages.saturating_mul(page), false));
            }
            UiAction::First | UiAction::Last if !input_empty => {
                let code = if matches!(action, UiAction::First) {
                    KeyCode::Home
                } else {
                    KeyCode::End
                };
                ui.hub.input.handle_key(KeyChord::plain(code));
            }
            UiAction::First => return Self::select(ui, view.edge(false)),
            UiAction::Last => return Self::select(ui, view.edge(true)),
            UiAction::Cancel => return Self::cancel(ui),
            UiAction::Screen(name) => match name.as_str() {
                "hub:enter" => return Self::enter(ui, &view),
                "hub:open" if !input_empty => {
                    ui.hub.input.handle_key(KeyChord::plain(KeyCode::Right));
                }
                "hub:open" => return view.row().map(Self::open).unwrap_or_default(),
                "hub:peek" if !input_empty => {
                    ui.hub.input.insert_char(' ');
                }
                "hub:peek" => return Self::peek(ui, ctx, &view),
                "hub:help" if !input_empty => {
                    ui.hub.input.insert_char('?');
                }
                "hub:help" => return vec![TuiAction::navigate(routes::HELP)],
                "hub:group_prev" => return Self::select(ui, view.group_jump(false)),
                "hub:group_next" => return Self::select(ui, view.group_jump(true)),
                "hub:find" => ui.hub.filtering = true,
                "hub:pin" => {
                    let Some(row) = view.row() else {
                        return Vec::new();
                    };
                    let id = row.session.id.clone();
                    let pinned = ui.hub.toggle_pin(&id);
                    ui.hub.selected = Some(HubKey::Row(id));
                    let text = match (pinned, ui.hub.prefs.supported) {
                        (true, Some(false)) => {
                            "Pinned (this server keeps no hub preferences: until craft exits)"
                        }
                        (true, _) => "Pinned",
                        (false, _) => "Unpinned",
                    };
                    return vec![
                        TuiAction::Client(ClientAction::SaveHubPreferences),
                        TuiAction::notify(NoticeLevel::Info, text),
                    ];
                }
                "hub:move_up" => return Self::reorder(ui, &view, true),
                "hub:move_down" => return Self::reorder(ui, &view, false),
                "hub:rename" => {
                    if let Some(row) = view.row() {
                        ui.hub.rename = Some((row.session.id.clone(), row.session.title.clone()));
                    }
                }
                "hub:stop" => return Self::stop(ui, ctx, &view),
                "hub:children" => {
                    let Some(row) = view.row() else {
                        return Vec::new();
                    };
                    if row.children == 0 {
                        return vec![TuiAction::notify(
                            NoticeLevel::Info,
                            "This session has no child sessions",
                        )];
                    }
                    let id = row.session.id.clone();
                    if !ui.hub.expanded.remove(&id) {
                        ui.hub.expanded.insert(id);
                    }
                }
                _ => {}
            },
            _ => {}
        }
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        render::render(ctx, frame, area);
    }
}

#[cfg(test)]
mod tests;
