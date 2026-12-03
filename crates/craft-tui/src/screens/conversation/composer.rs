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
use unicode_segmentation::UnicodeSegmentation;

use crate::commands::CommandId;
use crate::commands::keybindings::KeyScope;
use crate::components::editor::Editor;
use crate::components::rich;
use crate::screens::RenderContext;
use crate::state::UiState;

/// Queued inputs listed above the composer.
pub const MAX_QUEUE_ROWS: u16 = 3;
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

/// Lays the editor out for a text field of `width` cells (the prompt is not
/// part of it).
#[must_use]
pub fn layout(editor: &Editor, width: usize) -> ComposerLayout {
    let width = width.max(1);
    let (cursor_row, cursor_col) = editor.cursor();
    let mut rows = Vec::new();
    let mut cursor = (0usize, 0usize);
    for (logical, line) in editor.lines().iter().enumerate() {
        let first_row = rows.len();
        let mut text = String::new();
        let mut used = 0usize;
        let mut chars_before = 0usize;
        let mut placed = logical != cursor_row;
        for grapheme in line.graphemes(true) {
            let cells = rich::width(grapheme);
            if used + cells > width && used > 0 {
                rows.push(VisualRow {
                    text: std::mem::take(&mut text),
                    starts_line: rows.len() == first_row,
                    logical,
                });
                used = 0;
            }
            if !placed && chars_before >= cursor_col {
                cursor = (rows.len(), used);
                placed = true;
            }
            text.push_str(grapheme);
            used += cells;
            chars_before += grapheme.chars().count();
        }
        if !placed {
            // The cursor is at the end of the line; a full row pushes it to
            // a fresh one so that it is never drawn outside the field.
            if used >= width {
                rows.push(VisualRow {
                    text: std::mem::take(&mut text),
                    starts_line: rows.len() == first_row,
                    logical,
                });
                used = 0;
            }
            cursor = (rows.len(), used);
        }
        rows.push(VisualRow {
            text,
            starts_line: rows.len() == first_row,
            logical,
        });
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
        let Some(chord) = key(ctx, id, "composer") else {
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
        let steer = key(ctx, "composer.steer", "composer").unwrap_or_default();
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

/// Draws the queued inputs: one row each, oldest first.
pub fn render_queue(ctx: &RenderContext<'_>, frame: &mut Frame<'_>, area: Rect) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    let theme = ctx.theme;
    let glyphs = ctx.glyphs;
    let conversation = &ctx.state.ui.conversation;
    let total = conversation.queue.len();
    let rows = usize::from(area.height);
    let width = usize::from(area.width);
    let lines: Vec<Line<'static>> = conversation
        .queue
        .iter()
        .enumerate()
        .take(rows)
        .map(|(index, queued)| {
            let last = index + 1 == rows;
            let more = if last && total > rows {
                format!("  (+{} more)", total - rows)
            } else if index + 1 == total.min(rows) {
                "  (Up edits, Esc edits all, /unqueue drops)".to_owned()
            } else {
                String::new()
            };
            let head = format!("{} queued {}: ", glyphs.pending, index + 1);
            let room = width.saturating_sub(rich::width(&head) + rich::width(&more));
            let mut spans = vec![Span::styled(head, theme.dim)];
            spans.extend(rich::truncate(
                vec![Span::styled(
                    rich::clean(&queued.text.replace('\n', " "), 1),
                    theme.base,
                )],
                room,
                glyphs.ellipsis,
            ));
            spans.push(Span::styled(more, theme.dim));
            Line::from(rich::truncate(spans, width, glyphs.ellipsis))
        })
        .collect();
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
