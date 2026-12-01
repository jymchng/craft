//! Syntax highlighting of fenced code blocks, kept off the render path.
//!
//! Rendering never parses code. It asks the [`Highlighter`] for the tokens of
//! a `(language, code)` pair ([`Highlighter::lookup`]): a cached result is
//! returned at once, otherwise the pair is *queued* and the block is drawn
//! without colours for now. Whoever owns the event loop drains the queue on a
//! blocking worker ([`Highlighter::run_pending`]) and draws again; the
//! [`Highlighter::epoch`] tells the transcript cache which blocks to redo.
//!
//! The result is theme independent: a token carries a [`TokenClass`], and the
//! renderer maps the class to a theme token. Nothing here names a colour.
//!
//! Bounds: code larger than [`MAX_CODE_BYTES`] or [`MAX_CODE_LINES`], or with
//! a line longer than [`MAX_LINE_BYTES`], is never highlighted; the queue
//! holds [`MAX_QUEUE`] jobs and the cache [`MAX_ENTRIES`] results or
//! [`MAX_CACHE_BYTES`] of source, oldest evicted first. The syntax
//! definitions (pure-Rust `syntect`, no C dependency) are loaded lazily by
//! the first job, never by a render.

use std::collections::{HashMap, HashSet, VecDeque};
use std::hash::{Hash, Hasher};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};
use syntect::util::LinesWithEndings;

/// Largest code block that is highlighted (bytes).
pub const MAX_CODE_BYTES: usize = 64 * 1024;
/// Largest code block that is highlighted (lines).
pub const MAX_CODE_LINES: usize = 3_000;
/// Longest line that is highlighted (bytes); longer lines disable
/// highlighting for the block (minified code).
pub const MAX_LINE_BYTES: usize = 2_000;
/// Jobs waiting for the worker.
pub const MAX_QUEUE: usize = 64;
/// Cached results.
pub const MAX_ENTRIES: usize = 256;
/// Source bytes covered by cached results.
pub const MAX_CACHE_BYTES: usize = 4 * 1024 * 1024;

/// What a piece of code is, as far as colouring is concerned.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TokenClass {
    /// Nothing special.
    Plain,
    /// Keywords and storage modifiers.
    Keyword,
    /// String literals.
    String,
    /// Comments.
    Comment,
    /// Numbers.
    Number,
    /// Type names.
    Type,
    /// Function names.
    Function,
    /// Constants and language literals.
    Constant,
}

/// One highlighted line: runs of text with their class.
pub type TokenLine = Vec<(TokenClass, String)>;

/// The tokens of a code block, one entry per source line (without line
/// endings).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Highlighted {
    /// The lines.
    pub lines: Vec<TokenLine>,
    /// False when the language is unknown: every token is plain.
    pub recognised: bool,
}

/// Answer of [`Highlighter::lookup`].
#[derive(Debug, Clone)]
pub enum Lookup {
    /// The tokens are available.
    Ready(Arc<Highlighted>),
    /// The block was queued (or is still queued); draw it plain for now.
    Pending,
    /// The block will not be highlighted (no language, or over the bounds).
    Skipped,
}

#[derive(Debug)]
struct Job {
    key: u64,
    language: String,
    code: String,
}

/// Counters for diagnostics and tests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct HighlightStats {
    /// Lookups answered from the cache.
    pub hits: u64,
    /// Blocks parsed.
    pub parsed: u64,
    /// Blocks refused because of the bounds.
    pub skipped: u64,
    /// Results evicted from the cache.
    pub evicted: u64,
}

#[derive(Debug, Default)]
struct Inner {
    cache: HashMap<u64, (Arc<Highlighted>, usize)>,
    order: VecDeque<u64>,
    cached_bytes: usize,
    queue: VecDeque<Job>,
    queued: HashSet<u64>,
    epoch: u64,
    stats: HighlightStats,
}

/// The highlighting service: a bounded result cache plus a bounded job queue.
#[derive(Debug, Default)]
pub struct Highlighter {
    inner: Mutex<Inner>,
}

fn key_of(language: &str, code: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    language.hash(&mut hasher);
    code.hash(&mut hasher);
    hasher.finish()
}

fn syntaxes() -> &'static SyntaxSet {
    static SET: OnceLock<SyntaxSet> = OnceLock::new();
    SET.get_or_init(SyntaxSet::load_defaults_newlines)
}

struct Selectors {
    table: Vec<(Scope, TokenClass)>,
}

fn selectors() -> &'static Selectors {
    static SELECTORS: OnceLock<Selectors> = OnceLock::new();
    SELECTORS.get_or_init(|| {
        let names: [(&str, TokenClass); 20] = [
            ("comment", TokenClass::Comment),
            ("string", TokenClass::String),
            ("constant.numeric", TokenClass::Number),
            ("constant", TokenClass::Constant),
            ("keyword", TokenClass::Keyword),
            ("storage", TokenClass::Keyword),
            ("entity.name.function", TokenClass::Function),
            ("support.function", TokenClass::Function),
            ("variable.function", TokenClass::Function),
            ("entity.name.type", TokenClass::Type),
            ("entity.name.class", TokenClass::Type),
            ("entity.name.struct", TokenClass::Type),
            ("entity.name.enum", TokenClass::Type),
            ("entity.name.trait", TokenClass::Type),
            ("entity.other.inherited-class", TokenClass::Type),
            ("support.type", TokenClass::Type),
            ("support.class", TokenClass::Type),
            ("entity.name.tag", TokenClass::Keyword),
            ("entity.other.attribute-name", TokenClass::Type),
            ("variable.language", TokenClass::Constant),
        ];
        Selectors {
            table: names
                .iter()
                .filter_map(|(name, class)| Scope::new(name).ok().map(|scope| (scope, *class)))
                .collect(),
        }
    })
}

fn classify(stack: &ScopeStack) -> TokenClass {
    let selectors = selectors();
    for scope in stack.as_slice().iter().rev() {
        for (selector, class) in &selectors.table {
            if selector.is_prefix_of(*scope) {
                return *class;
            }
        }
    }
    TokenClass::Plain
}

fn plain(code: &str, recognised: bool) -> Highlighted {
    Highlighted {
        lines: code
            .lines()
            .map(|line| vec![(TokenClass::Plain, line.to_owned())])
            .collect(),
        recognised,
    }
}

/// Parses `code` as `language`. Pure CPU work; unknown languages and parse
/// errors yield plain tokens.
#[must_use]
pub fn highlight(language: &str, code: &str) -> Highlighted {
    let set = syntaxes();
    let Some(syntax) = set.find_syntax_by_token(language) else {
        return plain(code, false);
    };
    let mut state = ParseState::new(syntax);
    let mut stack = ScopeStack::new();
    let mut lines = Vec::new();
    for line in LinesWithEndings::from(code) {
        let Ok(ops) = state.parse_line(line, set) else {
            return plain(code, true);
        };
        let mut tokens: TokenLine = Vec::new();
        let mut push = |text: &str, class: TokenClass| {
            let text = text.trim_end_matches(['\n', '\r']);
            if text.is_empty() {
                return;
            }
            match tokens.last_mut() {
                Some((last, run)) if *last == class => run.push_str(text),
                _ => tokens.push((class, text.to_owned())),
            }
        };
        let mut last = 0usize;
        for (index, op) in ops {
            let index = index.min(line.len());
            if index > last && line.is_char_boundary(index) {
                push(&line[last..index], classify(&stack));
                last = index;
            }
            if stack.apply(&op).is_err() {
                return plain(code, true);
            }
        }
        if last < line.len() {
            push(&line[last..], classify(&stack));
        }
        lines.push(tokens);
    }
    Highlighted {
        lines,
        recognised: true,
    }
}

impl Highlighter {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        // A poisoned lock only means a worker panicked mid-update; the data
        // is a cache and stays usable.
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The tokens of `code`, or a note that they are not available (yet).
    /// Never parses: an unknown pair is queued for [`Self::run_pending`].
    pub fn lookup(&self, language: &str, code: &str) -> Lookup {
        let language = language.trim();
        if language.is_empty() || code.is_empty() {
            return Lookup::Skipped;
        }
        let mut inner = self.lock();
        let over = code.len() > MAX_CODE_BYTES
            || code.lines().count() > MAX_CODE_LINES
            || code.lines().any(|line| line.len() > MAX_LINE_BYTES);
        if over {
            inner.stats.skipped += 1;
            return Lookup::Skipped;
        }
        let key = key_of(language, code);
        if let Some((result, _)) = inner.cache.get(&key) {
            let result = Arc::clone(result);
            inner.stats.hits += 1;
            return Lookup::Ready(result);
        }
        if !inner.queued.contains(&key) && inner.queue.len() < MAX_QUEUE {
            inner.queued.insert(key);
            inner.queue.push_back(Job {
                key,
                language: language.to_owned(),
                code: code.to_owned(),
            });
        }
        Lookup::Pending
    }

    /// True when jobs are waiting.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.lock().queue.is_empty()
    }

    /// Changes whenever new results became available.
    #[must_use]
    pub fn epoch(&self) -> u64 {
        self.lock().epoch
    }

    /// Counters.
    #[must_use]
    pub fn stats(&self) -> HighlightStats {
        self.lock().stats
    }

    /// Number of cached results.
    #[must_use]
    pub fn cached(&self) -> usize {
        self.lock().cache.len()
    }

    /// Parses up to `max_jobs` queued blocks and stores the results. Returns
    /// how many were parsed. This is the only method that does real work: it
    /// is meant for a blocking worker, never for the render path. The lock is
    /// not held while parsing.
    pub fn run_pending(&self, max_jobs: usize) -> usize {
        let mut done = 0;
        while done < max_jobs {
            let Some(job) = self.lock().queue.pop_front() else {
                break;
            };
            let result = Arc::new(highlight(&job.language, &job.code));
            let mut inner = self.lock();
            inner.queued.remove(&job.key);
            inner.stats.parsed += 1;
            let size = job.code.len();
            if inner.cache.insert(job.key, (result, size)).is_none() {
                inner.order.push_back(job.key);
                inner.cached_bytes += size;
            }
            while inner.cache.len() > MAX_ENTRIES || inner.cached_bytes > MAX_CACHE_BYTES {
                let Some(oldest) = inner.order.pop_front() else {
                    break;
                };
                if let Some((_, bytes)) = inner.cache.remove(&oldest) {
                    inner.cached_bytes = inner.cached_bytes.saturating_sub(bytes);
                    inner.stats.evicted += 1;
                }
            }
            inner.epoch += 1;
            done += 1;
        }
        done
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RUST: &str = "// greet\nfn main() {\n    let n = 42;\n    println!(\"hi {n}\");\n}\n";

    fn classes(result: &Highlighted) -> Vec<TokenClass> {
        result
            .lines
            .iter()
            .flatten()
            .map(|(class, _)| *class)
            .collect()
    }

    #[test]
    fn known_languages_get_token_classes_and_keep_the_text() {
        let result = highlight("rust", RUST);
        assert!(result.recognised);
        assert_eq!(result.lines.len(), 5);
        let found = classes(&result);
        for class in [
            TokenClass::Comment,
            TokenClass::Keyword,
            TokenClass::Number,
            TokenClass::String,
            TokenClass::Function,
        ] {
            assert!(found.contains(&class), "{class:?} missing in {found:?}");
        }
        let text: Vec<String> = result
            .lines
            .iter()
            .map(|line| line.iter().map(|(_, t)| t.as_str()).collect())
            .collect();
        assert_eq!(text.join("\n") + "\n", RUST);
    }

    #[test]
    fn unknown_languages_are_plain_but_cached() {
        let result = highlight("no-such-language", "a b c\nd");
        assert!(!result.recognised);
        assert_eq!(classes(&result), [TokenClass::Plain, TokenClass::Plain]);
    }

    #[test]
    fn lookup_never_parses_and_the_worker_fills_the_cache() {
        let highlighter = Highlighter::default();
        assert!(matches!(highlighter.lookup("rust", RUST), Lookup::Pending));
        assert!(matches!(highlighter.lookup("rust", RUST), Lookup::Pending));
        assert!(highlighter.has_pending());
        assert_eq!(highlighter.stats().parsed, 0, "lookups do no parsing");
        let epoch = highlighter.epoch();
        assert_eq!(highlighter.run_pending(8), 1, "the pair was queued once");
        assert_ne!(highlighter.epoch(), epoch);
        assert!(!highlighter.has_pending());
        let Lookup::Ready(result) = highlighter.lookup("rust", RUST) else {
            panic!("expected a cached result");
        };
        assert!(result.recognised);
        assert_eq!(highlighter.stats().hits, 1);
    }

    #[test]
    fn bounds_are_enforced() {
        let highlighter = Highlighter::default();
        assert!(matches!(highlighter.lookup("", "x"), Lookup::Skipped));
        let huge = "x\n".repeat(MAX_CODE_LINES + 1);
        assert!(matches!(highlighter.lookup("rust", &huge), Lookup::Skipped));
        let long_line = "x".repeat(MAX_LINE_BYTES + 1);
        assert!(matches!(
            highlighter.lookup("rust", &long_line),
            Lookup::Skipped
        ));
        assert!(!highlighter.has_pending());

        // The queue is bounded: further blocks wait for a later frame.
        for n in 0..(MAX_QUEUE + 20) {
            let _ = highlighter.lookup("txt", &format!("block {n}"));
        }
        assert_eq!(highlighter.run_pending(usize::MAX), MAX_QUEUE);

        // The cache is bounded: the oldest results are evicted.
        for n in 0..(MAX_ENTRIES + 10) {
            let _ = highlighter.lookup("txt", &format!("entry {n}"));
            highlighter.run_pending(1);
        }
        assert!(highlighter.cached() <= MAX_ENTRIES);
        assert!(highlighter.stats().evicted > 0);
    }
}
