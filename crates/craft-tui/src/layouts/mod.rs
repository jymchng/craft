//! The application shell: where screens, overlays, dialogs, notices and the
//! status line go (PRD 07 §6.1, §6.5, §11, §12).
//!
//! Conversation-first, top to bottom:
//!
//! ```text
//! header   one row:  craft · workspace · session title
//! body     the conversation (transcript, composer or approval prompt);
//!          an overlay screen is a panel above it, a confirmation a small box
//! notices  zero to two rows: the newest notification, never over anything
//! status   one row: facts from real data (see `status`)
//! ```
//!
//! There is no sidebar. Geometry is computed by pure functions ([`shell`],
//! [`overlay_area`], [`dialog_area`]) that are total for every terminal size,
//! so regions never overlap and the composer and the approval prompt are
//! never pushed off screen. Notifications have their own rows between the
//! body and the status line: they cannot cover a dialog, a panel or the
//! prompt.
//!
//! [`render`] is the single render entry point: `fn(&AppState, &Registries,
//! &mut Frame)`. It performs no I/O, reads no clock (the wall clock and the
//! animation clock are fields of the state) and mutates nothing but the
//! render memo.

pub mod status;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Paragraph};

use crate::app::registries::Registries;
use crate::components::{rich, text, widgets};
use crate::extensions::isolate;
use crate::navigation::{RouteId, routes};
use crate::screens::conversation::{self, prompt};
use crate::screens::{Presentation, RenderContext};
use crate::state::{AppState, Dialog, NoticeLevel};
use crate::themes::{ColorDepth, Glyphs, Theme};

/// Below this width only a notice is drawn.
pub const MIN_WIDTH: u16 = 40;
/// Below this height only a notice is drawn.
pub const MIN_HEIGHT: u16 = 10;
/// Rows a notification may take.
pub const MAX_NOTICE_ROWS: u16 = 2;

/// The fixed regions of the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shell {
    /// One-line header.
    pub header: Rect,
    /// Screen area.
    pub body: Rect,
    /// Notification rows (empty when there is nothing to say).
    pub notices: Rect,
    /// One-line status.
    pub status: Rect,
}

/// The terminal title once the agent hub was shown: `N awaiting input ·
/// craft agents` on the hub (the number of its counts line), `N awaiting
/// input · craft` elsewhere (sessions other than the open one), without the
/// number when nothing waits. `None` before the hub was shown: the title
/// is left alone.
#[must_use]
pub fn terminal_title(state: &AppState) -> Option<String> {
    use crate::state::hub;
    if !state.ui.hub.shown {
        return None;
    }
    let on_hub = state.ui.navigation.current().as_str() == routes::AGENTS;
    let (waiting, base) = if on_hub {
        (hub::counts(&hub::rows(state)).needs_you, "craft agents")
    } else {
        (
            hub::attention_count(&state.app, &state.ui.hub, state.session_id()),
            "craft",
        )
    };
    Some(if waiting > 0 {
        format!("{waiting} awaiting input \u{b7} {base}")
    } else {
        base.to_owned()
    })
}

/// True when the terminal is too small for the interface.
#[must_use]
pub const fn too_small(area: Rect) -> bool {
    area.width < MIN_WIDTH || area.height < MIN_HEIGHT
}

/// Splits the terminal area into header, body, notices and status line.
/// `notice_rows` is taken from the body, never from the chrome, and never
/// more than leaves the body six rows.
#[must_use]
pub fn shell(area: Rect, notice_rows: u16) -> Shell {
    let chrome = u16::from(area.height >= 3);
    let inner = area.height.saturating_sub(2 * chrome);
    let notices = notice_rows
        .min(MAX_NOTICE_ROWS)
        .min(inner.saturating_sub(6));
    let body_height = inner - notices;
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
        notices: Rect {
            y: area.y + chrome + body_height,
            height: notices,
            ..area
        },
        status: Rect {
            y: area.y + chrome + body_height + notices,
            height: chrome,
            ..area
        },
    }
}

/// The panel of an overlay screen inside the body: most of the body, with a
/// margin when there is room. Narrow terminals get the full width.
#[must_use]
pub fn overlay_area(body: Rect) -> Rect {
    let margin_x = if body.width >= 100 {
        body.width / 10
    } else {
        0
    };
    let margin_y = u16::from(body.height >= 16);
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

/// The lines of the notification area: the newest notification, wrapped to
/// at most [`MAX_NOTICE_ROWS`] rows, with a count of the others.
#[must_use]
pub fn notice_lines(state: &AppState, width: usize) -> Vec<String> {
    let toasts = &state.ui.notifications.toasts;
    let Some(newest) = toasts.back() else {
        return Vec::new();
    };
    let others = toasts.len() - 1;
    let mut message = format!("{}: {}", newest.level.label(), text::sanitize(&newest.text));
    if newest.level == NoticeLevel::Error {
        message.push_str("  (Esc dismisses)");
    }
    if others > 0 {
        message.push_str(&format!("  (+{others} more, /status lists them)"));
    }
    let mut lines = text::wrap(&message, width.saturating_sub(1).max(1));
    let limit = usize::from(MAX_NOTICE_ROWS);
    if lines.len() > limit {
        lines.truncate(limit);
        if let Some(last) = lines.last_mut() {
            *last = text::truncate(&format!("{last}..."), width.saturating_sub(1), "...");
        }
    }
    lines
}

/// Rows available to a screen of the given presentation, for paging.
#[must_use]
pub fn page_rows(state: &AppState, presentation: Presentation) -> usize {
    let (width, height) = state.ui.terminal.size;
    let notices = notice_lines(state, usize::from(width)).len();
    let body = shell(
        Rect::new(0, 0, width, height),
        u16::try_from(notices).unwrap_or(0),
    )
    .body;
    usize::from(match presentation {
        Presentation::Primary => body.height,
        Presentation::Overlay => widgets::inner(overlay_area(body)).height,
    })
}

/// The route of the primary screen drawn under everything else: the current
/// route when it is a primary screen (the conversation or the agent hub),
/// else the most recent primary route on the back stack (an overlay opened
/// from the hub is drawn over the hub), else the default primary screen.
#[must_use]
pub fn base_route(state: &AppState, registries: &Registries) -> Option<RouteId> {
    let primary = |route: &RouteId| {
        registries
            .screens
            .get(route)
            .is_some_and(|screen| screen.presentation() == Presentation::Primary)
    };
    let navigation = &state.ui.navigation;
    if primary(navigation.current()) {
        return Some(navigation.current().clone());
    }
    navigation
        .back_stack()
        .iter()
        .rev()
        .find(|route| primary(route))
        .cloned()
        .or_else(|| registries.screens.primary().map(|screen| screen.route().id))
}

/// How many colours the terminal of `state` shows.
#[must_use]
pub fn color_depth(state: &AppState) -> ColorDepth {
    state.ui.terminal.capabilities.color_depth()
}

/// The theme and glyphs in effect: the selected theme adapted to the colour
/// depth of the terminal (24-bit, 256, 16, none), and ASCII glyphs when the
/// terminal cannot do better.
#[must_use]
pub fn appearance(state: &AppState, registries: &Registries) -> (Theme, Glyphs) {
    let capabilities = &state.ui.terminal.capabilities;
    let depth = color_depth(state);
    let theme = if depth == ColorDepth::None {
        Theme::monochrome()
    } else {
        registries
            .themes
            .get_or_default(&state.ui.theme)
            .adapted(depth)
    };
    (theme, Glyphs::for_unicode(capabilities.unicode))
}

/// The header: `craft · workspace · session title`, plus the breadcrumb of
/// an overlay. The title is what gets cut when the row is too narrow.
#[must_use]
pub fn header_line(
    ctx: &RenderContext<'_>,
    registries: &Registries,
    width: usize,
) -> Line<'static> {
    let state = ctx.state;
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let mut spans = vec![Span::styled("craft", theme.accent)];
    let push = |text: String, spans: &mut Vec<Span<'static>>| {
        spans.push(Span::styled(glyphs.middot.to_owned(), theme.header));
        spans.push(Span::styled(text::sanitize(&text), theme.header));
    };
    let hub = base_route(state, registries).is_some_and(|r| r.as_str() == routes::AGENTS);
    if hub {
        push("agents".to_owned(), &mut spans);
    } else if let Some(view) = state.view() {
        let workspace = view
            .session
            .workspace_id
            .as_ref()
            .and_then(|id| state.app.workspaces.iter().find(|w| &w.id == id));
        if let Some(workspace) = workspace {
            push(workspace.name.clone(), &mut spans);
        }
        if !state.ui.conversation.session_stack.is_empty() {
            push(
                format!("child {}", state.ui.conversation.session_stack.len()),
                &mut spans,
            );
        }
        push(view.session.title.clone(), &mut spans);
    }
    let route = state.ui.navigation.current();
    let overlay = registries
        .screens
        .get(route)
        .is_some_and(|screen| screen.presentation() == Presentation::Overlay);
    if overlay {
        for crumb in registries.navigation.breadcrumbs(route).into_iter().skip(1) {
            spans.push(Span::styled(glyphs.separator.to_owned(), theme.header));
            spans.push(Span::styled(crumb, theme.header));
        }
    }
    Line::from(rich::truncate(spans, width, glyphs.ellipsis))
}

fn render_notices(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let state = ctx.state;
    let theme = ctx.theme;
    let Some(newest) = state.ui.notifications.toasts.back() else {
        return;
    };
    // Notifications appear and leave in one frame.
    let style = match newest.level {
        NoticeLevel::Info => theme.dim,
        NoticeLevel::Success => theme.ok,
        NoticeLevel::Warn => theme.warn,
        NoticeLevel::Error => theme.error,
    };
    let lines: Vec<Line<'static>> = notice_lines(state, usize::from(area.width))
        .into_iter()
        .take(usize::from(area.height))
        .map(|line| Line::styled(format!(" {line}"), style))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn render_confirm(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    let Some(Dialog::Confirm { title, message, .. }) = &ctx.state.ui.overlays.dialog else {
        return;
    };
    let lines = [
        message.clone(),
        String::new(),
        "y confirm   n / Esc cancel".to_owned(),
    ];
    let inner_width = usize::from(dialog_area(area, 0).width.saturating_sub(2));
    let wrapped: Vec<String> = lines
        .iter()
        .flat_map(|line| text::wrap(line, inner_width))
        .collect();
    let inner = widgets::panel(
        frame,
        dialog_area(area, wrapped.len()),
        title,
        ctx.theme,
        ctx.glyphs,
    );
    // When the box is shorter than the content the *end* is kept visible:
    // that is where the available decisions are listed.
    let skip = wrapped.len().saturating_sub(usize::from(inner.height));
    let lines: Vec<Line<'_>> = wrapped
        .into_iter()
        .skip(skip)
        .map(|line| Line::styled(line, ctx.theme.base))
        .collect();
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_too_small(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    let width = usize::from(area.width);
    let mut lines = vec![Line::styled(
        text::truncate(
            &format!("craft: terminal too small (needs {MIN_WIDTH}x{MIN_HEIGHT})"),
            width,
            "",
        ),
        ctx.theme.warn,
    )];
    // Keys keep working: say what they do for the thing that cannot wait.
    if let Some((approval, ..)) = prompt::current(ctx.state) {
        lines.push(Line::styled(
            text::truncate(
                &format!("approval: {}", text::sanitize(&approval.action_description)),
                width,
                ctx.glyphs.ellipsis,
            ),
            ctx.theme.base,
        ));
        lines.push(Line::styled(
            text::truncate("a approve once, r reject, Esc later", width, ""),
            ctx.theme.dim,
        ));
    } else {
        lines.push(Line::styled(
            text::truncate("Esc interrupts, Ctrl+Q exits", width, ""),
            ctx.theme.dim,
        ));
    }
    frame.render_widget(Paragraph::new(lines), area);
}

/// Draws the whole interface.
pub fn render(state: &AppState, registries: &Registries, frame: &mut Frame<'_>) {
    let area = frame.area();
    if area.width == 0 || area.height == 0 {
        return;
    }
    let (theme, glyphs) = appearance(state, registries);
    frame.render_widget(Block::default().style(theme.base), area);
    let ctx = RenderContext {
        state,
        theme: &theme,
        glyphs,
        depth: color_depth(state),
        commands: &registries.commands,
        keys: &registries.keys,
        navigation: &registries.navigation,
    };
    if too_small(area) {
        render_too_small(&ctx, frame, area);
        return;
    }
    let width = usize::from(area.width);
    let notices = notice_lines(state, width).len();
    let shell = shell(area, u16::try_from(notices).unwrap_or(0));
    if shell.header.height > 0 {
        frame.render_widget(
            Paragraph::new(header_line(&ctx, registries, width)),
            shell.header,
        );
    }
    let base = base_route(state, registries)
        .and_then(|route| registries.screens.get(&route))
        .or_else(|| registries.screens.primary());
    if let Some(primary) = base {
        primary.render(&ctx, frame, shell.body);
    }
    let route = state.ui.navigation.current();
    if let Some(screen) = registries.screens.get(route)
        && screen.presentation() == Presentation::Overlay
    {
        // An approval prompt keeps its place at the bottom of the body; the
        // panel takes the rows above it.
        let mut panel = shell.body;
        let on_conversation = base.is_some_and(|b| b.route().id.as_str() == routes::CONVERSATION);
        if on_conversation && prompt::current(state).is_some() {
            let bottom = conversation::bottom_rows(&ctx, shell.body);
            panel.height = panel.height.saturating_sub(bottom);
        }
        let definition = screen.route();
        let inner = widgets::panel(
            frame,
            overlay_area(panel),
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
    render_confirm(&ctx, frame, shell.body);
    if let Some(Dialog::Rewind(picker)) = &ctx.state.ui.overlays.dialog {
        crate::screens::rewind::render(picker, &ctx, frame, shell.body);
    }
    render_notices(&ctx, frame, shell.notices);
    if shell.status.height > 0 {
        frame.render_widget(Paragraph::new(status::line(&ctx, width)), shell.status);
    }
}
