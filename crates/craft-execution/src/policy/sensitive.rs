//! Sensitive-path denylist.
//!
//! Patterns are matched against the **resolved** path relative to the
//! workspace root that contains it (so the location of the workspace itself
//! never triggers a rule), case-insensitively. An explicit allow list
//! overrides the denylist for paths at or below an allowed prefix.

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

/// What kind of access a rule applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleScope {
    /// Reads, listings, stats and writes.
    Any,
    /// Only mutations (write, remove, mkdir).
    WriteOnly,
}

/// One denylist rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum SensitivePattern {
    /// Any path component equals this name (for example `.ssh`).
    Component(String),
    /// Consecutive components equal this sequence (for example
    /// `.git`, `config`).
    Sequence(Vec<String>),
    /// The final component equals this file name.
    FileName(String),
    /// The final component starts with `prefix`, unless it is one of
    /// `except` (for example `.env*` except `.env.example`).
    FilePrefix {
        /// Prefix, for example `.env`.
        prefix: String,
        /// Names that are allowed despite matching.
        except: Vec<String>,
    },
    /// The final component has this extension (without the dot).
    Extension(String),
}

/// A rule plus its scope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensitiveRule {
    /// Pattern.
    pub pattern: SensitivePattern,
    /// Scope.
    pub scope: RuleScope,
}

/// The sensitive-path policy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SensitivePaths {
    rules: Vec<SensitiveRule>,
    /// Resolved path prefixes exempt from the denylist.
    allow: Vec<PathBuf>,
}

fn fold(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn names(path: &Path) -> Vec<String> {
    path.components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(fold(&n.to_string_lossy())),
            _ => None,
        })
        .collect()
}

impl SensitivePaths {
    /// No rules: nothing is denied.
    #[must_use]
    pub const fn none() -> Self {
        Self {
            rules: Vec::new(),
            allow: Vec::new(),
        }
    }

    /// The default denylist: SSH/GPG/cloud credential directories, git
    /// credentials and hooks, `.env*` files (not examples), private keys and
    /// key stores.
    #[must_use]
    pub fn defaults() -> Self {
        let any = |pattern| SensitiveRule {
            pattern,
            scope: RuleScope::Any,
        };
        let comp = |s: &str| SensitivePattern::Component(s.to_owned());
        let seq =
            |v: &[&str]| SensitivePattern::Sequence(v.iter().map(|s| (*s).to_owned()).collect());
        let file = |s: &str| SensitivePattern::FileName(s.to_owned());
        let mut rules = vec![
            any(comp(".ssh")),
            any(comp(".gnupg")),
            any(comp(".aws")),
            any(comp(".azure")),
            any(comp(".kube")),
            any(seq(&[".config", "gcloud"])),
            any(seq(&[".config", "gh"])),
            any(seq(&[".docker", "config.json"])),
            any(seq(&[".git", "config"])),
            any(file(".git-credentials")),
            any(file(".netrc")),
            any(file("_netrc")),
            any(file(".npmrc")),
            any(file(".pypirc")),
            any(file("credentials.json")),
            any(file("id_rsa")),
            any(file("id_dsa")),
            any(file("id_ecdsa")),
            any(file("id_ed25519")),
            any(SensitivePattern::FilePrefix {
                prefix: ".env".to_owned(),
                except: vec![
                    ".env.example".to_owned(),
                    ".env.sample".to_owned(),
                    ".env.template".to_owned(),
                    ".env.dist".to_owned(),
                ],
            }),
            any(SensitivePattern::Extension("pfx".to_owned())),
            any(SensitivePattern::Extension("p12".to_owned())),
            any(SensitivePattern::Extension("keystore".to_owned())),
        ];
        // Writing here is a code-execution vector, so only writes are denied.
        rules.push(SensitiveRule {
            pattern: seq(&[".git", "hooks"]),
            scope: RuleScope::WriteOnly,
        });
        Self {
            rules,
            allow: Vec::new(),
        }
    }

    /// Add a rule.
    #[must_use]
    pub fn with_rule(mut self, rule: SensitiveRule) -> Self {
        self.rules.push(rule);
        self
    }

    /// Exempt `prefix` (a resolved absolute path) and everything below it.
    #[must_use]
    pub fn allow_path(mut self, prefix: impl Into<PathBuf>) -> Self {
        self.allow.push(prefix.into());
        self
    }

    /// Whether `resolved` (which lies below `root`) is denied for the access.
    #[must_use]
    pub fn is_denied(&self, root: &Path, resolved: &Path, write: bool) -> bool {
        if self.allow.iter().any(|a| resolved.starts_with(a)) {
            return false;
        }
        let relative = resolved.strip_prefix(root).unwrap_or(resolved);
        let parts = names(relative);
        let Some(last) = parts.last() else {
            return false;
        };
        self.rules.iter().any(|rule| {
            if rule.scope == RuleScope::WriteOnly && !write {
                return false;
            }
            match &rule.pattern {
                SensitivePattern::Component(c) => parts.contains(&fold(c)),
                SensitivePattern::Sequence(seq) => {
                    let seq: Vec<String> = seq.iter().map(|s| fold(s)).collect();
                    !seq.is_empty() && parts.windows(seq.len()).any(|w| w == seq.as_slice())
                }
                SensitivePattern::FileName(n) => *last == fold(n),
                SensitivePattern::FilePrefix { prefix, except } => {
                    last.starts_with(&fold(prefix)) && !except.iter().any(|e| *last == fold(e))
                }
                SensitivePattern::Extension(ext) => Path::new(last)
                    .extension()
                    .is_some_and(|e| fold(&e.to_string_lossy()) == fold(ext)),
            }
        })
    }
}

impl Default for SensitivePaths {
    fn default() -> Self {
        Self::defaults()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn denied(rel: &str, write: bool) -> bool {
        SensitivePaths::defaults().is_denied(Path::new("/ws"), &Path::new("/ws").join(rel), write)
    }

    #[test]
    fn default_denials() {
        for p in [
            ".ssh/id_rsa",
            "a/.SSH/config",
            ".env",
            "app/.env.local",
            ".git/config",
            ".aws/credentials",
            ".config/gcloud/x",
            "keys/server.p12",
            "id_ed25519",
            ".netrc",
        ] {
            assert!(denied(p, false), "{p} should be denied");
        }
    }

    #[test]
    fn default_allows() {
        for p in [
            "src/main.rs",
            ".env.example",
            ".gitignore",
            ".git/HEAD",
            "docs/ssh.md",
            "environment.rs",
        ] {
            assert!(!denied(p, false), "{p} should be allowed");
        }
    }

    #[test]
    fn git_hooks_are_write_only() {
        assert!(!denied(".git/hooks/pre-commit", false));
        assert!(denied(".git/hooks/pre-commit", true));
    }

    #[test]
    fn root_location_does_not_trigger() {
        let sp = SensitivePaths::defaults();
        assert!(!sp.is_denied(
            Path::new("/home/u/.ssh-like/.config"),
            Path::new("/home/u/.ssh-like/.config/src/a.rs"),
            false
        ));
        // A workspace living under `.ssh` is not penalised either.
        assert!(!sp.is_denied(Path::new("/x/.ssh/ws"), Path::new("/x/.ssh/ws/a.rs"), false));
    }

    #[test]
    fn allow_override() {
        let sp = SensitivePaths::defaults().allow_path("/ws/.env");
        assert!(!sp.is_denied(Path::new("/ws"), Path::new("/ws/.env"), false));
        assert!(sp.is_denied(Path::new("/ws"), Path::new("/ws/.env.local"), false));
    }
}
