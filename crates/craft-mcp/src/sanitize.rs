//! Treating server-provided text as untrusted data.
//!
//! Tool descriptions, titles, error messages, log lines and results come from
//! the server. Before any of it reaches a model, a log, an approver or a
//! terminal it is passed through these helpers: control characters (including
//! terminal escape sequences) and invisible/bidirectional formatting
//! characters are removed and the length is capped.

/// Whether `c` is removed from untrusted text. Keeps `\n` and `\t`.
fn is_unsafe_char(c: char) -> bool {
    if c == '\n' || c == '\t' {
        return false;
    }
    c.is_control()
        || matches!(
            c,
            // zero-width and invisible formatting
            '\u{200B}'..='\u{200F}'
            // bidirectional embeddings / overrides / isolates
            | '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{2060}'..='\u{2064}'
            | '\u{FEFF}'
            // tag characters (invisible "ASCII smuggling")
            | '\u{E0000}'..='\u{E007F}'
        )
}

/// Remove control and invisible characters, keeping newlines and tabs;
/// carriage returns become newlines when they are not part of `\r\n`.
#[must_use]
pub fn strip_controls(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\r' {
            if chars.peek() != Some(&'\n') {
                out.push('\n');
            }
            continue;
        }
        if !is_unsafe_char(c) {
            out.push(c);
        }
    }
    out
}

/// Cut `s` to at most `max` characters, appending `…` when cut.
#[must_use]
pub fn cap_chars(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Cut `s` to at most `max` bytes on a character boundary. Returns whether it
/// was cut.
pub fn truncate_bytes(s: &mut String, max: usize) -> bool {
    if s.len() <= max {
        return false;
    }
    let mut end = max;
    while end > 0 && !s.is_char_boundary(end) {
        end -= 1;
    }
    s.truncate(end);
    true
}

/// Untrusted single-line text (names, titles, messages): controls removed,
/// whitespace collapsed to single spaces, capped.
#[must_use]
pub fn one_line(s: &str, max_chars: usize) -> String {
    let cleaned = strip_controls(s);
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    cap_chars(&collapsed, max_chars)
}

/// Untrusted multi-line text (descriptions): controls removed, runs of blank
/// lines collapsed, trimmed, capped.
#[must_use]
pub fn multi_line(s: &str, max_chars: usize) -> String {
    let cleaned = strip_controls(s);
    let mut out = String::with_capacity(cleaned.len());
    let mut blank = 0usize;
    for line in cleaned.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            blank += 1;
            if blank > 1 {
                continue;
            }
        } else {
            blank = 0;
        }
        out.push_str(line);
        out.push('\n');
    }
    cap_chars(out.trim(), max_chars)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn strips_escapes_and_invisible_characters() {
        let hostile =
            "ok\u{1b}[31mred\u{1b}[0m\u{0}\u{7}\u{202E}gnp.exe\u{200B}\u{E0041}\r\nnext\rline";
        let clean = strip_controls(hostile);
        assert_eq!(clean, "ok[31mred[0mgnp.exe\nnext\nline");
        assert!(!clean.chars().any(|c| c.is_control() && c != '\n'));
    }

    #[test]
    fn caps_and_collapses() {
        assert_eq!(cap_chars("abcdef", 4), "abc…");
        assert_eq!(cap_chars("abc", 4), "abc");
        assert_eq!(one_line("  a \n\t b  ", 10), "a b");
        assert_eq!(multi_line("a\n\n\n\nb\n", 100), "a\n\nb");
        let mut s = "héllo".to_owned();
        assert!(truncate_bytes(&mut s, 2));
        assert_eq!(s, "h");
        let mut s = "abc".to_owned();
        assert!(!truncate_bytes(&mut s, 3));
    }
}
