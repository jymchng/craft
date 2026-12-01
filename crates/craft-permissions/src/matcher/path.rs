//! Lexical path normalisation and path patterns.
//!
//! Everything here is **purely lexical**: no filesystem access, no symlink
//! resolution. A path that normalises to something inside the workspace may
//! still point outside it through a symlink, so the tool layer must resolve
//! symlinks (and re-check at open time) before building a permission request.
//! The matcher's job is to make sure `..` and `.` segments, duplicate
//! separators and trailing slashes can never be used to dodge a pattern.

use super::PatternError;
use super::glob::{Glob, MAX_MATCH_LEN, MAX_PATTERN_LEN};

/// Failure to normalise a path.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    /// Path is empty.
    #[error("empty path")]
    Empty,
    /// Path contains a NUL byte.
    #[error("path contains NUL")]
    Nul,
    /// Path is too long.
    #[error("path too long")]
    TooLong,
    /// A relative path without an absolute base.
    #[error("relative path without a base directory")]
    Relative,
}

/// An absolute, lexically normalised path (`/a/b`, never `/a/../b`, never
/// with a trailing slash except for the root itself).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NormalizedPath(String);

impl NormalizedPath {
    /// The normalised text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether `self` is `base` or lies beneath it.
    #[must_use]
    pub fn is_within(&self, base: &NormalizedPath) -> bool {
        base.0 == "/"
            || self.0 == base.0
            || self
                .0
                .strip_prefix(&base.0)
                .is_some_and(|r| r.starts_with('/'))
    }

    /// `self` and each of its ancestors, longest first, ending with `/`.
    pub fn ancestors(&self) -> impl Iterator<Item = &str> {
        let s = self.0.as_str();
        let mut end = Some(s.len());
        std::iter::from_fn(move || {
            let e = end?;
            let cur = if e == 0 { "/" } else { &s[..e] };
            end = if e == 0 || cur == "/" {
                None
            } else {
                Some(s[..e].rfind('/').unwrap_or(0))
            };
            Some(cur)
        })
    }
}

impl std::fmt::Display for NormalizedPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// Normalise `raw`, resolving relative paths against the absolute `base`.
///
/// `.` and empty segments are dropped, `..` removes the previous segment and
/// can never climb above `/`.
pub fn normalize_path(
    raw: &str,
    base: Option<&NormalizedPath>,
) -> Result<NormalizedPath, PathError> {
    if raw.is_empty() {
        return Err(PathError::Empty);
    }
    if raw.contains('\0') {
        return Err(PathError::Nul);
    }
    if raw.len() > MAX_MATCH_LEN {
        return Err(PathError::TooLong);
    }
    let joined;
    let text = if raw.starts_with('/') {
        raw
    } else {
        let Some(base) = base else {
            return Err(PathError::Relative);
        };
        joined = format!("{}/{raw}", base.0);
        joined.as_str()
    };
    let mut parts: Vec<&str> = Vec::new();
    for seg in text.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    Ok(NormalizedPath(format!("/{}", parts.join("/"))))
}

/// A glob over normalised paths. See [`PathPattern::matches`] for semantics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathPattern {
    source: String,
    /// Normalised pattern text, absolute or (when `relative`) relative.
    text: String,
    relative: bool,
    glob: Option<Glob>,
}

impl PathPattern {
    /// Parse a pattern. Relative patterns (`src/**`) are resolved against the
    /// workspace root at match time; `..` segments are normalised lexically.
    pub fn parse(source: &str) -> Result<Self, PatternError> {
        if source.len() > MAX_PATTERN_LEN {
            return Err(PatternError::TooLong);
        }
        let relative = !source.starts_with('/');
        // Normalise against a dummy root and strip it again so that relative
        // patterns that climb out (`../x`) are rejected rather than silently
        // turned into something else.
        let root = NormalizedPath("/__root__".to_owned());
        let norm = normalize_path(source, Some(&root))
            .map_err(|e| PatternError::Invalid(e.to_string()))?;
        let text = if relative {
            match norm.0.strip_prefix("/__root__") {
                Some(rest) => rest.trim_start_matches('/').to_owned(),
                None => {
                    return Err(PatternError::Invalid(
                        "relative path pattern escapes the workspace root".into(),
                    ));
                }
            }
        } else {
            norm.0
        };
        let glob = (!relative).then(|| Glob::new(&text, Some('/')));
        Ok(Self {
            source: source.to_owned(),
            text,
            relative,
            glob,
        })
    }

    /// The original text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether the pattern is anchored below the filesystem root (not `/`,
    /// `/**`, `**` ...).
    #[must_use]
    pub fn is_narrow(&self) -> bool {
        let t = self.text.trim_start_matches('/');
        !t.is_empty() && !t.starts_with('*') && !t.starts_with('?')
    }

    /// Match `path`.
    ///
    /// `*` and `?` stay within one path segment, `**` crosses segments. A
    /// pattern matches a path if it matches the path **or any ancestor
    /// directory of it** (`/ws/src` covers `/ws/src/a/b.rs`). Relative
    /// patterns need `root`; without one they never match.
    #[must_use]
    pub fn matches(&self, path: &NormalizedPath, root: Option<&NormalizedPath>) -> bool {
        let owned;
        let glob = if self.relative {
            let Some(root) = root else {
                return false;
            };
            let Ok(abs) = normalize_path(&self.text, Some(root)) else {
                return false;
            };
            owned = Glob::new(abs.as_str(), Some('/'));
            &owned
        } else if let Some(g) = &self.glob {
            g
        } else {
            return false;
        };
        path.ancestors().any(|a| glob.is_match(a))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> NormalizedPath {
        normalize_path("/ws", None).unwrap()
    }
    fn n(p: &str) -> NormalizedPath {
        normalize_path(p, Some(&root())).unwrap()
    }

    #[test]
    fn normalisation() {
        assert_eq!(n("a/b").as_str(), "/ws/a/b");
        assert_eq!(n("./a//b/").as_str(), "/ws/a/b");
        assert_eq!(n("a/../b").as_str(), "/ws/b");
        assert_eq!(n("../x").as_str(), "/x");
        assert_eq!(n("/a/b/../../../..").as_str(), "/");
        assert_eq!(n("/").as_str(), "/");
        assert_eq!(normalize_path("", None), Err(PathError::Empty));
        assert_eq!(normalize_path("a\0b", Some(&root())), Err(PathError::Nul));
        assert_eq!(normalize_path("a", None), Err(PathError::Relative));
    }

    #[test]
    fn within() {
        assert!(n("a").is_within(&root()));
        assert!(root().is_within(&root()));
        assert!(!n("../etc").is_within(&root()));
        assert!(!n("/wsx/a").is_within(&root()));
        assert!(n("/anything").is_within(&n("/")));
    }

    #[test]
    fn ancestors_walk() {
        let p = n("/a/b/c");
        assert_eq!(
            p.ancestors().collect::<Vec<_>>(),
            ["/a/b/c", "/a/b", "/a", "/"]
        );
        assert_eq!(n("/").ancestors().collect::<Vec<_>>(), ["/"]);
    }

    #[test]
    fn patterns() {
        let r = root();
        let m = |pat: &str, p: &str| PathPattern::parse(pat).unwrap().matches(&n(p), Some(&r));
        assert!(m("src/**", "src/a/b.rs"));
        assert!(m("src", "src/a/b.rs"));
        assert!(m("src/*.rs", "src/a.rs"));
        assert!(!m("src/*.rs", "src/x/a.rs"));
        assert!(m("/ws/src/**", "/ws/src/a"));
        assert!(!m("src/**", "other/a"));
        assert!(m("**/*.rs", "src/deep/a.rs"));
        // `..` games
        assert!(!m("src/**", "src/../secrets/key"));
        assert!(!m("src/**", "../ws2/src/a"));
        assert!(m("/etc", "/ws/../etc/passwd"));
        assert!(m("/etc", "/etc/./passwd"));
        assert!(m("/etc", "//etc///passwd"));
        assert!(!PathPattern::parse("src").unwrap().matches(&n("src"), None));
    }

    #[test]
    fn pattern_validation() {
        assert!(PathPattern::parse("").is_err());
        assert!(PathPattern::parse("../x").is_err());
        assert!(PathPattern::parse("a\0").is_err());
        assert!(PathPattern::parse("/a/../b").is_ok());
        assert!(PathPattern::parse("/a/../b").unwrap().is_narrow());
        assert!(!PathPattern::parse("/").unwrap().is_narrow());
        assert!(!PathPattern::parse("/**").unwrap().is_narrow());
    }
}
