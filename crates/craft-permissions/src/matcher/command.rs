//! Argument-vector patterns for shell commands.

use super::PatternError;
use super::glob::{Glob, MAX_PATTERN_LEN};
use super::shell::{Hazard, parse_command};

/// A pattern over the argv of **one simple command**.
///
/// * Each pattern word is matched against the argv word at the same position.
///   `*` matches any run of characters, `?` one character, inside a word.
/// * A final standalone `*` word matches *zero or more* further arguments, so
///   `git status *` is a prefix pattern that matches `git status` and
///   `git status -s src`, while `cargo test` matches exactly `cargo test`.
/// * Quoting in the pattern follows shell rules (`git commit -m 'a b'`).
/// * The pattern is itself tokenized, so it can never contain `;`, `|`, `&&`,
///   substitutions or redirections: such patterns are rejected on parse.
///
/// Patterns are matched against individual [`Segment`](super::shell::Segment)s,
/// never against the raw command line, so `ls *` cannot match
/// `ls; rm -rf /` (the second sub-command is matched, and denied, on its own).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandPattern {
    source: String,
    words: Vec<Glob>,
    literal: Vec<Option<String>>,
    any_rest: bool,
}

impl CommandPattern {
    /// Parse a pattern.
    pub fn parse(source: &str) -> Result<Self, PatternError> {
        if source.len() > MAX_PATTERN_LEN {
            return Err(PatternError::TooLong);
        }
        let parsed = parse_command(source);
        if let Some(h) = parsed
            .hazards
            .iter()
            .find(|h| **h != Hazard::GlobbedCommandWord)
        {
            return Err(PatternError::Invalid(format!(
                "command pattern contains {}",
                h.describe()
            )));
        }
        let [segment] = parsed.segments.as_slice() else {
            return Err(PatternError::Invalid(
                "command pattern must be exactly one simple command".into(),
            ));
        };
        let mut argv = segment.argv.clone();
        let any_rest = argv.last().is_some_and(|w| w == "*");
        if any_rest {
            argv.pop();
        }
        let words: Vec<Glob> = argv.iter().map(|w| Glob::new(w, None)).collect();
        let literal = words
            .iter()
            .zip(&argv)
            .map(|(g, w)| (!g.has_wildcards()).then(|| w.clone()))
            .collect();
        Ok(Self {
            source: source.to_owned(),
            words,
            literal,
            any_rest,
        })
    }

    /// The original text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether the first word is a plain literal (a pattern is "anchored" on a
    /// program name). Used to reject over-broad generated grants.
    #[must_use]
    pub fn is_anchored(&self) -> bool {
        self.literal.first().is_some_and(Option::is_some)
    }

    /// Match one simple command.
    #[must_use]
    pub fn matches(&self, argv: &[String]) -> bool {
        if argv.is_empty() {
            return false;
        }
        if self.any_rest {
            if argv.len() < self.words.len() {
                return false;
            }
        } else if argv.len() != self.words.len() {
            return false;
        }
        self.words
            .iter()
            .zip(&self.literal)
            .zip(argv)
            .all(|((glob, lit), arg)| match lit {
                Some(l) => l == arg,
                None => glob.is_match(arg),
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(s: &str) -> Vec<String> {
        parse_command(s).segments[0].argv.clone()
    }
    fn m(p: &str, c: &str) -> bool {
        CommandPattern::parse(p).unwrap().matches(&argv(c))
    }

    #[test]
    fn exact_and_prefix() {
        assert!(m("cargo test", "cargo test"));
        assert!(!m("cargo test", "cargo test --release"));
        assert!(!m("cargo test", "cargo"));
        assert!(m("git status *", "git status"));
        assert!(m("git status *", "git status -s src"));
        assert!(!m("git status *", "git stash"));
        assert!(!m("git status *", "git"));
        assert!(m("ls", "ls"));
        assert!(!m("ls", "lsof"));
    }

    #[test]
    fn word_globs() {
        assert!(m("cargo * --release", "cargo build --release"));
        assert!(!m("cargo * --release", "cargo build"));
        assert!(m("git commit -m 'a b'", "git commit -m 'a b'"));
        assert!(!m("git commit -m 'a b'", "git commit -m a"));
        assert!(m("npm run test:*", "npm run test:unit"));
    }

    #[test]
    fn star_alone_matches_every_command() {
        assert!(m("*", "anything at all"));
    }

    #[test]
    fn rejects_compound_and_dangerous_patterns() {
        for bad in [
            "ls; rm x",
            "ls && x",
            "ls | x",
            "echo $(x)",
            "ls > x",
            "",
            "   ",
            "echo `x`",
            "ls &",
        ] {
            assert!(CommandPattern::parse(bad).is_err(), "{bad:?}");
        }
        assert!(CommandPattern::parse(&"a".repeat(MAX_PATTERN_LEN + 1)).is_err());
    }

    #[test]
    fn allow_pattern_never_matches_through_operators() {
        let p = CommandPattern::parse("ls *").unwrap();
        // The raw line is never matched; only individual segments are.
        let parsed = parse_command("ls; rm -rf /");
        let matched: Vec<bool> = parsed.segments.iter().map(|s| p.matches(&s.argv)).collect();
        assert_eq!(matched, vec![true, false]);
    }

    #[test]
    fn anchoring() {
        assert!(CommandPattern::parse("git *").unwrap().is_anchored());
        assert!(!CommandPattern::parse("*").unwrap().is_anchored());
        assert!(!CommandPattern::parse("g* *").unwrap().is_anchored());
    }
}
