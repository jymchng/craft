//! Styled text layout: wrapping, truncating and padding sequences of styled
//! spans to a cell width.
//!
//! The functions here are the only place that measures and breaks styled
//! text. Widths are terminal cells (`unicode-width`), breaks happen at
//! grapheme boundaries (`unicode-segmentation`), and the result of every
//! function fits the requested width whenever that width can hold the widest
//! grapheme of the input (two cells for CJK and most emoji).

use ratatui::style::Style;
use ratatui::text::{Line, Span};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

/// A run of text in one style.
pub type Piece = (String, Style);

/// Display width of `text` in terminal cells.
#[must_use]
pub fn width(text: &str) -> usize {
    UnicodeWidthStr::width(text)
}

/// Display width of a line of spans.
#[must_use]
pub fn spans_width(spans: &[Span<'_>]) -> usize {
    spans.iter().map(|span| width(&span.content)).sum()
}

/// Replaces characters that must never reach the terminal: tabs become
/// `tab` spaces, other control characters (including escape) are dropped.
#[must_use]
pub fn clean(text: &str, tab: usize) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\t' => out.extend(std::iter::repeat_n(' ', tab)),
            c if c.is_control() => {}
            c => out.push(c),
        }
    }
    out
}

/// Accumulates styled text into lines of at most `width` cells.
#[derive(Debug)]
pub struct LineBuilder {
    width: usize,
    lines: Vec<Vec<Span<'static>>>,
    current: Vec<Span<'static>>,
    used: usize,
    /// The current line continues a wrapped one (leading spaces are dropped).
    continuation: bool,
}

impl LineBuilder {
    /// A builder for lines of at most `width` cells (at least one).
    #[must_use]
    pub fn new(width: usize) -> Self {
        Self {
            width: width.max(1),
            lines: Vec::new(),
            current: Vec::new(),
            used: 0,
            continuation: false,
        }
    }

    /// Cells used on the current line.
    #[must_use]
    pub const fn used(&self) -> usize {
        self.used
    }

    /// Cells left on the current line.
    #[must_use]
    pub const fn room(&self) -> usize {
        self.width.saturating_sub(self.used)
    }

    /// Appends `text` to the current line without any width check (the
    /// caller measured it), merging with the previous span when the style is
    /// the same.
    fn append(&mut self, text: &str, style: Style) {
        if text.is_empty() {
            return;
        }
        self.used += width(text);
        match self.current.last_mut() {
            Some(last) if last.style == style => last.content.to_mut().push_str(text),
            _ => self.current.push(Span::styled(text.to_owned(), style)),
        }
    }

    /// Ends the current line.
    pub fn newline(&mut self) {
        self.lines.push(std::mem::take(&mut self.current));
        self.used = 0;
    }

    /// Appends `text`, breaking at grapheme boundaries whenever the line is
    /// full (no word logic).
    pub fn push_hard(&mut self, text: &str, style: Style) {
        let mut run = String::new();
        let mut run_width = 0usize;
        let mut buffer = [0u8; 4];
        let line_width = self.width;
        let mut place = |builder: &mut Self, unit: &str| {
            let w = width(unit);
            if builder.used + run_width + w > line_width && builder.used + run_width > 0 {
                builder.append(&run, style);
                run.clear();
                run_width = 0;
                builder.newline();
            }
            run.push_str(unit);
            run_width += w;
        };
        for grapheme in text.graphemes(true) {
            if width(grapheme) > line_width {
                // A cluster wider than a whole line (a wide character with
                // spacing marks) is broken into its characters: keeping the
                // width guarantee matters more than keeping it together.
                for ch in grapheme.chars() {
                    place(self, ch.encode_utf8(&mut buffer));
                }
            } else {
                place(self, grapheme);
            }
        }
        self.append(&run, style);
    }

    /// Appends one word made of styled pieces, moving it to the next line
    /// when it does not fit and splitting it only when it is wider than a
    /// whole line.
    fn push_word(&mut self, word: &[(&str, Style)], word_width: usize) {
        if self.used > 0 && self.used + word_width > self.width {
            self.trim_trailing_space();
            self.newline();
            self.continuation = true;
        }
        if word_width <= self.width.saturating_sub(self.used) {
            for (text, style) in word {
                self.append(text, *style);
            }
        } else {
            for (text, style) in word {
                self.push_hard(text, *style);
            }
        }
    }

    fn trim_trailing_space(&mut self) {
        while let Some(last) = self.current.last_mut() {
            let trimmed = last.content.trim_end_matches(' ').len();
            let removed = last.content.len() - trimmed;
            if removed == 0 {
                break;
            }
            self.used -= removed;
            if trimmed == 0 {
                self.current.pop();
            } else {
                last.content.to_mut().truncate(trimmed);
                break;
            }
        }
    }

    /// Appends styled pieces with word wrapping. `\n` in a piece ends the
    /// line. Spaces that would start a continuation line are dropped.
    pub fn push_wrapped(&mut self, pieces: &[Piece]) {
        let mut word: Vec<(&str, Style)> = Vec::new();
        let mut word_width = 0usize;
        for (text, style) in pieces {
            let mut rest = text.as_str();
            while !rest.is_empty() {
                let boundary = rest.find([' ', '\n']);
                let (chunk, separator) = match boundary {
                    Some(at) => (&rest[..at], rest[at..].chars().next()),
                    None => (rest, None),
                };
                if !chunk.is_empty() {
                    word.push((chunk, *style));
                    word_width += width(chunk);
                }
                let Some(separator) = separator else {
                    break;
                };
                if !word.is_empty() {
                    self.push_word(&word, word_width);
                    word.clear();
                    word_width = 0;
                }
                if separator == '\n' {
                    self.trim_trailing_space();
                    self.newline();
                    self.continuation = false;
                } else if self.used >= self.width {
                    self.trim_trailing_space();
                    self.newline();
                    self.continuation = true;
                } else if self.used > 0 || !self.continuation {
                    // Indentation at the start of a line is kept; a space
                    // that would start a continuation line is dropped.
                    self.append(" ", *style);
                }
                rest = &rest[chunk.len() + 1..];
            }
        }
        if !word.is_empty() {
            self.push_word(&word, word_width);
        }
    }

    /// The lines built so far, including the current one when it is not
    /// empty (or when nothing else was produced and `keep_empty` is set).
    #[must_use]
    pub fn finish(mut self, keep_empty: bool) -> Vec<Vec<Span<'static>>> {
        self.trim_trailing_space();
        if !self.current.is_empty() || (keep_empty && self.lines.is_empty()) {
            self.lines.push(self.current);
        }
        self.lines
    }
}

/// Word-wraps styled pieces to `width` cells.
#[must_use]
pub fn wrap(pieces: &[Piece], width: usize) -> Vec<Vec<Span<'static>>> {
    let mut builder = LineBuilder::new(width);
    builder.push_wrapped(pieces);
    builder.finish(true)
}

/// Breaks one line of text at grapheme boundaries (for code and output,
/// where spaces are significant).
#[must_use]
pub fn hard_wrap(text: &str, style: Style, width: usize) -> Vec<Vec<Span<'static>>> {
    let mut builder = LineBuilder::new(width);
    builder.push_hard(text, style);
    builder.finish(true)
}

/// Cuts a line of spans to `max` cells, appending `ellipsis` when something
/// was removed.
#[must_use]
pub fn truncate(spans: Vec<Span<'static>>, max: usize, ellipsis: &str) -> Vec<Span<'static>> {
    if spans_width(&spans) <= max {
        return spans;
    }
    let ellipsis_width = width(ellipsis);
    let budget = max.saturating_sub(ellipsis_width);
    let mut out: Vec<Span<'static>> = Vec::new();
    let mut used = 0usize;
    let mut last_style = Style::default();
    'spans: for span in spans {
        last_style = span.style;
        let mut kept = String::new();
        for grapheme in span.content.graphemes(true) {
            let w = width(grapheme);
            if used + w > budget {
                if !kept.is_empty() {
                    out.push(Span::styled(kept, span.style));
                }
                break 'spans;
            }
            used += w;
            kept.push_str(grapheme);
        }
        if !kept.is_empty() {
            out.push(Span::styled(kept, span.style));
        }
    }
    if ellipsis_width <= max {
        out.push(Span::styled(ellipsis.to_owned(), last_style));
    }
    out
}

/// Pads a line of spans with spaces in `style` up to `target` cells.
pub fn pad(spans: &mut Vec<Span<'static>>, target: usize, style: Style) {
    let used = spans_width(spans);
    if used < target {
        spans.push(Span::styled(" ".repeat(target - used), style));
    }
}

/// Prefixes every line: `first` on the first line, `rest` on the others.
#[must_use]
pub fn prefixed(
    lines: Vec<Vec<Span<'static>>>,
    first: &[Span<'static>],
    rest: &[Span<'static>],
) -> Vec<Line<'static>> {
    lines
        .into_iter()
        .enumerate()
        .map(|(index, spans)| {
            let prefix = if index == 0 { first } else { rest };
            let mut line: Vec<Span<'static>> = prefix.to_vec();
            line.extend(spans);
            Line::from(line)
        })
        .collect()
}

/// The plain text of a line (tests and searching).
#[must_use]
pub fn line_text(line: &Line<'_>) -> String {
    line.spans
        .iter()
        .map(|span| span.content.as_ref())
        .collect()
}

/// Display width of a line.
#[must_use]
pub fn line_width(line: &Line<'_>) -> usize {
    spans_width(&line.spans)
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use ratatui::style::Modifier;

    use super::*;

    fn plain(text: &str) -> Vec<Piece> {
        vec![(text.to_owned(), Style::default())]
    }

    fn texts(lines: &[Vec<Span<'static>>]) -> Vec<String> {
        lines
            .iter()
            .map(|spans| spans.iter().map(|s| s.content.as_ref()).collect())
            .collect()
    }

    #[test]
    fn wraps_words_across_style_boundaries() {
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let pieces = vec![
            ("hello ".to_owned(), Style::default()),
            ("bra".to_owned(), bold),
            ("ve new world".to_owned(), Style::default()),
        ];
        let lines = wrap(&pieces, 11);
        assert_eq!(texts(&lines), ["hello brave", "new world"]);
        // The bold part stays bold and the word is not split.
        assert!(
            lines[0]
                .iter()
                .any(|s| s.content == "bra" && s.style == bold)
        );
    }

    #[test]
    fn hard_breaks_long_words_and_keeps_explicit_newlines() {
        assert_eq!(
            texts(&wrap(&plain("abcdefghij"), 4)),
            ["abcd", "efgh", "ij"]
        );
        assert_eq!(texts(&wrap(&plain("a\n\nb"), 10)), ["a", "", "b"]);
        assert_eq!(texts(&wrap(&plain(""), 10)), [""]);
        assert_eq!(texts(&wrap(&plain("a  b"), 10)), ["a  b"]);
    }

    #[test]
    fn wide_graphemes_are_never_split() {
        assert_eq!(
            texts(&wrap(&plain("日本語テキスト"), 6)),
            ["日本語", "テキス", "ト"]
        );
        let family = "👨‍👩‍👧‍👦";
        for line in hard_wrap(&family.repeat(3), Style::default(), 4) {
            let text: String = line.iter().map(|s| s.content.as_ref()).collect();
            assert!(text.is_empty() || text.contains('👨'), "{text:?}");
        }
    }

    #[test]
    fn a_cluster_wider_than_the_line_is_broken_rather_than_overflowing() {
        // A wide character followed by a spacing mark is one grapheme of
        // three cells (found by the property test below).
        let cluster = "\u{2F00}\u{09C7}";
        assert!(width(cluster) > 2);
        for line in wrap(&plain(cluster), 2) {
            assert!(spans_width(&line) <= 2, "{line:?}");
        }
        let joined: String = texts(&hard_wrap(cluster, Style::default(), 2)).concat();
        assert_eq!(joined, cluster, "nothing is lost");
    }

    #[test]
    fn truncation_and_padding() {
        let spans = vec![Span::raw("a long title")];
        let cut = truncate(spans, 6, "…");
        assert_eq!(spans_width(&cut), 6);
        assert_eq!(line_text(&Line::from(cut)), "a lon…");
        let mut short = vec![Span::raw("ab")];
        pad(&mut short, 5, Style::default());
        assert_eq!(spans_width(&short), 5);
        assert_eq!(clean("a\tb\u{1b}[31m", 2), "a  b[31m");
    }

    proptest! {
        #[test]
        fn wrapped_lines_fit(text in "\\PC{0,200}", max in 2usize..50) {
            for line in wrap(&plain(&text), max) {
                prop_assert!(spans_width(&line) <= max, "{line:?} wider than {max}");
            }
            for line in hard_wrap(&text, Style::default(), max) {
                prop_assert!(spans_width(&line) <= max);
            }
        }

        #[test]
        fn wrapping_loses_no_visible_character(text in "[a-z ]{0,120}", max in 2usize..40) {
            let joined: String = texts(&wrap(&plain(&text), max)).concat();
            let squeeze = |s: &str| s.chars().filter(|c| *c != ' ').collect::<String>();
            prop_assert_eq!(squeeze(&joined), squeeze(&text));
        }

        #[test]
        fn truncated_spans_fit(text in "\\PC{0,80}", max in 0usize..30) {
            let cut = truncate(vec![Span::raw(text)], max, "...");
            prop_assert!(spans_width(&cut) <= max.max(2));
        }
    }
}
