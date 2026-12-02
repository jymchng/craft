//! Pure helpers of claim verification (the I/O lives behind the
//! `ClaimProbe` port in `craft-application` and its executor-backed
//! implementation in `craft-tools`).
//!
//! * [`suspect_reason`] turns the latest claim checks of an entry into the
//!   short reason shown in the index line (`[suspect: path src/x.rs not
//!   found]`) and in `memory view`.
//! * [`symbol_needle`] is the literal a symbol claim is searched for.
//! * [`skip_dir`] and [`searchable_file`] bound the workspace walk of the
//!   symbol check.

use craft_domain::entities::{ClaimCheckResult, ClaimKind, MemoryClaimCheck};

/// Most failed claims named in one reason.
const MAX_NAMED: usize = 2;

/// The reason an entry is suspect, or `None` when no check failed. Failures
/// are listed in claim order (claims are sorted), at most two named, then a
/// count of the rest.
#[must_use]
pub fn suspect_reason(checks: &[MemoryClaimCheck]) -> Option<String> {
    let mut failed: Vec<&MemoryClaimCheck> =
        checks.iter().filter(|c| c.result.is_failure()).collect();
    if failed.is_empty() {
        return None;
    }
    failed.sort_by(|a, b| a.claim.cmp(&b.claim));
    let mut parts: Vec<String> = failed
        .iter()
        .take(MAX_NAMED)
        .map(|c| {
            let kind = match c.claim.kind {
                ClaimKind::Path => "path",
                ClaimKind::Symbol => "symbol",
            };
            let what = match c.result {
                ClaimCheckResult::OutsideWorkspace => "outside the workspace",
                _ => "not found",
            };
            format!("{kind} {} {what}", c.claim.value)
        })
        .collect();
    if failed.len() > MAX_NAMED {
        parts.push(format!("{} more", failed.len() - MAX_NAMED));
    }
    Some(parts.join("; "))
}

/// The literal a symbol claim is looked up by: call parentheses removed and,
/// for a path (`Store::open`, `config.load`), the last segment, since the
/// qualified form rarely appears verbatim in source (`impl Store { fn open`).
/// Flags (`--no-verify`) are searched as written.
#[must_use]
pub fn symbol_needle(value: &str) -> String {
    let v = value.trim().trim_end_matches("()");
    if v.starts_with('-') {
        return v.to_owned();
    }
    let last = v.rsplit("::").next().unwrap_or(v);
    let last = last.rsplit('.').next().unwrap_or(last);
    last.to_owned()
}

/// Directories the symbol walk never enters: VCS metadata, build output and
/// vendored dependencies (they would make a stale symbol look present).
#[must_use]
pub fn skip_dir(name: &str) -> bool {
    matches!(
        name,
        ".git"
            | ".hg"
            | ".svn"
            | "target"
            | "node_modules"
            | "vendor"
            | "dist"
            | "build"
            | ".venv"
            | "venv"
            | "__pycache__"
            | ".next"
            | ".cache"
    )
}

/// Whether a workspace-relative file is searched for symbols: text sources
/// and configuration, not binaries, lock files or minified bundles.
#[must_use]
pub fn searchable_file(path: &str) -> bool {
    if path.split('/').any(skip_dir) {
        return false;
    }
    let name = path.rsplit('/').next().unwrap_or(path);
    if name.ends_with(".min.js") || name.ends_with(".lock") {
        return false;
    }
    let Some((_, ext)) = name.rsplit_once('.') else {
        return matches!(name, "Makefile" | "Dockerfile" | "Justfile");
    };
    matches!(
        ext,
        "rs" | "toml"
            | "md"
            | "py"
            | "js"
            | "mjs"
            | "cjs"
            | "ts"
            | "tsx"
            | "jsx"
            | "go"
            | "java"
            | "kt"
            | "c"
            | "h"
            | "cc"
            | "cpp"
            | "hpp"
            | "cs"
            | "rb"
            | "php"
            | "swift"
            | "sh"
            | "bash"
            | "zsh"
            | "fish"
            | "json"
            | "yaml"
            | "yml"
            | "sql"
            | "txt"
            | "cfg"
            | "ini"
            | "proto"
            | "graphql"
            | "vue"
            | "svelte"
            | "html"
            | "css"
            | "scss"
            | "mk"
            | "nix"
            | "ex"
            | "exs"
            | "erl"
            | "hs"
            | "ml"
            | "scala"
            | "lua"
            | "dart"
            | "zig"
    )
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use chrono::{TimeZone, Utc};
    use craft_domain::entities::MemoryClaim;

    fn check(kind: ClaimKind, value: &str, result: ClaimCheckResult) -> MemoryClaimCheck {
        MemoryClaimCheck {
            claim: MemoryClaim::new(kind, value).unwrap(),
            result,
            checked_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        }
    }

    #[test]
    fn reasons_name_failures_only() {
        assert_eq!(suspect_reason(&[]), None);
        let ok = check(ClaimKind::Path, "src/a.rs", ClaimCheckResult::Found);
        let unchecked = check(ClaimKind::Path, "src/b.rs", ClaimCheckResult::Unchecked);
        assert_eq!(suspect_reason(&[ok.clone(), unchecked]), None);
        let missing = check(ClaimKind::Path, "src/x.rs", ClaimCheckResult::Missing);
        assert_eq!(
            suspect_reason(&[ok, missing.clone()]).unwrap(),
            "path src/x.rs not found"
        );
        let sym = check(ClaimKind::Symbol, "build_helper", ClaimCheckResult::Missing);
        let outside = check(
            ClaimKind::Path,
            "lib/y.rs",
            ClaimCheckResult::OutsideWorkspace,
        );
        assert_eq!(
            suspect_reason(&[sym, missing, outside]).unwrap(),
            "path lib/y.rs outside the workspace; path src/x.rs not found; 1 more"
        );
    }

    #[test]
    fn needles() {
        assert_eq!(symbol_needle("build_probe_helper"), "build_probe_helper");
        assert_eq!(symbol_needle("Store::open"), "open");
        assert_eq!(symbol_needle("config.load()"), "load");
        assert_eq!(symbol_needle("--no-verify"), "--no-verify");
    }

    #[test]
    fn walk_filters() {
        assert!(skip_dir("target") && skip_dir(".git") && !skip_dir("src"));
        assert!(searchable_file("src/lib.rs"));
        assert!(searchable_file("Makefile"));
        assert!(!searchable_file("target/debug/x.rs"));
        assert!(!searchable_file("web/app.min.js"));
        assert!(!searchable_file("Cargo.lock"));
        assert!(!searchable_file("img/logo.png"));
    }
}
