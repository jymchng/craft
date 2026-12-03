//! Lexical path helpers over absolute `/`-separated strings.
//!
//! Normalisation is lexical (`.` and `..` folded). Symlinks are the
//! [`InstructionFs`](crate::InstructionFs) implementation's concern: it
//! resolves them and refuses an escape.

/// Fold `.` and `..` segments of an absolute path. `None` when the input is
/// not absolute, contains a NUL byte, or `..` climbs above `/`.
#[must_use]
pub fn normalize(path: &str) -> Option<String> {
    if !path.starts_with('/') || path.contains('\0') {
        return None;
    }
    let mut parts: Vec<&str> = Vec::new();
    for seg in path.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(format!("/{}", parts.join("/")))
}

/// `base` joined with `rel` (absolute `rel` replaces `base`), normalised.
#[must_use]
pub fn join(base: &str, rel: &str) -> Option<String> {
    if rel.starts_with('/') {
        normalize(rel)
    } else {
        normalize(&format!("{}/{rel}", base.trim_end_matches('/')))
    }
}

/// The directory containing `path` (`/` for a top-level entry).
#[must_use]
pub fn parent(path: &str) -> String {
    match path.trim_end_matches('/').rfind('/') {
        Some(0) | None => "/".to_owned(),
        Some(i) => path[..i].to_owned(),
    }
}

/// `path` relative to `root` when it is `root` itself (empty string) or below
/// it; `None` otherwise.
#[must_use]
pub fn relative_to(root: &str, path: &str) -> Option<String> {
    let root = root.trim_end_matches('/');
    if root.is_empty() {
        return path.strip_prefix('/').map(str::to_owned);
    }
    if path == root {
        return Some(String::new());
    }
    path.strip_prefix(root)
        .and_then(|r| r.strip_prefix('/'))
        .map(str::to_owned)
}

/// Whether `path` is `root` or below it.
#[must_use]
pub fn is_within(root: &str, path: &str) -> bool {
    relative_to(root, path).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalisation_folds_dots_and_refuses_escapes() {
        assert_eq!(normalize("/a/./b/../c").as_deref(), Some("/a/c"));
        assert_eq!(normalize("/").as_deref(), Some("/"));
        assert_eq!(normalize("/a//b/").as_deref(), Some("/a/b"));
        assert_eq!(normalize("/.."), None);
        assert_eq!(normalize("a/b"), None);
        assert_eq!(normalize("/a\0b"), None);
    }

    #[test]
    fn join_parent_and_relative() {
        assert_eq!(join("/w/docs", "x.md").as_deref(), Some("/w/docs/x.md"));
        assert_eq!(join("/w/docs", "../x.md").as_deref(), Some("/w/x.md"));
        assert_eq!(join("/w", "/etc/x").as_deref(), Some("/etc/x"));
        assert_eq!(parent("/w/a.md"), "/w");
        assert_eq!(parent("/a.md"), "/");
        assert_eq!(relative_to("/w", "/w/a/b").as_deref(), Some("a/b"));
        assert_eq!(relative_to("/w", "/w").as_deref(), Some(""));
        assert_eq!(relative_to("/w", "/wx/a"), None);
        assert!(is_within("/w", "/w/x"));
        assert!(!is_within("/w", "/other"));
    }
}
