//! Path patterns with parameters: `/v1/models/{id}`.
//!
//! The request matcher in [`common`](crate::common) knows exact paths and globs. A
//! [`PathPattern`] adds named segments on top: [`glob`](PathPattern::glob) is what is
//! registered with the matcher, [`captures`](PathPattern::captures) extracts the
//! parameters for the handler.

use std::collections::BTreeMap;
use std::fmt;

/// A `/`-separated path with `{name}` segments that each match exactly one non-empty
/// path segment.
///
/// ```
/// use craft_provider_testing::server::PathPattern;
///
/// let p = PathPattern::new("/v1/models/{id}");
/// assert_eq!(p.glob(), "/v1/models/*");
/// let params = p.captures("/v1/models/gpt%2D4o").unwrap();
/// assert_eq!(params.get("id"), Some("gpt-4o")); // percent-decoded
/// assert!(p.captures("/v1/models").is_none());
/// assert!(p.captures("/v1/models/a/b").is_none());
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PathPattern {
    segments: Vec<Segment>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Segment {
    Literal(String),
    Param(String),
}

/// Captured path parameters (percent-decoded).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathParams(BTreeMap<String, String>);

impl PathParams {
    /// The value of parameter `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&str> {
        self.0.get(name).map(String::as_str)
    }

    /// Whether there are no parameters.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Iterates `(name, value)` in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, &str)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

impl PathPattern {
    /// Parses `pattern`. A segment of the form `{name}` is a parameter; everything else
    /// is literal. A leading `/` is added when missing.
    #[must_use]
    pub fn new(pattern: &str) -> Self {
        let segments = pattern
            .trim_start_matches('/')
            .split('/')
            .map(
                |s| match s.strip_prefix('{').and_then(|r| r.strip_suffix('}')) {
                    Some(name) if !name.is_empty() => Segment::Param(name.to_owned()),
                    _ => Segment::Literal(s.to_owned()),
                },
            )
            .collect();
        Self { segments }
    }

    /// The glob accepted by `RequestMatcher::path_glob`: parameters become `*`.
    #[must_use]
    pub fn glob(&self) -> String {
        let mut out = String::new();
        for s in &self.segments {
            out.push('/');
            match s {
                Segment::Literal(l) => out.push_str(l),
                Segment::Param(_) => out.push('*'),
            }
        }
        out
    }

    /// Extracts the parameters from `path` (which may still be percent-encoded), or
    /// `None` when the path does not have this shape.
    #[must_use]
    pub fn captures(&self, path: &str) -> Option<PathParams> {
        let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        if parts.len() != self.segments.len() {
            return None;
        }
        let mut out = BTreeMap::new();
        for (seg, part) in self.segments.iter().zip(parts) {
            match seg {
                Segment::Literal(l) if l == part => {}
                Segment::Literal(_) => return None,
                Segment::Param(name) => {
                    if part.is_empty() {
                        return None;
                    }
                    out.insert(name.clone(), percent_decode(part));
                }
            }
        }
        Some(PathParams(out))
    }
}

impl fmt::Display for PathPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for s in &self.segments {
            match s {
                Segment::Literal(l) => write!(f, "/{l}")?,
                Segment::Param(p) => write!(f, "/{{{p}}}")?,
            }
        }
        Ok(())
    }
}

fn hex(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2]))
        {
            out.push(h * 16 + l);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}
