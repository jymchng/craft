//! Text measurement, wrapping and truncation shared by every component.
//!
//! Widths are terminal cell widths (wide CJK characters count as two, zero
//! width characters as none), so wrapping is correct for Unicode content.
//! All functions are total: zero widths and empty strings never panic.

use ratatui::text::Span;

/// Display width of a single character in terminal cells.
#[must_use]
pub fn char_width(ch: char) -> usize {
    let mut buffer = [0u8; 4];
    Span::raw(&*ch.encode_utf8(&mut buffer)).width()
}

/// Display width of `text` in terminal cells.
#[must_use]
pub fn width(text: &str) -> usize {
    Span::raw(text).width()
}

/// Replaces control characters (which would corrupt the terminal) so that
/// untrusted model and tool output is safe to print. Tabs become spaces.
#[must_use]
pub fn sanitize(text: &str) -> String {
    text.chars()
        .map(|c| match c {
            '\t' => ' ',
            c if c.is_control() => '\u{fffd}',
            c => c,
        })
        .collect()
}

/// Cuts `text` to at most `max` cells, appending `ellipsis` when something
/// was removed.
#[must_use]
pub fn truncate(text: &str, max: usize, ellipsis: &str) -> String {
    if width(text) <= max {
        return text.to_owned();
    }
    let budget = max.saturating_sub(width(ellipsis));
    let mut used = 0;
    let mut out = String::new();
    for ch in text.chars() {
        let w = char_width(ch);
        if used + w > budget {
            break;
        }
        used += w;
        out.push(ch);
    }
    if width(ellipsis) <= max {
        out.push_str(ellipsis);
    }
    out
}

/// Wraps `text` to lines of at most `max` cells. Explicit line breaks are
/// kept, words are kept together when they fit, and words longer than a line
/// are split. Control characters are sanitized. A width of zero yields no
/// lines.
#[must_use]
pub fn wrap(text: &str, max: usize) -> Vec<String> {
    let mut lines = Vec::new();
    if max == 0 {
        return lines;
    }
    for raw in text.split('\n') {
        let raw = sanitize(raw.trim_end_matches('\r'));
        let mut line = String::new();
        let mut used = 0usize;
        for word in raw.split_inclusive(' ') {
            let word_width = width(word);
            // A trailing space may hang over the edge: it is trimmed anyway.
            let fit = width(word.trim_end());
            if used + fit <= max {
                line.push_str(word);
                used += word_width;
                continue;
            }
            // The word does not fit on the current line.
            if used > 0 && fit <= max {
                lines.push(std::mem::take(&mut line).trim_end().to_owned());
                line.push_str(word);
                used = word_width;
                continue;
            }
            for ch in word.chars() {
                let w = char_width(ch);
                if used + w > max && used > 0 {
                    lines.push(std::mem::take(&mut line).trim_end().to_owned());
                    used = 0;
                }
                line.push(ch);
                used += w;
            }
        }
        lines.push(line.trim_end().to_owned());
    }
    lines
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn wraps_words_and_keeps_line_breaks() {
        assert_eq!(
            wrap("hello brave new world", 11),
            ["hello brave", "new world"]
        );
        assert_eq!(wrap("a\n\nb", 10), ["a", "", "b"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert!(wrap("anything", 0).is_empty());
        assert_eq!(wrap("", 5), [""]);
    }

    #[test]
    fn wide_characters_count_two_cells() {
        assert_eq!(width("日本語"), 6);
        assert_eq!(wrap("日本語テキスト", 6), ["日本語", "テキス", "ト"]);
        assert_eq!(truncate("日本語テキスト", 7, "…"), "日本語…");
    }

    #[test]
    fn truncation() {
        assert_eq!(truncate("short", 10, "…"), "short");
        assert_eq!(truncate("a long title", 6, "…"), "a lon…");
        assert_eq!(truncate("a long title", 6, "..."), "a l...");
        assert_eq!(truncate("abc", 0, "…"), "");
    }

    #[test]
    fn control_characters_are_neutralised() {
        let clean = sanitize("a\u{1b}[31mb\tc\u{7}");
        assert!(!clean.chars().any(char::is_control));
        assert!(wrap("x\u{1b}[2Jy", 20)[0].starts_with('x'));
    }

    proptest! {
        #[test]
        fn wrapped_lines_never_exceed_the_width(text in "\\PC{0,200}", max in 1usize..40) {
            for line in wrap(&text, max) {
                // A single character wider than the line cannot be split.
                prop_assert!(width(&line) <= max.max(2), "{line:?} wider than {max}");
            }
        }

        #[test]
        fn truncated_text_fits(text in "\\PC{0,80}", max in 0usize..30) {
            prop_assert!(width(&truncate(&text, max, "...")) <= max.max(0));
        }
    }
}
