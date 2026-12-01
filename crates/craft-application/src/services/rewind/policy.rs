//! Snapshot policy and path helpers.

use std::path::{Component, Path};

/// What is snapshotted and how long it is kept (ADR 0018).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotPolicy {
    /// Pre-images larger than this are recorded as not restorable.
    pub max_file_bytes: u64,
    /// Keep the snapshots of at most this many turns per session; older turns
    /// are pruned first.
    pub keep_turns: u32,
    /// Keep at most this many pre-image bytes per session; older turns are
    /// pruned first (the newest turn is always kept).
    pub max_session_bytes: u64,
    /// Record binary pre-images as not restorable instead of storing them.
    pub skip_binary: bool,
    /// Paths under a directory with one of these names are recorded as not
    /// restorable (by default `.git`: Craft never restores into the user's
    /// repository metadata).
    pub ignored_dirs: Vec<String>,
}

impl Default for SnapshotPolicy {
    fn default() -> Self {
        Self {
            max_file_bytes: 4 * 1024 * 1024,
            keep_turns: 100,
            max_session_bytes: 256 * 1024 * 1024,
            skip_binary: false,
            ignored_dirs: vec![".git".to_owned()],
        }
    }
}

impl SnapshotPolicy {
    /// Whether `rel` lies under an ignored directory.
    #[must_use]
    pub fn is_ignored(&self, rel: &str) -> bool {
        let mut parts: Vec<&str> = rel.split('/').collect();
        parts.pop();
        parts
            .iter()
            .any(|p| self.ignored_dirs.iter().any(|d| d == p))
    }
}

/// `path` relative to `root`, `/`-separated, when it is strictly inside the
/// root and contains no `.`/`..` component after lexical normalisation.
#[must_use]
pub fn relative_to_root(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let mut parts = Vec::new();
    for c in rel.components() {
        match c {
            Component::Normal(p) => parts.push(p.to_str()?.to_owned()),
            Component::CurDir => {}
            _ => return None,
        }
    }
    if parts.is_empty() {
        return None;
    }
    Some(parts.join("/"))
}

/// Whether `rel` is a safe workspace-relative path: not empty, not absolute,
/// only normal components, no NUL, no backslash.
#[must_use]
pub fn is_safe_relative(rel: &str) -> bool {
    !rel.is_empty()
        && !rel.contains('\0')
        && !rel.contains('\\')
        && !rel.starts_with('/')
        && rel
            .split('/')
            .all(|seg| !seg.is_empty() && seg != "." && seg != "..")
}

/// A crude binary sniff: a NUL byte in the first 8 KiB.
#[must_use]
pub fn looks_binary(bytes: &[u8]) -> bool {
    bytes.iter().take(8192).any(|b| *b == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_stay_inside() {
        let root = Path::new("/w");
        assert_eq!(
            relative_to_root(root, Path::new("/w/a/b.txt")).as_deref(),
            Some("a/b.txt")
        );
        assert_eq!(relative_to_root(root, Path::new("/w")), None);
        assert_eq!(relative_to_root(root, Path::new("/x/a")), None);
        assert_eq!(relative_to_root(root, Path::new("/w/../etc/passwd")), None);
    }

    #[test]
    fn safe_relative_rejects_escapes() {
        assert!(is_safe_relative("a/b.txt"));
        assert!(is_safe_relative(".craft/x"));
        assert!(!is_safe_relative(""));
        assert!(!is_safe_relative("/etc/passwd"));
        assert!(!is_safe_relative("../x"));
        assert!(!is_safe_relative("a/../../x"));
        assert!(!is_safe_relative("a/./b"));
        assert!(!is_safe_relative("a//b"));
        assert!(!is_safe_relative("a\\..\\b"));
        assert!(!is_safe_relative("a\0b"));
    }

    #[test]
    fn ignored_dirs_match_components() {
        let p = SnapshotPolicy::default();
        assert!(p.is_ignored(".git/config"));
        assert!(p.is_ignored("sub/.git/HEAD"));
        assert!(!p.is_ignored(".gitignore"));
        assert!(!p.is_ignored("src/main.rs"));
    }
}
