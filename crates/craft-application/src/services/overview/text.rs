//! Bounded, single-line text for the activity line and suggested titles.
//!
//! Both are built from untrusted content (tool input summaries, approval
//! descriptions, the user's first message): control characters (including
//! newlines and escape sequences) are removed, whitespace is collapsed and
//! the length is bounded on a character boundary.

/// Longest activity line, in characters.
pub const MAX_ACTIVITY_CHARS: usize = 120;
/// Longest suggested title, in characters.
pub const MAX_TITLE_CHARS: usize = 60;
/// Shortest useful suggested title, in characters.
const MIN_TITLE_CHARS: usize = 3;

/// One line: control characters become spaces, runs of whitespace collapse,
/// leading and trailing whitespace is removed.
#[must_use]
pub fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len().min(1024));
    let mut space = false;
    for c in text.chars().take(4096) {
        if c.is_control() || c.is_whitespace() {
            space = !out.is_empty();
            continue;
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
    }
    out
}

/// Cut `text` to at most `max` characters, ending with `…` when cut.
#[must_use]
pub fn bounded(text: &str, max: usize) -> String {
    let line = one_line(text);
    if line.chars().count() <= max {
        return line;
    }
    let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
    cut = cut.trim_end().to_owned();
    cut.push('…');
    cut
}

/// The activity line for `text`.
#[must_use]
pub fn activity(text: &str) -> String {
    bounded(text, MAX_ACTIVITY_CHARS)
}

/// A short title derived deterministically from the first user message, or
/// `None` when nothing usable remains.
///
/// Rules: the first non-empty line; Markdown markers at its start (`#`, `>`,
/// `-`, `*`, backticks) are dropped; whitespace collapses; at most
/// [`MAX_TITLE_CHARS`] characters, cut at a word boundary when one exists in
/// the second half, with `…`; trailing punctuation `.:;,` is removed; the
/// first letter is upper-cased.
#[must_use]
pub fn suggested_title(message: &str) -> Option<String> {
    let first = message
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with("```"))?;
    let stripped = first.trim_start_matches(|c: char| {
        matches!(c, '#' | '>' | '-' | '*' | '`' | '+') || c.is_whitespace()
    });
    let line = one_line(stripped);
    let line = line.trim_end_matches(['.', ':', ';', ',']).trim();
    if line.chars().count() < MIN_TITLE_CHARS {
        return None;
    }
    let mut title = if line.chars().count() <= MAX_TITLE_CHARS {
        line.to_owned()
    } else {
        let head: String = line.chars().take(MAX_TITLE_CHARS - 1).collect();
        let cut = match head.rfind(' ') {
            Some(i) if i >= head.len() / 2 => head[..i].to_owned(),
            _ => head,
        };
        let mut cut = cut
            .trim_end_matches(['.', ':', ';', ',', ' '])
            .to_owned();
        cut.push('…');
        cut
    };
    if let Some(first) = title.chars().next()
        && first.is_lowercase()
    {
        let upper: String = first.to_uppercase().collect();
        title.replace_range(..first.len_utf8(), &upper);
    }
    Some(title)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_line_strips_controls() {
        assert_eq!(one_line("  a\n\tb\u{1b}[31m c  "), "a b [31m c");
        assert_eq!(one_line(""), "");
    }

    #[test]
    fn bounded_cuts_on_char_boundary() {
        let s = "é".repeat(200);
        let b = bounded(&s, 10);
        assert_eq!(b.chars().count(), 10);
        assert!(b.ends_with('…'));
        assert_eq!(bounded("short", 10), "short");
    }

    #[test]
    fn titles() {
        assert_eq!(
            suggested_title("fix the flaky checkout test.\nmore details").as_deref(),
            Some("Fix the flaky checkout test")
        );
        assert_eq!(
            suggested_title("## Migrate billing schema").as_deref(),
            Some("Migrate billing schema")
        );
        assert_eq!(suggested_title("  \n\n ok").as_deref(), None);
        assert_eq!(suggested_title("").as_deref(), None);
        let long = "please refactor the session supervisor so that every runtime has an owner and a deadline";
        let t = suggested_title(long).expect("title");
        assert!(t.chars().count() <= MAX_TITLE_CHARS);
        assert!(t.ends_with('…'));
        assert!(t.starts_with("Please refactor"));
        assert!(!t.contains("  "));
    }
}
