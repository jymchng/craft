//! Status and configuration (`/status`, `/config`).
//!
//! Two pages, switched with Tab. **Status** lists what this client knows:
//! connection, server version, the open session, pending work and the recent
//! notifications (the log behind the notification rows, so nothing that was
//! shown briefly is lost). **Configuration** lists the TUI configuration in
//! effect. The TUI reads no files: the host maps its configuration into
//! `TuiConfig`, so this page is read-only and says so.
//!
//! Owns `UiState::info`.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::Line;
use ratatui::widgets::Paragraph;

use super::{RenderContext, Screen, UpdateContext};
use crate::actions::{NavAction, TuiAction, UiAction};
use crate::components::text;
use crate::layouts::status;
use crate::navigation::{RouteDefinition, routes};
use crate::state::{AppState, InfoTab, UiState};

/// The status and configuration overlay.
#[derive(Debug, Clone, Copy, Default)]
pub struct InfoScreen;

/// The lines of the status page.
#[must_use]
pub fn status_lines(state: &AppState) -> Vec<String> {
    let (connection, _) = status::connection(state);
    let mut lines = vec![
        "Connection".to_owned(),
        format!("  state            {connection}"),
        format!("  server version   {}", state.client.server_version),
        format!(
            "  requests         {} in flight, {} sent, {} failed",
            state.client.pending.len(),
            state.client.stats.requests,
            state.client.stats.failures
        ),
        String::new(),
        "Session".to_owned(),
    ];
    match state.view() {
        Some(view) => {
            let session = &view.session;
            lines.push(format!("  title            {}", session.title));
            lines.push(format!("  id               {}", session.id));
            lines.push(format!(
                "  status           {} ({})",
                session.status.as_str().replace('_', " "),
                session.execution_mode
            ));
            if let Some(model) = status::model(state) {
                lines.push(format!("  model            {model}"));
            }
            let workspace = session
                .workspace_id
                .as_ref()
                .and_then(|id| state.app.workspaces.iter().find(|w| &w.id == id));
            if let Some(workspace) = workspace {
                lines.push(format!(
                    "  workspace        {} ({})",
                    workspace.name, workspace.working_directory
                ));
                if let Some(branch) = &workspace.git_branch {
                    lines.push(format!("  branch           {branch} (as stored; may lag)"));
                }
            }
            if let Some(scratch) = &session.scratch_dir {
                // The session's private scratch directory (outside the
                // workspace; created before the first turn).
                lines.push(format!("  scratch          {scratch}"));
            }
            lines.push(format!(
                "  clients          {} attached",
                session.attached_clients
            ));
            lines.push(format!(
                "  loaded           {} items, {} turns, event {}",
                view.items.len(),
                view.turns.len(),
                view.last_sequence
            ));
            if let Some(subscription) = &state.client.subscription {
                lines.push(format!(
                    "  stream           {} reconnect(s), {} resync(s)",
                    subscription.reconnects, subscription.resyncs
                ));
            }
        }
        None => lines.push("  no session is open".to_owned()),
    }
    lines.push(String::new());
    lines.push("Pending".to_owned());
    lines.push(format!(
        "  approvals        {}",
        state.pending_approvals().len()
    ));
    lines.push(format!(
        "  queued inputs    {}",
        state.ui.conversation.unsent()
    ));
    lines.push(String::new());
    lines.push("Recent notifications".to_owned());
    let log = &state.ui.notifications.log;
    if log.is_empty() {
        lines.push("  none".to_owned());
    }
    for notice in log.iter().rev().take(50) {
        lines.push(format!(
            "  {} {:<7} {}",
            notice.at.format("%H:%M:%S"),
            notice.level.label(),
            notice.text
        ));
    }
    lines
}

/// The lines of the configuration page.
#[must_use]
pub fn config_lines(state: &AppState) -> Vec<String> {
    let mut lines = vec![
        "TUI configuration in effect".to_owned(),
        "  (set by the host that started the TUI; read-only here)".to_owned(),
        String::new(),
    ];
    for (setting, value) in &state.ui.config_view {
        lines.push(format!("  {setting:<24} {value}"));
    }
    lines.push(String::new());
    lines.push("Server configuration is not readable through the protocol.".to_owned());
    lines
}

fn lines(state: &AppState) -> Vec<String> {
    match state.ui.info.tab {
        InfoTab::Status => status_lines(state),
        InfoTab::Config => config_lines(state),
    }
}

impl Screen for InfoScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::SETTINGS,
            "Status and configuration",
            "connection, session, notifications and the TUI configuration",
        )
        .parent(routes::CONVERSATION)
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let info = &mut ui.info;
        let page = ctx.page.max(3) - 2;
        match action {
            UiAction::Screen(name) if name == "status" => {
                info.tab = InfoTab::Status;
                info.scroll = 0;
            }
            UiAction::Screen(name) if name == "config" => {
                info.tab = InfoTab::Config;
                info.scroll = 0;
            }
            UiAction::NextTab | UiAction::PrevTab => {
                info.tab = match info.tab {
                    InfoTab::Status => InfoTab::Config,
                    InfoTab::Config => InfoTab::Status,
                };
                info.scroll = 0;
            }
            UiAction::Move(delta) => info.scroll = info.scroll.saturating_add_signed(*delta),
            UiAction::Page(pages) => {
                let delta = pages.saturating_mul(isize::try_from(page).unwrap_or(isize::MAX));
                info.scroll = info.scroll.saturating_add_signed(delta);
            }
            UiAction::First => info.scroll = 0,
            UiAction::Last => info.scroll = usize::MAX / 2,
            UiAction::Cancel => return vec![TuiAction::Navigation(NavAction::Back)],
            _ => {}
        }
        // The exact length depends on the whole state; drawing clamps too.
        info.scroll = info.scroll.min(1_000);
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let theme = ctx.theme;
        let width = usize::from(area.width);
        let tab = ctx.state.ui.info.tab;
        let head = match tab {
            InfoTab::Status => "[Status]  Configuration    Tab switches, Esc closes",
            InfoTab::Config => " Status  [Configuration]   Tab switches, Esc closes",
        };
        frame.render_widget(
            Paragraph::new(Line::styled(
                text::truncate(head, width, ctx.glyphs.ellipsis),
                theme.dim,
            )),
            Rect { height: 1, ..area },
        );
        if area.height < 2 {
            return;
        }
        let body = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
        let lines = lines(ctx.state);
        let height = usize::from(body.height);
        let start = ctx
            .state
            .ui
            .info
            .scroll
            .min(lines.len().saturating_sub(height));
        let visible: Vec<Line<'_>> = lines
            .iter()
            .skip(start)
            .take(height)
            .map(|line| {
                let style = if line.starts_with(' ') || line.is_empty() {
                    theme.base
                } else {
                    theme.accent
                };
                Line::styled(
                    text::truncate(&text::sanitize(line), width, ctx.glyphs.ellipsis),
                    style,
                )
            })
            .collect();
        frame.render_widget(Paragraph::new(visible), body);
    }
}
