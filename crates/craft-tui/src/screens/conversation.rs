//! The conversation: the primary screen (PRD 06 §7.3, PRD 07 §6.2/§6.4).
//!
//! Foundation rendering only: a plain timeline built from the structured
//! [`Activity`](crate::state::Activity) model, the queued inputs and the
//! composer, which is always reachable at the bottom. No Markdown, no syntax
//! highlighting, no final styling; those belong to the visual phase and plug
//! in at [`timeline_lines`].
//!
//! Contract (see [`Screen`]): the screen owns `UiState::conversation` scroll
//! and composer editing. Submitting, queueing and completion are composer
//! *actions* handled by the dispatcher, because they need the command
//! registry and produce application commands.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use super::{Presentation, RenderContext, Screen, UpdateContext};
use crate::actions::{TuiAction, UiAction};
use crate::commands::CommandId;
use crate::commands::keybindings::KeyScope;
use crate::components::{text, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::{
    ActivityKind, ActivityState, AppState, ApplicationCache, ClientState, NoticeLevel, SessionView,
    StreamLink, UiState,
};
use crate::themes::{Glyphs, Theme};

/// Rows the composer may take at most.
pub const MAX_COMPOSER_ROWS: u16 = 8;
/// Queued inputs listed above the composer.
pub const MAX_QUEUE_ROWS: u16 = 3;
/// Body lines shown per tool/command activity before it is summarised.
pub const PREVIEW_LINES: usize = 8;

/// The conversation screen.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConversationScreen;

/// The three stacked regions of the conversation area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Regions {
    /// Timeline.
    pub timeline: Rect,
    /// Queued inputs (may be empty).
    pub queue: Rect,
    /// Composer: one separator row plus the text rows.
    pub composer: Rect,
}

/// Splits `area` so that the composer is always visible: it gets what it
/// needs (bounded by [`MAX_COMPOSER_ROWS`] and by a third of the area), the
/// queue gets up to [`MAX_QUEUE_ROWS`], the timeline the rest.
#[must_use]
pub fn regions(area: Rect, composer_lines: usize, queued: usize) -> Regions {
    let text_rows = u16::try_from(composer_lines.max(1))
        .unwrap_or(u16::MAX)
        .min(MAX_COMPOSER_ROWS)
        .min((area.height / 3).max(1));
    let composer_height = (text_rows + 1).min(area.height);
    let rest = area.height - composer_height;
    let queue_height = u16::try_from(queued)
        .unwrap_or(u16::MAX)
        .min(MAX_QUEUE_ROWS)
        .min(rest.saturating_sub(1));
    let timeline_height = rest - queue_height;
    Regions {
        timeline: Rect {
            height: timeline_height,
            ..area
        },
        queue: Rect {
            y: area.y + timeline_height,
            height: queue_height,
            ..area
        },
        composer: Rect {
            y: area.y + timeline_height + queue_height,
            height: composer_height,
            ..area
        },
    }
}

fn label(kind: &ActivityKind) -> String {
    match kind {
        ActivityKind::UserMessage => "you".to_owned(),
        ActivityKind::AssistantText => "assistant".to_owned(),
        ActivityKind::Reasoning => "reasoning".to_owned(),
        ActivityKind::ToolCall { tool } => format!("tool {tool}"),
        ActivityKind::ToolResult { is_error: true } => "tool error".to_owned(),
        ActivityKind::ToolResult { is_error: false } => "tool result".to_owned(),
        ActivityKind::Command => "command".to_owned(),
        ActivityKind::FileRead => "read".to_owned(),
        ActivityKind::FileChange => "file change".to_owned(),
        ActivityKind::ApprovalRequest => "approval requested".to_owned(),
        ActivityKind::ApprovalResponse => "approval".to_owned(),
        ActivityKind::Delegation => "delegated to agent".to_owned(),
        ActivityKind::AgentResult { success: true } => "agent result".to_owned(),
        ActivityKind::AgentResult { success: false } => "agent failed".to_owned(),
        ActivityKind::Error => "error".to_owned(),
        ActivityKind::System => "status".to_owned(),
        ActivityKind::Other(kind) => kind.clone(),
    }
}

/// Builds the plain timeline of a session at `width` columns: older
/// transcript entries first, then one block per activity (a header with the
/// kind and its state as text, then the wrapped body).
///
/// This is the seam for the visual phase: it consumes the structured model
/// and returns styled lines; nothing else in the TUI formats conversation
/// content.
#[must_use]
pub fn timeline_lines(
    view: &SessionView,
    theme: &Theme,
    glyphs: Glyphs,
    width: u16,
) -> Vec<Line<'static>> {
    let width = usize::from(width);
    let body_width = width.saturating_sub(2);
    let mut lines: Vec<Line<'static>> = Vec::new();
    if view.history_truncated {
        lines.push(Line::styled(
            text::truncate(
                "(older history not loaded: /history)",
                width,
                glyphs.ellipsis,
            ),
            theme.dim,
        ));
    }
    for entry in &view.history {
        lines.push(Line::styled(
            text::truncate(
                &entry.kind.as_str().replace('_', " "),
                width,
                glyphs.ellipsis,
            ),
            theme.dim,
        ));
        for line in text::wrap(&entry.display_text(), body_width) {
            lines.push(Line::styled(format!("  {line}"), theme.base));
        }
        lines.push(Line::default());
    }
    for activity in view.activities() {
        let style = match activity.kind {
            ActivityKind::UserMessage => theme.user,
            ActivityKind::AssistantText => theme.assistant,
            ActivityKind::Error | ActivityKind::ToolResult { is_error: true } => theme.error,
            ActivityKind::AgentResult { success: false } => theme.error,
            ActivityKind::ApprovalRequest => theme.warn,
            _ => theme.tool,
        };
        let mut header = label(&activity.kind);
        if !activity.title.is_empty() {
            header.push(' ');
            header.push_str(&activity.title);
        }
        let state_style = match activity.state {
            ActivityState::Failed => theme.error,
            ActivityState::AwaitingApproval | ActivityState::Cancelled => theme.warn,
            ActivityState::Completed => theme.dim,
            ActivityState::Pending | ActivityState::Running => theme.accent,
        };
        let state_text = format!(" [{}]", activity.state.label());
        let room = width.saturating_sub(text::width(&state_text));
        lines.push(Line::from(vec![
            Span::styled(
                text::truncate(&text::sanitize(&header), room, glyphs.ellipsis),
                style,
            ),
            Span::styled(state_text, state_style),
        ]));
        let conversational = matches!(
            activity.kind,
            ActivityKind::UserMessage | ActivityKind::AssistantText | ActivityKind::Reasoning
        );
        let body = text::wrap(&activity.body, body_width);
        let body = if activity.body.is_empty() {
            Vec::new()
        } else {
            body
        };
        let shown = if conversational {
            body.len()
        } else {
            body.len().min(PREVIEW_LINES)
        };
        for line in &body[..shown] {
            lines.push(Line::styled(format!("  {line}"), theme.base));
        }
        if body.len() > shown {
            lines.push(Line::styled(
                format!("  (+{} more lines)", body.len() - shown),
                theme.dim,
            ));
        }
        if activity.partial {
            lines.push(Line::styled(
                "  (partial; the full text arrives on completion)".to_owned(),
                theme.dim,
            ));
        }
        lines.push(Line::default());
    }
    lines
}

/// The largest useful scroll offset: lines of the timeline that do not fit
/// into a viewport of `width` x `height`.
#[must_use]
pub fn max_scroll(app: &ApplicationCache, width: u16, height: u16) -> usize {
    app.open.as_ref().map_or(0, |view| {
        timeline_lines(view, &Theme::default(), Glyphs::ASCII, width)
            .len()
            .saturating_sub(usize::from(height))
    })
}

fn banner(client: &ClientState) -> Option<(String, bool)> {
    match client.link()? {
        StreamLink::Reconnecting { attempt, cause } => Some((
            format!("connection lost ({cause}); reconnecting, attempt {attempt}"),
            true,
        )),
        StreamLink::Replaying => Some(("catching up on missed events".to_owned(), false)),
        StreamLink::Ended { reason } => Some((
            format!("live updates stopped: {reason} (Ctrl+L reloads)"),
            true,
        )),
        StreamLink::Unavailable => Some((
            "live updates are not available on this server (Ctrl+L reloads)".to_owned(),
            false,
        )),
        StreamLink::Connecting | StreamLink::Live => None,
    }
}

fn render_timeline(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let state = ctx.state;
    let Some(view) = state.view() else {
        let message = if state.client.opening().is_some() {
            "Opening session..."
        } else {
            "No session open. Ctrl+O browses sessions, /new creates one, F1 shows help."
        };
        widgets::empty_state(frame, area, message, ctx.theme);
        return;
    };
    let mut area = area;
    if let Some((message, urgent)) = banner(&state.client) {
        let style = if urgent {
            ctx.theme.warn
        } else {
            ctx.theme.dim
        };
        let line = text::truncate(&message, usize::from(area.width), ctx.glyphs.ellipsis);
        frame.render_widget(
            Paragraph::new(Line::styled(line, style)),
            Rect { height: 1, ..area },
        );
        area = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
    }
    let lines = timeline_lines(view, ctx.theme, ctx.glyphs, area.width);
    if lines.is_empty() {
        widgets::empty_state(
            frame,
            area,
            "No messages yet. Type below to start.",
            ctx.theme,
        );
        return;
    }
    let height = usize::from(area.height);
    let scroll = state
        .ui
        .conversation
        .scroll
        .min(lines.len().saturating_sub(height));
    let end = lines.len() - scroll;
    let start = end.saturating_sub(height);
    frame.render_widget(Paragraph::new(lines[start..end].to_vec()), area);
}

fn render_queue(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let ui = &ctx.state.ui.conversation;
    let total = ui.queue.len();
    let rows = usize::from(area.height);
    let lines: Vec<Line<'_>> = ui
        .queue
        .iter()
        .enumerate()
        .take(rows)
        .map(|(index, queued)| {
            let more = if index + 1 == rows && total > rows {
                format!(" (+{} more)", total - rows)
            } else {
                String::new()
            };
            let head = format!("queued #{}: ", index + 1);
            let room =
                usize::from(area.width).saturating_sub(text::width(&head) + text::width(&more));
            let body = text::truncate(
                &text::sanitize(&queued.text.replace('\n', " ")),
                room,
                ctx.glyphs.ellipsis,
            );
            Line::styled(format!("{head}{body}{more}"), ctx.theme.dim)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

fn composer_hint(ctx: &RenderContext<'_>) -> String {
    let scope = [KeyScope::component("composer")];
    let submit = ctx
        .keys
        .chord_for(&CommandId::from("composer.submit"), &scope)
        .map_or_else(|| "(unbound)".to_owned(), |chord| chord.to_string());
    let ui = &ctx.state.ui.conversation;
    let state = if ui.sending.is_some() {
        "sending".to_owned()
    } else if ctx.state.view().is_some_and(|v| v.active_turn().is_some()) {
        "turn running: input is queued".to_owned()
    } else {
        "ready".to_owned()
    };
    format!("{state} | {submit} sends | Enter new line | / commands")
}

fn render_composer(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect, focused: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = ctx.theme;
    let mut text_area = area;
    if area.height > 1 {
        let rule = ctx
            .glyphs
            .border
            .horizontal_top
            .repeat(usize::from(area.width));
        let hint = text::truncate(
            &format!(" {} ", composer_hint(ctx)),
            usize::from(area.width.saturating_sub(4)),
            ctx.glyphs.ellipsis,
        );
        let style = if focused { theme.focus } else { theme.border };
        frame.render_widget(
            Paragraph::new(Line::styled(rule, style)),
            Rect { height: 1, ..area },
        );
        frame.render_widget(
            Paragraph::new(Line::styled(hint.clone(), theme.dim)),
            Rect {
                x: area.x + 2.min(area.width),
                width: u16::try_from(text::width(&hint))
                    .unwrap_or(0)
                    .min(area.width.saturating_sub(2)),
                height: 1,
                ..area
            },
        );
        text_area = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
    }
    let editor = &ctx.state.ui.conversation.composer;
    let (row, col) = editor.cursor();
    let rows = usize::from(text_area.height);
    let first = widgets::window_start(row, editor.lines().len(), rows);
    let prompt_width = 2usize;
    let room = usize::from(text_area.width).saturating_sub(prompt_width);
    let mut cursor_x = 0usize;
    let lines: Vec<Line<'_>> = editor
        .lines()
        .iter()
        .enumerate()
        .skip(first)
        .take(rows)
        .map(|(index, line)| {
            let prompt = if index == 0 { "> " } else { "  " };
            // Keep the cursor visible on lines longer than the field: show
            // the tail that ends at the cursor.
            let chars: Vec<char> = line.chars().collect();
            let mut start = 0usize;
            if index == row {
                let before: String = chars[..col.min(chars.len())].iter().collect();
                let mut used = text::width(&before);
                while used >= room.max(1) && start < col {
                    used -= text::char_width(chars[start]);
                    start += 1;
                }
                cursor_x = used;
            }
            let visible: String = chars[start..].iter().collect();
            Line::from(vec![
                Span::styled(prompt, theme.accent),
                Span::styled(text::truncate(&visible, room, ""), theme.base),
            ])
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), text_area);
    if focused && text_area.width > 0 {
        let x = text_area.x
            + u16::try_from(prompt_width + cursor_x)
                .unwrap_or(u16::MAX)
                .min(text_area.width - 1);
        let y = text_area.y
            + u16::try_from(row - first)
                .unwrap_or(0)
                .min(text_area.height - 1);
        frame.set_cursor_position(Position { x, y });
    }
}

impl Screen for ConversationScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::CONVERSATION,
            "Conversation",
            "the open session: timeline and composer",
        )
    }

    fn presentation(&self) -> Presentation {
        Presentation::Primary
    }

    fn key_scopes(&self, _state: &AppState) -> Vec<KeyScope> {
        vec![
            KeyScope::component("composer"),
            KeyScope::screen(routes::CONVERSATION),
        ]
    }

    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        let (width, _) = ui.terminal.size;
        let conversation = &mut ui.conversation;
        let area = Rect::new(0, 0, width, u16::try_from(ctx.page).unwrap_or(u16::MAX));
        let viewport = regions(
            area,
            conversation.composer.lines().len(),
            conversation.queue.len(),
        )
        .timeline
        .height;
        let page = isize::from(i16::try_from(viewport.max(2) - 1).unwrap_or(i16::MAX));
        let scroll_by = |conversation: &mut crate::state::ConversationUi, delta: isize| {
            // Positive delta moves towards newer content (down).
            let limit = max_scroll(ctx.app, width, viewport);
            conversation.scroll = conversation.scroll.saturating_add_signed(-delta).min(limit);
        };
        match action {
            UiAction::Input(chord) => {
                conversation.composer.handle_key(*chord);
            }
            UiAction::Paste(pasted) => {
                if !conversation.composer.insert_str(pasted) {
                    return vec![TuiAction::notify(
                        NoticeLevel::Warn,
                        "The pasted text was truncated to the composer limit",
                    )];
                }
            }
            UiAction::Move(delta) => scroll_by(conversation, *delta),
            UiAction::Page(pages) => scroll_by(conversation, pages.saturating_mul(page)),
            UiAction::First => conversation.scroll = max_scroll(ctx.app, width, viewport),
            UiAction::Last => conversation.scroll = 0,
            UiAction::Cancel => {
                if !conversation.composer.is_empty() {
                    conversation.composer.clear();
                } else if conversation.scroll > 0 {
                    conversation.scroll = 0;
                }
            }
            _ => {}
        }
        Vec::new()
    }

    fn render(&self, ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
        if area.width == 0 || area.height == 0 {
            return;
        }
        let ui = &ctx.state.ui;
        let regions = regions(
            area,
            ui.conversation.composer.lines().len(),
            ui.conversation.queue.len(),
        );
        let focused = ui.navigation.current().as_str() == routes::CONVERSATION
            && ui.overlays.dialog.is_none();
        render_timeline(ctx, frame, regions.timeline);
        render_queue(ctx, frame, regions.queue);
        render_composer(ctx, frame, regions.composer, focused);
    }
}
