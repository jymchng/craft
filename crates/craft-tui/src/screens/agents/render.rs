//! Drawing the hub (§10.4, §10.10, §10.11). Pure: everything comes from the
//! state; no clock is read (ages use `state.now`, motion the animation
//! clock).

use craft_protocol::dto::{
    Attention, ExecutionMode, SessionStatus, SessionUsageSummary, TitleSource, TranscriptEntryKind,
};
use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Clear, Paragraph};

use super::layout::{self, PeekMode, SizeClass};
use crate::animation;
use crate::commands::CommandId;
use crate::commands::keybindings::KeyScope;
use crate::components::{rich, text, widgets};
use crate::events::ConnectionStatus;
use crate::navigation::routes;
use crate::screens::RenderContext;
use crate::screens::conversation::prompt;
use crate::state::hub::{self, HubGroup, HubLine, HubOrigin, HubRow};

/// Steady glyph of a running row without fresh activity (Unicode, ASCII).
const STEADY: (&str, &str) = ("◐", "~");
/// Glyph of an idle row.
const IDLE: (&str, &str) = ("○", "o");
/// Width of the age column.
const AGE_WIDTH: usize = 7;
/// Width of the usage column (cost or tokens).
const USAGE_WIDTH: usize = 7;
/// Narrowest terminal that shows the usage column.
const USAGE_MIN_COLUMNS: u16 = 100;

/// A session's usage as the narrow column shows it: the cost when the
/// provider reported one (`$0.42`), else the tokens (`12.3k tok`).
#[must_use]
pub fn usage_label(usage: &SessionUsageSummary) -> Option<String> {
    if usage.cost_micros > 0 {
        let cents = usage.cost_micros.div_ceil(10_000);
        return Some(format!("${}.{:02}", cents / 100, cents % 100));
    }
    let tokens = usage.input_tokens + usage.output_tokens;
    match tokens {
        0 => None,
        n if n < 1_000 => Some(format!("{n} tok")),
        n if n < 1_000_000 => Some(format!("{}.{}k", n / 1_000, n % 1_000 / 100)),
        n => Some(format!("{}.{}M", n / 1_000_000, n % 1_000_000 / 100_000)),
    }
}

/// The connection state as the hub header says it (`None` while connected).
fn connection_words(ctx: &RenderContext<'_>) -> Option<(String, Style)> {
    match &ctx.state.client.connection {
        ConnectionStatus::Connected => None,
        ConnectionStatus::Reconnecting { attempt, .. } => Some((
            format!("reconnecting (attempt {attempt}); the list may be stale"),
            ctx.theme.warn,
        )),
        ConnectionStatus::Closed { .. } => Some((
            "offline: restart craft to reconnect".to_owned(),
            ctx.theme.error,
        )),
    }
}

fn pick(ctx: &RenderContext<'_>, pair: (&'static str, &'static str)) -> &'static str {
    if ctx.state.ui.terminal.capabilities.unicode {
        pair.0
    } else {
        pair.1
    }
}

/// The chord bound to a hub command, as the help shows it.
fn key_of(ctx: &RenderContext<'_>, command: &str, fallback: &str) -> String {
    let scopes = [KeyScope::screen(routes::AGENTS), KeyScope::Global];
    ctx.keys
        .chord_for(&CommandId::from(command), &scopes)
        .map_or_else(|| fallback.to_owned(), |chord| chord.to_string())
}

pub(super) fn render(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let state = ctx.state;
    let ui = &state.ui;
    let rows = hub::rows(state);
    let mut areas = layout::current(ui, area);
    // The approval prompt may use every row but a few (so that a long
    // request can be read in full); the rows it does not need go back to
    // the list.
    if layout::peek_mode(ui) == PeekMode::Prompt
        && areas.list.height > 0
        && let Some((wanted, _)) = prompt::wanted_rows(ctx, areas.peek.width)
    {
        let spare = areas.peek.height.saturating_sub(wanted);
        areas.list.height += spare;
        areas.peek.y += spare;
        areas.peek.height -= spare;
    }
    let (lines, selected, window) = layout::list_view_in(ui, &rows, usize::from(areas.list.height));
    let animated = if ui.navigation.current().as_str() == routes::AGENTS {
        hub::animated_rows(&rows, &lines, window.clone(), state.now)
    } else {
        Vec::new()
    };
    render_header(ctx, frame, areas.header, &rows);
    render_banner(ctx, frame, areas.banner, &rows);
    render_list(
        ctx, frame, areas.list, &rows, &lines, selected, window, &animated,
    );
    match layout::peek_mode(ui) {
        PeekMode::Closed => {}
        PeekMode::Panel => render_peek(ctx, frame, areas.peek, &rows),
        PeekMode::Prompt => prompt::render(ctx, frame, areas.peek),
    }
    render_input(ctx, frame, areas.input);
    render_hints(ctx, frame, areas.hints);
}

fn one(frame: &mut Frame<'_>, area: Rect, row: u16, line: Line<'static>) {
    if row >= area.height {
        return;
    }
    frame.render_widget(
        Paragraph::new(line),
        Rect {
            y: area.y + row,
            height: 1,
            ..area
        },
    );
}

fn workspace_name(ctx: &RenderContext<'_>) -> String {
    let state = ctx.state;
    match &state.ui.hub.workspace {
        Some(id) => state
            .app
            .workspaces
            .iter()
            .find(|w| &w.id == id)
            .map_or_else(|| id.to_string(), |w| w.name.clone()),
        None => "the server's default workspace".to_owned(),
    }
}

fn render_header(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect, rows: &[HubRow<'_>]) {
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let width = usize::from(area.width);
    // The connection state leads: a stale list must say so first.
    let mut counts_spans = Vec::new();
    if let Some((words, style)) = connection_words(ctx) {
        counts_spans.push(Span::styled(words, style.add_modifier(Modifier::BOLD)));
        counts_spans.push(Span::styled(glyphs.middot.to_owned(), theme.dim));
    }
    counts_spans.push(Span::styled(
        hub::counts(rows).line(glyphs.middot),
        theme.base.add_modifier(Modifier::BOLD),
    ));
    let counts_line = Line::from(rich::truncate(counts_spans, width, glyphs.ellipsis));
    let scope = ctx.state.ui.hub.workspace_prefix.as_ref().map_or_else(
        || "every session of this daemon, attached or not".to_owned(),
        |path| format!("sessions under {}", text::sanitize(path)),
    );
    let defaults = Line::from(rich::truncate(
        vec![Span::styled(
            format!(
                "new sessions: background{}{}{}first line becomes the title",
                glyphs.middot,
                workspace_name(ctx),
                glyphs.middot
            ),
            theme.dim,
        )],
        width,
        glyphs.ellipsis,
    ));
    match area.height {
        0 => {}
        1 => one(frame, area, 0, counts_line),
        2 => {
            one(frame, area, 0, counts_line);
            one(frame, area, 1, defaults);
        }
        _ => {
            let title = Line::from(rich::truncate(
                vec![
                    Span::styled("Agents", theme.accent.add_modifier(Modifier::BOLD)),
                    Span::styled(format!("{}{scope}", glyphs.middot), theme.dim),
                ],
                width,
                glyphs.ellipsis,
            ));
            one(frame, area, 0, title);
            one(frame, area, 1, defaults);
            one(frame, area, 2, counts_line);
        }
    }
}

fn render_banner(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect, rows: &[HubRow<'_>]) {
    if area.height == 0 {
        return;
    }
    let hub = &ctx.state.ui.hub;
    let Some(came_from) = &hub.came_from else {
        return;
    };
    let title = rows
        .iter()
        .find(|row| &row.session.id == came_from)
        .map_or_else(|| came_from.to_string(), |row| row.session.title.clone());
    let text = format!(
        "left \"{}\" {} still running{}Enter opens it{}Esc returns{}Ctrl+Q leaves craft",
        text::sanitize(&title),
        if ctx.state.ui.terminal.capabilities.unicode {
            "\u{2014}"
        } else {
            "-"
        },
        ctx.glyphs.middot,
        ctx.glyphs.middot,
        ctx.glyphs.middot,
    );
    one(
        frame,
        area,
        0,
        Line::from(rich::truncate(
            vec![Span::styled(text, ctx.theme.dim)],
            usize::from(area.width),
            ctx.glyphs.ellipsis,
        )),
    );
}

/// The state glyph of a row and its style.
fn glyph(ctx: &RenderContext<'_>, row: &HubRow<'_>, animated: bool) -> (&'static str, Style) {
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let state = ctx.state;
    match row.state_group {
        HubGroup::NeedsYou => (glyphs.waiting, theme.warn),
        HubGroup::Failed => (glyphs.failed, theme.error),
        HubGroup::Idle | HubGroup::Pinned => (pick(ctx, IDLE), theme.dim),
        HubGroup::Running => {
            let recovering = row.session.status == SessionStatus::Recovering;
            let style = if recovering { theme.warn } else { theme.accent };
            if row.session.status == SessionStatus::Queued {
                return (glyphs.pending, theme.dim);
            }
            if animated {
                let clock = &state.ui.animation;
                let frame = animation::spinner(
                    &clock.specs.hub_spinner,
                    clock.level(),
                    state.ui.terminal.capabilities.unicode,
                    clock.elapsed,
                );
                if let Some(frame) = frame {
                    return (frame, style);
                }
            }
            let steady = if recovering { theme.warn } else { theme.dim };
            (pick(ctx, STEADY), steady)
        }
    }
}

/// The literal activity words of a row (§10.3 rule 4): the pending
/// approval's subject, else the daemon-kept activity line
/// (`Session::activity`), else words for the status.
fn activity(row: &HubRow<'_>, ctx: &RenderContext<'_>) -> (String, Style) {
    let theme = ctx.theme;
    if let Some(approval) = row.approvals.first() {
        return (
            format!(
                "waiting for approval: {}",
                text::sanitize(&approval.action_description)
            ),
            theme.warn,
        );
    }
    let session = row.session;
    let waiting = row.state_group == HubGroup::NeedsYou;
    if let Some(line) = session.activity.as_ref().filter(|_| !row.starting) {
        let style = match session.status {
            SessionStatus::Failed => theme.error,
            _ if waiting => theme.warn,
            SessionStatus::Running | SessionStatus::Recovering => theme.base,
            _ => theme.dim,
        };
        return (text::sanitize(&line.text), style);
    }
    match session.status {
        SessionStatus::WaitingForApproval => ("waiting for approval".to_owned(), theme.warn),
        SessionStatus::WaitingForInput => ("waiting for input".to_owned(), theme.warn),
        SessionStatus::Running if row.starting => ("starting".to_owned(), theme.base),
        SessionStatus::Running => ("running".to_owned(), theme.base),
        SessionStatus::Queued => ("queued".to_owned(), theme.dim),
        SessionStatus::Recovering => ("recovering runtime".to_owned(), theme.warn),
        SessionStatus::Created if row.starting || session.current_turn_id.is_some() => {
            ("starting".to_owned(), theme.base)
        }
        SessionStatus::Created => ("new, no message yet".to_owned(), theme.dim),
        SessionStatus::Completed => ("done".to_owned(), theme.dim),
        SessionStatus::Failed => ("failed".to_owned(), theme.error),
        SessionStatus::Interrupted => ("interrupted".to_owned(), theme.dim),
        _ => (session.status.as_str().replace('_', " "), theme.dim),
    }
}

/// The reason chip of a `Needs you` row (§10.3 rule 5).
fn chip(row: &HubRow<'_>, ctx: &RenderContext<'_>) -> Option<String> {
    let times = if ctx.state.ui.terminal.capabilities.unicode {
        "×"
    } else {
        "x"
    };
    if row.state_group != HubGroup::NeedsYou {
        // A child agent waits for the user: the parent row says so.
        return match row.children_need_you {
            0 if row.unseen_completion() => Some("unseen".to_owned()),
            0 => None,
            1 => Some("agent needs you".to_owned()),
            n => Some(format!("agents {times}{n} need you")),
        };
    }
    let attention = row.attention();
    Some(match (row.approvals.len(), row.session.status) {
        (0, _) if attention == Some(Attention::NeedsInput) => "question".to_owned(),
        (0, SessionStatus::WaitingForInput) => "question".to_owned(),
        (0, SessionStatus::Failed) => "failed".to_owned(),
        (0, SessionStatus::Interrupted) => "interrupted".to_owned(),
        (0 | 1, _) => "approval".to_owned(),
        (n, _) => format!("approval {times}{n}"),
    })
}

#[allow(clippy::too_many_lines)]
fn row_line(
    ctx: &RenderContext<'_>,
    row: &HubRow<'_>,
    width: usize,
    selected: bool,
    animated: bool,
    usage_column: bool,
) -> Line<'static> {
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let state = ctx.state;
    let (columns, lines) = state.ui.terminal.size;
    let class = SizeClass::of(columns, lines);
    let mut spans: Vec<Span<'static>> = Vec::new();
    let pointer = if selected { glyphs.pointer } else { " " };
    spans.push(Span::styled(format!("{pointer} "), theme.selection));
    if !selected {
        spans[0].style = theme.base;
    }
    let indent = if row.depth > 0 { glyphs.branch } else { "" };
    if !indent.is_empty() {
        spans.push(Span::styled(indent.to_owned(), theme.dim));
    }
    let (mark, mark_style) = glyph(ctx, row, animated);
    spans.push(Span::styled(format!("{mark} "), mark_style));
    // Title field: min(28, 40 %) (min(24, 40 %) on small terminals).
    let cap = if class == SizeClass::Small { 24 } else { 28 };
    let field = cap
        .min(width * 2 / 5)
        .saturating_sub(text::width(indent))
        .max(4);
    let mut title_style = if selected {
        theme.selection
    } else {
        theme.base
    };
    if row.came_from || row.unseen_completion() {
        title_style = title_style.add_modifier(Modifier::BOLD);
    }
    // A title the daemon suggested reads differently from one a person
    // gave (Alt+r renames it).
    if row.session.title_source == Some(TitleSource::Suggested) {
        title_style = title_style.add_modifier(Modifier::ITALIC);
        if !selected {
            title_style = title_style.patch(theme.dim);
        }
    }
    let title = text::truncate(&text::sanitize(&row.session.title), field, glyphs.ellipsis);
    let pad = field.saturating_sub(text::width(&title));
    spans.push(Span::styled(title, title_style));
    spans.push(Span::raw(" ".repeat(pad + 2)));
    // Attachment badge: informational, never a state.
    if class != SizeClass::Small {
        let attached = row.session.attached_clients;
        let badge = match attached {
            0 => String::new(),
            n if state.ui.terminal.capabilities.unicode => format!("{} {n}", glyphs.dot),
            n => format!("{n} open"),
        };
        let pad = 7usize.saturating_sub(text::width(&badge));
        spans.push(Span::styled(badge, theme.accent));
        spans.push(Span::raw(" ".repeat(pad)));
    }
    let left = rich::spans_width(&spans);
    // Right part: reason chip, child count, mode, workspace, age.
    let mut right: Vec<Span<'static>> = Vec::new();
    if let Some(chip) = chip(row, ctx) {
        let style = if row.state_group == HubGroup::NeedsYou || row.children_need_you > 0 {
            theme.warn
        } else {
            theme.accent
        };
        right.push(Span::styled(format!(" {chip}"), style));
    }
    if row.children > 0 && row.depth == 0 {
        let arrow = if state.ui.terminal.capabilities.unicode {
            "↳"
        } else {
            "+"
        };
        right.push(Span::styled(format!(" {arrow}{}", row.children), theme.dim));
    }
    if class >= SizeClass::Wide {
        let mode = match row.session.execution_mode {
            ExecutionMode::Background => Some("bg"),
            ExecutionMode::Scheduled => Some("sched"),
            _ => None,
        };
        if let Some(mode) = mode {
            right.push(Span::styled(format!(" {mode}"), theme.dim));
        }
    }
    if class == SizeClass::Huge
        && let Some(name) = row.session.workspace_id.as_ref().and_then(|id| {
            state
                .app
                .workspaces
                .iter()
                .find(|w| &w.id == id)
                .map(|w| w.name.clone())
        })
    {
        right.push(Span::styled(
            format!(" {}", text::truncate(&name, 16, glyphs.ellipsis)),
            theme.dim,
        ));
    }
    if usage_column {
        let usage = row
            .session
            .usage
            .as_ref()
            .and_then(usage_label)
            .unwrap_or_default();
        right.push(Span::styled(format!(" {usage:>USAGE_WIDTH$}"), theme.dim));
    }
    let age = hub::age_label(row, state.now)
        .map(|label| label.text)
        .unwrap_or_default();
    right.push(Span::styled(format!("{age:>AGE_WIDTH$}"), theme.dim));
    let right_width = rich::spans_width(&right);
    let room = width.saturating_sub(left + right_width + 1);
    if room >= 12 {
        let (words, style) = activity(row, ctx);
        let words = text::truncate(&words, room, glyphs.ellipsis);
        let pad = room.saturating_sub(text::width(&words));
        spans.push(Span::styled(words, style));
        spans.push(Span::raw(" ".repeat(pad + 1)));
    } else {
        spans.push(Span::raw(" ".repeat(room + 1)));
    }
    spans.extend(right);
    Line::from(rich::truncate(spans, width, glyphs.ellipsis))
}

#[allow(clippy::too_many_arguments)]
fn render_list(
    ctx: &RenderContext<'_>,
    frame: &mut Frame<'_>,
    area: Rect,
    rows: &[HubRow<'_>],
    lines: &[HubLine],
    selected: usize,
    window: std::ops::Range<usize>,
    animated: &[craft_protocol::ids::SessionId],
) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let width = usize::from(area.width);
    // The usage column exists when the terminal has room and the server
    // reports usage for at least one listed session.
    let (columns, total_lines) = ctx.state.ui.terminal.size;
    let usage_column = columns >= USAGE_MIN_COLUMNS
        && SizeClass::of(columns, total_lines) != SizeClass::Small
        && rows.iter().any(|row| row.session.usage.is_some());
    let mut out: Vec<Line<'static>> = Vec::new();
    for index in window.clone() {
        let Some(line) = lines.get(index) else {
            break;
        };
        let is_selected = index == selected && !rows.is_empty();
        let pointer = if is_selected { glyphs.pointer } else { " " };
        out.push(match line {
            HubLine::Header {
                group,
                count,
                collapsed,
            } => {
                let mut spans = vec![
                    Span::styled(format!("{pointer} "), theme.selection),
                    Span::styled(
                        group.title().to_owned(),
                        theme.accent.add_modifier(Modifier::BOLD),
                    ),
                ];
                if !is_selected {
                    spans[0].style = theme.base;
                }
                if *count > 0 {
                    spans.push(Span::styled(format!(" {count}"), theme.dim));
                }
                if *collapsed {
                    spans.push(Span::styled(" (folded; Enter unfolds)", theme.dim));
                }
                Line::from(rich::truncate(spans, width, glyphs.ellipsis))
            }
            HubLine::Note(group) => Line::from(rich::truncate(
                vec![Span::styled(
                    format!("    {}", group.description()),
                    theme.dim,
                )],
                width,
                glyphs.ellipsis,
            )),
            HubLine::Row(row) => match rows.get(*row) {
                Some(row) => {
                    let moving = animated.contains(&row.session.id);
                    row_line(ctx, row, width, is_selected, moving, usage_column)
                }
                None => Line::default(),
            },
            HubLine::More { hidden } => {
                let mut spans = vec![
                    Span::styled(format!("{pointer} "), theme.selection),
                    Span::styled(
                        format!("  {} {hidden} more (Enter lists them)", glyphs.ellipsis),
                        theme.dim,
                    ),
                ];
                if !is_selected {
                    spans[0].style = theme.base;
                }
                Line::from(rich::truncate(spans, width, glyphs.ellipsis))
            }
        });
    }
    // The empty state explains the hub near the bottom, if there is room.
    let height = usize::from(area.height);
    let (columns, lines_total) = ctx.state.ui.terminal.size;
    let small = SizeClass::of(columns, lines_total) == SizeClass::Small;
    if rows.is_empty() && !small && out.len() + 3 <= height {
        let explanation = "Every session of the daemon is listed here, attached or not. Type a \
                           task below and press Enter to start one in the background; in a \
                           conversation, Left twice on an empty composer comes back here.";
        let wrapped = text::wrap(explanation, width.saturating_sub(4).max(10));
        let room = height - out.len();
        if wrapped.len() < room {
            let blank = room - wrapped.len();
            out.extend((0..blank).map(|_| Line::default()));
            out.extend(
                wrapped
                    .into_iter()
                    .map(|line| Line::styled(format!("  {line}"), theme.dim)),
            );
        }
    }
    frame.render_widget(Paragraph::new(out), area);
}

fn entry_label(kind: TranscriptEntryKind) -> &'static str {
    match kind {
        TranscriptEntryKind::UserMessage => "you",
        TranscriptEntryKind::AssistantMessage => "agent",
        TranscriptEntryKind::ToolCall | TranscriptEntryKind::ToolResult => "tool",
        TranscriptEntryKind::Error => "error",
        _ => "event",
    }
}

#[allow(clippy::too_many_lines)]
fn render_peek(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect, rows: &[HubRow<'_>]) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let state = ctx.state;
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    frame.render_widget(Clear, area);
    let selected = state.ui.hub.selected_session();
    let row = selected.and_then(|id| rows.iter().find(|row| &row.session.id == id));
    let Some(row) = row else {
        let inner = widgets::panel(frame, area, "Peek", theme, glyphs);
        widgets::empty_state(frame, inner, "Select a session row to peek at it", theme);
        return;
    };
    let session = row.session;
    let inner = widgets::panel(frame, area, &text::sanitize(&session.title), theme, glyphs);
    let width = usize::from(inner.width);
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut facts = vec![session.status.as_str().replace('_', " ")];
    facts.push(format!("{} mode", session.execution_mode.as_str()));
    if session.attached_clients > 0 {
        facts.push(format!("{} attached", session.attached_clients));
    }
    if let Some(age) = hub::age_label(row, state.now) {
        facts.push(if age.ticking {
            format!("for {}", age.text)
        } else {
            format!("ran {}", age.text)
        });
    }
    if let Some(usage) = session.usage.as_ref() {
        let tokens = usage.input_tokens + usage.output_tokens;
        let mut words = format!("{tokens} tokens");
        if let Some(cost) = usage_label(usage).filter(|_| usage.cost_micros > 0) {
            words.push_str(&format!(" ({cost})"));
        }
        facts.push(words);
    }
    if session.title_source == Some(TitleSource::Suggested) {
        facts.push("title suggested by craft".to_owned());
    }
    facts.push(session.id.to_string());
    lines.push(Line::from(rich::truncate(
        vec![Span::styled(facts.join(glyphs.middot), theme.dim)],
        width,
        glyphs.ellipsis,
    )));
    for approval in row.approvals.iter().take(2) {
        let head = format!(
            "{} {} ({} risk): ",
            glyphs.waiting,
            prompt::title(approval),
            approval.risk_level
        );
        for (index, part) in text::wrap(
            &format!("{head}{}", text::sanitize(&approval.action_description)),
            width.max(1),
        )
        .into_iter()
        .enumerate()
        {
            let style = if index == 0 { theme.warn } else { theme.base };
            lines.push(Line::styled(part, style));
        }
    }
    if !row.approvals.is_empty() {
        lines.push(Line::styled(
            text::truncate(
                "Space closes the peek; Space again shows the approval prompt; Enter opens the session",
                width,
                glyphs.ellipsis,
            ),
            theme.dim,
        ));
    }
    let peek = &state.app.hub_peek;
    let ours = peek.session_id.as_ref() == Some(&session.id);
    // Child agents: a summary (`session.tree` when loaded, else the loaded
    // session list), the first three by name.
    let kids: Vec<(String, craft_protocol::dto::SessionStatus)> =
        match peek.tree.as_ref().filter(|_| ours) {
            Some(tree) => tree
                .children
                .iter()
                .map(|child| (child.session.title.clone(), child.session.status))
                .collect(),
            None => state
                .app
                .sessions
                .iter()
                .filter(|s| s.parent_session_id.as_ref() == Some(&session.id))
                .map(|s| (s.title.clone(), s.status))
                .collect(),
        };
    if !kids.is_empty() {
        let active = kids
            .iter()
            .filter(|(_, status)| crate::state::is_active_status(*status))
            .count();
        let mut head = format!("child agents: {} ({active} active)", kids.len());
        if row.children_need_you > 0 {
            head.push_str(&format!(", {} need you", row.children_need_you));
        }
        head.push_str("; Tab lists them");
        lines.push(Line::styled(
            text::truncate(&head, width, glyphs.ellipsis),
            if row.children_need_you > 0 {
                theme.warn
            } else {
                theme.dim
            },
        ));
        for (title, status) in kids.iter().take(3) {
            lines.push(Line::styled(
                text::truncate(
                    &format!(
                        "  {}{}: {}",
                        glyphs.branch,
                        status.as_str().replace('_', " "),
                        text::sanitize(title)
                    ),
                    width,
                    glyphs.ellipsis,
                ),
                theme.dim,
            ));
        }
        if kids.len() > 3 {
            lines.push(Line::styled(
                format!("  {} {} more", glyphs.ellipsis, kids.len() - 3),
                theme.dim,
            ));
        }
    }
    match (ours, &peek.unavailable) {
        (true, Some(reason)) => lines.push(Line::styled(
            text::truncate(
                &format!("recent activity unavailable: {reason}"),
                width,
                glyphs.ellipsis,
            ),
            theme.dim,
        )),
        (true, None) if peek.fetched_at_sequence.is_some() || !peek.entries.is_empty() => {
            if peek.entries.is_empty() {
                lines.push(Line::styled("no messages yet", theme.dim));
            }
            for entry in &peek.entries {
                let label = entry_label(entry.kind);
                let body = text::sanitize(&entry.display_text()).replace('\n', " ");
                lines.push(Line::from(rich::truncate(
                    vec![
                        Span::styled(format!("{label:>5} "), theme.dim),
                        Span::styled(body, theme.base),
                    ],
                    width,
                    glyphs.ellipsis,
                )));
            }
        }
        _ => lines.push(Line::styled("loading recent activity...", theme.dim)),
    }
    // Keep the newest content visible: drop from the top of the entries.
    let height = usize::from(inner.height);
    if lines.len() > height {
        let fixed = 1 + row.approvals.len().min(2);
        let drop = lines.len() - height;
        let start = fixed.min(lines.len());
        let end = (start + drop).min(lines.len());
        lines.drain(start..end);
    }
    frame.render_widget(Paragraph::new(lines), inner);
}

fn render_input(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.height == 0 || area.width == 0 {
        return;
    }
    let state = ctx.state;
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let hub = &state.ui.hub;
    let width = usize::from(area.width);
    let rule_row = area.height >= 2;
    if rule_row {
        one(
            frame,
            area,
            0,
            Line::styled(glyphs.rule.repeat(width), theme.border),
        );
    }
    let row = u16::from(rule_row);
    let (label, value, placeholder): (String, String, &str) = if let Some((_, title)) = &hub.rename
    {
        ("rename: ".to_owned(), title.clone(), "")
    } else if hub.filtering || hub.filtered() {
        (
            "filter: ".to_owned(),
            hub.filter.clone(),
            "type to filter by title, id or state",
        )
    } else {
        (
            format!("{} ", glyphs.prompt),
            hub.input.lines().join(" \u{23ce} "),
            "describe a task; Enter starts it as a new background session",
        )
    };
    let label_width = text::width(&label);
    let room = width.saturating_sub(label_width + 1).max(1);
    let cursor_chars = if hub.rename.is_some() || hub.filtering || hub.filtered() {
        value.chars().count()
    } else {
        let (line, column) = hub.input.cursor();
        hub.input
            .lines()
            .iter()
            .take(line)
            .map(|l| l.chars().count() + 3)
            .sum::<usize>()
            + column
    };
    let skip = cursor_chars.saturating_sub(room.saturating_sub(1));
    let shown: String = value.chars().skip(skip).collect();
    let shown = text::truncate(&text::sanitize(&shown), room, "");
    let mut spans = vec![Span::styled(label, theme.prompt)];
    if value.is_empty() && !placeholder.is_empty() {
        spans.push(Span::styled(
            text::truncate(placeholder, room, glyphs.ellipsis),
            theme.dim,
        ));
    } else {
        spans.push(Span::styled(shown.clone(), theme.base));
    }
    one(frame, area, row, Line::from(spans));
    let focused = state.ui.navigation.current().as_str() == routes::AGENTS
        && state.ui.overlays.dialog.is_none();
    if focused && row < area.height {
        let column = label_width
            + text::width(
                &value
                    .chars()
                    .skip(skip)
                    .take(cursor_chars - skip)
                    .collect::<String>(),
            );
        let x = area.x + u16::try_from(column.min(width.saturating_sub(1))).unwrap_or(0);
        frame.set_cursor_position(Position { x, y: area.y + row });
    }
}

fn render_hints(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.height == 0 {
        return;
    }
    let hub = &ctx.state.ui.hub;
    let k = |command: &str, fallback: &str| key_of(ctx, command, fallback);
    let hints: Vec<String> = if layout::peek_mode(&ctx.state.ui) == PeekMode::Prompt {
        vec![
            "the approval prompt above has the keys".to_owned(),
            "Esc decides later".to_owned(),
        ]
    } else if hub.rename.is_some() {
        vec!["Enter save".to_owned(), "Esc cancel".to_owned()]
    } else if hub.filtering {
        vec![
            "type to filter".to_owned(),
            "Enter keep".to_owned(),
            "Esc clear".to_owned(),
        ]
    } else if hub.stop_armed.is_some() {
        vec![
            format!("{} again archives", k("agents.stop", "Alt+x")),
            "Esc dismiss".to_owned(),
        ]
    } else if !hub.input.is_empty() {
        vec![
            "Enter start a background session".to_owned(),
            "Esc clear".to_owned(),
        ]
    } else {
        let back = match hub.origin {
            HubOrigin::Conversation => "Esc back",
            HubOrigin::Direct => "Esc quit",
        };
        vec![
            "Enter open".to_owned(),
            "? help".to_owned(),
            format!("{} peek", k("agents.peek", "Space")),
            format!("{} group", k("agents.group_next", "Alt+Down")),
            format!("{} pin", k("agents.pin", "Alt+p")),
            format!("{} rename", k("agents.rename", "Alt+r")),
            format!("{} stop", k("agents.stop", "Alt+x")),
            format!("{} find", k("agents.find", "Ctrl+f")),
            back.to_owned(),
        ]
    };
    let line = hints.join("  ");
    one(
        frame,
        area,
        0,
        Line::styled(
            text::truncate(&line, usize::from(area.width), ctx.glyphs.ellipsis),
            ctx.theme.dim,
        ),
    );
}
