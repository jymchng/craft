//! Network host / URL patterns.
//!
//! Targets are parsed with the WHATWG URL parser (the `url` crate), i.e. the
//! same interpretation `reqwest` and browsers use, so tricks such as
//! `https://allowed.example@evil.example/` or `http://evil.example\@ok.example`
//! resolve to the host that would really be contacted.

use url::Url;

use super::PatternError;
use super::glob::{Glob, MAX_MATCH_LEN, MAX_PATTERN_LEN};

/// Failure to interpret a network target.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum NetError {
    /// Not a URL or host.
    #[error("unparseable network target")]
    Unparseable,
    /// No host component.
    #[error("network target has no host")]
    NoHost,
}

/// A normalised network destination.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetTarget {
    /// Scheme, when the input carried one.
    pub scheme: Option<String>,
    /// Lower-cased host without trailing dot (IPv6 keeps its brackets).
    pub host: String,
    /// Explicit port, or the scheme's default when a scheme was given.
    pub port: Option<u16>,
    /// URL path (`/` when absent).
    pub path: String,
}

impl NetTarget {
    /// Parse a URL (`https://host/path`) or a bare `host[:port][/path]`.
    pub fn parse(raw: &str) -> Result<Self, NetError> {
        let raw = raw.trim();
        if raw.is_empty()
            || raw.len() > MAX_MATCH_LEN
            || raw.chars().any(|c| c.is_control() || c.is_whitespace())
        {
            return Err(NetError::Unparseable);
        }
        let (url, scheme_given) = if raw.contains("://") {
            (Url::parse(raw).map_err(|_| NetError::Unparseable)?, true)
        } else {
            (
                Url::parse(&format!("http://{raw}")).map_err(|_| NetError::Unparseable)?,
                false,
            )
        };
        let host = url.host_str().ok_or(NetError::NoHost)?;
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host.is_empty() {
            return Err(NetError::NoHost);
        }
        Ok(Self {
            scheme: scheme_given.then(|| url.scheme().to_ascii_lowercase()),
            host,
            port: if scheme_given {
                url.port_or_known_default()
            } else {
                url.port()
            },
            path: url.path().to_owned(),
        })
    }

    /// `scheme://host:port` style display, without path or credentials.
    #[must_use]
    pub fn display_origin(&self) -> String {
        let mut s = String::new();
        if let Some(sc) = &self.scheme {
            s.push_str(sc);
            s.push_str("://");
        }
        s.push_str(&self.host);
        if let Some(p) = self.port {
            s.push(':');
            s.push_str(&p.to_string());
        }
        s
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum HostMatch {
    Any,
    Exact(String),
    /// `*.example.com`: any proper subdomain, not the apex.
    Subdomains(String),
}

/// Pattern over [`NetTarget`]s: `[scheme://]host[:port][/path-glob]`.
///
/// * `host` is exact, `*.example.com` (proper subdomains only; the apex needs
///   its own pattern) or a lone `*`.
/// * A pattern `scheme` requires the target to carry that scheme; a bare-host
///   target (scheme unknown) never satisfies it.
/// * A pattern `port` requires the same port on the target.
/// * A path glob follows [`PathPattern`](super::PathPattern) semantics
///   (`*` stays in a segment, `**` crosses, ancestors match).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPattern {
    source: String,
    scheme: Option<String>,
    host: HostMatch,
    port: Option<u16>,
    path: Option<Glob>,
}

impl HostPattern {
    /// Parse a pattern.
    pub fn parse(source: &str) -> Result<Self, PatternError> {
        if source.len() > MAX_PATTERN_LEN {
            return Err(PatternError::TooLong);
        }
        let bad = |m: &str| PatternError::Invalid(m.to_owned());
        let (scheme, rest) = match source.split_once("://") {
            Some((s, r))
                if !s.is_empty()
                    && s.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.')) =>
            {
                (Some(s.to_ascii_lowercase()), r)
            }
            Some(_) => return Err(bad("invalid scheme")),
            None => (None, source),
        };
        let (authority, path) = match rest.find('/') {
            Some(i) => (&rest[..i], Some(&rest[i..])),
            None => (rest, None),
        };
        // Split a trailing `:port` (but not inside IPv6 brackets).
        let (host_text, port) = match authority.rfind(':') {
            Some(i) if !authority[i..].contains(']') => {
                let p = &authority[i + 1..];
                let port: u16 = p.parse().map_err(|_| bad("invalid port"))?;
                (&authority[..i], Some(port))
            }
            _ => (authority, None),
        };
        let host_text = host_text.trim_end_matches('.').to_ascii_lowercase();
        let host = if host_text == "*" {
            HostMatch::Any
        } else if let Some(base) = host_text.strip_prefix("*.") {
            if base.is_empty() || base.contains('*') {
                return Err(bad("invalid wildcard host"));
            }
            HostMatch::Subdomains(base.to_owned())
        } else if host_text.is_empty() {
            return Err(bad("empty host"));
        } else if host_text.contains(['*', '?', '/', '@', ' ']) {
            return Err(bad("invalid characters in host"));
        } else {
            HostMatch::Exact(host_text)
        };
        let path = path.filter(|p| *p != "/").map(|p| Glob::new(p, Some('/')));
        Ok(Self {
            source: source.to_owned(),
            scheme,
            host,
            port,
            path,
        })
    }

    /// The original text.
    #[must_use]
    pub fn source(&self) -> &str {
        &self.source
    }

    /// Whether the pattern names a specific host (not `*`).
    #[must_use]
    pub fn is_host_specific(&self) -> bool {
        !matches!(self.host, HostMatch::Any)
    }

    /// Match a normalised target.
    #[must_use]
    pub fn matches(&self, t: &NetTarget) -> bool {
        if let Some(s) = &self.scheme
            && t.scheme.as_deref() != Some(s.as_str())
        {
            return false;
        }
        if let Some(p) = self.port
            && t.port != Some(p)
        {
            return false;
        }
        let host_ok = match &self.host {
            HostMatch::Any => true,
            HostMatch::Exact(h) => &t.host == h,
            HostMatch::Subdomains(base) => t
                .host
                .strip_suffix(base.as_str())
                .is_some_and(|pre| pre.len() > 1 && pre.ends_with('.')),
        };
        if !host_ok {
            return false;
        }
        match &self.path {
            None => true,
            Some(g) => {
                // Ancestor semantics, like path patterns.
                let mut cur = t.path.as_str();
                loop {
                    if g.is_match(cur) {
                        return true;
                    }
                    match cur.rfind('/') {
                        Some(0) if cur.len() > 1 => cur = "/",
                        Some(i) if i > 0 => cur = &cur[..i],
                        _ => return false,
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(p: &str, t: &str) -> bool {
        HostPattern::parse(p)
            .unwrap()
            .matches(&NetTarget::parse(t).unwrap())
    }

    #[test]
    fn exact_and_wildcard_hosts() {
        assert!(m("example.com", "https://example.com/a"));
        assert!(m("example.com", "EXAMPLE.com."));
        assert!(!m("example.com", "https://sub.example.com"));
        assert!(m("*.example.com", "https://sub.example.com"));
        assert!(m("*.example.com", "a.b.example.com"));
        assert!(!m("*.example.com", "example.com"));
        assert!(!m("*.example.com", "badexample.com"));
        assert!(!m("*.example.com", "evilexample.com"));
        assert!(m("*", "anything.test"));
    }

    #[test]
    fn userinfo_and_backslash_tricks_resolve_to_real_host() {
        assert!(!m(
            "allowed.example",
            "https://allowed.example@evil.example/"
        ));
        assert!(m("evil.example", "https://allowed.example@evil.example/"));
        assert!(m("evil.example", r"http://evil.example\@allowed.example/"));
        assert!(!m(
            "allowed.example",
            r"http://evil.example\@allowed.example/"
        ));
        assert!(!m(
            "allowed.example",
            "https://allowed.example.evil.example/"
        ));
    }

    #[test]
    fn scheme_port_path() {
        assert!(m("https://example.com", "https://example.com/x"));
        assert!(!m("https://example.com", "http://example.com/x"));
        assert!(!m("https://example.com", "example.com"));
        assert!(m("example.com:8080", "http://example.com:8080/"));
        assert!(!m("example.com:8080", "http://example.com/"));
        assert!(m("example.com:443", "https://example.com/"));
        assert!(m("example.com:8080", "example.com:8080"));
        assert!(m("example.com/api/**", "https://example.com/api/v1/x"));
        assert!(m("example.com/api", "https://example.com/api/v1/x"));
        assert!(!m("example.com/api/**", "https://example.com/other"));
        assert!(!m("example.com/api/**", "https://example.com/api/../admin"));
    }

    #[test]
    fn ip_literals() {
        assert!(m("127.0.0.1", "http://127.0.0.1:8080/"));
        assert!(m("127.0.0.1", "http://2130706433/"));
        assert!(m("[::1]", "http://[::1]:3000/"));
        assert!(m("[::1]:3000", "http://[::1]:3000/"));
    }

    #[test]
    fn unparseable_targets() {
        for bad in [
            "",
            "http://",
            "file:///etc/passwd",
            "ht tp://x",
            "a\u{0}b",
            "http://a b/",
        ] {
            assert!(NetTarget::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn pattern_validation() {
        for bad in ["", "a*b.com", "*.*.com", "://x", "x:99999", "a@b"] {
            assert!(HostPattern::parse(bad).is_err(), "{bad:?}");
        }
    }
}
