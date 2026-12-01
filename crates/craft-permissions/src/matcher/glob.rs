//! A tiny, linear-space glob matcher.
//!
//! Supported syntax: `?` (one character), `*` (any run of characters that does
//! not contain the separator, if one is configured) and `**` (any run of
//! characters, separators included). There are no character classes, no
//! braces and no escapes: the matcher is deliberately small so its behaviour
//! is easy to audit.
//!
//! Matching is `O(pattern * text)` time and `O(text)` memory (dynamic
//! programming, no backtracking), so adversarial patterns cannot cause
//! exponential blow-up.

/// Upper bound on the text length the matcher will look at. Longer inputs
/// never match (callers treat that as "unparseable", i.e. Ask).
pub const MAX_MATCH_LEN: usize = 16 * 1024;

/// Upper bound on glob pattern length.
pub const MAX_PATTERN_LEN: usize = 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tok {
    Lit(char),
    One,
    Star,
    StarStar,
}

/// A compiled glob pattern.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Glob {
    toks: Vec<Tok>,
    separator: Option<char>,
}

impl Glob {
    /// Compile `pattern`. `separator` limits `*` and `?` (e.g. `/` for paths).
    #[must_use]
    pub fn new(pattern: &str, separator: Option<char>) -> Self {
        let mut toks = Vec::with_capacity(pattern.len());
        let mut chars = pattern.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '?' => toks.push(Tok::One),
                '*' => {
                    if chars.peek() == Some(&'*') {
                        while chars.peek() == Some(&'*') {
                            chars.next();
                        }
                        toks.push(Tok::StarStar);
                    } else {
                        toks.push(Tok::Star);
                    }
                }
                c => toks.push(Tok::Lit(c)),
            }
        }
        Self { toks, separator }
    }

    /// Whether the pattern contains any wildcard.
    #[must_use]
    pub fn has_wildcards(&self) -> bool {
        self.toks.iter().any(|t| !matches!(t, Tok::Lit(_)))
    }

    /// Whether the pattern is exactly one `*` or `**` (matches anything).
    #[must_use]
    pub fn is_match_all(&self) -> bool {
        matches!(self.toks.as_slice(), [Tok::Star | Tok::StarStar]) && self.separator.is_none()
    }

    /// Whether the glob matches the whole of `text`.
    #[must_use]
    pub fn is_match(&self, text: &str) -> bool {
        if text.len() > MAX_MATCH_LEN {
            return false;
        }
        let text: Vec<char> = text.chars().collect();
        let n = text.len();
        // row[j] == pattern[..i] matches text[..j]
        let mut row = vec![false; n + 1];
        row[0] = true;
        for tok in &self.toks {
            let mut next = vec![false; n + 1];
            match *tok {
                Tok::Lit(c) => {
                    for j in 1..=n {
                        next[j] = row[j - 1] && text[j - 1] == c;
                    }
                }
                Tok::One => {
                    for j in 1..=n {
                        next[j] = row[j - 1] && !self.is_sep(text[j - 1]);
                    }
                }
                Tok::Star => {
                    next[0] = row[0];
                    for j in 1..=n {
                        next[j] = row[j] || (next[j - 1] && !self.is_sep(text[j - 1]));
                    }
                }
                Tok::StarStar => {
                    next[0] = row[0];
                    for j in 1..=n {
                        next[j] = row[j] || next[j - 1];
                    }
                }
            }
            row = next;
        }
        row[n]
    }

    fn is_sep(&self, c: char) -> bool {
        self.separator == Some(c)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, t: &str) -> bool {
        Glob::new(p, None).is_match(t)
    }
    fn mp(p: &str, t: &str) -> bool {
        Glob::new(p, Some('/')).is_match(t)
    }

    #[test]
    fn literals_and_wildcards() {
        assert!(m("abc", "abc"));
        assert!(!m("abc", "abd"));
        assert!(m("a*c", "abbbc"));
        assert!(m("a*c", "ac"));
        assert!(m("*", ""));
        assert!(m("?", "x"));
        assert!(!m("?", ""));
        assert!(m("mcp__server__*", "mcp__server__tool"));
        assert!(!m("mcp__server__*", "mcp__other__tool"));
    }

    #[test]
    fn separator_limits_single_star() {
        assert!(mp("/a/*", "/a/b"));
        assert!(!mp("/a/*", "/a/b/c"));
        assert!(mp("/a/**", "/a/b/c"));
        assert!(mp("/a/**/c", "/a/b/c"));
        assert!(!mp("/a/?", "/a//"));
    }

    #[test]
    fn pathological_pattern_is_fast() {
        let p = "*a".repeat(200) + "b";
        let t = "a".repeat(2000);
        assert!(!m(&p, &t));
    }

    #[test]
    fn over_long_text_never_matches() {
        assert!(!m("*", &"x".repeat(MAX_MATCH_LEN + 1)));
    }
}
