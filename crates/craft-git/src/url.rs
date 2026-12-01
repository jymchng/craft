//! Remote URL validation for clones.
//!
//! git accepts far more than `https://` and `ssh://`: remote-helper syntax
//! (`ext::sh -c ...`, `fd::`), scp-like addresses whose "host" can be a flag
//! (`-oProxyCommand=...`), local paths, and URLs with embedded credentials.
//! [`UrlPolicy::validate`] accepts only what the policy enables and rejects the
//! rest before any git process is started.

use crate::error::{GitError, GitResult};
use crate::redact::redact_text;

/// Transport family of a validated remote.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RemoteKind {
    /// `https://`.
    Https,
    /// `http://` (cleartext; disabled by default).
    Http,
    /// `ssh://` or scp-like `user@host:path`.
    Ssh,
    /// `file://`.
    File,
    /// A plain filesystem path.
    LocalPath,
}

/// Which remotes may be cloned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlPolicy {
    /// Allow `https://`.
    pub allow_https: bool,
    /// Allow cleartext `http://`.
    pub allow_http: bool,
    /// Allow `ssh://` and scp-like syntax.
    pub allow_ssh: bool,
    /// Allow `file://`.
    pub allow_file: bool,
    /// Allow plain local paths.
    pub allow_local_path: bool,
}

impl Default for UrlPolicy {
    /// `https` and `ssh` only.
    fn default() -> Self {
        Self {
            allow_https: true,
            allow_http: false,
            allow_ssh: true,
            allow_file: false,
            allow_local_path: false,
        }
    }
}

impl UrlPolicy {
    /// Default policy plus `file://` and local paths (tests, local mirrors).
    #[must_use]
    pub fn with_local() -> Self {
        Self {
            allow_file: true,
            allow_local_path: true,
            ..Self::default()
        }
    }
}

/// A remote that passed validation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidatedUrl {
    /// The URL exactly as it will be passed to git (argv, after `--`).
    pub url: String,
    /// Transport family.
    pub kind: RemoteKind,
}

fn unsafe_url(reason: &str) -> GitError {
    GitError::UnsafeUrl {
        reason: reason.to_owned(),
    }
}

/// Whether `s` starts with git's remote-helper syntax `<transport>::<addr>`.
fn is_helper_syntax(s: &str) -> bool {
    match s.find("::") {
        Some(pos) if pos > 0 => s[..pos]
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'.' | b'-')),
        _ => false,
    }
}

impl UrlPolicy {
    /// Validate `raw` against this policy.
    ///
    /// ```
    /// use craft_git::{UrlPolicy, RemoteKind};
    /// let p = UrlPolicy::default();
    /// assert_eq!(p.validate("https://example.com/a/b.git").unwrap().kind, RemoteKind::Https);
    /// assert!(p.validate("ext::sh -c touch% /tmp/x").is_err());
    /// assert!(p.validate("https://user:pw@example.com/a").is_err());
    /// ```
    ///
    /// # Errors
    /// [`GitError::UnsafeUrl`]; the message never contains credentials.
    pub fn validate(&self, raw: &str) -> GitResult<ValidatedUrl> {
        if raw.is_empty() {
            return Err(unsafe_url("empty URL"));
        }
        if raw.len() > 4096 {
            return Err(unsafe_url("URL too long"));
        }
        if raw.chars().any(char::is_control) {
            return Err(unsafe_url("URL contains control characters"));
        }
        if raw.starts_with('-') {
            return Err(unsafe_url("URL must not start with '-'"));
        }
        if is_helper_syntax(raw) {
            return Err(unsafe_url(
                "remote-helper transports (`<helper>::...`) are not allowed",
            ));
        }
        if let Some((scheme, _)) = raw.split_once("://") {
            return self.validate_scheme_url(raw, &scheme.to_ascii_lowercase());
        }
        // scp-like: `[user@]host:path` where nothing before the first ':' is a '/'.
        if let Some((hostpart, path)) = raw.split_once(':') {
            // A lone letter is a Windows drive (`C:\\x`), not a host.
            let drive_letter =
                hostpart.len() == 1 && hostpart.bytes().all(|b| b.is_ascii_alphabetic());
            let looks_scp = !hostpart.is_empty() && !hostpart.contains('/') && !drive_letter;
            if looks_scp {
                if !self.allow_ssh {
                    return Err(unsafe_url("ssh transport is not allowed"));
                }
                if hostpart.contains(char::is_whitespace) {
                    return Err(unsafe_url("whitespace in host"));
                }
                let (user, host) = hostpart
                    .rsplit_once('@')
                    .map_or(("", hostpart), |(u, h)| (u, h));
                if host.is_empty()
                    || host.starts_with('-')
                    || user.starts_with('-')
                    || user.contains(':')
                {
                    return Err(unsafe_url("invalid ssh host or user"));
                }
                if path.is_empty() {
                    return Err(unsafe_url("empty path"));
                }
                return Ok(ValidatedUrl {
                    url: raw.to_owned(),
                    kind: RemoteKind::Ssh,
                });
            }
        }
        // Plain local path.
        if !self.allow_local_path {
            return Err(unsafe_url("local paths are not allowed"));
        }
        Ok(ValidatedUrl {
            url: raw.to_owned(),
            kind: RemoteKind::LocalPath,
        })
    }

    fn validate_scheme_url(&self, raw: &str, scheme: &str) -> GitResult<ValidatedUrl> {
        let kind = match scheme {
            "https" if self.allow_https => RemoteKind::Https,
            "http" if self.allow_http => RemoteKind::Http,
            "ssh" | "git+ssh" | "ssh+git" if self.allow_ssh => RemoteKind::Ssh,
            "file" if self.allow_file => RemoteKind::File,
            "https" | "http" | "ssh" | "git+ssh" | "ssh+git" | "file" => {
                return Err(unsafe_url(&format!(
                    "scheme `{scheme}` is disabled by policy"
                )));
            }
            _ => return Err(unsafe_url(&format!("scheme `{scheme}` is not allowed"))),
        };
        if raw.chars().any(char::is_whitespace) {
            return Err(unsafe_url("URL contains whitespace"));
        }
        let parsed = url::Url::parse(raw).map_err(|_| unsafe_url("URL does not parse"))?;
        if kind == RemoteKind::File {
            if parsed
                .host_str()
                .is_some_and(|h| !h.is_empty() && h != "localhost")
            {
                return Err(unsafe_url("file:// URLs must not name a remote host"));
            }
            return Ok(ValidatedUrl {
                url: raw.to_owned(),
                kind,
            });
        }
        if raw
            .split_once("://")
            .is_some_and(|(_, rest)| rest.starts_with('/'))
        {
            return Err(unsafe_url("missing host"));
        }
        let host = parsed.host_str().unwrap_or_default();
        if host.is_empty() || host.starts_with('-') {
            return Err(unsafe_url("missing or invalid host"));
        }
        if parsed.password().is_some() {
            return Err(unsafe_url("URL must not embed a password"));
        }
        if !parsed.username().is_empty() {
            match kind {
                // Allow `ssh://git@host/...` but never `-oOption@host` or secrets.
                RemoteKind::Ssh if !parsed.username().starts_with('-') => {}
                _ => return Err(unsafe_url("URL must not embed credentials")),
            }
        }
        Ok(ValidatedUrl {
            url: raw.to_owned(),
            kind,
        })
    }
}

/// A display-safe version of a URL (credentials redacted).
#[must_use]
pub fn redact_url(raw: &str) -> String {
    redact_text(raw)
}

/// Derive a directory-name stem from a URL (`https://h/a/b.git` -> `b`),
/// restricted to `[a-z0-9._-]`; falls back to `repo`.
#[must_use]
pub fn repo_stem(url: &str) -> String {
    let tail = url
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or("repo");
    let tail = tail.strip_suffix(".git").unwrap_or(tail);
    let cleaned: String = tail
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches('-');
    if cleaned.is_empty() {
        "repo".to_owned()
    } else {
        cleaned.chars().take(48).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(p: &UrlPolicy, s: &str) -> Option<RemoteKind> {
        p.validate(s).ok().map(|v| v.kind)
    }

    #[test]
    fn allowed_matrix_default() {
        let p = UrlPolicy::default();
        assert_eq!(
            kinds(&p, "https://github.com/a/b.git"),
            Some(RemoteKind::Https)
        );
        assert_eq!(kinds(&p, "HTTPS://github.com/a/b"), Some(RemoteKind::Https));
        assert_eq!(
            kinds(&p, "ssh://git@github.com/a/b.git"),
            Some(RemoteKind::Ssh)
        );
        assert_eq!(kinds(&p, "git@github.com:a/b.git"), Some(RemoteKind::Ssh));
        assert_eq!(kinds(&p, "github.com:a/b.git"), Some(RemoteKind::Ssh));
    }

    #[test]
    fn rejected_matrix_default() {
        let p = UrlPolicy::default();
        for bad in [
            "",
            "http://example.com/a",
            "file:///tmp/x",
            "/tmp/x",
            "relative/path",
            "ext::sh -c touch% /tmp/pwn",
            "ext::git-lfs",
            "fd::3",
            "foo::bar",
            "ftp://example.com/x",
            "git://example.com/x",
            "-oProxyCommand=touch /tmp/x",
            "--upload-pack=touch /tmp/x",
            "ssh://-oProxyCommand=touch%20x/path",
            "ssh://-oProxyCommand=x@host/path",
            "-oProxyCommand=x:path",
            "git@-host:path",
            "https://user:pw@example.com/a",
            "https://tokenonly@example.com/a",
            "ssh://user:pw@example.com/a",
            "https://example.com/a b",
            "https://exa\nmple.com/a",
            "https:///nohost",
            "javascript://x",
        ] {
            assert!(p.validate(bad).is_err(), "should reject {bad:?}");
        }
    }

    #[test]
    fn local_policy_allows_file_and_paths() {
        let p = UrlPolicy::with_local();
        assert_eq!(kinds(&p, "file:///tmp/repo.git"), Some(RemoteKind::File));
        assert_eq!(kinds(&p, "/tmp/repo.git"), Some(RemoteKind::LocalPath));
        assert_eq!(kinds(&p, "relative/repo"), Some(RemoteKind::LocalPath));
        assert!(p.validate("file://evilhost/tmp/x").is_err());
        // Still no helper syntax or flags.
        assert!(p.validate("ext::sh -c id").is_err());
        assert!(p.validate("-x").is_err());
    }

    #[test]
    fn error_messages_never_leak_credentials() {
        let err = UrlPolicy::default()
            .validate("https://alice:hunter2@example.com/r")
            .unwrap_err();
        assert!(!err.to_string().contains("hunter2"));
        assert!(!err.to_string().contains("alice"));
    }

    #[test]
    fn stems() {
        assert_eq!(repo_stem("https://h/a/My Repo.git"), "my-repo");
        assert_eq!(repo_stem("git@h:a/b.git"), "b");
        assert_eq!(repo_stem("/"), "repo");
        assert_eq!(repo_stem("file:///tmp/x/y/"), "y");
    }
}
