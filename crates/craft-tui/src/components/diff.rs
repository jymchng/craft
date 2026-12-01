//! A small renderer for unified diffs.
//!
//! The protocol delivers the diff of a file change as unified diff text
//! (`FileChangePayload::diff`); the TUI never computes a diff itself. This
//! module parses that text into numbered rows and lays them out: a line
//! number column (new numbers for context and additions, old numbers for
//! removals), a sign, and the line, wrapped inside its column so nothing
//! scrolls sideways. Text that is not a unified diff is shown as it is.

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::rich::{self, LineBuilder};
use crate::themes::{Glyphs, Theme};

/// One row of a parsed diff.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Row {
    /// A hunk header (`@@ -1,4 +1,6 @@ context`).
    Hunk(String),
    /// An unchanged line with its number in the new file.
    Context(u64, String),
    /// An added line with its number in the new file.
    Added(u64, String),
    /// A removed line with its number in the old file.
    Removed(u64, String),
    /// File headers and anything else (`\ No newline at end of file`).
    Meta(String),
    /// Unchanged lines left out by [`limit_context`].
    Skipped(usize),
}

fn hunk_start(header: &str) -> Option<(u64, u64)> {
    let mut parts = header.strip_prefix("@@")?.split_whitespace();
    let old = parts.next()?.strip_prefix('-')?;
    let new = parts.next()?.strip_prefix('+')?;
    let first = |range: &str| range.split(',').next()?.parse::<u64>().ok();
    Some((first(old)?, first(new)?))
}

/// Parses unified diff text. Lines before the first hunk header are
/// [`Row::Meta`]; text without any hunk header yields only meta rows.
#[must_use]
pub fn parse(diff: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    let mut position: Option<(u64, u64)> = None;
    for line in diff.lines() {
        if let Some(start) = hunk_start(line) {
            position = Some(start);
            rows.push(Row::Hunk(line.to_owned()));
            continue;
        }
        let Some((old, new)) = position.as_mut() else {
            rows.push(Row::Meta(line.to_owned()));
            continue;
        };
        let mut chars = line.chars();
        match chars.next() {
            Some('+') => {
                rows.push(Row::Added(*new, chars.as_str().to_owned()));
                *new += 1;
            }
            Some('-') => {
                rows.push(Row::Removed(*old, chars.as_str().to_owned()));
                *old += 1;
            }
            Some(' ') | None => {
                rows.push(Row::Context(*new, chars.as_str().to_owned()));
                *old += 1;
                *new += 1;
            }
            Some(_) => {
                if line.starts_with("diff ") {
                    position = None;
                }
                rows.push(Row::Meta(line.to_owned()));
            }
        }
    }
    rows
}

/// Keeps at most `context` unchanged lines around each change and replaces
/// the rest by [`Row::Skipped`].
#[must_use]
pub fn limit_context(rows: Vec<Row>, context: usize) -> Vec<Row> {
    let changed: Vec<bool> = rows
        .iter()
        .map(|row| matches!(row, Row::Added(..) | Row::Removed(..)))
        .collect();
    let near = |index: usize| {
        let from = index.saturating_sub(context);
        let to = (index + context + 1).min(changed.len());
        changed[from..to].iter().any(|c| *c)
    };
    let mut out = Vec::with_capacity(rows.len());
    let mut skipped = 0usize;
    for (index, row) in rows.into_iter().enumerate() {
        if matches!(row, Row::Context(..)) && !near(index) {
            skipped += 1;
            continue;
        }
        if skipped > 0 {
            out.push(Row::Skipped(skipped));
            skipped = 0;
        }
        out.push(row);
    }
    if skipped > 0 {
        out.push(Row::Skipped(skipped));
    }
    out
}

/// Lays out parsed rows at `width` cells.
#[must_use]
pub fn render_rows(
    rows: &[Row],
    width: usize,
    theme: &Theme,
    glyphs: Glyphs,
) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let largest = rows
        .iter()
        .filter_map(|row| match row {
            Row::Context(n, _) | Row::Added(n, _) | Row::Removed(n, _) => Some(*n),
            _ => None,
        })
        .max()
        .unwrap_or(0);
    let digits = largest.to_string().len();
    // number column, space, sign, space
    let gutter = digits + 3;
    let numbered = gutter + 4 <= width;
    let mut lines = Vec::new();
    let body =
        |number: u64, sign: &str, text: &str, style: Style, lines: &mut Vec<Line<'static>>| {
            let clean = rich::clean(text, 4);
            if !numbered {
                let mut builder = LineBuilder::new(width);
                builder.push_hard(sign, style);
                builder.push_hard(&clean, style);
                lines.extend(builder.finish(true).into_iter().map(Line::from));
                return;
            }
            let mut builder = LineBuilder::new(width - gutter);
            builder.push_hard(&clean, style);
            for (index, spans) in builder.finish(true).into_iter().enumerate() {
                let mut line = if index == 0 {
                    vec![
                        Span::styled(format!("{number:>digits$} "), theme.line_number),
                        Span::styled(format!("{sign} "), style),
                    ]
                } else {
                    vec![Span::raw(" ".repeat(gutter))]
                };
                line.extend(spans);
                lines.push(Line::from(line));
            }
        };
    for row in rows {
        match row {
            Row::Hunk(text) => lines.push(Line::from(rich::truncate(
                vec![Span::styled(rich::clean(text, 1), theme.diff_hunk)],
                width,
                glyphs.ellipsis,
            ))),
            Row::Meta(text) => lines.push(Line::from(rich::truncate(
                vec![Span::styled(rich::clean(text, 1), theme.dim)],
                width,
                glyphs.ellipsis,
            ))),
            Row::Skipped(count) => lines.push(Line::from(rich::truncate(
                vec![Span::styled(
                    format!("{} {count} unchanged", glyphs.ellipsis),
                    theme.dim,
                )],
                width,
                glyphs.ellipsis,
            ))),
            Row::Context(number, text) => body(*number, " ", text, theme.diff_context, &mut lines),
            Row::Added(number, text) => body(*number, "+", text, theme.diff_add, &mut lines),
            Row::Removed(number, text) => {
                body(*number, glyphs.minus, text, theme.diff_del, &mut lines);
            }
        }
    }
    lines
}

/// Parses and lays out `diff`. `context` limits the unchanged lines kept
/// around each change (`None` keeps what the diff contains). File headers
/// (`diff`, `index`, `---`, `+++`) are dropped: the caller already shows the
/// path.
#[must_use]
pub fn render(
    diff: &str,
    width: usize,
    theme: &Theme,
    glyphs: Glyphs,
    context: Option<usize>,
) -> Vec<Line<'static>> {
    let mut rows = parse(diff);
    let has_hunks = rows.iter().any(|row| matches!(row, Row::Hunk(_)));
    if has_hunks {
        rows.retain(|row| match row {
            Row::Meta(text) => text.starts_with('\\'),
            _ => true,
        });
        if let Some(context) = context {
            rows = limit_context(rows, context);
        }
    }
    render_rows(&rows, width, theme, glyphs)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    const DIFF: &str = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -8,7 +8,8 @@ fn main() {\n one\n two\n three\n-old line\n+new line\n+another\n four\n five\n six\n\\ No newline at end of file\n";

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(rich::line_text).collect()
    }

    #[test]
    fn rows_are_numbered_from_the_hunk_header() {
        let rows = parse(DIFF);
        assert!(matches!(&rows[0], Row::Meta(t) if t.starts_with("diff ")));
        assert!(rows.contains(&Row::Context(8, "one".into())));
        assert!(rows.contains(&Row::Removed(11, "old line".into())));
        assert!(rows.contains(&Row::Added(11, "new line".into())));
        assert!(rows.contains(&Row::Added(12, "another".into())));
        assert!(rows.contains(&Row::Context(13, "four".into())));
        assert!(rows.contains(&Row::Context(15, "six".into())));
    }

    #[test]
    fn renders_numbers_signs_and_drops_file_headers() {
        let theme = Theme::dark();
        let out = text(&render(DIFF, 40, &theme, Glyphs::UNICODE, None));
        assert_eq!(
            out,
            [
                "@@ -8,7 +8,8 @@ fn main() {",
                " 8   one",
                " 9   two",
                "10   three",
                "11 − old line",
                "11 + new line",
                "12 + another",
                "13   four",
                "14   five",
                "15   six",
                "\\ No newline at end of file",
            ]
        );
        let ascii = text(&render(DIFF, 40, &theme, Glyphs::ASCII, None));
        assert!(ascii.iter().all(|l| l.is_ascii()));
        assert!(ascii.contains(&"11 - old line".to_owned()));
    }

    #[test]
    fn context_can_be_limited() {
        let theme = Theme::dark();
        let out = text(&render(DIFF, 40, &theme, Glyphs::UNICODE, Some(1)));
        assert_eq!(
            out,
            [
                "@@ -8,7 +8,8 @@ fn main() {",
                "… 2 unchanged",
                "10   three",
                "11 − old line",
                "11 + new line",
                "12 + another",
                "13   four",
                "… 2 unchanged",
                "\\ No newline at end of file",
            ]
        );
    }

    #[test]
    fn long_lines_wrap_inside_the_text_column() {
        let theme = Theme::dark();
        let out = text(&render(
            "@@ -1 +1 @@\n+abcdefghijklmnopqrstuvwxyz",
            14,
            &theme,
            Glyphs::UNICODE,
            None,
        ));
        assert_eq!(
            out,
            [
                "@@ -1 +1 @@",
                "1 + abcdefghij",
                "    klmnopqrst",
                "    uvwxyz"
            ]
        );
    }

    #[test]
    fn text_that_is_not_a_diff_is_shown_as_it_is() {
        let theme = Theme::dark();
        let out = text(&render(
            "binary file changed",
            40,
            &theme,
            Glyphs::UNICODE,
            Some(1),
        ));
        assert_eq!(out, ["binary file changed"]);
    }

    proptest! {
        #[test]
        fn never_panics_and_fits(diff in "(@@ -[0-9]{1,3},[0-9] \\+[0-9]{1,3},[0-9] @@\n)?([-+ \\\\]?\\PC{0,30}\n){0,12}", width in 1usize..50) {
            let theme = Theme::dark();
            for line in render(&diff, width, &theme, Glyphs::UNICODE, Some(1)) {
                prop_assert!(rich::line_width(&line) <= width.max(2));
            }
        }
    }
}
