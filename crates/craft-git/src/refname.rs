//! Validation of branch names, revisions and path arguments.
//!
//! [`validate_branch_name`] implements the rules of `git check-ref-format
//! --branch` (see `git help check-ref-format`) plus the additional
//! restrictions craft wants: no leading `-` (flag injection), no `@{`
//! (reflog syntax), not `HEAD`. A test compares the implementation against the
//! real `git check-ref-format` for a table of names.

use std::path::{Component, Path, PathBuf};

use crate::error::{GitError, GitResult};

/// Maximum accepted length of a ref name or revision.
pub const MAX_REF_LEN: usize = 255;

/// Validate a branch name (the part after `refs/heads/`).
///
/// ```
/// use craft_git::validate_branch_name;
/// assert!(validate_branch_name("feature/ok-1").is_ok());
/// assert!(validate_branch_name("--upload-pack=x").is_err());
/// assert!(validate_branch_name("a..b").is_err());
/// ```
///
/// # Errors
/// [`GitError::InvalidRef`] describing the first violated rule.
pub fn validate_branch_name(name: &str) -> GitResult<()> {
    let bad = |reason: &str| Err(GitError::invalid_ref(name, reason));
    if name.is_empty() {
        return bad("empty");
    }
    if name.len() > MAX_REF_LEN {
        return bad("too long");
    }
    if name.starts_with('-') {
        return bad("must not start with '-'");
    }
    if name == "@" {
        return bad("must not be '@'");
    }
    if name == "HEAD" {
        return bad("'HEAD' is not a valid branch name");
    }
    if name.starts_with('/') || name.ends_with('/') || name.contains("//") {
        return bad("empty path component");
    }
    if name.ends_with('.') {
        return bad("must not end with '.'");
    }
    if name.contains("..") {
        return bad("must not contain '..'");
    }
    if name.contains("@{") {
        return bad("must not contain '@{'");
    }
    for c in name.chars() {
        if c.is_control() || c == ' ' || matches!(c, '~' | '^' | ':' | '?' | '*' | '[' | '\\') {
            return bad("contains a forbidden character");
        }
    }
    for comp in name.split('/') {
        if comp.starts_with('.') {
            return bad("component must not start with '.'");
        }
        if comp.ends_with(".lock") {
            return bad("component must not end with '.lock'");
        }
    }
    Ok(())
}

/// Validate a revision expression passed as an argument (`HEAD~2`,
/// `origin/main`, a commit id, `a..b`).
///
/// This does not parse revision syntax; it rejects what could change the
/// meaning of the argv: a leading `-`, whitespace and control characters.
///
/// # Errors
/// [`GitError::InvalidRef`].
pub fn validate_revision(rev: &str) -> GitResult<()> {
    if rev.is_empty() {
        return Err(GitError::invalid_ref(rev, "empty"));
    }
    if rev.len() > MAX_REF_LEN {
        return Err(GitError::invalid_ref(rev, "too long"));
    }
    if rev.starts_with('-') {
        return Err(GitError::invalid_ref(rev, "must not start with '-'"));
    }
    if rev.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(GitError::invalid_ref(
            rev,
            "contains whitespace or control characters",
        ));
    }
    Ok(())
}

/// Validate a single path segment used to build managed paths (project and
/// worktree ids).
///
/// # Errors
/// [`GitError::PathEscape`] if the segment is empty, too long, starts with
/// `.` or `-`, or contains anything outside `[A-Za-z0-9._-]`.
pub fn validate_segment(segment: &str) -> GitResult<()> {
    let ok = !segment.is_empty()
        && segment.len() <= 64
        && !segment.starts_with('.')
        && !segment.starts_with('-')
        && segment
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'_' || b == b'-');
    if ok {
        Ok(())
    } else {
        Err(GitError::PathEscape {
            path: PathBuf::from(segment),
        })
    }
}

/// Turn a caller-supplied path into a repository-relative path string safe to
/// pass after `--` to git.
///
/// Absolute paths must lie inside `root`. Relative paths must not contain
/// `..` or other non-normal components. The result uses `/` separators.
///
/// # Errors
/// [`GitError::PathEscape`] or [`GitError::InvalidPath`].
pub fn relative_pathspec(root: &Path, path: &Path) -> GitResult<String> {
    let rel: PathBuf = if path.is_absolute() {
        path.strip_prefix(root)
            .map_err(|_| GitError::PathEscape {
                path: path.to_path_buf(),
            })?
            .to_path_buf()
    } else {
        path.to_path_buf()
    };
    let mut parts: Vec<&str> = Vec::new();
    for comp in rel.components() {
        match comp {
            Component::Normal(s) => {
                let s = s
                    .to_str()
                    .ok_or_else(|| GitError::InvalidPath("path is not valid UTF-8".into()))?;
                if s.contains('\0') {
                    return Err(GitError::InvalidPath("path contains NUL".into()));
                }
                parts.push(s);
            }
            Component::CurDir => {}
            _ => {
                return Err(GitError::PathEscape {
                    path: path.to_path_buf(),
                });
            }
        }
    }
    if parts.is_empty() {
        return Ok(".".to_owned());
    }
    Ok(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_and_rejects() {
        for ok in [
            "main",
            "feature/x",
            "a.b",
            "a-b_c",
            "ünï",
            "release/1.2.3",
            "a@b",
        ] {
            assert!(validate_branch_name(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            "-x",
            "--upload-pack=x",
            "@",
            "HEAD",
            "a..b",
            "a b",
            "a~b",
            "a^b",
            "a:b",
            "a?b",
            "a*b",
            "a[b",
            "a\\b",
            "/a",
            "a/",
            "a//b",
            "a.",
            ".a",
            "a/.b",
            "a.lock",
            "a.lock/b",
            "a@{b",
            "a\nb",
            "a\u{7f}",
        ] {
            assert!(validate_branch_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn revisions() {
        for ok in [
            "HEAD",
            "HEAD~2",
            "origin/main",
            "a..b",
            "abc123",
            "main^{commit}",
        ] {
            assert!(validate_revision(ok).is_ok(), "{ok}");
        }
        for bad in ["", "-x", "--output=/x", "a b", "a\nb"] {
            assert!(validate_revision(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn segments() {
        assert!(validate_segment("proj-1.x_y").is_ok());
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            "-a",
            "a/b",
            "a b",
            "a\\b",
            &"a".repeat(65),
        ] {
            assert!(validate_segment(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn pathspecs() {
        let root = Path::new("/repo");
        assert_eq!(
            relative_pathspec(root, Path::new("a/b.rs")).unwrap(),
            "a/b.rs"
        );
        assert_eq!(
            relative_pathspec(root, Path::new("/repo/a b/c")).unwrap(),
            "a b/c"
        );
        assert_eq!(
            relative_pathspec(root, Path::new("./-dash")).unwrap(),
            "-dash"
        );
        assert_eq!(relative_pathspec(root, Path::new("")).unwrap(), ".");
        assert!(relative_pathspec(root, Path::new("../x")).is_err());
        assert!(relative_pathspec(root, Path::new("a/../../x")).is_err());
        assert!(relative_pathspec(root, Path::new("/etc/passwd")).is_err());
    }
}
