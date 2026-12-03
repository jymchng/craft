//! The composer as it is drawn: soft-wrapped rows, the cursor, the rule above
//! it and the queued inputs.
//!
//! The model is [`Editor`](crate::components::editor::Editor); this module
//! only lays it out. Long logical lines wrap at the field width (nothing
//! scrolls sideways), the field grows with its content up to a limit and then
//! scrolls so that the cursor row stays visible.

use ratatui::Frame;
use ratatui::layout::{Position, Rect};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::commands::CommandId;
use crate::commands::keybindings::KeyScope;
use crate::components::editor::{Editor, locate, wrap_line_with_cursor};
use crate::components::rich;
use crate::screens::RenderContext;
use crate::state::UiState;

/// Rows the queued inputs take at most, between the transcript and the
/// composer: up to three inputs and the `Queued` line under them.
pub const MAX_QUEUE_ROWS: u16 = 4;
/// The key scope that is looked up for the key after the prefix key
/// (`composer.prefix`, Ctrl+X by default).
pub const PREFIX_SCOPE: &str = "composer-prefix";
/// Cells taken by the prompt in front of the text.
pub const PROMPT_WIDTH: usize = 2;

/// One row of the composer as displayed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisualRow {
    /// The text of the row.
    pub text: String,
    /// It starts a logical line.
    pub starts_line: bool,
    /// Index of the logical line.
    pub logical: usize,
}

/// The composer laid out for a field width.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ComposerLayout {
    /// The rows.
    pub rows: Vec<VisualRow>,
    /// Cursor as `(row, cell)` within the rows.
    pub cursor: (usize, usize),
}

/// The width of the composer's text field in a terminal of this size: the
/// composer spans the terminal, the prompt takes [`PROMPT_WIDTH`] cells.
/// Up and Down move by the rows this width produces.
#[must_use]
pub fn field_width(ui: &UiState) -> usize {
    usize::from(ui.terminal.size.0)
        .saturating_sub(PROMPT_WIDTH)
        .max(1)
}

/// Lays the editor out for a text field of `width` cells (the prompt is not
/// part of it). The rows are the editor's own ([`wrap_line_with_cursor`]),
/// so what is drawn and what Up and Down walk through cannot differ.
#[must_use]
pub fn layout(editor: &Editor, width: usize) -> ComposerLayout {
    let width = width.max(1);
    let (cursor_row, cursor_col) = editor.cursor();
    let mut rows = Vec::new();
    let mut cursor = (0usize, 0usize);
    for (logical, line) in editor.lines().iter().enumerate() {
        let first_row = rows.len();
        let here = (logical == cursor_row).then_some(cursor_col);
        let spans = wrap_line_with_cursor(line, width, here);
        if let Some(col) = here {
            let (index, cell) = locate(line, &spans, col);
            cursor = (first_row + index, cell);
        }
        rows.extend(
            spans
                .into_iter()
                .enumerate()
                .map(|(index, span)| VisualRow {
                    text: line[span.bytes].to_owned(),
                    starts_line: index == 0,
                    logical,
                }),
        );
    }
    ComposerLayout { rows, cursor }
}

/// Rows the composer text may take: the configured limit, or a third of the
/// terminal but at least three.
#[must_use]
pub fn max_rows(ui: &UiState) -> u16 {
    let configured = ui.prefs.composer_rows;
    if configured > 0 {
        configured
    } else {
        (ui.terminal.size.1 / 3).max(3)
    }
}

/// Rows the composer wants in an area of `width` cells: its text rows
/// (bounded by [`max_rows`]) plus the rule above them.
#[must_use]
pub fn wanted_rows(ui: &UiState, width: u16) -> u16 {
    let field = usize::from(width).saturating_sub(PROMPT_WIDTH);
    let rows = layout(&ui.conversation.composer, field).rows.len();
    u16::try_from(rows)
        .unwrap_or(u16::MAX)
        .clamp(1, max_rows(ui).max(1))
        .saturating_add(1)
}

/// The key bound to `command` in the composer's scopes, in hint style.
fn key(ctx: &RenderContext<'_>, command: &str, scope: &str) -> Option<String> {
    ctx.keys
        .chord_for(
            &CommandId::from(command),
            &[
                KeyScope::component(scope),
                KeyScope::component("composer"),
                KeyScope::Global,
            ],
        )
        .map(|chord| chord.hint())
}

/// The keys that send the queued inputs now, as shown in hints: the
/// two-key binding (`ctrl+x ctrl+s`), which works on every terminal, else
/// whatever single key `composer.steer` has.
#[must_use]
pub fn send_now_keys(ctx: &RenderContext<'_>) -> Option<String> {
    let steer = CommandId::from("composer.steer");
    let prefix = ctx.keys.chord_for(
        &CommandId::from("composer.prefix"),
        &[KeyScope::component("composer")],
    );
    let second = ctx
        .keys
        .chord_for(&steer, &[KeyScope::component(PREFIX_SCOPE)]);
    match (prefix, second) {
        (Some(prefix), Some(second)) => Some(format!("{} {}", prefix.hint(), second.hint())),
        _ => key(ctx, "composer.steer", "composer"),
    }
}

/// Rows the queued inputs want between the transcript and the composer:
/// one per input and the `Queued` line under them.
#[must_use]
pub const fn queue_rows(queued: usize) -> usize {
    if queued == 0 { 0 } else { queued + 1 }
}

/// The commands listed by the `?` shortcuts panel, in order. Keys come from
/// the registry, so the panel shows the bindings in effect.
pub const SHORTCUTS: &[&str] = &[
    "composer.newline",
    "composer.history_search",
    "composer.stash",
    "composer.external_editor",
    "composer.steer",
    "composer.escape",
    "transcript.detail",
    "transcript.search",
    "transcript.focus_prev",
    "transcript.prev_prompt",
    "nav.palette",
    "nav.executions",
    "nav.approvals",
    "nav.help",
];

/// The rows of the shortcuts panel: `/` and `@` first, then each command of
/// [`SHORTCUTS`] that has a key, as `(key, what it does)`.
#[must_use]
pub fn shortcut_rows(ctx: &RenderContext<'_>) -> Vec<(String, String)> {
    let mut rows = vec![
        ("/".to_owned(), "commands".to_owned()),
        ("@".to_owned(), "file paths".to_owned()),
    ];
    for id in SHORTCUTS {
        let chord = if *id == "composer.steer" {
            send_now_keys(ctx)
        } else {
            key(ctx, id, "composer")
        };
        let Some(chord) = chord else {
            continue;
        };
        let title = ctx.commands.get(&CommandId::from(*id)).map_or_else(
            || (*id).to_owned(),
            // "Edit in $EDITOR" reads "edit in $EDITOR" after the key.
            |c| {
                let mut chars = c.title.chars();
                chars.next().map_or_else(String::new, |first| {
                    first.to_lowercase().chain(chars).collect()
                })
            },
        );
        rows.push((chord, title));
    }
    rows
}

/// Rows the shortcuts panel takes at `width` (0 when it is closed).
#[must_use]
pub fn shortcut_panel_rows(ctx: &RenderContext<'_>, width: u16) -> u16 {
    if !ctx.state.ui.conversation.shortcuts {
        return 0;
    }
    let rows = shortcut_rows(ctx).len();
    let columns = (usize::from(width) / SHORTCUT_COLUMN).max(1);
    u16::try_from(rows.div_ceil(columns)).unwrap_or(u16::MAX)
}

/// Width of one column of the shortcuts panel.
const SHORTCUT_COLUMN: usize = 40;

fn rule_hint(ctx: &RenderContext<'_>) -> Option<String> {
    let state = ctx.state;
    let conversation = &state.ui.conversation;
    let dot = ctx.glyphs.middot;
    if let Some(search) = &conversation.transcript_search {
        let found = match (&search.hit, search.query.is_empty()) {
            (_, true) => String::new(),
            (None, false) => "  no match".to_owned(),
            (Some(_), false) if search.matches == 1 => "  1 match".to_owned(),
            (Some(_), false) => format!("  {} matches", search.matches),
        };
        let older = key(ctx, "transcript.search_next", "transcript-search").unwrap_or_default();
        return Some(format!(
            "search transcript: {}_{found}{dot}{older} older{dot}esc to close",
            search.query
        ));
    }
    if let Some(search) = &conversation.search {
        let older = key(ctx, "composer.history_search", "history-search").unwrap_or_default();
        let scope = key(ctx, "composer.history_scope", "history-search").unwrap_or_default();
        return Some(format!(
            "search prompts ({}): {}_{dot}{older} older{dot}{scope} scope",
            search.scope.label(),
            search.query
        ));
    }
    if conversation.focus.is_some() {
        return Some("Enter expand/collapse, Up/Down move, Tab open child, Esc back".to_owned());
    }
    // Browsing the input history: which entry is shown, the oldest being 1.
    if let Some((shown, total)) = conversation.composer.history_position() {
        return Some(format!("History {shown}/{total}"));
    }
    // A child opened from the agent panel: the rule names it (Claude Code
    // B13) and says where Enter sends the text.
    if let Some(child) = crate::screens::subagents::viewed_child(&state.app, &state.ui) {
        let busy = state.view().is_some_and(|v| v.active_turn().is_some());
        let interrupt = key(ctx, "composer.escape", "composer").unwrap_or_default();
        return Some(if busy {
            format!(
                "{}{dot}{interrupt} to interrupt{dot}enter messages @{} at its next tool round",
                child.description, child.agent_type
            )
        } else {
            format!(
                "{}{dot}@{}{dot}/back returns to main",
                child.description, child.agent_type
            )
        });
    }
    if conversation.sending.is_some() {
        return Some("sending".to_owned());
    }
    let busy = state.view().is_some_and(|v| v.active_turn().is_some());
    if busy {
        let interrupt = key(ctx, "composer.escape", "composer").unwrap_or_default();
        let steer = send_now_keys(ctx).unwrap_or_default();
        return Some(format!(
            "{interrupt} to interrupt{dot}enter queues{dot}{steer} sends now"
        ));
    }
    if conversation.detailed {
        let toggle = key(ctx, "transcript.detail", "composer").unwrap_or_default();
        return Some(format!(
            "Showing detailed transcript{dot}{toggle} to toggle"
        ));
    }
    None
}

/// Draws the `?` shortcuts panel: `key  what it does` in columns.
pub fn render_shortcuts(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = ctx.theme;
    let rows = shortcut_rows(ctx);
    let width = usize::from(area.width);
    let columns = (width / SHORTCUT_COLUMN).max(1);
    let column_width = width / columns;
    let height = rows.len().div_ceil(columns);
    let lines: Vec<Line<'static>> = (0..height.min(usize::from(area.height)))
        .map(|line| {
            let mut spans = Vec::new();
            for column in 0..columns {
                let Some((chord, title)) = rows.get(column * height + line) else {
                    continue;
                };
                let cell = vec![
                    Span::styled(format!("  {chord}"), theme.accent),
                    Span::styled(format!(" {title}"), theme.dim),
                ];
                let mut cell = rich::truncate(cell, column_width, ctx.glyphs.ellipsis);
                rich::pad(&mut cell, column_width, theme.base);
                spans.extend(cell);
            }
            Line::from(spans)
        })
        .collect();
    frame.render_widget(Paragraph::new(lines), area);
}

/// Draws the queued inputs the way Claude Code lists them at the end of
/// the conversation: dimmed, the oldest first under a prompt glyph, one row
/// each, and a `Queued` line that names the keys that send them now.
/// When they do not all fit, the newest ones are counted on that line.
pub fn render_queue(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let conversation = &ctx.state.ui.conversation;
    let total = conversation.queue.len();
    if total == 0 {
        return;
    }
    let width = usize::from(area.width);
    let shown = total.min(usize::from(area.height) - 1);
    let mut lines: Vec<Line<'static>> = conversation
        .queue
        .iter()
        .take(shown)
        .enumerate()
        .map(|(index, queued)| {
            let lead = if index == 0 {
                format!("{} ", glyphs.prompt)
            } else {
                " ".repeat(PROMPT_WIDTH)
            };
            let text = rich::clean(&queued.shown().replace('\n', " "), 1);
            Line::from(rich::truncate(
                vec![Span::styled(lead, theme.dim), Span::styled(text, theme.dim)],
                width,
                glyphs.ellipsis,
            ))
        })
        .collect();
    let more = match total - shown {
        0 => String::new(),
        hidden if shown == 0 => format!(" ({hidden})"),
        hidden => format!(" (+{hidden} more)"),
    };
    let send = send_now_keys(ctx)
        .map(|keys| format!("{}{keys} to send now", glyphs.middot))
        .unwrap_or_default();
    lines.push(Line::from(rich::truncate(
        vec![Span::styled(
            format!("  {}  Queued{more}{send}", glyphs.result),
            theme.dim,
        )],
        width,
        glyphs.ellipsis,
    )));
    frame.render_widget(Paragraph::new(lines), area);
}

/// Draws the composer into `area`: a rule, then the text rows. Sets the
/// terminal cursor when `focused`.
pub fn render(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect, focused: bool) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let state = ctx.state;
    let width = usize::from(area.width);
    let mut text_area = area;
    if area.height > 1 {
        let style = if focused { theme.focus } else { theme.border };
        // The vim mode sits at the right end of the rule (Craft also names
        // NORMAL, which Claude Code leaves blank).
        let mode: Vec<Span<'static>> = state
            .ui
            .conversation
            .vim
            .as_ref()
            .filter(|_| width >= 30)
            .map(|vim| {
                vec![
                    Span::styled(format!(" {} ", vim.label()), theme.accent),
                    Span::styled(glyphs.rule.repeat(2), style),
                ]
            })
            .unwrap_or_default();
        let mode_width = rich::spans_width(&mode);
        let room = width.saturating_sub(mode_width);
        let mut rule = vec![Span::styled(glyphs.rule.repeat(room), style)];
        if let Some(hint) = rule_hint(ctx) {
            let hint = rich::truncate(
                vec![Span::styled(format!(" {hint} "), theme.dim)],
                room.saturating_sub(6),
                glyphs.ellipsis,
            );
            let used = rich::spans_width(&hint);
            let lead = 2.min(room.saturating_sub(used));
            rule = vec![Span::styled(glyphs.rule.repeat(lead), style)];
            rule.extend(hint);
            rule.push(Span::styled(
                glyphs.rule.repeat(room.saturating_sub(lead + used)),
                style,
            ));
        }
        rule.extend(mode);
        frame.render_widget(Paragraph::new(Line::from(rule)), Rect { height: 1, ..area });
        text_area = Rect {
            y: area.y + 1,
            height: area.height - 1,
            ..area
        };
    }
    let editor = &state.ui.conversation.composer;
    let field = width.saturating_sub(PROMPT_WIDTH).max(1);
    let composed = layout(editor, field);
    let rows = usize::from(text_area.height);
    let (cursor_row, cursor_cell) = composed.cursor;
    // Scroll just enough to keep the cursor row visible.
    let first = (cursor_row + 1).saturating_sub(rows);
    let placeholder = editor.is_empty() && state.ui.conversation.search.is_none();
    let mut lines: Vec<Line<'static>> = composed
        .rows
        .iter()
        .enumerate()
        .skip(first)
        .take(rows)
        .map(|(index, row)| {
            let prompt = if index == 0 {
                Span::styled(format!("{} ", glyphs.prompt), theme.prompt)
            } else {
                Span::raw("  ")
            };
            Line::from(vec![prompt, Span::styled(row.text.clone(), theme.base)])
        })
        .collect();
    if placeholder && let Some(line) = lines.first_mut() {
        let child = crate::screens::subagents::viewed_child(&state.app, &state.ui);
        let hint = match (child, state.view().is_some()) {
            _ if state.ui.permissions.feedback.is_some() => {
                "Tell craft what to do differently".to_owned()
            }
            (Some(child), _) => format!("Message @{}{}", child.agent_type, glyphs.ellipsis),
            (None, true) if !state.ui.conversation.queue.is_empty() => {
                let up = key(ctx, "composer.up", "composer").unwrap_or_else(|| "up".to_owned());
                format!("Press {up} to edit queued messages")
            }
            (None, true) => "Message craft, / for commands, @ for paths".to_owned(),
            (None, false) => {
                "No session open: /sessions to pick one, /new to create one".to_owned()
            }
        };
        line.spans.extend(rich::truncate(
            vec![Span::styled(hint, theme.dim)],
            field,
            glyphs.ellipsis,
        ));
    }
    if first > 0
        && let Some(line) = lines.first_mut()
    {
        // More text above the field.
        line.spans[0] = Span::styled(format!("{} ", glyphs.up), theme.dim);
    }
    frame.render_widget(Paragraph::new(lines), text_area);
    if focused && text_area.width > 0 && text_area.height > 0 {
        let x = text_area.x
            + u16::try_from(PROMPT_WIDTH + cursor_cell)
                .unwrap_or(u16::MAX)
                .min(text_area.width - 1);
        let y = text_area.y
            + u16::try_from(cursor_row - first)
                .unwrap_or(0)
                .min(text_area.height - 1);
        frame.set_cursor_position(Position { x, y });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(text: &str) -> Editor {
        let mut editor = Editor::default();
        editor.insert_str(text);
        editor
    }

    #[test]
    fn long_lines_wrap_and_the_cursor_follows() {
        let mut e = editor("abcdefghij");
        let l = layout(&e, 4);
        let texts: Vec<&str> = l.rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["abcd", "efgh", "ij"]);
        assert_eq!(l.cursor, (2, 2));
        assert!(l.rows[0].starts_line && !l.rows[1].starts_line);
        e.set_cursor(0, 4);
        assert_eq!(layout(&e, 4).cursor, (1, 0));
        e.set_cursor(0, 0);
        assert_eq!(layout(&e, 4).cursor, (0, 0));
    }

    #[test]
    fn a_full_last_row_gives_the_cursor_a_new_row() {
        let l = layout(&editor("abcd"), 4);
        assert_eq!(l.rows.len(), 2);
        assert_eq!(l.cursor, (1, 0));
    }

    #[test]
    fn multiple_lines_and_wide_characters() {
        let l = layout(&editor("ab\n日本語"), 4);
        let texts: Vec<&str> = l.rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["ab", "日本", "語"]);
        assert_eq!(l.cursor, (2, 2));
        assert_eq!(l.rows[1].logical, 1);
        let empty = layout(&Editor::default(), 10);
        assert_eq!(empty.rows.len(), 1);
        assert_eq!(empty.cursor, (0, 0));
    }
}
