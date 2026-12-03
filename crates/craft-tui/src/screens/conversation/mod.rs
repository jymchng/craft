//! The conversation: the primary screen (PRD 07 §6.2 to §6.6).
//!
//! One column, top to bottom: the transcript, the queued inputs, and either
//! the composer or, while an approval is waiting, the approval prompt in its
//! place. A completion popup floats above the composer while it is needed.
//! There is no sidebar and there are no boxes: entries are told apart by
//! their mark in column 0 and by spacing.
//!
//! * [`transcript`] turns the session projection into cached blocks of lines;
//!   [`blocks`] draws each kind of entry.
//! * [`composer`] lays out the editor; [`completion`] is the popup;
//!   [`prompt`] is the approval prompt.
//!
//! Contract (see [`Screen`]): the screen owns scrolling, the focus on
//! transcript items, expansion, history search and text editing in
//! `UiState::conversation`. Submitting, queueing, completion and deciding
//! approvals are actions handled by the dispatcher, because they need the
//! registries and produce application commands.
//!
//! Scrolling is anchored: `scroll` counts lines up from the newest content
//! and `scroll_total` remembers the transcript length it refers to, so that
//! content arriving below a scrolled-up view does not move it. At the tail
//! (`scroll == 0`) the view follows new content.

pub mod blocks;
pub mod completion;
pub mod composer;
pub mod prompt;
pub mod transcript;

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Modifier;
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use self::transcript::LayoutParams;
use super::{Presentation, RenderContext, Screen, UpdateContext};
use crate::actions::{ClientAction, ComposerAction, TuiAction, UiAction};
use crate::animation::{self, Level};
use crate::commands::keybindings::KeyScope;
use crate::components::editor::HistoryScope;
use crate::components::transcript::{Block, Pulse};
use crate::components::vim::VimOutcome;
use crate::components::{rich, text, widgets};
use crate::navigation::{RouteDefinition, routes};
use crate::state::ui::TranscriptSearch;
use crate::state::ui::{MAX_PASTES, paste_placeholder};
use crate::state::{
    AppState, ApplicationCache, ClientState, ConversationUi, Dialog, HistorySearch, NoticeLevel,
    StreamLink, UiState,
};
use crossterm::event::KeyCode;

pub use self::composer::MAX_QUEUE_ROWS;

/// Matches the transcript search collects at most.
pub const MAX_SEARCH_MATCHES: usize = 1_000;
/// Pastes longer than this (bytes) are collapsed whatever their line count.
pub const PASTE_COLLAPSE_BYTES: usize = 800;

/// The conversation screen.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConversationScreen;

/// The stacked regions of the conversation area.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Regions {
    /// Transcript.
    pub timeline: Rect,
    /// Queued inputs (may be empty).
    pub queue: Rect,
    /// The composer (rule plus text rows) or the approval prompt.
    pub bottom: Rect,
}

/// Splits `area`: the bottom region gets the rows it asks for (never more
/// than the area), the `queued` inputs their rows ([`composer::queue_rows`])
/// up to [`MAX_QUEUE_ROWS`] of what is left while keeping one transcript
/// row, the transcript the rest. The bottom region is
/// therefore always on screen.
#[must_use]
pub fn regions(area: Rect, bottom_rows: u16, queued: usize) -> Regions {
    let bottom_height = bottom_rows.max(1).min(area.height);
    let rest = area.height - bottom_height;
    let queue_height = u16::try_from(composer::queue_rows(queued))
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
        bottom: Rect {
            y: area.y + timeline_height + queue_height,
            height: bottom_height,
            ..area
        },
    }
}

/// Rows the bottom region asks for in `area`: the approval prompt when one
/// is shown (all of it if possible, its essential rows at least, leaving a
/// few transcript rows when there is room), otherwise the composer.
#[must_use]
pub fn bottom_rows(ctx: &RenderContext<'_>, area: Rect) -> u16 {
    match prompt::wanted_rows(ctx, area.width) {
        Some((full, essential)) => {
            let comfortable = area.height.saturating_sub(4);
            full.min(comfortable.max(essential)).min(area.height)
        }
        None => composer::wanted_rows(&ctx.state.ui, area.width)
            .min(area.height.saturating_sub(1).max(2)),
    }
}

/// The scroll offset to draw with: the stored offset plus whatever was added
/// to the transcript since it was stored, bounded by what can be scrolled.
#[must_use]
pub fn effective_scroll(conversation: &ConversationUi, total: usize, height: usize) -> usize {
    if conversation.scroll == 0 {
        return 0;
    }
    let grown = total.saturating_sub(conversation.scroll_total);
    (conversation.scroll + grown).min(total.saturating_sub(height))
}

/// The row above the transcript: a connection problem, else the plan-mode
/// banner while the session is in plan mode.
fn banner(client: &ClientState, app: &ApplicationCache) -> Option<(String, bool)> {
    let Some(link) = client.link() else {
        return crate::screens::permissions::plan_banner(app).map(|text| (text, false));
    };
    match link {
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
        StreamLink::Connecting | StreamLink::Live => {
            crate::screens::permissions::plan_banner(app).map(|text| (text, false))
        }
    }
}

fn layout_params<'a>(ctx: &'a RenderContext<'_>, width: u16) -> LayoutParams<'a> {
    LayoutParams {
        width,
        theme: ctx.theme,
        glyphs: ctx.glyphs,
        color: ctx.state.ui.terminal.capabilities.color,
        prefs: ctx.state.ui.prefs,
        conversation: &ctx.state.ui.conversation,
        clock: ctx.state.ui.animation.elapsed,
        live: is_live(&ctx.state.client),
    }
}

/// Events arrive live (not a replay after an attach or a reconnect).
fn is_live(client: &ClientState) -> bool {
    !matches!(
        client.link(),
        Some(StreamLink::Replaying | StreamLink::Reconnecting { .. } | StreamLink::Connecting)
    )
}

/// Applies what changes from frame to frame to a cached line: the blink and
/// elapsed time of running work, the completion flash, the focus highlight
/// and the streaming caret. Everything else comes from the cache.
fn decorate(
    ctx: &RenderContext<'_>,
    block: &Block,
    index: usize,
    line: &Line<'static>,
    width: usize,
) -> Line<'static> {
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let state = ctx.state;
    let animation = &state.ui.animation;
    let unicode = state.ui.terminal.capabilities.unicode;
    let focused = state.ui.conversation.focus.as_deref() == Some(block.id.as_str());
    let caret_line = block.meta.streaming && index + 2 == block.lines.len();
    let animated = index == 0 && (block.meta.pulse.is_some() || focused);
    let matched = state
        .ui
        .conversation
        .transcript_search
        .as_ref()
        .and_then(|search| search.hit.as_ref())
        .is_some_and(|(id, line)| *id == block.id && *line == index);
    if matched {
        let mut line = line.clone();
        for span in &mut line.spans {
            span.style = span.style.patch(theme.focus_line);
        }
        return line;
    }
    if !animated && !caret_line {
        return line.clone();
    }
    // While history is replayed nothing moves.
    let level = match animation.level() {
        Level::Full | Level::Frozen if !is_live(&state.client) => Level::Reduced,
        level => level,
    };
    let mut line = line.clone();
    if index == 0 {
        match block.meta.pulse {
            Some(Pulse::Running) => {
                let on = animation::blink(&animation.specs.blink, level, animation.elapsed);
                if let (false, Some(mark)) = (on, line.spans.first_mut()) {
                    mark.content = glyphs.running_alt.into();
                }
                // How long it has been running, from the server's timestamp.
                let running_for = block
                    .meta
                    .started_at
                    .and_then(|started| (state.now - started).to_std().ok())
                    .map(animation::elapsed_label);
                if let Some(label) = running_for
                    && rich::line_width(&line) + label.len() + 2 <= width
                {
                    line.spans
                        .push(Span::styled(format!("  {label}"), theme.dim));
                }
            }
            Some(pulse @ (Pulse::Settled | Pulse::Failed)) => {
                if let Some(since) = animation.since(block.changed_at)
                    && animation::flash(
                        &animation.specs.flash,
                        level,
                        since,
                        pulse == Pulse::Failed,
                    )
                    && let Some(mark) = line.spans.first_mut()
                {
                    mark.style = mark.style.add_modifier(Modifier::BOLD | Modifier::REVERSED);
                }
            }
            _ => {}
        }
        if focused {
            for span in &mut line.spans {
                span.style = span.style.patch(theme.focus_line);
            }
        }
    }
    if caret_line && rich::line_width(&line) < width {
        let since_text = animation.since(block.changed_at).unwrap_or_default();
        let caret = animation::caret(&animation.specs.caret, level, unicode, since_text);
        line.spans.push(Span::styled(caret, theme.assistant));
    }
    line
}

fn render_timeline(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let state = ctx.state;
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let Some(view) = state.view() else {
        let message = if state.client.opening().is_some() {
            "Opening session..."
        } else {
            "No session open. Ctrl+S browses sessions, /new creates one, F1 shows help."
        };
        widgets::empty_state(frame, area, message, theme);
        return;
    };
    let mut area = area;
    if let Some((message, urgent)) = banner(&state.client, &state.app) {
        let style = if urgent { theme.warn } else { theme.dim };
        let line = text::truncate(&message, usize::from(area.width), glyphs.ellipsis);
        frame.render_widget(
            Paragraph::new(Line::styled(line, style)),
            Rect { height: 1, ..area },
        );
        area = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
        if area.height == 0 {
            return;
        }
    }
    let params = layout_params(ctx, area.width);
    let transcript = transcript::ensure(&state.ui.render, view, &params);
    let total = transcript.total();
    if total == 0 {
        widgets::empty_state(frame, area, "No messages yet. Type below to start.", theme);
        return;
    }
    let height = usize::from(area.height);
    let width = usize::from(area.width);
    let scroll = effective_scroll(&state.ui.conversation, total, height);
    let end = total - scroll;
    let top = end.saturating_sub(height);
    let blocks = transcript.blocks();
    let lines: Vec<Line<'static>> = transcript
        .window(top, end - top)
        .map(|(block, index, line)| decorate(ctx, &blocks[block], index, line, width))
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
    if scroll > 0 {
        let items = view.items.len() as u64 + view.evicted_items;
        let fresh = items.saturating_sub(state.ui.conversation.seen_items);
        let label = if fresh > 0 {
            format!(" {} {fresh} new (End follows) ", glyphs.down)
        } else {
            format!(" {} End follows ", glyphs.down)
        };
        let label = text::truncate(&label, width, "");
        let label_width = u16::try_from(rich::width(&label)).unwrap_or(area.width);
        let target = Rect {
            x: area.x + area.width - label_width,
            y: area.y + area.height - 1,
            width: label_width,
            height: 1,
        };
        let style = if fresh > 0 { theme.badge } else { theme.dim };
        frame.render_widget(ratatui::widgets::Clear, target);
        frame.render_widget(Paragraph::new(Line::styled(label, style)), target);
    }
}

/// Finds the newest history entry containing `search.query` (skipping
/// `search.skip` matches) and shows it in the composer.
fn apply_search(conversation: &mut ConversationUi) {
    let Some(search) = &conversation.search else {
        return;
    };
    let query = search.query.to_lowercase();
    let context = conversation.composer.history_context();
    let found = conversation
        .composer
        .history_entries()
        .rev()
        .filter(|entry| search.scope.admits(entry, context))
        .map(|entry| &entry.text)
        .filter(|text| text.to_lowercase().contains(&query))
        .nth(search.skip)
        .cloned();
    match found {
        Some(entry) => conversation.composer.set_text(&entry),
        None if search.skip > 0 => {
            // No older match: stay on the last one.
            if let Some(search) = conversation.search.as_mut() {
                search.skip -= 1;
            }
        }
        None => {
            let saved = search.saved.clone();
            conversation.composer.set_text(&saved);
        }
    }
}

struct Viewport {
    total: usize,
    height: usize,
    items: u64,
}

/// Rows the agent footer (pill and panel) takes under the composer in a
/// conversation area of `height` rows.
fn footer_height(ui: &UiState, ctx: &UpdateContext<'_>, height: u16) -> u16 {
    let prompting = matches!(
        &ui.overlays.dialog,
        Some(Dialog::Approval(id)) if ctx.app.pending_approvals().iter().any(|a| &a.id == id)
    );
    let (pill, panel) =
        crate::screens::subagents::footer_rows(ctx.app, ui, ctx.now, height, prompting);
    (pill + panel).min(height.saturating_sub(3))
}

impl ConversationScreen {
    fn viewport(ui: &UiState, ctx: &UpdateContext<'_>) -> Viewport {
        let (width, _) = ui.terminal.size;
        let page = u16::try_from(ctx.page).unwrap_or(u16::MAX);
        let footer = footer_height(ui, ctx, page);
        let area = Rect::new(0, 0, width, page - footer);
        let bottom = composer::wanted_rows(ui, width).min(area.height.saturating_sub(1).max(2));
        let height = usize::from(
            regions(area, bottom, ui.conversation.queue.len())
                .timeline
                .height,
        );
        let (total, items) = ctx.app.open.as_ref().map_or((0, 0), |view| {
            let params = LayoutParams {
                width,
                theme: ctx.theme,
                glyphs: ctx.glyphs,
                color: ui.terminal.capabilities.color,
                prefs: ui.prefs,
                conversation: &ui.conversation,
                clock: ui.animation.elapsed,
                live: is_live(ctx.client),
            };
            let total = transcript::ensure(&ui.render, view, &params).total();
            (total, view.items.len() as u64 + view.evicted_items)
        });
        Viewport {
            total,
            height,
            items,
        }
    }

    fn set_scroll(conversation: &mut ConversationUi, view: &Viewport, scroll: usize) {
        let scroll = scroll.min(view.total.saturating_sub(view.height));
        if conversation.scroll == 0 && scroll > 0 {
            conversation.seen_items = view.items;
        }
        conversation.scroll = scroll;
        conversation.scroll_total = view.total;
    }

    fn scroll_by(conversation: &mut ConversationUi, view: &Viewport, delta: isize) {
        // Positive delta moves towards newer content (down).
        let current = effective_scroll(conversation, view.total, view.height);
        Self::set_scroll(conversation, view, current.saturating_add_signed(-delta));
    }

    /// Moves the focus to the previous (`-1`) or next (`1`) item that can be
    /// expanded or opened, and scrolls it into view.
    fn move_focus(ui: &mut UiState, ctx: &UpdateContext<'_>, step: isize) {
        let view = Self::viewport(ui, ctx);
        let Some(session) = ctx.app.open.as_ref() else {
            return;
        };
        let target = {
            let params = LayoutParams {
                width: ui.terminal.size.0,
                theme: ctx.theme,
                glyphs: ctx.glyphs,
                color: ui.terminal.capabilities.color,
                prefs: ui.prefs,
                conversation: &ui.conversation,
                clock: ui.animation.elapsed,
                live: is_live(ctx.client),
            };
            let transcript = transcript::ensure(&ui.render, session, &params);
            let focusable: Vec<usize> = transcript
                .blocks()
                .iter()
                .enumerate()
                .filter(|(_, block)| block.meta.expandable || block.meta.target.is_some())
                .map(|(index, _)| index)
                .collect();
            let current = ui
                .conversation
                .focus
                .as_deref()
                .and_then(|id| transcript.position(id))
                .and_then(|index| focusable.iter().position(|i| *i == index));
            let next = match (current, step < 0) {
                (None, true) => focusable.len().checked_sub(1),
                (None, false) => None,
                (Some(at), true) => Some(at.saturating_sub(1)),
                (Some(at), false) => (at + 1 < focusable.len()).then_some(at + 1),
            };
            next.and_then(|at| focusable.get(at)).and_then(|index| {
                let (start, len) = transcript.span(*index)?;
                Some((transcript.blocks()[*index].id.clone(), start, len))
            })
        };
        let conversation = &mut ui.conversation;
        match target {
            Some((id, start, len)) => {
                conversation.focus = Some(id);
                // Scroll so that the block (or at least its start) is visible.
                let scroll = effective_scroll(conversation, view.total, view.height);
                let bottom = view.total - scroll;
                let top = bottom.saturating_sub(view.height);
                if start < top {
                    let new_bottom = (start + view.height).min(view.total);
                    Self::set_scroll(conversation, &view, view.total - new_bottom);
                } else if start + len > bottom {
                    let new_bottom = (start + len.min(view.height)).min(view.total);
                    Self::set_scroll(conversation, &view, view.total - new_bottom);
                }
            }
            None => conversation.focus = None,
        }
    }

    fn params<'a>(ui: &'a UiState, ctx: &'a UpdateContext<'_>) -> LayoutParams<'a> {
        LayoutParams {
            width: ui.terminal.size.0,
            theme: ctx.theme,
            glyphs: ctx.glyphs,
            color: ui.terminal.capabilities.color,
            prefs: ui.prefs,
            conversation: &ui.conversation,
            clock: ui.animation.elapsed,
            live: is_live(ctx.client),
        }
    }

    /// Finds the query of the transcript search, newest match first, and
    /// scrolls the match into view. `next` moves to the next older match
    /// (wrapping to the newest).
    fn search_transcript(ui: &mut UiState, ctx: &UpdateContext<'_>, next: bool) -> Vec<TuiAction> {
        let Some(search) = ui.conversation.transcript_search.clone() else {
            return Vec::new();
        };
        let Some(session) = ctx.app.open.as_ref() else {
            return Vec::new();
        };
        if search.query.is_empty() {
            ui.conversation.transcript_search = Some(TranscriptSearch {
                query: search.query,
                ..TranscriptSearch::default()
            });
            return Vec::new();
        }
        let view = Self::viewport(ui, ctx);
        let query = search.query.to_lowercase();
        let (found, count) = {
            let params = Self::params(ui, ctx);
            let transcript = transcript::ensure(&ui.render, session, &params);
            let mut matches: Vec<(String, usize, usize)> = Vec::new();
            'blocks: for (index, block) in transcript.blocks().iter().enumerate().rev() {
                let Some((start, _)) = transcript.span(index) else {
                    continue;
                };
                for (line, content) in block.lines.iter().enumerate().rev() {
                    let text: String = content.spans.iter().map(|s| s.content.as_ref()).collect();
                    if text.to_lowercase().contains(&query) {
                        matches.push((block.id.clone(), line, start + line));
                        if matches.len() >= MAX_SEARCH_MATCHES {
                            break 'blocks;
                        }
                    }
                }
            }
            let current = search.hit.as_ref().and_then(|(id, line)| {
                matches
                    .iter()
                    .position(|(m_id, m_line, _)| m_id == id && m_line == line)
            });
            let pick = match current {
                Some(at) if next => (at + 1) % matches.len().max(1),
                Some(at) => at,
                None => 0,
            };
            (matches.get(pick).cloned(), matches.len())
        };
        let conversation = &mut ui.conversation;
        let Some((id, line, absolute)) = found else {
            conversation.transcript_search = Some(TranscriptSearch {
                query: search.query,
                hit: None,
                matches: 0,
            });
            return Vec::new();
        };
        conversation.transcript_search = Some(TranscriptSearch {
            query: search.query,
            hit: Some((id, line)),
            matches: count,
        });
        // Keep the match a few lines above the bottom edge.
        let scroll = effective_scroll(conversation, view.total, view.height);
        let bottom = view.total - scroll;
        let top = bottom.saturating_sub(view.height);
        if absolute < top || absolute >= bottom {
            let new_bottom = (absolute + view.height / 2 + 1).min(view.total);
            Self::set_scroll(conversation, &view, view.total - new_bottom);
        }
        Vec::new()
    }

    /// Scrolls the previous (`back`) or next user prompt to the top of the
    /// view (Claude Code's `{` and `}`).
    fn jump_prompt(ui: &mut UiState, ctx: &UpdateContext<'_>, back: bool) {
        let Some(session) = ctx.app.open.as_ref() else {
            return;
        };
        let view = Self::viewport(ui, ctx);
        let target = {
            let params = Self::params(ui, ctx);
            let transcript = transcript::ensure(&ui.render, session, &params);
            let scroll = effective_scroll(&ui.conversation, view.total, view.height);
            let top = (view.total - scroll).saturating_sub(view.height);
            let starts: Vec<usize> = transcript
                .blocks()
                .iter()
                .enumerate()
                .filter(|(_, block)| block.meta.prompt)
                .filter_map(|(index, _)| transcript.span(index).map(|(start, _)| start))
                .collect();
            if back {
                starts.iter().rev().find(|start| **start < top).copied()
            } else {
                starts.iter().find(|start| **start > top).copied()
            }
        };
        let scroll = match target {
            Some(start) => view.total - (start + view.height).min(view.total),
            None if back => usize::MAX,
            None => 0,
        };
        Self::set_scroll(&mut ui.conversation, &view, scroll);
    }

    /// A click in the transcript expands or collapses the entry under it.
    fn click(ui: &mut UiState, ctx: &UpdateContext<'_>, column: u16, row: u16) -> Vec<TuiAction> {
        let Some(session) = ctx.app.open.as_ref() else {
            return Vec::new();
        };
        let (width, height) = ui.terminal.size;
        if column >= width {
            return Vec::new();
        }
        // Same geometry as rendering: header row, then the timeline (with a
        // banner row while the connection has something to say).
        let chrome = u16::from(height >= 3);
        let banner = u16::from(banner(ctx.client, ctx.app).is_some());
        let view = Self::viewport(ui, ctx);
        let rows = view.height.saturating_sub(usize::from(banner));
        let first_row = chrome + banner;
        let Some(offset) = row
            .checked_sub(first_row)
            .map(usize::from)
            .filter(|offset| *offset < rows)
        else {
            return Vec::new();
        };
        let target = {
            let params = Self::params(ui, ctx);
            let transcript = transcript::ensure(&ui.render, session, &params);
            let total = transcript.total();
            let scroll = effective_scroll(&ui.conversation, total, rows);
            let end = total - scroll;
            let top = end.saturating_sub(rows);
            let line = top + offset;
            (line < end)
                .then(|| {
                    (0..transcript.blocks().len()).find(|index| {
                        transcript
                            .span(*index)
                            .is_some_and(|(start, len)| line >= start && line < start + len)
                    })
                })
                .flatten()
                .map(|index| &transcript.blocks()[index])
                .filter(|block| block.meta.expandable)
                .map(|block| block.id.clone())
        };
        if let Some(id) = target {
            ui.conversation.toggle_expanded(&id);
        }
        Vec::new()
    }

    fn paste(ui: &mut UiState, pasted: &str) -> Vec<TuiAction> {
        let limit = usize::from(ui.prefs.paste_lines.max(1));
        let conversation = &mut ui.conversation;
        let lines = pasted.lines().count();
        // Claude Code collapses above 800 characters or the line limit.
        let large = lines > limit || pasted.len() > PASTE_COLLAPSE_BYTES;
        if large && conversation.pastes.len() < MAX_PASTES {
            conversation.next_paste += 1;
            let number = conversation.next_paste;
            // Store what the editor would have kept (normalised line ends).
            let mut scratch = crate::components::editor::Editor::default();
            let complete = scratch.insert_str(pasted);
            let content = scratch.text();
            let placeholder = paste_placeholder(number, content.lines().count());
            conversation.pastes.push((number, content));
            conversation.composer.insert_str(&placeholder);
            let mut notes = vec![TuiAction::notify(
                NoticeLevel::Info,
                format!("{placeholder} is sent in full; Alt+V expands it here"),
            )];
            if !complete {
                notes.push(TuiAction::notify(
                    NoticeLevel::Warn,
                    "The pasted text was truncated to the composer limit",
                ));
            }
            return notes;
        }
        if !conversation.composer.insert_str(pasted) {
            return vec![TuiAction::notify(
                NoticeLevel::Warn,
                "The pasted text was truncated to the composer limit",
            )];
        }
        Vec::new()
    }
}

impl Screen for ConversationScreen {
    fn route(&self) -> RouteDefinition {
        RouteDefinition::new(
            routes::CONVERSATION,
            "Conversation",
            "the open session: transcript and composer",
        )
    }

    fn presentation(&self) -> Presentation {
        Presentation::Primary
    }

    fn key_scopes(&self, state: &AppState) -> Vec<KeyScope> {
        let mut scopes = Vec::new();
        let conversation = &state.ui.conversation;
        let approval = matches!(state.ui.overlays.dialog, Some(Dialog::Approval(_)));
        if approval {
            if conversation.prompt.commenting {
                scopes.push(KeyScope::component("approval-comment"));
            } else {
                scopes.push(KeyScope::component("approval"));
            }
        }
        if conversation.transcript_search.is_some() {
            scopes.push(KeyScope::component("transcript-search"));
        } else if conversation.search.is_some() {
            scopes.push(KeyScope::component("history-search"));
        } else if !approval && conversation.composer.is_empty() {
            scopes.push(KeyScope::component("composer-empty"));
        }
        if conversation.focus.is_some() {
            scopes.push(KeyScope::component("transcript"));
        }
        // The agent footer (pill or panel row) has the focus: its keys
        // come first, and nothing it binds reaches the composer.
        if !approval && state.ui.subagents.focus != crate::state::subagents::PanelFocus::None {
            scopes.insert(0, KeyScope::component("agent-panel"));
        }
        scopes.push(KeyScope::component("composer"));
        scopes.push(KeyScope::screen(routes::CONVERSATION));
        scopes
    }

    #[allow(clippy::too_many_lines)]
    fn update(
        &self,
        ui: &mut UiState,
        ctx: &UpdateContext<'_>,
        action: &UiAction,
    ) -> Vec<TuiAction> {
        match action {
            UiAction::Input(chord) => {
                // Typing while the agent footer has the focus returns the
                // focus to the composer and types there.
                ui.subagents.focus = crate::state::subagents::PanelFocus::None;
                // Up and Down move by the rows the composer shows.
                let field = composer::field_width(ui);
                let conversation = &mut ui.conversation;
                conversation.composer.set_wrap_width(field);
                conversation.shortcuts = false;
                if conversation.transcript_search.is_some() {
                    let plain = chord.modifiers.is_empty();
                    match chord.code {
                        KeyCode::Char(c) if plain => {
                            if let Some(search) = conversation.transcript_search.as_mut()
                                && search.query.chars().count() < 80
                            {
                                search.query.push(c);
                                search.hit = None;
                            }
                            return Self::search_transcript(ui, ctx, false);
                        }
                        KeyCode::Backspace => {
                            if let Some(search) = conversation.transcript_search.as_mut() {
                                search.query.pop();
                                search.hit = None;
                            }
                            return Self::search_transcript(ui, ctx, false);
                        }
                        // Any other key leaves the search where it is.
                        _ => conversation.transcript_search = None,
                    }
                }
                let conversation = &mut ui.conversation;
                if conversation.search.is_some() {
                    let plain = chord.modifiers.is_empty();
                    match chord.code {
                        KeyCode::Char(c) if plain => {
                            if let Some(search) = conversation.search.as_mut()
                                && search.query.chars().count() < 80
                            {
                                search.query.push(c);
                                search.skip = 0;
                            }
                            apply_search(conversation);
                            return Vec::new();
                        }
                        KeyCode::Backspace => {
                            // Backspace on an empty query cancels the
                            // search: the input is what it was before.
                            if let Some(search) =
                                conversation.search.take_if(|s| s.query.is_empty())
                            {
                                conversation.composer.set_text(&search.saved);
                                return Vec::new();
                            }
                            if let Some(search) = conversation.search.as_mut() {
                                search.query.pop();
                                search.skip = 0;
                            }
                            apply_search(conversation);
                            return Vec::new();
                        }
                        // Any other key keeps the match and edits it.
                        _ => conversation.search = None,
                    }
                }
                // Home and End scroll the transcript while there is nothing
                // to edit; otherwise they move within the line.
                if conversation.composer.is_empty()
                    && matches!(chord.code, KeyCode::Home | KeyCode::End)
                    && chord.modifiers.is_empty()
                {
                    let view = Self::viewport(ui, ctx);
                    let target = if chord.code == KeyCode::Home {
                        usize::MAX
                    } else {
                        0
                    };
                    Self::set_scroll(&mut ui.conversation, &view, target);
                    return Vec::new();
                }
                let vim = conversation
                    .vim
                    .as_mut()
                    .map(|vim| vim.handle_key(&mut conversation.composer, *chord));
                match vim {
                    Some(VimOutcome::Handled) => {}
                    // Vim's `k`/`j` at the edge of the text: the same Up
                    // and Down as the arrow keys.
                    Some(VimOutcome::Vertical(up)) => {
                        let action = if up {
                            ComposerAction::Up
                        } else {
                            ComposerAction::Down
                        };
                        return vec![UiAction::Composer(action).into()];
                    }
                    Some(VimOutcome::Search) => {
                        return vec![UiAction::Screen("history_search".to_owned()).into()];
                    }
                    Some(VimOutcome::PassThrough) | None => {
                        conversation.composer.handle_key(*chord);
                    }
                }
            }
            UiAction::Click(column, row) => return Self::click(ui, ctx, *column, *row),
            UiAction::Paste(pasted) => return Self::paste(ui, pasted),
            UiAction::Move(delta) => {
                let view = Self::viewport(ui, ctx);
                Self::scroll_by(&mut ui.conversation, &view, *delta);
            }
            UiAction::Page(pages) => {
                let view = Self::viewport(ui, ctx);
                let page = isize::try_from(view.height.max(2) - 1).unwrap_or(isize::MAX);
                Self::scroll_by(&mut ui.conversation, &view, pages.saturating_mul(page));
            }
            UiAction::First => {
                let view = Self::viewport(ui, ctx);
                Self::set_scroll(&mut ui.conversation, &view, usize::MAX);
            }
            UiAction::Last => {
                let view = Self::viewport(ui, ctx);
                Self::set_scroll(&mut ui.conversation, &view, 0);
            }
            UiAction::Screen(name) if name.starts_with("subagents:") => {
                return crate::screens::subagents::update(ui, ctx, name);
            }
            UiAction::Screen(name) => match name.as_str() {
                "focus_prev" => Self::move_focus(ui, ctx, -1),
                "focus_next" => Self::move_focus(ui, ctx, 1),
                "unfocus" => ui.conversation.focus = None,
                "toggle" => {
                    if let Some(id) = ui.conversation.focus.clone() {
                        ui.conversation.toggle_expanded(&id);
                    }
                }
                "detail" => {
                    let conversation = &mut ui.conversation;
                    conversation.detailed = !conversation.detailed;
                    // The rule above the composer says which view is shown.
                    conversation.view_revision = conversation.view_revision.wrapping_add(1);
                }
                "open_child" => {
                    let Some(view) = ctx.app.open.as_ref() else {
                        return Vec::new();
                    };
                    let target = ui.conversation.focus.as_deref().and_then(|id| {
                        let params = LayoutParams {
                            width: ui.terminal.size.0,
                            theme: ctx.theme,
                            glyphs: ctx.glyphs,
                            color: ui.terminal.capabilities.color,
                            prefs: ui.prefs,
                            conversation: &ui.conversation,
                            clock: ui.animation.elapsed,
                            live: is_live(ctx.client),
                        };
                        let transcript = transcript::ensure(&ui.render, view, &params);
                        let index = transcript.position(id)?;
                        transcript.blocks()[index].meta.target.clone()
                    });
                    return match target.and_then(|id| id.parse().ok()) {
                        Some(session) => vec![TuiAction::Client(ClientAction::OpenChild(session))],
                        None => vec![TuiAction::notify(
                            NoticeLevel::Info,
                            "The focused item has no child session to open",
                        )],
                    };
                }
                "history_search" => {
                    let conversation = &mut ui.conversation;
                    conversation.transcript_search = None;
                    match conversation.search.as_mut() {
                        Some(search) => search.skip += 1,
                        None => {
                            conversation.search = Some(HistorySearch {
                                query: String::new(),
                                skip: 0,
                                saved: conversation.composer.text(),
                                scope: HistoryScope::default(),
                            });
                        }
                    }
                    apply_search(conversation);
                }
                "history_scope" => {
                    let conversation = &mut ui.conversation;
                    if let Some(search) = conversation.search.as_mut() {
                        search.scope = search.scope.next();
                        search.skip = 0;
                    }
                    apply_search(conversation);
                }
                "transcript_search" => {
                    let conversation = &mut ui.conversation;
                    conversation.search = None;
                    if conversation.transcript_search.is_some() {
                        return Self::search_transcript(ui, ctx, true);
                    }
                    conversation.transcript_search = Some(TranscriptSearch::default());
                }
                "transcript_search_next" => return Self::search_transcript(ui, ctx, true),
                "prev_prompt" => Self::jump_prompt(ui, ctx, true),
                "next_prompt" => Self::jump_prompt(ui, ctx, false),
                "expand_pastes" => {
                    let conversation = &mut ui.conversation;
                    if conversation.pastes.is_empty() {
                        return vec![TuiAction::notify(
                            NoticeLevel::Info,
                            "No collapsed paste in this draft",
                        )];
                    }
                    let expanded = conversation.expand_pastes(&conversation.composer.text());
                    conversation.pastes.clear();
                    conversation.composer.set_text(&expanded);
                }
                _ => {}
            },
            UiAction::Cancel => {
                // Reached only for cancels that the dispatcher's composer
                // handler did not consume: return to the newest content.
                let view = Self::viewport(ui, ctx);
                Self::set_scroll(&mut ui.conversation, &view, 0);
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
        let prompting = prompt::current(ctx.state).is_some();
        // The agent footer (pill, then the panel) sits under the composer.
        let (pill, panel) = crate::screens::subagents::footer_rows(
            &ctx.state.app,
            ui,
            ctx.state.now,
            area.height,
            prompting,
        );
        let footer = (pill + panel).min(area.height.saturating_sub(3));
        let footer_area = Rect {
            y: area.y + area.height - footer,
            height: footer,
            ..area
        };
        let area = Rect {
            height: area.height - footer,
            ..area
        };
        crate::screens::subagents::render_footer(ctx, frame, footer_area, pill.min(footer));
        let queued = if prompting {
            0
        } else {
            ui.conversation.queue.len()
        };
        let regions = regions(area, bottom_rows(ctx, area), queued);
        let focused = ui.navigation.current().as_str() == routes::CONVERSATION
            && ui.overlays.dialog.is_none();
        render_timeline(ctx, frame, regions.timeline);
        composer::render_queue(ctx, frame, regions.queue);
        if prompting {
            prompt::render(ctx, frame, regions.bottom);
        } else {
            composer::render(ctx, frame, regions.bottom, focused);
            let panel = composer::shortcut_panel_rows(ctx, area.width);
            if focused && panel > 0 {
                // The panel floats over the end of the transcript.
                let above = regions.timeline.height + regions.queue.height;
                let height = panel.min(above);
                let target = Rect {
                    y: regions.bottom.y - height,
                    height,
                    ..regions.bottom
                };
                frame.render_widget(ratatui::widgets::Clear, target);
                composer::render_shortcuts(ctx, frame, target);
            } else if focused
                && let Some(completion) = completion::completion(ctx.state, ctx.commands)
            {
                // The popup floats over the end of the transcript.
                let above = Rect {
                    height: regions.timeline.height + regions.queue.height,
                    ..regions.timeline
                };
                completion::render(ctx, frame, above, &completion);
            }
        }
    }
}
