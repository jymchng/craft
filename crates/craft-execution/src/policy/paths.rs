//! Workspace confinement: canonical path resolution with containment checks.
//!
//! # Algorithm
//!
//! A path is resolved component by component, **never** by lexical
//! normalisation alone:
//!
//! * `..` pops the already-resolved (and therefore symlink-free) prefix, which
//!   is correct precisely because every symlink seen so far has been expanded;
//! * a symlink (even a dangling one) is expanded in place (bounded hops), so a
//!   not-yet-existing file reached through a link that points outside the root
//!   is still caught;
//! * non-existent components are kept verbatim, which lets writes create new
//!   files.
//!
//! The resolved path must lie inside one of the allowed roots and must not
//! match the sensitive-path denylist.
//!
//! # TOCTOU
//!
//! Resolution and use are separate steps, so a hostile process sharing the
//! workspace could swap a directory for a symlink in between. The local
//! file-system implementation narrows the window: files are opened with
//! `O_NOFOLLOW` on the final component and, on Linux, the opened descriptor
//! is re-checked against the roots through `/proc/self/fd` before any data is
//! read or written ([`PathGuard::verify_open`]). Intermediate components
//! remain racy on platforms without `openat2(RESOLVE_BENEATH)`; use the
//! container executor when workspace contents are untrusted.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use crate::error::{ExecutionError, PathDenial, Result};
use crate::policy::sensitive::SensitivePaths;

/// Maximum symbolic-link expansions while resolving one path.
const MAX_SYMLINK_HOPS: usize = 40;

/// The kind of access being requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessKind {
    /// Read file contents, stat.
    Read,
    /// List a directory.
    List,
    /// Create or replace a file or directory.
    Write,
    /// Remove an entry.
    Remove,
    /// Use as a working directory.
    Cwd,
}

impl AccessKind {
    /// Whether the access mutates.
    #[must_use]
    pub const fn is_write(self) -> bool {
        matches!(self, Self::Write | Self::Remove)
    }
}

/// How to treat a symlink in the final component.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinalComponent {
    /// Expand it (the target is what gets accessed).
    Follow,
    /// Keep it as is (removing or inspecting the link itself). The parent is
    /// still fully resolved.
    NoFollow,
}

/// A path that passed containment and denylist checks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPath {
    /// Absolute, symlink-free (except under [`FinalComponent::NoFollow`]) path.
    pub path: PathBuf,
    /// Index into [`PathGuard::roots`] of the containing root.
    pub root_index: usize,
}

/// Resolves and validates paths against the allowed roots.
#[derive(Debug, Clone)]
pub struct PathGuard {
    roots: Vec<PathBuf>,
    base: PathBuf,
    sensitive: SensitivePaths,
}

fn denied(path: &Path, reason: PathDenial) -> ExecutionError {
    ExecutionError::PathDenied {
        path: path.display().to_string(),
        reason,
    }
}

impl PathGuard {
    /// Create a guard. Each root must exist and be a directory; it is
    /// resolved (symlinks expanded) once here. The first root is the base for
    /// relative paths.
    ///
    /// # Errors
    /// `InvalidInput` when there are no roots or a root is not an existing
    /// directory.
    pub fn new(
        roots: impl IntoIterator<Item = PathBuf>,
        sensitive: SensitivePaths,
    ) -> Result<Self> {
        let mut resolved_roots = Vec::new();
        for root in roots {
            if !root.is_absolute() {
                return Err(ExecutionError::InvalidInput(format!(
                    "workspace root `{}` must be absolute",
                    root.display()
                )));
            }
            let resolved = resolve_components(&root, FinalComponent::Follow).map_err(|e| {
                ExecutionError::InvalidInput(format!(
                    "workspace root `{}` cannot be resolved: {e:?}",
                    root.display()
                ))
            })?;
            let meta = fs::metadata(&resolved).map_err(|e| {
                ExecutionError::InvalidInput(format!(
                    "workspace root `{}` is not accessible: {e}",
                    root.display()
                ))
            })?;
            if !meta.is_dir() {
                return Err(ExecutionError::InvalidInput(format!(
                    "workspace root `{}` is not a directory",
                    root.display()
                )));
            }
            if !resolved_roots.contains(&resolved) {
                resolved_roots.push(resolved);
            }
        }
        let Some(base) = resolved_roots.first().cloned() else {
            return Err(ExecutionError::InvalidInput(
                "at least one workspace root is required".to_owned(),
            ));
        };
        Ok(Self {
            roots: resolved_roots,
            base,
            sensitive,
        })
    }

    /// The resolved roots.
    #[must_use]
    pub fn roots(&self) -> &[PathBuf] {
        &self.roots
    }

    /// Base directory for relative paths (the first root).
    #[must_use]
    pub fn base(&self) -> &Path {
        &self.base
    }

    /// Resolve `path` for `access`, following a final symlink.
    ///
    /// # Errors
    /// [`ExecutionError::PathDenied`] when invalid, outside every root, or
    /// sensitive.
    pub fn resolve(&self, path: &Path, access: AccessKind) -> Result<ResolvedPath> {
        self.resolve_with(path, access, FinalComponent::Follow)
    }

    /// Resolve `path`, treating a final symlink according to `final_component`.
    ///
    /// # Errors
    /// See [`PathGuard::resolve`].
    pub fn resolve_with(
        &self,
        path: &Path,
        access: AccessKind,
        final_component: FinalComponent,
    ) -> Result<ResolvedPath> {
        if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
            return Err(denied(path, PathDenial::Invalid));
        }
        let absolute = if path.is_absolute() {
            path.to_path_buf()
        } else {
            self.base.join(path)
        };
        let resolved = resolve_components(&absolute, final_component).map_err(|e| match e {
            ResolveError::Loop => denied(path, PathDenial::SymlinkLoop),
            ResolveError::Io(err) => ExecutionError::io("resolve", path.display().to_string(), err),
        })?;
        let root_index = self
            .roots
            .iter()
            .enumerate()
            .filter(|(_, r)| resolved.starts_with(r))
            // Prefer the most specific root.
            .max_by_key(|(_, r)| r.components().count())
            .map(|(i, _)| i)
            .ok_or_else(|| denied(path, PathDenial::OutsideRoots))?;
        let root = &self.roots[root_index];
        if matches!(access, AccessKind::Remove) && resolved == *root {
            return Err(denied(path, PathDenial::WorkspaceRoot));
        }
        let write = access.is_write();
        if self.sensitive.is_denied(root, &resolved, write) {
            return Err(denied(path, PathDenial::Sensitive));
        }
        Ok(ResolvedPath {
            path: resolved,
            root_index,
        })
    }

    /// Whether the (already resolved) `path` matches the sensitive-path
    /// denylist. Used to hide entries from directory listings.
    #[must_use]
    pub fn is_sensitive(&self, path: &Path, write: bool) -> bool {
        self.roots
            .iter()
            .filter(|r| path.starts_with(r))
            .max_by_key(|r| r.components().count())
            .is_some_and(|root| self.sensitive.is_denied(root, path, write))
    }

    /// Re-verify an already opened file against the roots. On Linux this reads
    /// `/proc/self/fd/<fd>`; elsewhere it succeeds without checking (see the
    /// module documentation).
    ///
    /// # Errors
    /// `PathDenied` when the descriptor points outside every root or at a
    /// sensitive file.
    #[cfg(unix)]
    pub fn verify_open(&self, file: &fs::File, original: &Path, write: bool) -> Result<()> {
        use std::os::fd::AsRawFd;
        if !cfg!(target_os = "linux") {
            return Ok(());
        }
        let link = PathBuf::from(format!("/proc/self/fd/{}", file.as_raw_fd()));
        let Ok(real) = fs::read_link(&link) else {
            // /proc unavailable: cannot verify; fall back to the earlier check.
            return Ok(());
        };
        // A deleted-while-open file shows a " (deleted)" suffix; strip it.
        let real = {
            let s = real.to_string_lossy();
            s.strip_suffix(" (deleted)")
                .map_or_else(|| real.clone(), PathBuf::from)
        };
        let Some((root, _)) = self
            .roots
            .iter()
            .map(|r| (r, ()))
            .find(|(r, ())| real.starts_with(r))
        else {
            return Err(denied(original, PathDenial::OutsideRoots));
        };
        if self.sensitive.is_denied(root, &real, write) {
            return Err(denied(original, PathDenial::Sensitive));
        }
        Ok(())
    }

    /// Non-unix platforms cannot re-verify; see the module documentation.
    ///
    /// # Errors
    /// Never fails.
    #[cfg(not(unix))]
    pub fn verify_open(&self, _file: &fs::File, _original: &Path, _write: bool) -> Result<()> {
        Ok(())
    }
}

#[derive(Debug)]
enum ResolveError {
    Loop,
    Io(io::Error),
}

/// Resolve `absolute` into a symlink-free absolute path (see module docs).
fn resolve_components(
    absolute: &Path,
    final_component: FinalComponent,
) -> std::result::Result<PathBuf, ResolveError> {
    let mut resolved = PathBuf::new();
    let mut hops = 0usize;
    // Work queue of owned components; expanded symlink targets are pushed to
    // the front.
    let mut queue: VecDeque<OwnedComponent> =
        absolute.components().map(OwnedComponent::from).collect();

    while let Some(component) = queue.pop_front() {
        match component {
            OwnedComponent::Prefix(p) => {
                resolved = PathBuf::from(p);
            }
            OwnedComponent::RootDir => {
                resolved.push(std::path::MAIN_SEPARATOR_STR);
            }
            OwnedComponent::CurDir => {}
            OwnedComponent::ParentDir => {
                // `resolved` is symlink-free, so a lexical pop is exact. At
                // the filesystem root `..` stays at the root, like the OS.
                if resolved.parent().is_some() {
                    resolved.pop();
                }
            }
            OwnedComponent::Normal(name) => {
                let candidate = resolved.join(&name);
                let is_last = queue.is_empty();
                if is_last && final_component == FinalComponent::NoFollow {
                    resolved = candidate;
                    continue;
                }
                match fs::symlink_metadata(&candidate) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        hops += 1;
                        if hops > MAX_SYMLINK_HOPS {
                            return Err(ResolveError::Loop);
                        }
                        let target = fs::read_link(&candidate).map_err(ResolveError::Io)?;
                        let mut expanded: VecDeque<OwnedComponent> =
                            target.components().map(OwnedComponent::from).collect();
                        if target.is_absolute() {
                            resolved = PathBuf::new();
                        }
                        expanded.append(&mut queue);
                        queue = expanded;
                    }
                    Ok(_) => resolved = candidate,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => resolved = candidate,
                    // A non-directory in the middle of the path (ENOTDIR) or a
                    // permission problem: keep the candidate and let the
                    // eventual operation report the precise error.
                    Err(_) => resolved = candidate,
                }
            }
        }
    }
    if resolved.as_os_str().is_empty() {
        resolved.push(std::path::MAIN_SEPARATOR_STR);
    }
    Ok(resolved)
}

#[derive(Debug, Clone)]
enum OwnedComponent {
    Prefix(OsString),
    RootDir,
    CurDir,
    ParentDir,
    Normal(OsString),
}

impl From<Component<'_>> for OwnedComponent {
    fn from(c: Component<'_>) -> Self {
        match c {
            Component::Prefix(p) => Self::Prefix(p.as_os_str().to_owned()),
            Component::RootDir => Self::RootDir,
            Component::CurDir => Self::CurDir,
            Component::ParentDir => Self::ParentDir,
            Component::Normal(n) => Self::Normal(n.to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_and_nul() {
        let dir = tempfile::tempdir().unwrap();
        let g = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        assert!(g.resolve(Path::new(""), AccessKind::Read).is_err());
        assert!(g.resolve(Path::new("a\0b"), AccessKind::Read).is_err());
    }

    #[test]
    fn relative_resolves_against_base_and_dotdot_is_contained() {
        let dir = tempfile::tempdir().unwrap();
        let g = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        let ok = g
            .resolve(Path::new("a/b/../c.txt"), AccessKind::Write)
            .unwrap();
        assert_eq!(ok.path, g.base().join("a/c.txt"));
        let err = g.resolve(Path::new("../x"), AccessKind::Read).unwrap_err();
        assert!(matches!(
            err,
            ExecutionError::PathDenied {
                reason: PathDenial::OutsideRoots,
                ..
            }
        ));
    }

    #[test]
    fn root_may_not_be_removed() {
        let dir = tempfile::tempdir().unwrap();
        let g = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        assert!(matches!(
            g.resolve(Path::new("."), AccessKind::Remove),
            Err(ExecutionError::PathDenied {
                reason: PathDenial::WorkspaceRoot,
                ..
            })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_escape_is_denied_even_when_dangling() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let g = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        std::os::unix::fs::symlink(outside.path(), g.base().join("out")).unwrap();
        std::os::unix::fs::symlink(outside.path().join("missing"), g.base().join("dangling"))
            .unwrap();
        for p in ["out", "out/file", "dangling", "out/../../etc"] {
            assert!(
                g.resolve(Path::new(p), AccessKind::Write).is_err(),
                "{p} must be denied"
            );
        }
        // NoFollow lets the link itself be addressed (for removal).
        let r = g
            .resolve_with(
                Path::new("out"),
                AccessKind::Remove,
                FinalComponent::NoFollow,
            )
            .unwrap();
        assert_eq!(r.path, g.base().join("out"));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_loop_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let g = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        std::os::unix::fs::symlink(g.base().join("b"), g.base().join("a")).unwrap();
        std::os::unix::fs::symlink(g.base().join("a"), g.base().join("b")).unwrap();
        assert!(matches!(
            g.resolve(Path::new("a"), AccessKind::Read),
            Err(ExecutionError::PathDenied {
                reason: PathDenial::SymlinkLoop,
                ..
            })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn symlink_inside_root_is_allowed() {
        let dir = tempfile::tempdir().unwrap();
        let g = PathGuard::new([dir.path().to_path_buf()], SensitivePaths::none()).unwrap();
        fs::create_dir(g.base().join("real")).unwrap();
        std::os::unix::fs::symlink(g.base().join("real"), g.base().join("link")).unwrap();
        let r = g.resolve(Path::new("link/x"), AccessKind::Write).unwrap();
        assert_eq!(r.path, g.base().join("real/x"));
    }
}
