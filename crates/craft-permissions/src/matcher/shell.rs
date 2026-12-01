//! Conservative shell command-line tokenizer.
//!
//! The goal is **not** to implement a shell. The goal is to answer one
//! question safely: "which simple commands does this line run, and did I
//! understand all of it?". Anything the tokenizer does not fully understand is
//! reported as a [`Hazard`]; the policy engine turns every hazard into at least
//! `Ask`, so a parsing gap can never silently grant `Allow`.
//!
//! What is understood:
//!
//! * words with single quotes, double quotes and backslash escapes;
//! * the separators `;`, `&&`, `||`, `|`, `|&` and newline, which split the
//!   line into independent [`Segment`]s (each evaluated on its own);
//! * leading `VAR=value` assignments (reported as a hazard, stripped for
//!   matching so deny rules still see the real command);
//! * the harmless redirections `2>&1`, `>/dev/null` and friends.
//!
//! What is refused (reported as hazards, never matched through): command
//! substitution (`$(...)`, backticks), process substitution, arithmetic and
//! variable expansion, other redirections, here-documents, background `&`,
//! subshells, brace expansion, comments, shell keywords, `eval`/`source`,
//! unterminated quotes and control characters. Text inside substitutions and
//! `sh -c '...'` strings is additionally parsed into extra segments so that
//! *deny* rules still fire on a command hidden there.

/// Maximum accepted command-line length in bytes.
pub const MAX_COMMAND_LEN: usize = 32 * 1024;

const MAX_DEPTH: u8 = 4;

/// Something the tokenizer refused to interpret. Each hazard forces at least
/// `Ask` for the whole command line.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Hazard {
    /// `$(...)` or backticks.
    CommandSubstitution,
    /// `<(...)` or `>(...)`.
    ProcessSubstitution,
    /// `$VAR`, `${VAR}`, `$((...))`, `$'...'`.
    Expansion,
    /// A redirection other than the known-harmless ones.
    Redirection,
    /// `<<` or `<<<`.
    Heredoc,
    /// Single `&` (background execution).
    Background,
    /// `( ... )` grouping.
    Subshell,
    /// Unquoted `{` or `}`.
    BraceExpansion,
    /// Quote or `$(` that is never closed.
    Unterminated,
    /// Line ends in a lone backslash.
    TrailingBackslash,
    /// NUL or another control character.
    ControlCharacter,
    /// `#` comment.
    Comment,
    /// Longer than [`MAX_COMMAND_LEN`] or nested too deeply.
    TooComplex,
    /// `if`, `then`, `for`, `while`, ...
    ShellKeyword,
    /// `sh -c '...'` and friends.
    NestedShell,
    /// `eval`, `source`, `.`.
    DynamicEval,
    /// Leading `VAR=value` assignment.
    EnvAssignment,
    /// Command word contains an unquoted glob character.
    GlobbedCommandWord,
    /// No command at all.
    Empty,
}

impl Hazard {
    /// Short stable description used in audit explanations.
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            Self::CommandSubstitution => "command substitution",
            Self::ProcessSubstitution => "process substitution",
            Self::Expansion => "variable or arithmetic expansion",
            Self::Redirection => "redirection",
            Self::Heredoc => "here-document",
            Self::Background => "background execution",
            Self::Subshell => "subshell grouping",
            Self::BraceExpansion => "brace expansion",
            Self::Unterminated => "unterminated quote or substitution",
            Self::TrailingBackslash => "trailing backslash",
            Self::ControlCharacter => "control character",
            Self::Comment => "comment",
            Self::TooComplex => "command too long or too deeply nested",
            Self::ShellKeyword => "shell keyword",
            Self::NestedShell => "nested shell invocation",
            Self::DynamicEval => "eval/source",
            Self::EnvAssignment => "environment assignment",
            Self::GlobbedCommandWord => "glob in command word",
            Self::Empty => "empty command",
        }
    }
}

/// Where a [`Segment`] came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A command written directly on the line.
    Direct,
    /// Found inside `$(...)` or backticks. Only ever used for deny matching.
    Substitution,
    /// Found inside an `sh -c '...'` string. Only ever used for deny matching.
    NestedShell,
}

/// One simple command: its argument vector.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Segment {
    /// `argv[0]` is the program. Never empty.
    pub argv: Vec<String>,
    /// Provenance.
    pub origin: Origin,
}

/// Result of [`parse_command`].
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ParsedCommand {
    /// Simple commands in source order (direct ones, then extracted ones
    /// interleaved at the point they were found).
    pub segments: Vec<Segment>,
    /// Everything that could not be interpreted, deduplicated.
    pub hazards: Vec<Hazard>,
}

impl ParsedCommand {
    /// Whether the whole line was understood.
    #[must_use]
    pub fn is_clean(&self) -> bool {
        self.hazards.is_empty()
    }

    /// Segments the user literally wrote (excludes extracted ones).
    pub fn direct_segments(&self) -> impl Iterator<Item = &Segment> {
        self.segments.iter().filter(|s| s.origin == Origin::Direct)
    }

    fn hazard(&mut self, h: Hazard) {
        if !self.hazards.contains(&h) {
            self.hazards.push(h);
        }
    }
}

const KEYWORDS: &[&str] = &[
    "if", "then", "else", "elif", "fi", "for", "while", "until", "do", "done", "case", "esac",
    "select", "function", "time", "!", "{", "}", "[[", "coproc",
];
const SHELLS: &[&str] = &["sh", "bash", "zsh", "dash", "ksh", "ash", "fish"];
/// Programs that run another program given in their arguments.
pub(crate) const WRAPPERS: &[&str] = &[
    "sudo", "doas", "env", "nohup", "nice", "ionice", "exec", "command", "builtin", "timeout",
    "xargs", "stdbuf", "setsid", "time", "chroot", "watch", "flock", "unbuffer",
];

#[derive(Debug, Default)]
struct Word {
    text: String,
    /// Unquoted `*`, `?` or `[` seen.
    glob: bool,
    /// A quote or escape appeared before the first `=`.
    quoted_before_eq: bool,
    seen_eq: bool,
}

impl Word {
    fn is_assignment(&self) -> bool {
        if self.quoted_before_eq {
            return false;
        }
        let Some((name, _)) = self.text.split_once('=') else {
            return false;
        };
        let name = name.strip_suffix('+').unwrap_or(name);
        let mut chars = name.chars();
        chars
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
    }
}

/// Parse a command line. Never fails; whatever is not understood is a
/// [`Hazard`].
#[must_use]
pub fn parse_command(line: &str) -> ParsedCommand {
    let mut out = ParsedCommand::default();
    if line.len() > MAX_COMMAND_LEN {
        out.hazard(Hazard::TooComplex);
        return out;
    }
    parse_into(line, 0, Origin::Direct, &mut out);
    if out.segments.is_empty() && out.hazards.is_empty() {
        out.hazard(Hazard::Empty);
    }
    out
}

struct Scanner<'a> {
    chars: Vec<char>,
    i: usize,
    depth: u8,
    origin: Origin,
    out: &'a mut ParsedCommand,
    cur: Option<Word>,
    words: Vec<Word>,
}

fn parse_into(line: &str, depth: u8, origin: Origin, out: &mut ParsedCommand) {
    if depth > MAX_DEPTH {
        out.hazard(Hazard::TooComplex);
        return;
    }
    let mut sc = Scanner {
        chars: line.chars().collect(),
        i: 0,
        depth,
        origin,
        out,
        cur: None,
        words: Vec::new(),
    };
    sc.run();
}

fn is_name_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

impl Scanner<'_> {
    fn peek(&self, off: usize) -> Option<char> {
        self.chars.get(self.i + off).copied()
    }

    fn word(&mut self) -> &mut Word {
        self.cur.get_or_insert_with(Word::default)
    }

    fn push_char(&mut self, c: char) {
        if c == '=' {
            self.word().seen_eq = true;
        }
        self.word().text.push(c);
    }

    fn push_quoted_char(&mut self, c: char) {
        let w = self.word();
        if !w.seen_eq {
            w.quoted_before_eq = true;
        }
        self.push_char(c);
    }

    fn flush_word(&mut self) {
        if let Some(w) = self.cur.take() {
            self.words.push(w);
        }
    }

    fn end_segment(&mut self) {
        self.flush_word();
        let words = std::mem::take(&mut self.words);
        self.finish_command(words);
    }

    fn finish_command(&mut self, words: Vec<Word>) {
        let mut it = words.into_iter().peekable();
        let mut saw_assignment = false;
        while it.peek().is_some_and(Word::is_assignment) {
            it.next();
            saw_assignment = true;
        }
        if saw_assignment {
            self.out.hazard(Hazard::EnvAssignment);
        }
        let mut rest: Vec<Word> = it.collect();
        while rest
            .first()
            .is_some_and(|w| KEYWORDS.contains(&w.text.as_str()))
        {
            self.out.hazard(Hazard::ShellKeyword);
            rest.remove(0);
        }
        if rest.is_empty() {
            return;
        }
        if rest[0].glob {
            self.out.hazard(Hazard::GlobbedCommandWord);
        }
        let argv: Vec<String> = rest.into_iter().map(|w| w.text).collect();
        self.inspect_special(&argv);
        self.out.segments.push(Segment {
            argv,
            origin: self.origin,
        });
    }

    /// `eval`, `source` and nested shells.
    fn inspect_special(&mut self, argv: &[String]) {
        let base = |s: &str| s.rsplit('/').next().unwrap_or(s).to_owned();
        let head = base(&argv[0]);
        if matches!(head.as_str(), "eval" | "source" | ".") {
            self.out.hazard(Hazard::DynamicEval);
        }
        let wrapped = WRAPPERS.contains(&head.as_str());
        for (k, arg) in argv.iter().enumerate() {
            if k > 0 && !wrapped {
                break;
            }
            if !SHELLS.contains(&base(arg).as_str()) {
                continue;
            }
            // Find `-c` (possibly combined, like `-lc`) and take the next word.
            let mut j = k + 1;
            while j < argv.len() {
                let a = &argv[j];
                if a.starts_with('-') && !a.starts_with("--") && a.contains('c') {
                    if let Some(script) = argv.get(j + 1) {
                        self.out.hazard(Hazard::NestedShell);
                        parse_into(script, self.depth + 1, Origin::NestedShell, self.out);
                    } else {
                        self.out.hazard(Hazard::NestedShell);
                    }
                    break;
                }
                if a.starts_with('-') {
                    j += 1;
                } else {
                    break;
                }
            }
        }
    }

    fn run(&mut self) {
        while let Some(c) = self.peek(0) {
            if c.is_control() && c != '\t' && c != '\n' {
                self.out.hazard(Hazard::ControlCharacter);
            }
            match c {
                '\'' => self.single_quote(),
                '"' => self.double_quote(),
                '\\' => self.backslash(),
                ' ' | '\t' => {
                    self.flush_word();
                    self.i += 1;
                }
                '\n' => {
                    self.end_segment();
                    self.i += 1;
                }
                '#' if self.cur.is_none() => {
                    self.out.hazard(Hazard::Comment);
                    while self.peek(0).is_some_and(|c| c != '\n') {
                        self.i += 1;
                    }
                }
                '$' => self.dollar(),
                '`' => self.backtick(),
                '<' | '>' => self.redirect(),
                '|' => {
                    self.end_segment();
                    self.i += 1;
                    if matches!(self.peek(0), Some('|' | '&')) {
                        self.i += 1;
                    }
                }
                '&' => self.ampersand(),
                ';' => {
                    self.end_segment();
                    self.i += 1;
                    if matches!(self.peek(0), Some(';' | '&')) {
                        self.out.hazard(Hazard::ShellKeyword);
                        self.i += 1;
                    }
                }
                '(' | ')' => {
                    self.out.hazard(Hazard::Subshell);
                    self.end_segment();
                    self.i += 1;
                }
                '{' | '}' => {
                    self.out.hazard(Hazard::BraceExpansion);
                    self.push_char(c);
                    self.i += 1;
                }
                '*' | '?' | '[' => {
                    self.word().glob = true;
                    self.push_char(c);
                    self.i += 1;
                }
                c => {
                    self.push_char(c);
                    self.i += 1;
                }
            }
        }
        self.end_segment();
    }

    fn single_quote(&mut self) {
        self.word();
        self.i += 1;
        loop {
            match self.peek(0) {
                Some('\'') => {
                    self.i += 1;
                    break;
                }
                Some(c) => {
                    self.push_quoted_char(c);
                    self.i += 1;
                }
                None => {
                    self.out.hazard(Hazard::Unterminated);
                    break;
                }
            }
        }
    }

    fn double_quote(&mut self) {
        self.word();
        self.i += 1;
        loop {
            match self.peek(0) {
                Some('"') => {
                    self.i += 1;
                    break;
                }
                Some('\\') => match self.peek(1) {
                    Some(n @ ('"' | '\\' | '$' | '`')) => {
                        self.push_quoted_char(n);
                        self.i += 2;
                    }
                    Some('\n') => self.i += 2,
                    _ => {
                        self.push_quoted_char('\\');
                        self.i += 1;
                    }
                },
                Some('$') => {
                    self.dollar_inner();
                }
                Some('`') => self.backtick(),
                Some(c) => {
                    self.push_quoted_char(c);
                    self.i += 1;
                }
                None => {
                    self.out.hazard(Hazard::Unterminated);
                    break;
                }
            }
        }
    }

    fn backslash(&mut self) {
        match self.peek(1) {
            None => {
                self.out.hazard(Hazard::TrailingBackslash);
                self.i += 1;
            }
            Some('\n') => self.i += 2,
            Some(c) => {
                self.push_quoted_char(c);
                self.i += 2;
            }
        }
    }

    fn dollar(&mut self) {
        if self.peek(1) == Some('\'') {
            // ANSI-C quoting: escapes decode to arbitrary bytes.
            self.out.hazard(Hazard::Expansion);
            self.i += 1;
            return;
        }
        if self.peek(1) == Some('"') {
            self.i += 1;
            return;
        }
        self.dollar_inner();
    }

    /// Handles a `$` (also inside double quotes). Consumes at least one char.
    fn dollar_inner(&mut self) {
        match self.peek(1) {
            Some('(') => {
                if self.peek(2) == Some('(') {
                    self.out.hazard(Hazard::Expansion);
                }
                self.out.hazard(Hazard::CommandSubstitution);
                self.i += 2;
                let inner = self.take_parenthesised();
                self.push_char('$');
                parse_into(&inner, self.depth + 1, Origin::Substitution, self.out);
            }
            Some(n)
                if is_name_start(n)
                    || n.is_ascii_digit()
                    || matches!(n, '{' | '@' | '*' | '#' | '?' | '$' | '!' | '-') =>
            {
                self.out.hazard(Hazard::Expansion);
                self.push_char('$');
                self.i += 1;
            }
            _ => {
                self.push_char('$');
                self.i += 1;
            }
        }
    }

    /// After `$(`: returns the inner text, leaving `i` after the closing `)`.
    fn take_parenthesised(&mut self) -> String {
        let mut depth = 1usize;
        let mut inner = String::new();
        let mut quote: Option<char> = None;
        while let Some(c) = self.peek(0) {
            self.i += 1;
            match (quote, c) {
                (None, '\\') => {
                    inner.push(c);
                    if let Some(n) = self.peek(0) {
                        inner.push(n);
                        self.i += 1;
                    }
                    continue;
                }
                (None, '\'' | '"') => quote = Some(c),
                (Some(q), c) if c == q => quote = None,
                (None, '(') => depth += 1,
                (None, ')') => {
                    depth -= 1;
                    if depth == 0 {
                        return inner;
                    }
                }
                _ => {}
            }
            inner.push(c);
        }
        self.out.hazard(Hazard::Unterminated);
        inner
    }

    fn backtick(&mut self) {
        self.out.hazard(Hazard::CommandSubstitution);
        self.i += 1;
        let mut inner = String::new();
        loop {
            match self.peek(0) {
                Some('`') => {
                    self.i += 1;
                    break;
                }
                Some('\\') => {
                    if let Some(n) = self.peek(1) {
                        inner.push(n);
                    }
                    self.i += 2;
                }
                Some(c) => {
                    inner.push(c);
                    self.i += 1;
                }
                None => {
                    self.out.hazard(Hazard::Unterminated);
                    break;
                }
            }
        }
        self.push_char('`');
        parse_into(&inner, self.depth + 1, Origin::Substitution, self.out);
    }

    fn ampersand(&mut self) {
        match self.peek(1) {
            Some('&') => {
                self.end_segment();
                self.i += 2;
            }
            Some('>') => self.redirect(),
            _ => {
                self.out.hazard(Hazard::Background);
                self.end_segment();
                self.i += 1;
            }
        }
    }

    /// `<`, `>`, `&>` and friends.
    fn redirect(&mut self) {
        // A bare file-descriptor number before the operator belongs to it.
        if self.cur.as_ref().is_some_and(|w| {
            !w.text.is_empty() && w.text.bytes().all(|b| b.is_ascii_digit()) && !w.quoted_before_eq
        }) {
            self.cur = None;
        } else {
            self.flush_word();
        }
        let c = self.chars[self.i];
        if c == '&' {
            // `&>` / `&>>`
            self.i += 1;
        }
        let op = self.chars[self.i];
        self.i += 1;
        if op == '<' && self.peek(0) == Some('<') {
            self.out.hazard(Hazard::Heredoc);
            while self.peek(0) == Some('<') {
                self.i += 1;
            }
            return;
        }
        if self.peek(0) == Some('(') {
            self.out.hazard(Hazard::ProcessSubstitution);
            self.i += 1;
            let inner = self.take_parenthesised();
            parse_into(&inner, self.depth + 1, Origin::Substitution, self.out);
            self.push_char(op);
            return;
        }
        // Operator suffix.
        let mut dup = false;
        match self.peek(0) {
            Some('>' | '|') if op == '>' || c == '&' => self.i += 1,
            Some('&') => {
                dup = true;
                self.i += 1;
            }
            Some('>') if op == '<' => self.i += 1,
            _ => {}
        }
        while matches!(self.peek(0), Some(' ' | '\t')) {
            self.i += 1;
        }
        let rest: String = self.chars[self.i..].iter().take(16).collect();
        let boundary = |s: &str, lit: &str| -> bool {
            s.strip_prefix(lit).is_some_and(|r| {
                r.chars().next().is_none_or(|n| {
                    n.is_whitespace() || matches!(n, ';' | '&' | '|' | ')' | '<' | '>')
                })
            })
        };
        let benign = if dup {
            // `>&1`, `>&2`, `>&-` (duplicate/close standard descriptors)
            ["1", "2", "-"].iter().any(|l| boundary(&rest, l))
        } else {
            boundary(&rest, "/dev/null")
        };
        if benign {
            if dup {
                self.i += 1;
            } else {
                self.i += "/dev/null".len();
            }
        } else {
            self.out.hazard(Hazard::Redirection);
        }
    }
}

/// Quote one word so that it round-trips through a POSIX shell unchanged.
#[must_use]
pub fn shell_quote(word: &str) -> String {
    let plain = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '_' | '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '-')
        });
    if plain {
        word.to_owned()
    } else {
        format!("'{}'", word.replace('\'', "'\\''"))
    }
}

/// Canonical, unambiguous text form of an argument vector.
#[must_use]
pub fn canonical_command(argv: &[String]) -> String {
    argv.iter()
        .map(|w| shell_quote(w))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argvs(line: &str) -> Vec<Vec<&'static str>> {
        // helper converting to owned for comparison
        parse_command(line)
            .segments
            .into_iter()
            .map(|s| {
                s.argv
                    .into_iter()
                    .map(|w| &*Box::leak(w.into_boxed_str()))
                    .collect()
            })
            .collect()
    }

    fn hz(line: &str) -> Vec<Hazard> {
        parse_command(line).hazards
    }

    #[test]
    fn simple_words_and_quotes() {
        assert_eq!(argvs("git status -s"), vec![vec!["git", "status", "-s"]]);
        assert_eq!(
            argvs(r#"git commit -m "fix: a b" 'c d'"#),
            vec![vec!["git", "commit", "-m", "fix: a b", "c d"]]
        );
        assert_eq!(argvs(r"echo a\ b"), vec![vec!["echo", "a b"]]);
        assert_eq!(argvs("echo ''"), vec![vec!["echo", ""]]);
        assert!(parse_command("git status -s").is_clean());
    }

    #[test]
    fn separators_split_segments() {
        for line in [
            "ls; rm -rf /",
            "ls && rm -rf /",
            "ls || rm -rf /",
            "ls | rm -rf /",
            "ls |& rm -rf /",
            "ls\nrm -rf /",
        ] {
            let p = parse_command(line);
            assert_eq!(p.segments.len(), 2, "{line}");
            assert_eq!(p.segments[1].argv, vec!["rm", "-rf", "/"], "{line}");
        }
    }

    #[test]
    fn quoted_separators_do_not_split() {
        assert_eq!(
            argvs(r#"echo "a; b" 'c && d'"#),
            vec![vec!["echo", "a; b", "c && d"]]
        );
        assert_eq!(argvs(r"echo a\;b"), vec![vec!["echo", "a;b"]]);
    }

    #[test]
    fn substitution_is_a_hazard_and_inner_is_extracted() {
        let p = parse_command("echo $(rm -rf /)");
        assert!(p.hazards.contains(&Hazard::CommandSubstitution));
        assert!(
            p.segments
                .iter()
                .any(|s| s.origin == Origin::Substitution && s.argv[0] == "rm")
        );
        let p = parse_command("echo `rm -rf /`");
        assert!(p.hazards.contains(&Hazard::CommandSubstitution));
        assert!(p.segments.iter().any(|s| s.argv[0] == "rm"));
        let p = parse_command(r#"echo "$(rm x)""#);
        assert!(p.hazards.contains(&Hazard::CommandSubstitution));
        assert!(p.segments.iter().any(|s| s.argv[0] == "rm"));
    }

    #[test]
    fn single_quoted_dollar_is_literal() {
        assert!(parse_command("echo '$(x) `y` $HOME'").is_clean());
    }

    #[test]
    fn expansions() {
        assert!(hz("rm $X").contains(&Hazard::Expansion));
        assert!(hz("rm ${X}").contains(&Hazard::Expansion));
        assert!(hz(r#"rm "$X""#).contains(&Hazard::Expansion));
        assert!(hz("echo $'\\x72m'").contains(&Hazard::Expansion));
        assert!(parse_command("echo cost$").is_clean());
    }

    #[test]
    fn redirections() {
        assert!(hz("ls > out.txt").contains(&Hazard::Redirection));
        assert!(hz("ls >> out.txt").contains(&Hazard::Redirection));
        assert!(hz("ls >out.txt").contains(&Hazard::Redirection));
        assert!(hz("cat < /etc/passwd").contains(&Hazard::Redirection));
        assert!(hz("ls 2> err").contains(&Hazard::Redirection));
        assert!(hz("ls &> all").contains(&Hazard::Redirection));
        assert!(hz("ls > /dev/nullx").contains(&Hazard::Redirection));
        assert!(parse_command("cargo test 2>&1").is_clean());
        assert!(parse_command("cargo test > /dev/null 2>&1").is_clean());
        assert!(parse_command("cargo test >/dev/null").is_clean());
        assert!(parse_command("cargo test </dev/null").is_clean());
        assert_eq!(argvs("cargo test 2>&1"), vec![vec!["cargo", "test"]]);
    }

    #[test]
    fn heredoc_background_subshell() {
        assert!(hz("cat <<EOF\nx\nEOF").contains(&Hazard::Heredoc));
        assert!(hz("cat <<< hi").contains(&Hazard::Heredoc));
        assert!(hz("sleep 1 &").contains(&Hazard::Background));
        assert!(hz("(cd /; rm -rf x)").contains(&Hazard::Subshell));
        assert!(hz("diff <(ls) b").contains(&Hazard::ProcessSubstitution));
    }

    #[test]
    fn keywords_are_stripped_but_flagged() {
        let p = parse_command("if true; then rm -rf /; fi");
        assert!(p.hazards.contains(&Hazard::ShellKeyword));
        assert!(p.segments.iter().any(|s| s.argv == ["rm", "-rf", "/"]));
        let p = parse_command("! rm x");
        assert!(p.segments.iter().any(|s| s.argv == ["rm", "x"]));
    }

    #[test]
    fn assignments_are_stripped_but_flagged() {
        let p = parse_command("FOO=1 BAR=x rm -rf /");
        assert!(p.hazards.contains(&Hazard::EnvAssignment));
        assert_eq!(p.segments[0].argv, vec!["rm", "-rf", "/"]);
        // `"FOO"=1 cmd` is not an assignment: the command word is `FOO=1`.
        let p = parse_command(r#""FOO"=1 cmd"#);
        assert!(!p.hazards.contains(&Hazard::EnvAssignment));
    }

    #[test]
    fn nested_shells_and_eval() {
        let p = parse_command("bash -c 'rm -rf /'");
        assert!(p.hazards.contains(&Hazard::NestedShell));
        assert!(
            p.segments
                .iter()
                .any(|s| s.origin == Origin::NestedShell && s.argv[0] == "rm")
        );
        let p = parse_command("sudo sh -lc 'ls; rm x'");
        assert!(p.segments.iter().any(|s| s.argv == ["rm", "x"]));
        assert!(hz("eval ls").contains(&Hazard::DynamicEval));
        assert!(hz("source x").contains(&Hazard::DynamicEval));
        assert!(hz(". x").contains(&Hazard::DynamicEval));
    }

    #[test]
    fn misc_hazards() {
        assert!(hz("echo 'abc").contains(&Hazard::Unterminated));
        assert!(hz("echo \"abc").contains(&Hazard::Unterminated));
        assert!(hz("echo $(abc").contains(&Hazard::Unterminated));
        assert!(hz("echo abc\\").contains(&Hazard::TrailingBackslash));
        assert!(hz("echo a\u{0}b").contains(&Hazard::ControlCharacter));
        assert!(hz("ls # rm").contains(&Hazard::Comment));
        assert!(hz("rm {-rf,/}").contains(&Hazard::BraceExpansion));
        assert!(hz("l? x").contains(&Hazard::GlobbedCommandWord));
        assert!(parse_command("ls *.rs").is_clean());
        assert!(hz("").contains(&Hazard::Empty));
        assert!(hz("   ").contains(&Hazard::Empty));
        assert!(hz(&"a ".repeat(MAX_COMMAND_LEN)).contains(&Hazard::TooComplex));
        assert!(parse_command("echo a#b").is_clean());
    }

    #[test]
    fn deep_nesting_is_bounded() {
        let mut s = "ls".to_owned();
        for _ in 0..20 {
            s = format!("echo $({s})");
        }
        let p = parse_command(&s);
        assert!(p.hazards.contains(&Hazard::TooComplex));
    }

    #[test]
    fn canonical_quoting_roundtrips() {
        for argv in [
            vec!["echo", "a b"],
            vec!["echo", "a", "b"],
            vec!["echo", "it's"],
            vec!["echo", ""],
            vec!["echo", "$HOME", "`x`", "a;b", "*"],
        ] {
            let argv: Vec<String> = argv.into_iter().map(str::to_owned).collect();
            let line = canonical_command(&argv);
            let p = parse_command(&line);
            assert!(
                p.is_clean() || p.hazards == vec![Hazard::GlobbedCommandWord],
                "{line}: {:?}",
                p.hazards
            );
            assert_eq!(p.segments.len(), 1, "{line}");
            assert_eq!(p.segments[0].argv, argv, "{line}");
        }
        assert_ne!(
            canonical_command(&["echo".into(), "a b".into()]),
            canonical_command(&["echo".into(), "a".into(), "b".into()])
        );
    }
}
