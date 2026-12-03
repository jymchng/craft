//! Credential redaction and truncation for text that originates from git.
//!
//! git echoes remote URLs (including any embedded credentials) in its error
//! messages. Everything that ends up in a [`crate::GitError`] passes through
//! [`redact_text`] first, so credentials never reach logs, events or clients.
//!
//! This is deliberately self-contained (the dependency rules for `craft-git`
//! do not include `craft-observability`) and conservative: it only handles
//! URL userinfo and a few well-known header shapes. It is defence in depth;
//! the primary control is that [`crate::UrlPolicy`] rejects credentials in
//! URLs in the first place.

/// Replacement marker for redacted content.
pub const REDACTED: &str = "[REDACTED]";

/// Redact URL credentials in `text`.
///
/// For every `scheme://userinfo@host` occurrence the whole userinfo is
/// replaced with [`REDACTED`] when it contains a `:` (user and password) or
/// when the scheme is `http`/`https` (a bare username is commonly a token).
/// `Authorization:` header values are replaced too.
///
/// ```
/// use craft_git::redact_text;
/// let out = redact_text("fatal: unable to access 'https://user:hunter2@example.com/r.git/'");
/// assert!(!out.contains("hunter2"));
/// assert!(out.contains("example.com"));
/// ```
#[must_use]
pub fn redact_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find("://") {
        let (head, tail) = rest.split_at(pos + 3);
        out.push_str(head);
        // Authority ends at the first '/', '?', '#' or whitespace/quote.
        let end = tail
            .find(|c: char| {
                c == '/' || c == '?' || c == '#' || c.is_whitespace() || c == '\'' || c == '"'
            })
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        if let Some(at) = authority.rfind('@') {
            let userinfo = &authority[..at];
            let scheme = head
                .trim_end_matches("://")
                .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '+' || c == '.' || c == '-'))
                .next()
                .unwrap_or("")
                .to_ascii_lowercase();
            let http = scheme == "http" || scheme == "https";
            if userinfo.contains(':') || (http && !userinfo.is_empty()) {
                out.push_str(REDACTED);
                out.push_str(&authority[at..]);
            } else {
                out.push_str(authority);
            }
        } else {
            out.push_str(authority);
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    redact_auth_headers(&out)
}

fn redact_auth_headers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (i, line) in text.split('\n').enumerate() {
        if i > 0 {
            out.push('\n');
        }
        let lower = line.to_ascii_lowercase();
        let marker = ["authorization:", "proxy-authorization:", "x-access-token:"]
            .iter()
            .find_map(|m| lower.find(m).map(|p| p + m.len()));
        match marker {
            Some(end) => {
                out.push_str(&line[..end]);
                out.push(' ');
                out.push_str(REDACTED);
            }
            None => out.push_str(line),
        }
    }
    out
}

/// Truncate `text` to at most `max_bytes` bytes on a char boundary, appending
/// a marker when something was cut.
#[must_use]
pub fn truncate_text(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}... [truncated {} bytes]", &text[..end], text.len() - end)
}

/// Convert raw git output to redacted, truncated text.
#[must_use]
pub fn sanitize_output(bytes: &[u8], max_bytes: usize) -> String {
    truncate_text(&redact_text(&String::from_utf8_lossy(bytes)), max_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redacts_userinfo_with_password() {
        let s = redact_text("cloning https://alice:hunter2@host.example/a/b.git failed");
        assert!(!s.contains("hunter2"), "{s}");
        assert!(!s.contains("alice"), "{s}");
        assert!(s.contains("host.example/a/b.git"));
    }

    #[test]
    fn redacts_http_username_token_but_keeps_ssh_user() {
        assert!(!redact_text("https://faketoken@host/x").contains("faketoken"));
        assert_eq!(redact_text("ssh://git@host/x"), "ssh://git@host/x");
    }

    #[test]
    fn leaves_plain_text_alone() {
        assert_eq!(redact_text("nothing to see: a@b"), "nothing to see: a@b");
        assert_eq!(
            redact_text("https://host/path@thing"),
            "https://host/path@thing"
        );
    }

    #[test]
    fn redacts_multiple_urls_and_quotes() {
        let s = redact_text("'https://u:p1@a/x' and 'https://u2:p2@b/y'");
        assert!(!s.contains("p1") && !s.contains("p2"), "{s}");
    }

    #[test]
    fn redacts_authorization_header() {
        let s = redact_text("> Authorization: Bearer fake-value\nok");
        assert!(!s.contains("fake-value"));
        assert!(s.ends_with("ok"));
    }

    #[test]
    fn truncates_on_char_boundary() {
        let s = truncate_text("ééééé", 3);
        assert!(s.starts_with('é'));
        assert!(s.contains("truncated"));
        assert_eq!(truncate_text("abc", 10), "abc");
    }
}
