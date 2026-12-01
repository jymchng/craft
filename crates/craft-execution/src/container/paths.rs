//! Lexical confinement of container paths to the workspace directory.
//!
//! The container filesystem is the isolation boundary, so these checks are
//! deliberately **lexical**: they stop `..` and absolute-path escapes from the
//! workspace directory and apply the sensitive-path denylist, but they do not
//! resolve symlinks inside the container (symlinks inside the container can
//! only reach the container's own filesystem, never the host outside the
//! bind mount).

use std::path::Path;

use crate::error::{ExecutionError, PathDenial, Result};
use crate::policy::SensitivePaths;

fn denied(path: &str, reason: PathDenial) -> ExecutionError {
    ExecutionError::PathDenied {
        path: path.to_owned(),
        reason,
    }
}

/// Resolve `path` against `workdir` and return a normalised absolute container
/// path inside `workdir`.
///
/// # Errors
/// `PathDenied` for empty/NUL/control-character paths, `..` escapes and
/// absolute paths outside `workdir`.
pub fn resolve(
    workdir: &str,
    path: &Path,
    sensitive: &SensitivePaths,
    write: bool,
) -> Result<String> {
    let text = path.to_string_lossy();
    if text.is_empty() || text.chars().any(char::is_control) {
        return Err(denied(&text, PathDenial::Invalid));
    }
    let joined = if text.starts_with('/') {
        text.to_string()
    } else {
        format!("{}/{text}", workdir.trim_end_matches('/'))
    };
    let mut parts: Vec<&str> = Vec::new();
    for part in joined.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                if parts.pop().is_none() {
                    return Err(denied(&text, PathDenial::OutsideRoots));
                }
            }
            other => parts.push(other),
        }
    }
    let normalised = format!("/{}", parts.join("/"));
    let root = workdir.trim_end_matches('/');
    let root = if root.is_empty() { "/" } else { root };
    let inside = normalised == root
        || normalised
            .strip_prefix(root)
            .is_some_and(|rest| root == "/" || rest.starts_with('/'));
    if !inside {
        return Err(denied(&text, PathDenial::OutsideRoots));
    }
    if sensitive.is_denied(Path::new(root), Path::new(&normalised), write) {
        return Err(denied(&text, PathDenial::Sensitive));
    }
    Ok(normalised)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn r(p: &str) -> Result<String> {
        resolve(
            "/workspace",
            Path::new(p),
            &SensitivePaths::defaults(),
            false,
        )
    }

    #[test]
    fn relative_and_absolute_inside() {
        assert_eq!(r("a/b.txt").unwrap(), "/workspace/a/b.txt");
        assert_eq!(r("./a//b/../c").unwrap(), "/workspace/a/c");
        assert_eq!(r("/workspace/x").unwrap(), "/workspace/x");
        assert_eq!(r(".").unwrap(), "/workspace");
        assert_eq!(r("/workspace").unwrap(), "/workspace");
    }

    #[test]
    fn escapes_are_denied() {
        for p in [
            "..",
            "../x",
            "a/../../x",
            "/etc/passwd",
            "/workspace/../etc",
            "/workspace2/x",
            "/",
            "",
            "a\nb",
            "a\0b",
        ] {
            assert!(r(p).is_err(), "{p:?}");
        }
    }

    #[test]
    fn sensitive_paths_are_denied_even_inside() {
        assert!(r(".env").is_err());
        assert!(r("sub/.ssh/id_rsa").is_err());
        assert!(r(".env.example").is_ok());
        assert!(
            resolve(
                "/workspace",
                Path::new(".git/hooks/x"),
                &SensitivePaths::defaults(),
                true
            )
            .is_err()
        );
    }

    proptest! {
        #[test]
        fn never_escapes_workdir(parts in proptest::collection::vec(
            prop_oneof![Just(".."), Just("."), Just("a"), Just("b"), Just("")], 0..12)) {
            let path = parts.join("/");
            if let Ok(out) = resolve("/workspace", Path::new(&path), &SensitivePaths::none(), false) {
                prop_assert!(out == "/workspace" || out.starts_with("/workspace/"), "{out}");
                prop_assert!(!out.split('/').any(|c| c == ".." || c == "."));
            }
        }
    }
}
