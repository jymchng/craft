//! Session scratch directories as the tool layer sees them (ADR 0030).
//!
//! [`ScratchDirs`] knows the layout (`<root>/<session-id>`) and answers one
//! question for the [`ToolRuntime`](crate::ToolRuntime): *does this call stay
//! inside the calling session's own scratch directory?* The answer is given
//! as a [`ScratchScope`] attached to the permission request; what the fact is
//! worth is the policy engine's decision, never this module's.
//!
//! # Containment
//!
//! Containment is checked on the **canonical** path, with the same resolver
//! the executor uses ([`PathGuard`]): symlinks are expanded component by
//! component (dangling ones included), `..` is applied to the resolved
//! prefix, and components that do not exist yet are kept, so a file about to
//! be created is checked too. A path that leaves the directory through a
//! symlink or `..`, a path in another session's directory, and a path the
//! executor's sensitive-path rules protect get **no** scope and therefore
//! follow the ordinary rules.
//!
//! The session directory itself must be a real directory directly beneath the
//! scratch root: a directory that was replaced by a symlink is not trusted.
//!
//! This module never creates or removes anything; the control plane owns the
//! directory's lifecycle.

use std::path::{Path, PathBuf};

use craft_domain::ids::SessionId;
use craft_execution::{AccessKind, PathGuard, SensitivePaths};
use craft_permissions::ScratchScope;

/// The scratch root of this host and the layout beneath it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchDirs {
    root: PathBuf,
}

impl ScratchDirs {
    /// Scratch directories beneath `root` (absolute; `<state_dir>/scratch`).
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// The scratch root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The directory of `session`: `<root>/<session-id>`. Pure path
    /// arithmetic; the directory may not exist yet.
    #[must_use]
    pub fn session_dir(&self, session: SessionId) -> PathBuf {
        self.root.join(session.to_string())
    }

    /// The session a direct child of the root named `name` belongs to.
    #[must_use]
    pub fn session_of(name: &str) -> Option<SessionId> {
        let id: SessionId = name.parse().ok()?;
        // Only the canonical spelling is a scratch directory name.
        (id.to_string() == name).then_some(id)
    }

    /// A guard confined to the session's directory, when that directory is a
    /// real directory directly beneath the root.
    fn guard(&self, session: SessionId) -> Option<(PathBuf, PathGuard)> {
        let dir = self.session_dir(session);
        let meta = std::fs::symlink_metadata(&dir).ok()?;
        if !meta.is_dir() {
            // Missing, a file, or a symlink planted in its place.
            return None;
        }
        let canonical_root = std::fs::canonicalize(&self.root).ok()?;
        let guard = PathGuard::new([dir.clone()], SensitivePaths::defaults()).ok()?;
        (guard.base() == canonical_root.join(session.to_string())).then_some((dir, guard))
    }

    /// The scope of a file tool call on `path` (absolute, lexically
    /// normalised): `Some` when the path resolves canonically to a place
    /// inside `session`'s scratch directory.
    #[must_use]
    pub fn path_scope(&self, session: SessionId, path: &Path, write: bool) -> Option<ScratchScope> {
        let (dir, guard) = self.guard(session)?;
        if !path.is_absolute() || !path.starts_with(&dir) {
            // The model is told the directory as `dir`; a path that only
            // reaches it some other way is not what the scope is for.
            return None;
        }
        let access = if write {
            AccessKind::Write
        } else {
            AccessKind::Read
        };
        guard.resolve(path, access).ok()?;
        Some(ScratchScope::Path {
            dir: dir.to_string_lossy().into_owned(),
        })
    }

    /// The scope of a command run in `cwd` (absolute, lexically normalised):
    /// `Some` when the working directory resolves canonically to a place
    /// inside `session`'s scratch directory.
    #[must_use]
    pub fn command_scope(&self, session: SessionId, cwd: &Path) -> Option<ScratchScope> {
        let (dir, guard) = self.guard(session)?;
        if !cwd.is_absolute() || !cwd.starts_with(&dir) {
            return None;
        }
        let resolved = guard.resolve(cwd, AccessKind::Cwd).ok()?;
        resolved.path.is_dir().then(|| ScratchScope::Command {
            dir: dir.to_string_lossy().into_owned(),
            cwd: cwd.to_string_lossy().into_owned(),
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    struct Fixture {
        _tmp: tempfile::TempDir,
        dirs: ScratchDirs,
        me: SessionId,
        other: SessionId,
        outside: PathBuf,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let base = std::fs::canonicalize(tmp.path()).unwrap();
        let dirs = ScratchDirs::new(base.join("scratch"));
        let me = SessionId::new();
        let other = SessionId::new();
        std::fs::create_dir_all(dirs.session_dir(me).join("sub")).unwrap();
        std::fs::create_dir_all(dirs.session_dir(other)).unwrap();
        let outside = base.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), b"s").unwrap();
        std::fs::write(dirs.session_dir(other).join("theirs.txt"), b"t").unwrap();
        Fixture {
            _tmp: tmp,
            dirs,
            me,
            other,
            outside,
        }
    }

    fn dir_of(scope: &ScratchScope) -> &str {
        scope.dir()
    }

    #[test]
    fn layout_is_root_slash_session_id() {
        let dirs = ScratchDirs::new("/state/scratch");
        let id = SessionId::new();
        assert_eq!(
            dirs.session_dir(id),
            PathBuf::from(format!("/state/scratch/{id}"))
        );
        assert_eq!(ScratchDirs::session_of(&id.to_string()), Some(id));
        for bad in [
            "",
            "notes",
            "ses_",
            "trn_0192",
            &id.to_string().to_uppercase(),
        ] {
            assert_eq!(ScratchDirs::session_of(bad), None, "{bad}");
        }
    }

    #[test]
    fn existing_and_new_files_inside_are_in_scope() {
        let f = fixture();
        let dir = f.dirs.session_dir(f.me);
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        for p in [
            dir.clone(),
            dir.join("a.txt"),
            dir.join("new.sh"),
            dir.join("sub/deeper/new.txt"),
        ] {
            for write in [false, true] {
                let scope = f.dirs.path_scope(f.me, &p, write).unwrap();
                assert_eq!(dir_of(&scope), dir.to_str().unwrap(), "{}", p.display());
                assert!(matches!(scope, ScratchScope::Path { .. }));
            }
        }
    }

    #[test]
    fn traversal_and_other_sessions_are_out_of_scope() {
        let f = fixture();
        let dir = f.dirs.session_dir(f.me);
        let theirs = f.dirs.session_dir(f.other);
        for p in [
            // another session's directory, named directly or by traversal
            theirs.join("theirs.txt"),
            dir.join("..").join(f.other.to_string()).join("theirs.txt"),
            // the scratch root and anything else
            f.dirs.root().to_path_buf(),
            f.outside.join("secret.txt"),
            dir.join("../../outside/secret.txt"),
            PathBuf::from("/etc/passwd"),
            // relative paths are never in scope
            PathBuf::from("a.txt"),
        ] {
            assert_eq!(f.dirs.path_scope(f.me, &p, false), None, "{}", p.display());
            assert_eq!(f.dirs.path_scope(f.me, &p, true), None, "{}", p.display());
        }
        // The other session sees its own file.
        assert!(
            f.dirs
                .path_scope(f.other, &theirs.join("theirs.txt"), false)
                .is_some()
        );
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_that_leave_the_directory_are_out_of_scope() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        let dir = f.dirs.session_dir(f.me);
        // file link, directory link, dangling link, link to the other session
        symlink(f.outside.join("secret.txt"), dir.join("file-link")).unwrap();
        symlink(&f.outside, dir.join("dir-link")).unwrap();
        symlink(f.outside.join("not-yet"), dir.join("dangling")).unwrap();
        symlink(f.dirs.session_dir(f.other), dir.join("neighbour")).unwrap();
        for p in [
            dir.join("file-link"),
            dir.join("dir-link/secret.txt"),
            dir.join("dir-link/new.txt"),
            dir.join("dangling"),
            dir.join("neighbour/theirs.txt"),
        ] {
            assert_eq!(f.dirs.path_scope(f.me, &p, true), None, "{}", p.display());
        }
        assert_eq!(f.dirs.command_scope(f.me, &dir.join("dir-link")), None);

        // A link that stays inside is fine.
        std::fs::write(dir.join("real.txt"), b"r").unwrap();
        symlink(dir.join("real.txt"), dir.join("inner-link")).unwrap();
        assert!(
            f.dirs
                .path_scope(f.me, &dir.join("inner-link"), true)
                .is_some()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_session_directory_replaced_by_a_symlink_is_not_trusted() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        let victim = SessionId::new();
        symlink(&f.outside, f.dirs.session_dir(victim)).unwrap();
        let p = f.dirs.session_dir(victim).join("secret.txt");
        assert_eq!(f.dirs.path_scope(victim, &p, false), None);
        assert_eq!(
            f.dirs.command_scope(victim, &f.dirs.session_dir(victim)),
            None
        );
    }

    #[test]
    fn a_missing_directory_gives_no_scope() {
        let f = fixture();
        let fresh = SessionId::new();
        let p = f.dirs.session_dir(fresh).join("x");
        assert_eq!(f.dirs.path_scope(fresh, &p, true), None);
        assert_eq!(
            f.dirs.command_scope(fresh, &f.dirs.session_dir(fresh)),
            None
        );
    }

    #[test]
    fn sensitive_files_inside_get_no_scope() {
        let f = fixture();
        let dir = f.dirs.session_dir(f.me);
        // The executor's sensitive-path rules also apply in scratch.
        assert_eq!(f.dirs.path_scope(f.me, &dir.join(".env"), true), None);
        assert!(
            f.dirs
                .path_scope(f.me, &dir.join("env.txt"), true)
                .is_some()
        );
    }

    #[test]
    fn command_scope_needs_an_existing_directory_inside() {
        let f = fixture();
        let dir = f.dirs.session_dir(f.me);
        let scope = f.dirs.command_scope(f.me, &dir).unwrap();
        assert_eq!(
            scope,
            ScratchScope::Command {
                dir: dir.to_string_lossy().into_owned(),
                cwd: dir.to_string_lossy().into_owned(),
            }
        );
        let sub = dir.join("sub");
        assert!(matches!(
            f.dirs.command_scope(f.me, &sub),
            Some(ScratchScope::Command { cwd, .. }) if cwd == sub.to_string_lossy()
        ));
        std::fs::write(dir.join("file"), b"x").unwrap();
        for p in [
            dir.join("missing"),
            dir.join("file"),
            f.dirs.session_dir(f.other),
            f.dirs.root().to_path_buf(),
            f.outside.clone(),
        ] {
            assert_eq!(f.dirs.command_scope(f.me, &p), None, "{}", p.display());
        }
    }
}
