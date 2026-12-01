//! The application shell: where screens, overlays, dialogs, toasts and the
//! status line go (PRD 07 §11, §12).
//!
//! Conversation-first: the primary screen always fills the body, the current
//! overlay route (if any) is drawn in a centered panel above it, a dialog
//! above that. There is no permanent sidebar. Geometry is computed by pure
//! functions ([`shell`], [`overlay_area`], [`dialog_area`]) that are total
//! for every terminal size, so regions never overlap and the composer and
//! approval prompts are never pushed off screen.
//!
//! [`render`] is the single render entry point: `fn(&AppState, &Registries,
//! &mut Frame)`. It performs no I/O and does not mutate anything. The look is
//! intentionally plain; the visual phase restyles it behind these functions.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::app::registries::Registries;
use crate::components::{text, widgets};
use crate::events::ConnectionStatus;
use crate::extensions::isolate;
use crate::screens::approvals::dialog_lines;
use crate::screens::{Presentation, RenderContext};
use crate::state::{AppState, Dialog, NoticeLevel, StreamLink};
use crate::themes::{Glyphs, Theme};

/// Below this size only a one-line notice is drawn.
pub const MIN_WIDTH: u16 = 20;
/// Below this size only a one-line notice is drawn.
pub const MIN_HEIGHT: u16 = 5;

/// The fixed regions of the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shell {
    /// One-line header (empty on very small terminals).
    pub header: Rect,
    /// Screen area.
    pub body: Rect,
    /// One-line status (empty on very small terminals).
    pub status: Rect,
}

/// Splits the terminal area into header, body and status line.
#[must_use]
pub fn shell(area: Rect) -> Shell {
    let chrome = u16::from(area.height >= MIN_HEIGHT);
    let body_height = area.height.saturating_sub(2 * chrome);
    Shell {
        header: Rect {
            height: chrome,
            ..area
        },
        body: Rect {
            y: area.y + chrome,
            height: body_height,
            ..area
        },
        status: Rect {
            y: area.y + chrome + body_height,
            height: chrome,
            ..area
        },
    }
}

/// The panel of an overlay screen inside the body: most of the body, with a
/// margin when there is room.
#[must_use]
pub fn overlay_area(body: Rect) -> Rect {
    let margin_x = if body.width >= 60 { body.width / 12 } else { 0 };
    let margin_y = u16::from(body.height >= 12);
    Rect {
        x: body.x + margin_x,
        y: body.y + margin_y,
        width: body.width - 2 * margin_x,
        height: body.height - 2 * margin_y,
    }
}

/// The box of a dialog with `lines` content lines, centered in `area`.
#[must_use]
pub fn dialog_area(area: Rect, lines: usize) -> Rect {
    let width = area.width.saturating_sub(4).clamp(area.width.min(20), 72);
    let height = u16::try_from(lines).unwrap_or(u16::MAX).saturating_add(2);
    widgets::centered(area, width, height)
}

/// Rows available to a screen of the given presentation, for paging.
#[must_use]
pub fn page_rows(size: (u16, u16), presentation: Presentation) -> usize {
    let body = shell(Rect::new(0, 0, size.0, size.1)).body;
    usize::from(match presentation {
        Presentation::Primary => body.height,
        Presentation::Overlay => widgets::inner(overlay_area(body)).height,
    })
}

/// The theme and glyphs in effect: the selected theme, degraded to
/// monochrome and ASCII when the terminal cannot do better.
#[must_use]
pub fn appearance(state: &AppState, registries: &Registries) -> (Theme, Glyphs) {
    let capabilities = &state.ui.terminal.capabilities;
    let theme = if capabilities.color {
        registries.themes.get_or_default(&state.ui.theme)
    } else {
        Theme::monochrome()
    };
    (theme, Glyphs::for_unicode(capabilities.unicode))
}

fn header_line(state: &AppState, registries: &Registries, glyphs: Glyphs, width: usize) -> String {
    let mut parts = vec!["craft".to_owned()];
    if let Some(view) = state.view() {
        parts.push(view.session.title.clone());
        if let Some(model) = &view.session.configuration.model {
            parts.push(model.clone());
        }
    }
    let route = state.ui.navigation.current();
    let overlay = registries
        .screens
        .get(route)
        .is_some_and(|screen| screen.presentation() == Presentation::Overlay);
    if overlay {
        parts.extend(registries.navigation.breadcrumbs(route).into_iter().skip(1));
    }
    text::truncate(
        &text::sanitize(&parts.join(glyphs.separator)),
        width,
        glyphs.ellipsis,
    )
}

/// The status line: essential facts first, nonessential ones dropped from the
/// end until the line fits.
#[must_use]
pub fn status_parts(state: &AppState) -> Vec<String> {
    let mut parts = Vec::new();
    parts.push(match &state.client.connection {
        ConnectionStatus::Connected => match state.client.link() {
            Some(StreamLink::Reconnecting { .. }) => "reconnecting".to_owned(),
            Some(StreamLink::Replaying | StreamLink::Connecting) => "syncing".to_owned(),
            Some(StreamLink::Ended { .. }) => "stream ended".to_owned(),
            Some(StreamLink::Unavailable) => "no live updates".to_owned(),
            Some(StreamLink::Live) | None => "connected".to_owned(),
        },
        ConnectionStatus::Reconnecting { attempt, .. } => format!("reconnecting ({attempt})"),
        ConnectionStatus::Closed { .. } => "disconnected".to_owned(),
    });
    if let Some(view) = state.view() {
        // Execution state and attachment are separate facts (PRD 01 §27.2).
        parts.push(view.session.status.as_str().replace('_', " "));
        let attached = state
            .client
            .subscription
            .as_ref()
            .is_some_and(|s| s.attachment.is_some());
        parts.push(format!(
            "{} / {}",
            view.session.execution_mode,
            if attached { "attached" } else { "viewing" }
        ));
        let active = view.active_activities().len();
        if active > 0 {
            parts.push(format!("{active} active"));
        }
    }
    let approvals = state.pending_approvals().len();
    if approvals > 0 {
        parts.push(format!("{approvals} approval(s)"));
    }
    let queued = state.ui.conversation.unsent();
    if queued > 0 {
        parts.push(format!("{queued} queued"));
    }
    if let Some(pending) = state.client.foreground_pending().next() {
        parts.push(format!("loading {}", pending.request.label()));
    }
    parts.push("F1 help".to_owned());
    parts
}

fn status_line(state: &AppState, width: usize) -> String {
    let mut parts = status_parts(state);
    loop {
        let line = parts.join(" | ");
        if text::width(&line) <= width || parts.len() <= 1 {
            return text::truncate(&line, width, "");
        }
        // The last entry is the help hint; drop the one before it first.
        let drop = parts.len().saturating_sub(2).max(1);
        parts.remove(drop.min(parts.len() - 1));
    }
}

fn render_toasts(
    state: &AppState,
    theme: &Theme,
    glyphs: Glyphs,
    frame: &mut Frame<'_>,
    body: Rect,
) {
    let toasts = &state.ui.notifications.toasts;
    if toasts.is_empty() || body.width < 12 || body.height < 4 {
        return;
    }
    let max_width = usize::from(body.width.saturating_sub(2)).min(70);
    // The first body row is left free: that is where the conversation shows
    // its connection banner, which a toast must not hide.
    let rows = usize::from(body.height) - 3;
    for (row, toast) in toasts.iter().enumerate().take(rows) {
        let style = match toast.level {
            NoticeLevel::Info => theme.dim,
            NoticeLevel::Success => theme.ok,
            NoticeLevel::Warn => theme.warn,
            NoticeLevel::Error => theme.error,
        };
        let line = text::truncate(
            &format!(" {}: {} ", toast.level.label(), text::sanitize(&toast.text)),
            max_width,
            glyphs.ellipsis,
        );
        let width = u16::try_from(text::width(&line))
            .unwrap_or(body.width)
            .min(body.width);
        let area = Rect {
            x: body.x + body.width - width,
            y: body.y + 1 + u16::try_from(row).unwrap_or(0),
            width,
            height: 1,
        };
        frame.render_widget(ratatui::widgets::Clear, area);
        frame.render_widget(Paragraph::new(Line::styled(line, style)), area);
    }
}

fn render_dialog(
    state: &AppState,
    theme: &Theme,
    glyphs: Glyphs,
    frame: &mut Frame<'_>,
    area: Rect,
) {
    let Some(dialog) = &state.ui.overlays.dialog else {
        return;
    };
    let (title, lines) = match dialog {
        Dialog::Confirm { title, message, .. } => (
            title.clone(),
            vec![
                message.clone(),
                String::new(),
                "y confirm   n / Esc cancel".to_owned(),
            ],
        ),
        Dialog::Approval(id) => match state.approval(id) {
            Some(approval) => (
                format!("Approval required ({} risk)", approval.risk_level),
                dialog_lines(approval, state.now, state.client.caps.approve),
            ),
            None => return,
        },
    };
    let inner_width = usize::from(dialog_area(area, 0).width.saturating_sub(2));
    let wrapped: Vec<String> = lines
        .iter()
        .flat_map(|line| text::wrap(line, inner_width))
        .collect();
    let inner = widgets::panel(
        frame,
        dialog_area(area, wrapped.len()),
        &title,
        theme,
        glyphs,
    );
    // When the box is shorter than the content the *end* is kept visible:
    // that is where the available decisions are listed.
    let skip = wrapped.len().saturating_sub(usize::from(inner.height));
    let lines: Vec<Line<'_>> = wrapped
        .into_iter()
        .skip(skip)
        .map(|line| Line::styled(line, theme.base))
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

/// Draws the whole interface.
pub fn render(state: &AppState, registries: &Registries, frame: &mut Frame<'_>) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (theme, glyphs) = appearance(state, registries);
    frame.render_widget(Block::default().style(theme.base), area);
    if area.width < MIN_WIDTH || area.height < 2 {
        let line = text::truncate("craft: terminal too small", usize::from(area.width), "");
        frame.render_widget(Paragraph::new(Line::styled(line, theme.warn)), area);
        return;
    }
    let shell = shell(area);
    let ctx = RenderContext {
        state,
        theme: &theme,
        glyphs,
        commands: &registries.commands,
        keys: &registries.keys,
        navigation: &registries.navigation,
    };
    if shell.header.height > 0 {
        let line = header_line(state, registries, glyphs, usize::from(area.width));
        frame.render_widget(
            Paragraph::new(Line::styled(line, theme.accent)),
            shell.header,
        );
    }
    if let Some(primary) = registries.screens.primary() {
        primary.render(&ctx, frame, shell.body);
    }
    let route = state.ui.navigation.current();
    if let Some(screen) = registries.screens.get(route)
        && screen.presentation() == Presentation::Overlay
    {
        let definition = screen.route();
        let inner = widgets::panel(
            frame,
            overlay_area(shell.body),
            &definition.title,
            &theme,
            glyphs,
        );
        let disabled = definition
            .extension
            .as_ref()
            .is_some_and(|owner| state.ui.failed_extensions.contains(owner));
        // Extension screens render isolated: a panic becomes an error panel.
        let outcome = if disabled {
            Err("the extension that provides this screen is disabled".to_owned())
        } else if definition.extension.is_some() {
            isolate(|| screen.render(&ctx, frame, inner))
        } else {
            screen.render(&ctx, frame, inner);
            Ok(())
        };
        if let Err(problem) = outcome {
            widgets::empty_state(
                frame,
                inner,
                &format!("This screen failed: {problem}"),
                &theme,
            );
        }
    }
    render_toasts(state, &theme, glyphs, frame, shell.body);
    render_dialog(state, &theme, glyphs, frame, area);
    if shell.status.height > 0 {
        let line = status_line(state, usize::from(area.width));
        frame.render_widget(
            Paragraph::new(Line::from(Span::styled(line, theme.dim))),
            shell.status,
        );
    }
}
