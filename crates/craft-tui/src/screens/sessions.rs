//! Session browser: an overlay listing sessions with search (PRD 06 §7.3).
//!
//! Each row shows execution state and attachment separately (a session can be
//! running and attached, or running and detached), both as text.
//!
//! Owns `UiState::sessions`. Emits navigation (open the selected session), a
//! confirmation request (archive) and nothing else.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext, move_selection};
use crate::actions::{AppCommand, ClientAction, NavAction, TuiAction, UiAction};
use crate::commands::keybindings::KeyScope;
use crate::components::{text, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::{AppState, ApplicationCache, SessionFilter, UiState, is_active_status};
use craft_protocol::dto::{ExecutionMode, Session, SessionStatus};
use crossterm::event::KeyCode;

/// The session browser.
#[derive(Debug, Clone, Copy, Default)]
pub struct SessionsScreen;

/// One-line description of a session: title, execution state, mode,
/// attachment, pending approvals.
#[must_use]
pub fn describe(session: &Session, open: bool, approvals: usize) -> String {
    let attachment = match (open, session.attached_clients) {
        (true, _) => "open here".to_owned(),
        (false, 0) => "detached".to_owned(),
        (false, n) => format!("{n} attached"),
    };
    let mut row = format!(
        "{}  [{}] {} / {}",
        session.title,
        session.status.as_str().replace('_', " "),
        session.execution_mode,
        attachment
    );
    if approvals > 0 {
        row.push_str(&format!("  ({approvals} approval(s) waiting)"));
    }
    if session.parent_session_id.is_some() {
        row.push_str("  (child agent)");
    }
    row
}

/// The sessions the browser lists for a filter and a search text.
#[must_use]
pub fn visible<'a>(
    app: &'a ApplicationCache,
    filter: SessionFilter,
    search: &str,
) -> Vec<&'a Session> {
    app.search_sessions(search)
        .into_iter()
        .filter(|session| match filter {
            SessionFilter::Recent => true,
            SessionFilter::Active => is_active_status(session.status),
            SessionFilter::Waiting => matches!(
                session.status,
                SessionStatus::WaitingForApproval | SessionStatus::WaitingForInput
            ),
            SessionFilter::Background => session.execution_mode != ExecutionMode::Foreground,
        })
        .collect()
}

impl Screen for SessionsScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::SESSIONS,
            "Sessions",
            "browse, search and open sessions",
        )
        .parent(routes::CONVERSATION)
    }

    fn key_scopes(&self, state: &AppState) -> Vec<KeyScope> {
        if state.ui.sessions.searching {
            vec![KeyScope::component("search")]
        } else {
            vec![
                KeyScope::screen(routes::SESSIONS),
                KeyScope::component("list"),
            ]
        }
    }

    fn on_enter(&self, _state: &AppState) -> Vec<TuiAction> {
        vec![TuiAction::Client(ClientAction::Refresh)]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let browser = &mut ui.sessions;
        let visible = visible(ctx.app, browser.filter, &browser.search);
        let len = visible.len();
        browser.selected = browser.selected.min(len.saturating_sub(1));
        let page = isize::try_from(ctx.page.max(2) - 1).unwrap_or(isize::MAX);
        match action {
            UiAction::Move(delta) => {
                browser.selected = move_selection(browser.selected, *delta, len)
            }
            UiAction::Page(pages) => {
                browser.selected =
                    move_selection(browser.selected, pages.saturating_mul(page), len);
            }
            UiAction::First => browser.selected = 0,
            UiAction::Last => browser.selected = len.saturating_sub(1),
            UiAction::Screen(name) if name == "search" => browser.searching = true,
            UiAction::NextTab if !browser.searching => {
                browser.filter = browser.filter.cycle(1);
                browser.selected = 0;
            }
            UiAction::PrevTab if !browser.searching => {
                browser.filter = browser.filter.cycle(-1);
                browser.selected = 0;
            }
            UiAction::Screen(name) if name == "archive" => {
                if let Some(session) = visible.get(browser.selected) {
                    return vec![TuiAction::confirm(
                        "Archive session?",
                        format!("\"{}\" is removed from active listings.", session.title),
                        TuiAction::App(AppCommand::Archive(session.id.clone())),
                    )];
                }
            }
            UiAction::Input(chord) if browser.searching => match chord.code {
                KeyCode::Backspace => {
                    browser.search.pop();
                    browser.selected = 0;
                }
                _ => {
                    if let Some(c) = chord.text_char()
                        && !c.is_control()
                        && browser.search.chars().count() < 80
                    {
                        browser.search.push(c);
                        browser.selected = 0;
                    }
                }
            },
            UiAction::Paste(pasted) if browser.searching => {
                let room = 80usize.saturating_sub(browser.search.chars().count());
                browser
                    .search
                    .extend(pasted.chars().filter(|c| !c.is_control()).take(room));
                browser.selected = 0;
            }
            UiAction::Activate if browser.searching => browser.searching = false,
            UiAction::Activate => {
                if let Some(session) = visible.get(browser.selected) {
                    return vec![TuiAction::open_session(
                        routes::CONVERSATION,
                        session.id.clone(),
                    )];
                }
            }
            UiAction::Cancel if browser.searching => {
                browser.searching = false;
                browser.search.clear();
                browser.selected = 0;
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
        let state = ctx.state;
        let browser = &state.ui.sessions;
        let mut list_area = area;
        if area.height > 3 {
            let tabs: Vec<String> = SessionFilter::ALL
                .iter()
                .map(|filter| {
                    if *filter == browser.filter {
                        format!("[{}]", filter.label())
                    } else {
                        format!(" {} ", filter.label())
                    }
                })
                .collect();
            let search = if browser.searching {
                format!("search: {}_", browser.search)
            } else if browser.search.is_empty() {
                "/ search  Enter open  n new  x archive  Tab filter  Esc close".to_owned()
            } else {
                format!("search: {}   (/ to edit, Esc clears)", browser.search)
            };
            let style = if browser.searching {
                ctx.theme.focus
            } else {
                ctx.theme.dim
            };
            let width = usize::from(area.width);
            frame.render_widget(
                Paragraph::new(vec![
                    Line::styled(
                        text::truncate(&tabs.join(" "), width, ctx.glyphs.ellipsis),
                        ctx.theme.accent,
                    ),
                    Line::styled(text::truncate(&search, width, ctx.glyphs.ellipsis), style),
                ]),
                Rect { height: 2, ..area },
            );
            list_area = Rect {
                y: area.y + 2,
                height: area.height - 2,
                ..area
            };
        }
        let visible = visible(&state.app, browser.filter, &browser.search);
        if visible.is_empty() {
            let message = if !state.app.sessions_loaded {
                "Loading sessions..."
            } else if state.app.sessions.is_empty() {
                "No sessions yet. Press n (or type /new) to create one."
            } else if browser.search.is_empty() {
                "No session in this filter. Tab shows another one."
            } else {
                "No session matches the search."
            };
            widgets::empty_state(frame, list_area, message, ctx.theme);
            return;
        }
        let open = state.session_id();
        let rows: Vec<String> = visible
            .iter()
            .map(|session| {
                let approvals = state
                    .pending_approvals()
                    .iter()
                    .filter(|a| a.session_id == session.id)
                    .count();
                describe(session, open == Some(&session.id), approvals)
            })
            .collect();
        let selected = browser.selected.min(rows.len() - 1);
        widgets::list(frame, list_area, &rows, selected, ctx.theme, ctx.glyphs);
    }
}
