//! Pure text helpers of `craft memory`: neutralising untrusted text before it
//! reaches a terminal, and deriving names and descriptions.

/// Longest memory name the protocol accepts (`[a-z0-9-]{1,64}`).
pub const MAX_NAME_CHARS: usize = 64;

/// Longest description the protocol accepts.
pub const MAX_DESCRIPTION_CHARS: usize = 200;

/// Makes untrusted multi-line text (a memory body, an instruction file) safe
/// to print on a terminal while keeping its layout:
///
/// * ANSI escape sequences are removed whole: CSI (`ESC [ ... final`), OSC
///   and other string sequences (`ESC ] ... BEL` or `ESC \`), and two-byte
///   escapes; so are the 8-bit forms (`U+009B` CSI and friends);
/// * every other control character except newline and tab is dropped
///   (carriage returns included, so a line cannot overwrite another);
/// * bidirectional overrides and isolates (`U+202A..U+202E`,
///   `U+2066..U+2069`) are dropped, so text cannot display reordered.
#[must_use]
pub fn neutralize(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => match chars.next() {
                Some('[') => skip_csi(&mut chars),
                Some(']' | 'P' | 'X' | '^' | '_') => skip_string(&mut chars),
                // A two-character escape (or a lone ESC at the end).
                _ => {}
            },
            '\u{9b}' => skip_csi(&mut chars),
            '\u{90}' | '\u{98}' | '\u{9d}' | '\u{9e}' | '\u{9f}' => skip_string(&mut chars),
            '\n' | '\t' => out.push(c),
            c if c.is_control() || is_bidi_control(c) => {}
            c => out.push(c),
        }
    }
    out
}

/// Skips the rest of a CSI sequence: parameter and intermediate bytes, then
/// one final byte in `@..~`.
fn skip_csi(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    for c in chars.by_ref() {
        if ('@'..='~').contains(&c) || c == '\n' {
            return;
        }
    }
}

/// Skips the rest of an OSC/DCS/SOS/PM/APC string: up to BEL, `ESC \` or the
/// 8-bit string terminator.
fn skip_string(chars: &mut std::iter::Peekable<std::str::Chars<'_>>) {
    while let Some(c) = chars.next() {
        match c {
            '\u{7}' | '\u{9c}' => return,
            '\u{1b}' => {
                if chars.peek() == Some(&'\\') {
                    chars.next();
                }
                return;
            }
            _ => {}
        }
    }
}

fn is_bidi_control(c: char) -> bool {
    matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200e}' | '\u{200f}')
}

/// Derives a memory name from free text: lowercase ASCII letters and digits,
/// every other run of characters becomes one `-`, no leading or trailing
/// `-`, at most [`MAX_NAME_CHARS`] characters (cut at a word boundary when
/// there is one). `None` when nothing usable remains.
#[must_use]
pub fn slugify(text: &str) -> Option<String> {
    let mut slug = String::new();
    let mut dash = false;
    for c in text.chars() {
        if c.is_ascii_alphanumeric() {
            if dash && !slug.is_empty() {
                slug.push('-');
            }
            dash = false;
            slug.push(c.to_ascii_lowercase());
        } else {
            dash = true;
        }
    }
    if slug.len() > MAX_NAME_CHARS {
        let cut = &slug[..=MAX_NAME_CHARS];
        slug = match cut.rfind('-') {
            Some(at) if at > 0 => cut[..at].to_owned(),
            _ => slug[..MAX_NAME_CHARS].to_owned(),
        };
    }
    let slug = slug.trim_matches('-').to_owned();
    (!slug.is_empty()).then_some(slug)
}

/// The default description of a body: its first non-empty line without
/// Markdown heading or list markers, cut to [`MAX_DESCRIPTION_CHARS`].
#[must_use]
pub fn first_line(body: &str) -> Option<String> {
    let line = body
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', '>']).trim())
        .find(|l| !l.is_empty())?;
    let line: String = line.chars().filter(|c| !c.is_control()).collect();
    if line.chars().count() <= MAX_DESCRIPTION_CHARS {
        Some(line)
    } else {
        let mut cut: String = line.chars().take(MAX_DESCRIPTION_CHARS - 3).collect();
        cut.push_str("...");
        Some(cut)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_sequences_are_removed_whole() {
        assert_eq!(neutralize("a\u{1b}[31mred\u{1b}[0m b"), "ared b");
        assert_eq!(neutralize("x\u{1b}[2J\u{1b}[Hy"), "xy");
        // OSC 8 hyperlink and window title, BEL and ST terminated.
        assert_eq!(
            neutralize("\u{1b}]8;;https://evil\u{7}link\u{1b}]8;;\u{7}"),
            "link"
        );
        assert_eq!(neutralize("\u{1b}]0;title\u{1b}\\after"), "after");
        // 8-bit CSI and a two-byte escape.
        assert_eq!(neutralize("a\u{9b}1mb\u{1b}cc"), "abc");
        // A dangling ESC at the end.
        assert_eq!(neutralize("end\u{1b}"), "end");
    }

    #[test]
    fn layout_survives_but_other_controls_do_not() {
        assert_eq!(neutralize("line 1\n\tline 2\r\n"), "line 1\n\tline 2\n");
        assert_eq!(neutralize("over\rwrite\u{8}\u{7}\u{0}"), "overwrite");
        assert_eq!(neutralize("abc\u{202e}fed\u{2066}x"), "abcfedx");
        assert_eq!(neutralize("plain ünïcode ✓"), "plain ünïcode ✓");
    }

    #[test]
    fn slugs_are_protocol_names() {
        assert_eq!(
            slugify("Deploy steps for Staging!").unwrap(),
            "deploy-steps-for-staging"
        );
        assert_eq!(slugify("  --Already-a-slug--  ").unwrap(), "already-a-slug");
        assert_eq!(slugify("über café 2").unwrap(), "ber-caf-2");
        assert!(slugify("!!! ???").is_none());
        assert!(slugify("").is_none());
        let long = "word ".repeat(40);
        let slug = slugify(&long).unwrap();
        assert!(slug.len() <= MAX_NAME_CHARS, "{slug}");
        assert!(slug.ends_with("word"), "{slug}");
        let unbroken = "a".repeat(100);
        assert_eq!(slugify(&unbroken).unwrap().len(), MAX_NAME_CHARS);
        for slug in [slug, slugify("A_B.C").unwrap()] {
            assert!(
                slug.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
            );
        }
    }

    #[test]
    fn first_line_is_the_description_default() {
        assert_eq!(
            first_line("\n\n# Deploy steps\nmore").as_deref(),
            Some("Deploy steps")
        );
        assert_eq!(first_line("- item one").as_deref(), Some("item one"));
        assert!(first_line(" \n\t\n").is_none());
        let long = "x".repeat(500);
        assert_eq!(
            first_line(&long).unwrap().chars().count(),
            MAX_DESCRIPTION_CHARS
        );
    }
}
