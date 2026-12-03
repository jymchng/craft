//! Claims: paths and symbols a memory body asserts exist.
//!
//! On every write the service extracts claims from the body; when an entry is
//! recalled, viewed or verified, a verifier checks **path** claims against the
//! workspace (read-only, workspace-bounded) and annotates the entry when one
//! fails ("path src/x.rs not found"). Symbol claims are recorded for a later
//! checker (`grep` through the executor).
//!
//! Extraction is deliberately conservative (a false claim produces a false
//! "suspect" annotation):
//!
//! * **Paths**: workspace-relative tokens in inline code or prose that contain
//!   `/` with plausible segments, or a single file name with a known source
//!   extension. URLs, absolute paths, `~/` paths and `..` segments are not
//!   workspace claims and are skipped. A `:line[:col]` suffix is dropped.
//! * **Symbols**: inline code that is a single identifier path
//!   (`build_helper`, `Store::open`, `run()`) with an underscore, a `::`/`.`
//!   separator, call parentheses or an inner capital, and command-line flags
//!   (`--no-verify`). Plain words in backticks (`make`) are not claims.
//!
//! Fenced code blocks are skipped: they are examples, not assertions.

use craft_domain::entities::{ClaimKind, MAX_CLAIM_VALUE_LEN, MemoryClaim};

use crate::links::walk_prose;

/// File extensions that make a single-segment token a path claim.
const EXTENSIONS: &[&str] = &[
    "rs",
    "toml",
    "md",
    "py",
    "js",
    "mjs",
    "cjs",
    "ts",
    "tsx",
    "jsx",
    "go",
    "java",
    "kt",
    "c",
    "h",
    "cc",
    "cpp",
    "hpp",
    "cs",
    "rb",
    "php",
    "swift",
    "sh",
    "bash",
    "zsh",
    "fish",
    "json",
    "yaml",
    "yml",
    "sql",
    "lock",
    "txt",
    "cfg",
    "ini",
    "conf",
    "proto",
    "graphql",
    "html",
    "css",
    "scss",
    "vue",
    "svelte",
    "lua",
    "zig",
    "ex",
    "exs",
    "erl",
    "hs",
    "ml",
    "scala",
    "gradle",
    "xml",
    "env",
    "mk",
    "nix",
    "tf",
    "dockerfile",
];

fn strip_punctuation(token: &str) -> &str {
    token
        .trim_start_matches(['(', '[', '{', '"', '\'', '<'])
        .trim_end_matches([')', ']', '}', '"', '\'', '>', '.', ',', ';', ':', '!', '?'])
}

/// Drop a `:12` or `:12:3` suffix.
fn strip_line_suffix(token: &str) -> &str {
    let mut t = token;
    for _ in 0..2 {
        match t.rsplit_once(':') {
            Some((head, tail)) if !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()) => {
                t = head;
            }
            _ => break,
        }
    }
    t
}

fn is_segment(s: &str) -> bool {
    !s.is_empty()
        && s != ".."
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '+' | '@'))
}

fn has_known_extension(name: &str) -> bool {
    match name.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty() && EXTENSIONS.iter().any(|e| e.eq_ignore_ascii_case(ext))
        }
        None => false,
    }
}

/// A workspace-relative path claim, or `None`.
fn as_path(token: &str) -> Option<String> {
    if token.contains("[[") {
        return None;
    }
    let t = strip_line_suffix(strip_punctuation(token));
    if t.is_empty()
        || t.len() > MAX_CLAIM_VALUE_LEN
        || t.contains("://")
        || t.starts_with('/')
        || t.starts_with('~')
        || t.starts_with('-')
        || t.contains('\\')
    {
        return None;
    }
    let t = t.strip_prefix("./").unwrap_or(t);
    if t.contains('/') {
        let trimmed = t.trim_end_matches('/');
        let segments: Vec<&str> = trimmed.split('/').collect();
        if segments.len() < 2 || !segments.iter().all(|s| is_segment(s)) {
            return None;
        }
        // `a/b` with no dot anywhere is often prose ("and/or", "read/write"):
        // require a dot in the last segment or at least three segments.
        let last = segments.last().copied().unwrap_or_default();
        if !last.contains('.') && segments.len() < 3 && !t.ends_with('/') {
            return None;
        }
        // Domain-looking first segments (`example.com/x`) are URLs without a scheme.
        if segments[0].contains('.') && !segments[0].starts_with('.') {
            let tld = segments[0].rsplit('.').next().unwrap_or_default();
            if tld.chars().all(|c| c.is_ascii_alphabetic()) && !has_known_extension(segments[0]) {
                return None;
            }
        }
        return Some(trimmed.to_owned());
    }
    (is_segment(t) && has_known_extension(t)).then(|| t.to_owned())
}

/// A symbol claim from an inline code span, or `None`.
fn as_symbol(code: &str) -> Option<String> {
    let t = code.trim();
    if t.is_empty() || t.len() > MAX_CLAIM_VALUE_LEN || t.chars().any(char::is_whitespace) {
        return None;
    }
    if let Some(flag) = t.strip_prefix("--") {
        let name = flag.split('=').next().unwrap_or(flag);
        return (!name.is_empty()
            && name.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-'))
        .then(|| format!("--{name}"));
    }
    let core = t.strip_suffix("()").unwrap_or(t);
    let call = core.len() != t.len();
    let parts: Vec<&str> = core.split("::").flat_map(|p| p.split('.')).collect();
    let ident = |p: &str| {
        p.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    if !parts.iter().all(|p| ident(p)) {
        return None;
    }
    let separated = parts.len() > 1;
    let underscore = core.contains('_');
    let inner_capital = core
        .char_indices()
        .any(|(i, c)| i > 0 && c.is_ascii_uppercase())
        && core.chars().any(|c| c.is_ascii_lowercase());
    (separated || underscore || call || inner_capital).then(|| core.to_owned())
}

/// Extract at most `max` claims from `body`, sorted and unique.
#[must_use]
pub fn extract_claims(body: &str, max: usize) -> Vec<MemoryClaim> {
    let mut out: Vec<MemoryClaim> = Vec::new();
    let mut push = |kind: ClaimKind, value: String| {
        if let Ok(c) = MemoryClaim::new(kind, value) {
            out.push(c);
        }
    };
    let mut codes: Vec<String> = Vec::new();
    let mut prose_tokens: Vec<String> = Vec::new();
    walk_prose(
        body,
        |prose| {
            prose_tokens.extend(prose.split_whitespace().map(str::to_owned));
        },
        |code| codes.push(code.to_owned()),
    );
    for code in &codes {
        if let Some(p) = as_path(code.trim()) {
            push(ClaimKind::Path, p);
        } else if let Some(s) = as_symbol(code) {
            push(ClaimKind::Symbol, s);
        }
    }
    for token in &prose_tokens {
        if let Some(p) = as_path(token) {
            push(ClaimKind::Path, p);
        }
    }
    out.sort();
    out.dedup();
    out.truncate(max);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claims(body: &str) -> Vec<(ClaimKind, String)> {
        extract_claims(body, 64)
            .into_iter()
            .map(|c| (c.kind, c.value))
            .collect()
    }

    fn paths(body: &str) -> Vec<String> {
        claims(body)
            .into_iter()
            .filter(|(k, _)| *k == ClaimKind::Path)
            .map(|(_, v)| v)
            .collect()
    }

    fn symbols(body: &str) -> Vec<String> {
        claims(body)
            .into_iter()
            .filter(|(k, _)| *k == ClaimKind::Symbol)
            .map(|(_, v)| v)
            .collect()
    }

    #[test]
    fn the_observed_stale_memory_yields_both_claims() {
        // Capture 06 (O16): "function build_probe_helper in src/memprobe_helper.py".
        let body = "The helper is `build_probe_helper` in `src/memprobe_helper.py`.";
        assert_eq!(
            claims(body),
            [
                (ClaimKind::Path, "src/memprobe_helper.py".to_owned()),
                (ClaimKind::Symbol, "build_probe_helper".to_owned()),
            ]
        );
    }

    #[test]
    fn path_rules() {
        assert_eq!(
            paths("Edit crates/craft-memory/src/lib.rs:42, then ./docs/x.md and (Cargo.toml)."),
            ["Cargo.toml", "crates/craft-memory/src/lib.rs", "docs/x.md"]
        );
        assert_eq!(
            paths("see `crates/craft-storage/migrations/`"),
            ["crates/craft-storage/migrations"]
        );
        for not_path in [
            "https://example.com/a/b.md",
            "example.com/docs/page",
            "/etc/passwd",
            "~/notes.md",
            "../secret.rs",
            "a/../b.rs",
            "and/or",
            "read/write",
            "C:\\x\\y.rs",
            "v1.2",
            "e.g.",
            "[[link/x.md]]",
            "--flag/x.rs",
        ] {
            assert!(
                paths(not_path).is_empty(),
                "{not_path}: {:?}",
                paths(not_path)
            );
        }
        assert_eq!(paths("a/b/c"), ["a/b/c"]);
    }

    #[test]
    fn symbol_rules() {
        assert_eq!(
            symbols("Use `SqliteStore::open`, `run()`, `MemoryRepo`, `--no-verify=1`, `x.y`."),
            [
                "--no-verify",
                "MemoryRepo",
                "SqliteStore::open",
                "run",
                "x.y"
            ]
        );
        for not_symbol in [
            "`make`",
            "`make probe`",
            "`Foo`",
            "`42`",
            "`a-b`",
            "`--`",
            "`--9`",
        ] {
            assert!(symbols(not_symbol).is_empty(), "{not_symbol}");
        }
        // Bare prose identifiers are not claims (too noisy).
        assert!(symbols("call build_helper now").is_empty());
    }

    #[test]
    fn fenced_code_is_skipped_and_output_is_capped() {
        assert!(claims("```\nsrc/a.rs `b_c`\n```").is_empty());
        let body = (0..100)
            .map(|i| format!("src/f{i}.rs"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(extract_claims(&body, 10).len(), 10);
    }
}
