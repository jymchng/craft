//! Tool and process output: ANSI escape sequences to styled lines.
//!
//! Output of commands is untrusted. SGR sequences (colours, bold, ...) are
//! converted to styles with `ansi-to-tui`; every other escape sequence and
//! every remaining control character is removed, so output can never move
//! the cursor, change the title or leave the terminal in another mode. A
//! carriage return keeps only what follows it on that line (progress bars).
//! Lines are broken at grapheme boundaries to the requested width.
//!
//! The colours here are data produced by the tool, not presentation choices
//! of the TUI; when colour is off they are dropped and only the text is kept.

use ansi_to_tui::IntoText;
use ratatui::style::{Modifier, Style};
use ratatui::text::Line;

use super::rich::{self, LineBuilder};

/// What a carriage return leaves visible of one line.
fn after_carriage_return(line: &str) -> &str {
    let line = line.strip_suffix('\r').unwrap_or(line);
    line.rsplit('\r').next().unwrap_or(line)
}

/// Converts `text` into styled lines of at most `width` cells. Styles from
/// the output are laid over `base`; with `color` off only `base` is used.
#[must_use]
pub fn to_lines(text: &str, width: usize, base: Style, color: bool) -> Vec<Line<'static>> {
    if width == 0 {
        return Vec::new();
    }
    let prepared: Vec<&str> = text.split('\n').map(after_carriage_return).collect();
    let prepared = prepared.join("\n");
    let mut out = Vec::new();
    match prepared.as_bytes().into_text() {
        Ok(parsed) => {
            for line in parsed.lines {
                let mut builder = LineBuilder::new(width);
                for span in line.spans {
                    let style = if color {
                        // Keep only what a transcript should show: colours
                        // and the plain attributes.
                        let keep = Modifier::BOLD
                            | Modifier::DIM
                            | Modifier::ITALIC
                            | Modifier::UNDERLINED;
                        let mut style = base.patch(Style {
                            fg: span.style.fg,
                            bg: span.style.bg,
                            ..Style::default()
                        });
                        style = style.add_modifier(span.style.add_modifier & keep);
                        style
                    } else {
                        base
                    };
                    builder.push_hard(&rich::clean(&span.content, 4), style);
                }
                out.extend(builder.finish(true).into_iter().map(Line::from));
            }
        }
        Err(_) => {
            for line in prepared.split('\n') {
                let mut builder = LineBuilder::new(width);
                builder.push_hard(&rich::clean(line, 4), base);
                out.extend(builder.finish(true).into_iter().map(Line::from));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;
    use ratatui::style::Color;

    use super::*;

    fn text(lines: &[Line<'static>]) -> Vec<String> {
        lines.iter().map(rich::line_text).collect()
    }

    #[test]
    fn sgr_colours_become_styles_and_other_sequences_disappear() {
        let raw = "\u{1b}[31mFAILED\u{1b}[0m tests::a\n\u{1b}[2J\u{1b}[1;1Hok\u{7}\n\u{1b}]0;title\u{7}done";
        let lines = to_lines(raw, 40, Style::default(), true);
        let shown = text(&lines);
        assert_eq!(shown[0], "FAILED tests::a");
        assert!(
            shown.iter().all(|l| !l.chars().any(char::is_control)),
            "{shown:?}"
        );
        assert!(
            shown
                .iter()
                .all(|l| !l.contains("[2J") && !l.contains("title")),
            "{shown:?}"
        );
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Red));
        // Without colour only the text is kept.
        let mono = to_lines(raw, 40, Style::default(), false);
        assert_eq!(text(&mono), shown);
        assert!(
            mono.iter()
                .flat_map(|l| &l.spans)
                .all(|s| s.style.fg.is_none())
        );
    }

    #[test]
    fn carriage_returns_keep_the_final_state_of_a_line() {
        let out = text(&to_lines(
            "10%\r50%\r100%\r\nnext",
            20,
            Style::default(),
            true,
        ));
        assert_eq!(out, ["100%", "next"]);
    }

    #[test]
    fn long_lines_are_broken_and_tabs_expanded() {
        let out = text(&to_lines("a\tbcdefghij", 6, Style::default(), true));
        assert_eq!(out, ["a    b", "cdefgh", "ij"]);
    }

    proptest! {
        #[test]
        fn arbitrary_bytes_never_panic_or_leak_control_characters(
            raw in proptest::collection::vec(any::<u8>(), 0..200),
            width in 2usize..40,
        ) {
            let raw = String::from_utf8_lossy(&raw).into_owned();
            for line in to_lines(&raw, width, Style::default(), true) {
                prop_assert!(rich::line_width(&line) <= width);
                prop_assert!(!rich::line_text(&line).chars().any(char::is_control));
            }
        }
    }
}
