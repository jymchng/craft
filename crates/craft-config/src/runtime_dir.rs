//! Runtime-directory resolution: candidates, vetting and selection
//! (`docs/research/tui/claude-code-daemon-directories.md`).
//!
//! The runtime directory holds the daemon's socket, pid file and locks. The
//! daemon and every client must agree on it, and it must never be a directory
//! somebody else controls. So it is chosen in two steps:
//!
//! 1. [`CraftPaths::resolve_for`](crate::CraftPaths::resolve_for) builds the
//!    ordered **candidates** as a pure function of the environment: an
//!    embedder's override ([`PathOverrides::runtime_dir`](crate::PathOverrides)),
//!    `CRAFT_RUNTIME_DIR`, `$XDG_RUNTIME_DIR/craft`, `<tmp>/craft-<uid>`,
//!    `<state>/run`.
//! 2. [`select`] **vets** each candidate on the file system and takes the
//!    first acceptable one. An explicit candidate (override or `CRAFT_RUNTIME_DIR`)
//!    that is refused is an error: nothing else is tried. An automatic
//!    candidate that is refused is recorded as a [`Refusal`] and the next one
//!    is tried.
//!
//! Vetting has two modes. [`VetMode::Establish`] (the daemon, and the CLI
//! before it starts a daemon) creates missing levels with mode `0700` and
//! tightens a directory the user owns. [`VetMode::Probe`] (clients) changes
//! nothing: it predicts what `Establish` would accept, so both sides arrive at
//! the same directory.
//!
//! A directory is acceptable when (unix):
//!
//! * the path is absolute, has no `..`, and leaves room for a socket name
//!   within the `sun_path` limit;
//! * every existing ancestor is a directory owned by the user or root that
//!   others cannot write unless it is sticky (a symlink among the ancestors
//!   must be owned by the user or root, and its target chain is checked too);
//! * the directory itself is a real directory (never a symlink) owned by the
//!   user, with mode `0700`. A wider mode is tightened for automatic
//!   candidates and refused for explicit ones.
//!
//! Nothing here ever changes the mode or owner of a directory another user
//! owns, and nothing follows a symlink at the directory itself.

use std::fmt;
use std::path::{Path, PathBuf};

/// Environment variable naming an explicit runtime directory.
pub const RUNTIME_DIR_ENV: &str = "CRAFT_RUNTIME_DIR";
/// The daemon's instance lock inside the runtime directory.
pub const DAEMON_LOCK_NAME: &str = "craftd.lock";

/// Longest file name craft binds inside the runtime directory
/// (`workers.sock`); used for the socket-path length check.
const LONGEST_SOCKET_NAME: &str = "workers.sock";

/// Usable bytes of `sun_path` (one byte is the terminator).
const SOCKET_PATH_LIMIT: usize = if cfg!(any(target_os = "linux", target_os = "android")) {
    107
} else {
    103
};

/// Where a runtime-directory candidate comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RuntimeDirSource {
    /// An explicit directory given by the embedder
    /// ([`PathOverrides::runtime_dir`](crate::PathOverrides), `CraftPaths::rooted`).
    Override,
    /// `CRAFT_RUNTIME_DIR`.
    Env,
    /// `$XDG_RUNTIME_DIR/craft`.
    XdgRuntimeDir,
    /// `<tmp>/craft-<uid>` (`$TMPDIR`, else `/tmp`); `$TMPDIR/craft` on macOS.
    TempDir,
    /// `<state>/run`.
    StateDir,
    /// The platform's fixed location (Windows: `%LOCALAPPDATA%\craft\run`).
    Platform,
}

impl RuntimeDirSource {
    /// True for a directory the user named: refusing it is an error, never a
    /// reason to fall back.
    #[must_use]
    pub const fn is_explicit(self) -> bool {
        matches!(self, Self::Override | Self::Env)
    }

    /// Stable name used in output (`craft daemon status`, `craft doctor`).
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Override => "override",
            Self::Env => "CRAFT_RUNTIME_DIR",
            Self::XdgRuntimeDir => "XDG_RUNTIME_DIR",
            Self::TempDir => "temp-dir",
            Self::StateDir => "state-dir",
            Self::Platform => "platform",
        }
    }
}

impl fmt::Display for RuntimeDirSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Override => "an explicit override",
            Self::Env => RUNTIME_DIR_ENV,
            Self::XdgRuntimeDir => "XDG_RUNTIME_DIR",
            Self::TempDir => "the per-user temporary directory",
            Self::StateDir => "the state directory",
            Self::Platform => "the platform default",
        })
    }
}

/// One place the runtime directory may be.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDirCandidate {
    /// Where it comes from.
    pub source: RuntimeDirSource,
    /// The directory.
    pub path: PathBuf,
}

impl RuntimeDirCandidate {
    /// A candidate.
    #[must_use]
    pub fn new(source: RuntimeDirSource, path: impl Into<PathBuf>) -> Self {
        Self {
            source,
            path: path.into(),
        }
    }
}

/// The user the process runs as. Injectable so tests never depend on the real
/// uid.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Identity {
    /// Effective uid.
    pub uid: u32,
    /// Effective gid.
    pub gid: u32,
}

impl Identity {
    /// The effective user and group of this process (zeros on non-unix
    /// platforms, where ownership is not checked).
    #[must_use]
    pub fn current() -> Self {
        #[cfg(unix)]
        {
            Self {
                uid: nix::unistd::Uid::effective().as_raw(),
                gid: nix::unistd::Gid::effective().as_raw(),
            }
        }
        #[cfg(not(unix))]
        {
            Self { uid: 0, gid: 0 }
        }
    }
}

/// Whether vetting may change the file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VetMode {
    /// Change nothing; predict what [`VetMode::Establish`] would accept.
    Probe,
    /// Create missing levels (`0700`) and tighten a directory the user owns.
    Establish,
}

/// Why a candidate was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RefusalKind {
    /// The path is not absolute or contains `..`.
    PathShape,
    /// A socket inside it would not fit in `sun_path`.
    TooLong,
    /// The directory (or `$XDG_RUNTIME_DIR` itself) belongs to another user.
    ForeignOwner,
    /// The directory is a symlink.
    Symlink,
    /// The path, or one of its ancestors, is not a directory.
    NotDirectory,
    /// An explicit directory is accessible to group or others.
    InsecureMode,
    /// An ancestor is not owned by the user or root.
    AncestorOwner,
    /// An ancestor is writable by others without the sticky bit.
    AncestorWritable,
    /// An ancestor is a symlink owned by another user.
    AncestorSymlink,
    /// A level appeared while being created and is not our directory, or the
    /// directory was replaced while it was being checked.
    Raced,
    /// The directory does not exist and its parent is not writable.
    NotCreatable,
    /// The operating system refused (`EACCES`, `EROFS`, `ENOSPC`, ...).
    Io,
}

impl RefusalKind {
    /// Stable name used in logs and output.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::PathShape => "path_shape",
            Self::TooLong => "too_long",
            Self::ForeignOwner => "foreign_owner",
            Self::Symlink => "symlink",
            Self::NotDirectory => "not_directory",
            Self::InsecureMode => "insecure_mode",
            Self::AncestorOwner => "ancestor_owner",
            Self::AncestorWritable => "ancestor_writable",
            Self::AncestorSymlink => "ancestor_symlink",
            Self::Raced => "raced",
            Self::NotCreatable => "not_creatable",
            Self::Io => "io",
        }
    }
}

/// A refused candidate: which component failed, what is wrong with it, and
/// what fixes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    /// The candidate's source.
    pub source: RuntimeDirSource,
    /// The candidate directory.
    pub dir: PathBuf,
    /// The path component that failed (the directory or one of its ancestors).
    pub component: PathBuf,
    /// The kind of failure.
    pub kind: RefusalKind,
    /// What is wrong with [`component`](Self::component), without the path.
    pub problem: String,
    /// `(uid, gid)` of the component, when it could be read.
    pub owner: Option<(u32, u32)>,
    /// Permission bits of the component, when they could be read.
    pub mode: Option<u32>,
    /// A fix specific to this failure (e.g. `chmod 700 <dir>`).
    pub fix: Option<String>,
}

/// Shows `path` quoted, with every character outside a conservative set
/// replaced by `?`, so a hostile directory name cannot forge terminal output.
#[must_use]
pub fn display_path(path: &Path) -> String {
    let text: String = path
        .to_string_lossy()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || "._/ ~+=:@,#%-\\".contains(c) {
                c
            } else {
                '?'
            }
        })
        .collect();
    format!("'{text}'")
}

/// The advice that ends every refusal.
#[must_use]
pub fn remedy() -> String {
    format!("use a private directory you own ({RUNTIME_DIR_ENV} / XDG_RUNTIME_DIR)")
}

/// The general advice shown once after a list of refusals.
#[must_use]
pub fn general_advice() -> String {
    format!(
        "Point {RUNTIME_DIR_ENV} or XDG_RUNTIME_DIR at a private (0700) directory you own, for \
         example: mkdir -m 700 ~/.craft-run && export {RUNTIME_DIR_ENV}=~/.craft-run"
    )
}

impl Refusal {
    /// What is wrong, without the remedy: the quoted component, the problem
    /// and its owner and mode.
    #[must_use]
    pub fn reason(&self) -> String {
        let mut text = format!("{} {}", display_path(&self.component), self.problem);
        match (self.owner, self.mode) {
            (Some((uid, gid)), Some(mode)) => {
                text.push_str(&format!(" (owner {uid}:{gid}, mode {mode:04o})"));
            }
            (Some((uid, gid)), None) => text.push_str(&format!(" (owner {uid}:{gid})")),
            _ => {}
        }
        text
    }

    /// One line for a log: which candidate, from where, and why.
    #[must_use]
    pub fn log_line(&self) -> String {
        format!(
            "runtime directory {} (from {}) refused [{}]: {}",
            display_path(&self.dir),
            self.source,
            self.kind.name(),
            self
        )
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} — ", self.reason())?;
        if let Some(fix) = &self.fix {
            write!(f, "{fix}, or ")?;
        }
        f.write_str(&remedy())
    }
}

/// The outcome of [`select`]: the directory in use and what was refused on
/// the way to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDirSelection {
    /// The directory.
    pub dir: PathBuf,
    /// Where it comes from.
    pub source: RuntimeDirSource,
    /// Candidates refused before it, in order.
    pub refused: Vec<Refusal>,
    /// True when a higher-priority candidate was acceptable but a running
    /// daemon holds the instance lock in this one, so this one is used.
    pub live_daemon: bool,
    /// The acceptable candidate that was passed over for the running daemon.
    pub preferred: Option<PathBuf>,
}

impl RuntimeDirSelection {
    /// One warning per refused candidate, then one when a running daemon
    /// was preferred over a higher-priority directory. Each refusal names the
    /// failed component, its owner and mode and the remedy, and says which
    /// directory is used instead. Empty when the first candidate was used.
    #[must_use]
    pub fn warnings(&self) -> Vec<String> {
        let using = format!(
            "using {} ({}) instead",
            display_path(&self.dir),
            self.source
        );
        let mut lines: Vec<String> = self
            .refused
            .iter()
            .map(|refusal| {
                format!(
                    "runtime directory {} (from {}) refused: {refusal}; {using}",
                    display_path(&refusal.dir),
                    refusal.source
                )
            })
            .collect();
        if let (true, Some(preferred)) = (self.live_daemon, &self.preferred) {
            lines.push(format!(
                "a craft daemon is running in {}; using it instead of {} until it stops",
                display_path(&self.dir),
                display_path(preferred)
            ));
        }
        lines
    }
}

/// No candidate is usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeDirError {
    /// Every refusal, in order. Never empty.
    pub refused: Vec<Refusal>,
}

impl RuntimeDirError {
    /// True when an explicit directory (flag or `CRAFT_RUNTIME_DIR`) was
    /// refused, which stops the search.
    #[must_use]
    pub fn explicit(&self) -> bool {
        self.refused.last().is_some_and(|r| r.source.is_explicit())
    }
}

impl fmt::Display for RuntimeDirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.refused.last() {
            Some(last) if last.source.is_explicit() => write!(
                f,
                "the runtime directory given by {} cannot be used: {last}. It was set \
                 explicitly, so no other location is tried.",
                last.source
            ),
            _ => {
                f.write_str("no usable runtime directory: ")?;
                for (i, refusal) in self.refused.iter().enumerate() {
                    if i > 0 {
                        f.write_str("; ")?;
                    }
                    write!(f, "{} (from {})", refusal.reason(), refusal.source)?;
                }
                write!(f, ". {}", general_advice())
            }
        }
    }
}

impl std::error::Error for RuntimeDirError {}

/// Chooses the runtime directory: the first acceptable candidate.
///
/// When the chosen candidate is automatic, the remaining automatic candidates
/// are checked for a **running daemon** (a held instance lock in an acceptable
/// directory). If one is found it is used instead, so a daemon started before
/// a higher-priority directory became usable is still found by its clients and
/// is never doubled by a second daemon.
///
/// # Errors
///
/// [`RuntimeDirError`] when an explicit candidate is refused, or when every
/// candidate is refused (or there is none).
pub fn select(
    candidates: &[RuntimeDirCandidate],
    identity: Identity,
    mode: VetMode,
) -> Result<RuntimeDirSelection, RuntimeDirError> {
    let mut refused = Vec::new();
    for (index, candidate) in candidates.iter().enumerate() {
        match vet(candidate, identity, mode) {
            Ok(()) => {
                let mut selection = RuntimeDirSelection {
                    dir: candidate.path.clone(),
                    source: candidate.source,
                    refused,
                    live_daemon: false,
                    preferred: None,
                };
                if !candidate.source.is_explicit()
                    && !daemon_lock_held(&candidate.path)
                    && let Some(live) = candidates[index + 1..].iter().find(|later| {
                        !later.source.is_explicit()
                            && vet(later, identity, VetMode::Probe).is_ok()
                            && daemon_lock_held(&later.path)
                    })
                {
                    selection.preferred = Some(selection.dir);
                    selection.dir = live.path.clone();
                    selection.source = live.source;
                    selection.live_daemon = true;
                }
                return Ok(selection);
            }
            Err(refusal) => {
                let explicit = refusal.source.is_explicit();
                refused.push(refusal);
                if explicit {
                    break;
                }
            }
        }
    }
    if refused.is_empty() {
        refused.push(Refusal {
            source: RuntimeDirSource::Platform,
            dir: PathBuf::new(),
            component: PathBuf::new(),
            kind: RefusalKind::PathShape,
            problem: "no runtime directory candidate is available".to_owned(),
            owner: None,
            mode: None,
            fix: None,
        });
    }
    Err(RuntimeDirError { refused })
}

/// True when a process holds the daemon's instance lock in `dir`. Never
/// creates the lock file and never follows a symlink at its path. A lock that
/// cannot be examined counts as not held.
#[must_use]
pub fn daemon_lock_held(dir: &Path) -> bool {
    let path = dir.join(DAEMON_LOCK_NAME);
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK);
    }
    let Ok(file) = options.open(&path) else {
        return false;
    };
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return false;
    }
    // A shared probe conflicts only with the daemon's exclusive lock, so two
    // clients probing at once do not see each other.
    match file.try_lock_shared() {
        Ok(()) => {
            let _ = file.unlock();
            false
        }
        Err(std::fs::TryLockError::WouldBlock) => true,
        Err(std::fs::TryLockError::Error(_)) => false,
    }
}

/// Vets one candidate. See the module documentation for the rules.
///
/// # Errors
///
/// The [`Refusal`] naming the failed component.
pub fn vet(
    candidate: &RuntimeDirCandidate,
    identity: Identity,
    mode: VetMode,
) -> Result<(), Refusal> {
    #[cfg(unix)]
    {
        unix::vet(candidate, identity, mode)
    }
    #[cfg(not(unix))]
    {
        let _ = identity;
        if mode == VetMode::Establish {
            std::fs::create_dir_all(&candidate.path).map_err(|e| Refusal {
                source: candidate.source,
                dir: candidate.path.clone(),
                component: candidate.path.clone(),
                kind: RefusalKind::Io,
                problem: format!("cannot be created: {e}"),
                owner: None,
                mode: None,
                fix: None,
            })?;
        }
        Ok(())
    }
}

#[cfg(unix)]
mod unix {
    use std::fs::Metadata;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::{Component, Path, PathBuf};

    use super::{
        Identity, LONGEST_SOCKET_NAME, Refusal, RefusalKind, RuntimeDirCandidate, RuntimeDirSource,
        SOCKET_PATH_LIMIT, VetMode, display_path,
    };

    const STICKY: u32 = 0o1000;

    struct Vetter<'a> {
        candidate: &'a RuntimeDirCandidate,
        identity: Identity,
    }

    impl Vetter<'_> {
        fn refuse(
            &self,
            component: &Path,
            kind: RefusalKind,
            problem: impl Into<String>,
        ) -> Refusal {
            Refusal {
                source: self.candidate.source,
                dir: self.candidate.path.clone(),
                component: component.to_path_buf(),
                kind,
                problem: problem.into(),
                owner: None,
                mode: None,
                fix: None,
            }
        }

        fn refuse_meta(
            &self,
            component: &Path,
            meta: &Metadata,
            kind: RefusalKind,
            problem: impl Into<String>,
        ) -> Refusal {
            let mut refusal = self.refuse(component, kind, problem);
            refusal.owner = Some((meta.uid(), meta.gid()));
            refusal.mode = Some(meta.mode() & 0o7777);
            refusal
        }

        fn io(&self, component: &Path, action: &str, error: &std::io::Error) -> Refusal {
            self.refuse(
                component,
                RefusalKind::Io,
                format!("cannot be {action}: {error}"),
            )
        }

        /// An ancestor that is not a symlink: a directory owned by the user
        /// or root that others cannot write unless it is sticky.
        fn check_ancestor_dir(&self, path: &Path, meta: &Metadata) -> Result<(), Refusal> {
            if !meta.is_dir() {
                return Err(self.refuse_meta(
                    path,
                    meta,
                    RefusalKind::NotDirectory,
                    "is not a directory",
                ));
            }
            let Identity { uid, gid } = self.identity;
            if meta.uid() != uid && meta.uid() != 0 {
                return Err(self.refuse_meta(
                    path,
                    meta,
                    RefusalKind::AncestorOwner,
                    "is not owned by you or root",
                ));
            }
            let bits = meta.mode();
            if bits & STICKY != 0 {
                return Ok(());
            }
            if bits & 0o002 != 0 {
                let mut refusal = self.refuse_meta(
                    path,
                    meta,
                    RefusalKind::AncestorWritable,
                    "is world-writable without the sticky bit",
                );
                refusal.fix = Some(format!(
                    "run chmod o-w {} (or chmod +t)",
                    display_path(path)
                ));
                return Err(refusal);
            }
            // Group-writable is fine only for a user-private group: the user
            // owns the directory and its group is the user's own (gid == uid).
            let private_group = meta.uid() == uid && meta.gid() == gid && gid == uid;
            if bits & 0o020 != 0 && !private_group {
                let mut refusal = self.refuse_meta(
                    path,
                    meta,
                    RefusalKind::AncestorWritable,
                    "is group-writable without the sticky bit",
                );
                refusal.fix = Some(format!(
                    "run chmod g-w {} (or chmod +t)",
                    display_path(path)
                ));
                return Err(refusal);
            }
            Ok(())
        }

        /// Checks every existing ancestor of `dir`, root first. Returns the
        /// deepest existing ancestor.
        fn check_ancestors(&self, dir: &Path, follow_links: bool) -> Result<PathBuf, Refusal> {
            let mut ancestors: Vec<&Path> = dir.ancestors().skip(1).collect();
            ancestors.reverse();
            let mut deepest = PathBuf::from("/");
            let mut saw_link = false;
            for ancestor in ancestors {
                let meta = match std::fs::symlink_metadata(ancestor) {
                    Ok(meta) => meta,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => break,
                    Err(e) => return Err(self.io(ancestor, "inspected", &e)),
                };
                if meta.file_type().is_symlink() {
                    if meta.uid() != self.identity.uid && meta.uid() != 0 {
                        return Err(self.refuse_meta(
                            ancestor,
                            &meta,
                            RefusalKind::AncestorSymlink,
                            "is a symlink owned by another user",
                        ));
                    }
                    saw_link = true;
                } else {
                    self.check_ancestor_dir(ancestor, &meta)?;
                }
                deepest = ancestor.to_path_buf();
            }
            if saw_link && follow_links {
                // The links belong to the user or root; what they lead to must
                // obey the same rules. The canonical path has no links left
                // (a loop fails here).
                let real = std::fs::canonicalize(&deepest)
                    .map_err(|e| self.io(&deepest, "resolved", &e))?;
                self.check_ancestors(&real.join("x"), false)?;
            }
            Ok(deepest)
        }

        /// `$XDG_RUNTIME_DIR` itself must belong to the user (the XDG base
        /// directory specification); this is what names the foreign owner in
        /// the common "inherited root's environment" case.
        fn check_xdg_base(&self) -> Result<(), Refusal> {
            let Some(base) = self.candidate.path.parent() else {
                return Ok(());
            };
            match std::fs::metadata(base) {
                Ok(meta) if meta.uid() != self.identity.uid => {
                    let mut refusal = self.refuse_meta(
                        base,
                        &meta,
                        RefusalKind::ForeignOwner,
                        "is owned by another user",
                    );
                    // Typically inherited through su or sudo.
                    refusal.fix = Some(
                        "unset XDG_RUNTIME_DIR if it was inherited from another user (su, sudo)"
                            .to_owned(),
                    );
                    Err(refusal)
                }
                Ok(_) => Ok(()),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
                Err(e) => Err(self.io(base, "inspected", &e)),
            }
        }

        fn check_shape(&self) -> Result<(), Refusal> {
            let dir = &self.candidate.path;
            if !dir.is_absolute() {
                return Err(self.refuse(dir, RefusalKind::PathShape, "is not an absolute path"));
            }
            if dir.components().any(|c| matches!(c, Component::ParentDir)) {
                return Err(self.refuse(dir, RefusalKind::PathShape, "contains a '..' segment"));
            }
            let socket = dir.join(LONGEST_SOCKET_NAME);
            let len = socket.as_os_str().as_bytes().len();
            if len > SOCKET_PATH_LIMIT {
                return Err(self.refuse(
                    dir,
                    RefusalKind::TooLong,
                    format!(
                        "is too long for a unix socket ({len} bytes with the socket name, \
                         limit {SOCKET_PATH_LIMIT})"
                    ),
                ));
            }
            Ok(())
        }

        /// The directory exists (as far as `lstat` can tell): check it.
        fn check_leaf(&self, meta: &Metadata, mode: VetMode) -> Result<(), Refusal> {
            let dir = &self.candidate.path;
            if meta.file_type().is_symlink() {
                let mut refusal = self.refuse_meta(
                    dir,
                    meta,
                    RefusalKind::Symlink,
                    "is a symlink; craft does not follow it",
                );
                refusal.fix = Some(format!(
                    "delete it with rm (not rm -r) {}",
                    display_path(dir)
                ));
                return Err(refusal);
            }
            if !meta.is_dir() {
                let mut refusal =
                    self.refuse_meta(dir, meta, RefusalKind::NotDirectory, "is not a directory");
                refusal.fix = Some("remove it".to_owned());
                return Err(refusal);
            }
            if meta.uid() != self.identity.uid {
                return Err(self.refuse_meta(
                    dir,
                    meta,
                    RefusalKind::ForeignOwner,
                    "is owned by another user",
                ));
            }
            let bits = meta.mode() & 0o777;
            if bits & 0o077 != 0 && self.candidate.source.is_explicit() {
                let mut refusal = self.refuse_meta(
                    dir,
                    meta,
                    RefusalKind::InsecureMode,
                    "is not private; the runtime directory must be mode 0700 so no other user \
                     or group can reach or replace the socket",
                );
                refusal.fix = Some(format!("run chmod 700 {}", display_path(dir)));
                return Err(refusal);
            }
            if mode == VetMode::Establish && bits != 0o700 {
                self.tighten(dir, meta)?;
            }
            Ok(())
        }

        /// Sets mode `0700` through a descriptor opened without following
        /// links, after checking that the descriptor is the directory that
        /// was just examined and that it is ours. Never called for a
        /// directory another user owns.
        fn tighten(&self, dir: &Path, seen: &Metadata) -> Result<(), Refusal> {
            let handle = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(nix::libc::O_DIRECTORY | nix::libc::O_NOFOLLOW)
                .open(dir)
                .map_err(|e| self.io(dir, "opened", &e))?;
            let meta = handle
                .metadata()
                .map_err(|e| self.io(dir, "inspected", &e))?;
            if !meta.is_dir()
                || meta.uid() != self.identity.uid
                || meta.dev() != seen.dev()
                || meta.ino() != seen.ino()
            {
                return Err(self.refuse_meta(
                    dir,
                    &meta,
                    RefusalKind::Raced,
                    "was replaced while it was being checked",
                ));
            }
            handle
                .set_permissions(std::fs::Permissions::from_mode(0o700))
                .map_err(|e| self.io(dir, "restricted to mode 0700", &e))
        }

        /// Creates every missing level below `existing` down to the
        /// directory, each with mode `0700`, never trusting a level that
        /// appears meanwhile.
        fn create(&self, existing: &Path) -> Result<(), Refusal> {
            let dir = &self.candidate.path;
            let mut missing: Vec<&Path> = dir
                .ancestors()
                .take_while(|level| *level != existing)
                .collect();
            missing.reverse();
            for level in missing {
                let created = match std::fs::DirBuilder::new().mode(0o700).create(level) {
                    Ok(()) => true,
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => false,
                    Err(e) => return Err(self.io(level, "created", &e)),
                };
                // Create, then verify: whatever is at `level` now must be a
                // real directory of ours, whoever made it.
                let meta = std::fs::symlink_metadata(level)
                    .map_err(|e| self.io(level, "inspected", &e))?;
                if !meta.file_type().is_dir() || meta.uid() != self.identity.uid {
                    return Err(self.refuse_meta(
                        level,
                        &meta,
                        RefusalKind::Raced,
                        "appeared while being created and is not our directory",
                    ));
                }
                // `mkdir` applies the umask; a level craft made is 0700
                // whatever the umask (the leaf is tightened by `check_leaf`).
                if created && level != dir.as_path() && meta.mode() & 0o777 != 0o700 {
                    self.tighten(level, &meta)?;
                }
            }
            Ok(())
        }

        fn vet(&self, mode: VetMode) -> Result<(), Refusal> {
            let dir = &self.candidate.path;
            self.check_shape()?;
            if self.candidate.source == RuntimeDirSource::XdgRuntimeDir {
                self.check_xdg_base()?;
            }
            let existing = self.check_ancestors(dir, true)?;
            let meta = match std::fs::symlink_metadata(dir) {
                Ok(meta) => Some(meta),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(self.io(dir, "inspected", &e)),
            };
            match (meta, mode) {
                (Some(meta), _) => self.check_leaf(&meta, mode),
                (None, VetMode::Probe) => {
                    use nix::unistd::{AccessFlags, access};
                    access(&existing, AccessFlags::W_OK | AccessFlags::X_OK).map_err(|_| {
                        self.refuse(
                            dir,
                            RefusalKind::NotCreatable,
                            format!(
                                "does not exist and cannot be created: {} is not writable by you",
                                display_path(&existing)
                            ),
                        )
                    })
                }
                (None, VetMode::Establish) => {
                    self.create(&existing)?;
                    let meta = std::fs::symlink_metadata(dir)
                        .map_err(|e| self.io(dir, "inspected", &e))?;
                    self.check_leaf(&meta, mode)
                }
            }
        }
    }

    pub(super) fn vet(
        candidate: &RuntimeDirCandidate,
        identity: Identity,
        mode: VetMode,
    ) -> Result<(), Refusal> {
        Vetter {
            candidate,
            identity,
        }
        .vet(mode)
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    use super::*;

    fn me() -> Identity {
        Identity::current()
    }

    /// Somebody else: every file the test creates is "foreign" to this user.
    fn stranger() -> Identity {
        let me = me();
        Identity {
            uid: me.uid.wrapping_add(4242),
            gid: me.gid.wrapping_add(4242),
        }
    }

    fn chmod(path: &Path, mode: u32) {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode_of(path: &Path) -> u32 {
        std::fs::symlink_metadata(path).unwrap().mode() & 0o7777
    }

    /// A private root whose ancestors are acceptable whatever the umask.
    fn root() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        chmod(tmp.path(), 0o700);
        tmp
    }

    fn auto(path: &Path) -> RuntimeDirCandidate {
        RuntimeDirCandidate::new(RuntimeDirSource::TempDir, path)
    }

    fn explicit(path: &Path) -> RuntimeDirCandidate {
        RuntimeDirCandidate::new(RuntimeDirSource::Env, path)
    }

    #[test]
    fn establish_creates_every_missing_level_private() {
        let tmp = root();
        let dir = tmp.path().join("a").join("b").join("run");
        vet(&auto(&dir), me(), VetMode::Establish).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
        assert_eq!(mode_of(&tmp.path().join("a")), 0o700);
        assert_eq!(mode_of(&tmp.path().join("a").join("b")), 0o700);
        // Idempotent.
        vet(&auto(&dir), me(), VetMode::Establish).unwrap();
    }

    #[test]
    fn probe_changes_nothing_and_predicts_establish() {
        let tmp = root();
        let dir = tmp.path().join("missing-parent").join("run");
        vet(&auto(&dir), me(), VetMode::Probe).unwrap();
        assert!(!dir.exists() && !tmp.path().join("missing-parent").exists());

        // A parent we cannot write: both modes refuse.
        let locked = tmp.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        chmod(&locked, 0o500);
        if me().uid != 0 {
            let dir = locked.join("run");
            let probe = vet(&auto(&dir), me(), VetMode::Probe).unwrap_err();
            assert_eq!(probe.kind, RefusalKind::NotCreatable);
            let establish = vet(&auto(&dir), me(), VetMode::Establish).unwrap_err();
            assert_eq!(establish.kind, RefusalKind::Io);
            assert!(!dir.exists());
        }
        chmod(&locked, 0o700);
    }

    #[test]
    fn a_wide_mode_is_tightened_for_automatic_and_refused_for_explicit() {
        let tmp = root();
        let dir = tmp.path().join("run");
        std::fs::create_dir(&dir).unwrap();
        chmod(&dir, 0o775);

        // Probe never changes it.
        vet(&auto(&dir), me(), VetMode::Probe).unwrap();
        assert_eq!(mode_of(&dir), 0o775);

        let refusal = vet(&explicit(&dir), me(), VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::InsecureMode);
        assert_eq!(mode_of(&dir), 0o775, "an explicit directory is not changed");
        let text = refusal.to_string();
        assert!(text.contains("mode 0775"), "{text}");
        assert!(text.contains("chmod 700"), "{text}");
        assert!(
            text.contains("CRAFT_RUNTIME_DIR / XDG_RUNTIME_DIR"),
            "{text}"
        );

        vet(&auto(&dir), me(), VetMode::Establish).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
    }

    /// The `/tmp/craft-<uid>` attack: another user pre-created our per-uid
    /// directory inside a root-owned sticky directory. Seen from an injected
    /// "other" identity, a directory the test just made in the system
    /// temporary directory is exactly that.
    #[test]
    fn a_directory_pre_created_by_another_user_is_refused_and_never_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("craft-4242");
        std::fs::create_dir(&dir).unwrap();
        chmod(tmp.path(), 0o1777);
        chmod(&dir, 0o755);
        let meta = std::fs::metadata(&dir).unwrap();
        let root_owned_above = tmp
            .path()
            .ancestors()
            .skip(1)
            .all(|a| std::fs::metadata(a).is_ok_and(|m| m.uid() == 0));

        for mode in [VetMode::Probe, VetMode::Establish] {
            // The parent is sticky and world-writable like /tmp, but owned by
            // the real user: only its owner is wrong for the stranger.
            let refusal = vet(&auto(tmp.path()), stranger(), mode).unwrap_err();
            if root_owned_above {
                assert_eq!(refusal.kind, RefusalKind::ForeignOwner, "{mode:?}");
                assert_eq!(refusal.component, tmp.path());
                let text = refusal.to_string();
                assert!(
                    text.contains(&format!(
                        "is owned by another user (owner {}:{}, mode 1777)",
                        meta.uid(),
                        meta.gid()
                    )),
                    "{text}"
                );
                assert!(text.contains("use a private directory you own"), "{text}");
            } else {
                assert!(matches!(
                    refusal.kind,
                    RefusalKind::ForeignOwner | RefusalKind::AncestorOwner
                ));
            }
            // One level down the ancestor is the foreign one.
            let refusal = vet(&auto(&dir), stranger(), mode).unwrap_err();
            assert_eq!(refusal.kind, RefusalKind::AncestorOwner, "{mode:?}");
        }
        assert_eq!(
            mode_of(&dir),
            0o755,
            "never chmod somebody else's directory"
        );
        assert_eq!(mode_of(tmp.path()), 0o1777);
    }

    #[test]
    fn a_symlink_is_never_followed() {
        let tmp = root();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        chmod(&real, 0o755);
        let link = tmp.path().join("run");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        for mode in [VetMode::Probe, VetMode::Establish] {
            let refusal = vet(&auto(&link), me(), mode).unwrap_err();
            assert_eq!(refusal.kind, RefusalKind::Symlink);
            assert!(refusal.to_string().contains("rm (not rm -r)"));
        }
        assert_eq!(mode_of(&real), 0o755, "the target was not tightened");

        // A dangling link is refused too, and nothing is created through it.
        let dangling = tmp.path().join("dangling");
        std::os::unix::fs::symlink(tmp.path().join("nowhere"), &dangling).unwrap();
        let refusal = vet(&auto(&dangling), me(), VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::Symlink);
        assert!(!tmp.path().join("nowhere").exists());
    }

    #[test]
    fn a_file_in_the_way_is_refused() {
        let tmp = root();
        let file = tmp.path().join("run");
        std::fs::write(&file, b"keep").unwrap();
        let refusal = vet(&auto(&file), me(), VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::NotDirectory);
        // As an ancestor as well.
        let below = file.join("craft");
        let refusal = vet(&auto(&below), me(), VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::NotDirectory);
        assert_eq!(refusal.component, file);
        assert_eq!(std::fs::read(&file).unwrap(), b"keep");
    }

    #[test]
    fn ancestors_writable_by_others_need_the_sticky_bit() {
        let tmp = root();
        let open = tmp.path().join("open");
        std::fs::create_dir(&open).unwrap();
        chmod(&open, 0o777);
        let dir = open.join("run");
        let refusal = vet(&auto(&dir), me(), VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::AncestorWritable);
        assert_eq!(refusal.component, open);
        assert!(refusal.to_string().contains("chmod o-w"));
        assert!(!dir.exists());

        chmod(&open, 0o1777);
        vet(&auto(&dir), me(), VetMode::Establish).unwrap();
        assert_eq!(mode_of(&dir), 0o700);
    }

    #[test]
    fn group_writable_ancestors_are_fine_only_for_a_user_private_group() {
        let tmp = root();
        let shared = tmp.path().join("g");
        std::fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o770);
        let dir = shared.join("run");
        let meta = std::fs::metadata(&shared).unwrap();
        let private = Identity {
            uid: meta.uid(),
            gid: meta.uid(),
        };
        let result = vet(&auto(&dir), private, VetMode::Probe);
        if meta.gid() == meta.uid() {
            result.unwrap();
        } else {
            assert_eq!(result.unwrap_err().kind, RefusalKind::AncestorWritable);
        }
        // A user whose own group is not the directory's group: refused.
        let other_group = Identity {
            uid: meta.uid(),
            gid: meta.gid().wrapping_add(1),
        };
        let refusal = vet(&auto(&dir), other_group, VetMode::Probe).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::AncestorWritable);
        assert!(refusal.to_string().contains("group-writable"));
    }

    #[test]
    fn ancestor_symlinks_of_the_user_are_followed_and_their_target_is_checked() {
        let tmp = root();
        let good = tmp.path().join("good");
        std::fs::create_dir(&good).unwrap();
        chmod(&good, 0o700);
        let bad = tmp.path().join("bad");
        std::fs::create_dir(&bad).unwrap();
        chmod(&bad, 0o777);
        let to_good = tmp.path().join("to-good");
        let to_bad = tmp.path().join("to-bad");
        std::os::unix::fs::symlink(&good, &to_good).unwrap();
        std::os::unix::fs::symlink(&bad, &to_bad).unwrap();

        vet(&auto(&to_good.join("run")), me(), VetMode::Establish).unwrap();
        assert_eq!(mode_of(&good.join("run")), 0o700);

        let refusal = vet(&auto(&to_bad.join("run")), me(), VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::AncestorWritable);
        assert!(!bad.join("run").exists());
    }

    #[test]
    fn path_shape_and_length_are_checked_first() {
        let refusal = vet(&explicit(Path::new("relative/run")), me(), VetMode::Probe).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::PathShape);
        let refusal = vet(&explicit(Path::new("/a/../b")), me(), VetMode::Probe).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::PathShape);
        let long = PathBuf::from(format!("/tmp/{}", "x".repeat(120)));
        let refusal = vet(&auto(&long), me(), VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::TooLong);
        assert!(!long.exists());
    }

    #[test]
    fn xdg_base_owned_by_another_user_names_the_base() {
        let tmp = root();
        let base = tmp.path().join("xdg");
        std::fs::create_dir(&base).unwrap();
        chmod(&base, 0o700);
        let candidate =
            RuntimeDirCandidate::new(RuntimeDirSource::XdgRuntimeDir, base.join("craft"));
        // To root (uid 0 owns nothing here unless the test runs as root) the
        // base is foreign.
        let meta = std::fs::metadata(&base).unwrap();
        let other = Identity {
            uid: meta.uid().wrapping_add(1),
            gid: meta.gid(),
        };
        let refusal = vet(&candidate, other, VetMode::Establish).unwrap_err();
        assert_eq!(refusal.kind, RefusalKind::ForeignOwner);
        assert_eq!(refusal.component, base);
        assert!(!base.join("craft").exists());
        let line = refusal.log_line();
        assert!(line.contains("from XDG_RUNTIME_DIR"), "{line}");
        assert!(line.contains("[foreign_owner]"), "{line}");
        vet(&candidate, me(), VetMode::Establish).unwrap();
    }

    #[test]
    fn selection_falls_back_in_order_and_records_refusals() {
        let tmp = root();
        let file = tmp.path().join("xdg-craft");
        std::fs::write(&file, b"").unwrap();
        let second = tmp.path().join("craft-uid");
        let third = tmp.path().join("state").join("run");
        let candidates = [
            RuntimeDirCandidate::new(RuntimeDirSource::XdgRuntimeDir, &file),
            RuntimeDirCandidate::new(RuntimeDirSource::TempDir, &second),
            RuntimeDirCandidate::new(RuntimeDirSource::StateDir, &third),
        ];
        let probe = select(&candidates, me(), VetMode::Probe).unwrap();
        assert!(!second.exists());
        let chosen = select(&candidates, me(), VetMode::Establish).unwrap();
        assert_eq!(chosen.dir, second);
        assert_eq!(chosen.source, RuntimeDirSource::TempDir);
        assert_eq!(chosen.refused.len(), 1);
        assert_eq!(chosen.refused[0].kind, RefusalKind::NotDirectory);
        assert!(!third.exists(), "later candidates are not created");
        // Probe and establish agree, before and after the directory exists.
        assert_eq!(probe.dir, chosen.dir);
        assert_eq!(
            select(&candidates, me(), VetMode::Probe).unwrap().dir,
            second
        );
    }

    #[test]
    fn an_explicit_refusal_stops_the_search() {
        let tmp = root();
        let file = tmp.path().join("explicit");
        std::fs::write(&file, b"").unwrap();
        let fallback = tmp.path().join("fallback");
        let candidates = [explicit(&file), auto(&fallback)];
        let error = select(&candidates, me(), VetMode::Establish).unwrap_err();
        assert!(error.explicit());
        assert_eq!(error.refused.len(), 1);
        assert!(!fallback.exists());
        let text = error.to_string();
        assert!(text.contains("given by CRAFT_RUNTIME_DIR"), "{text}");
        assert!(text.contains("no other location is tried"), "{text}");
    }

    #[test]
    fn all_refused_lists_every_refusal_and_the_advice() {
        let tmp = root();
        let a = tmp.path().join("a");
        let b = tmp.path().join("b");
        std::fs::write(&a, b"").unwrap();
        std::fs::write(&b, b"").unwrap();
        let error = select(&[auto(&a), auto(&b)], me(), VetMode::Establish).unwrap_err();
        assert!(!error.explicit());
        assert_eq!(error.refused.len(), 2);
        let text = error.to_string();
        assert!(text.starts_with("no usable runtime directory"), "{text}");
        assert!(
            text.contains("Point CRAFT_RUNTIME_DIR or XDG_RUNTIME_DIR"),
            "{text}"
        );
        assert!(text.contains("mkdir -m 700"), "{text}");
        assert!(select(&[], me(), VetMode::Probe).is_err());
    }

    #[test]
    fn a_running_daemon_in_a_later_candidate_is_preferred() {
        let tmp = root();
        let first = tmp.path().join("first");
        let second = tmp.path().join("second");
        let candidates = [auto(&first), auto(&second)];
        // A daemon runs in the second directory (started when the first was
        // not usable).
        vet(&auto(&second), me(), VetMode::Establish).unwrap();
        let lock = std::fs::File::create(second.join(DAEMON_LOCK_NAME)).unwrap();
        lock.lock().unwrap();
        assert!(daemon_lock_held(&second));

        for mode in [VetMode::Probe, VetMode::Establish] {
            let chosen = select(&candidates, me(), mode).unwrap();
            assert_eq!(chosen.dir, second, "{mode:?}");
            assert!(chosen.live_daemon);
            assert_eq!(chosen.preferred.as_deref(), Some(first.as_path()));
        }

        // The daemon is gone: its lock file stays, but the first candidate
        // wins again.
        drop(lock);
        assert!(!daemon_lock_held(&second));
        let chosen = select(&candidates, me(), VetMode::Probe).unwrap();
        assert_eq!(chosen.dir, first);
        assert!(!chosen.live_daemon);
    }

    #[test]
    fn the_lock_probe_never_creates_and_never_follows_links() {
        let tmp = root();
        assert!(!daemon_lock_held(tmp.path()));
        assert!(!tmp.path().join(DAEMON_LOCK_NAME).exists());

        let elsewhere = tmp.path().join("elsewhere");
        let held = std::fs::File::create(&elsewhere).unwrap();
        held.lock().unwrap();
        std::os::unix::fs::symlink(&elsewhere, tmp.path().join(DAEMON_LOCK_NAME)).unwrap();
        assert!(
            !daemon_lock_held(tmp.path()),
            "a symlinked lock path proves nothing"
        );
    }

    /// The reported case: `XDG_RUNTIME_DIR` is another user's private
    /// directory. The warning names it, its owner and mode, the remedies and
    /// the directory used instead, like Claude Code's start-up warning.
    #[test]
    fn a_foreign_xdg_runtime_dir_falls_back_with_a_warning_naming_the_remedy() {
        let tmp = root();
        let xdg = tmp.path().join("xdg");
        std::fs::create_dir(&xdg).unwrap();
        chmod(&xdg, 0o700);
        let meta = std::fs::metadata(&xdg).unwrap();
        let fallback = tmp.path().join("craft-uid");
        let candidates = [
            RuntimeDirCandidate::new(RuntimeDirSource::XdgRuntimeDir, xdg.join("craft")),
            auto(&fallback),
        ];
        // To a user who is not the owner, `xdg` is someone else's.
        let other = Identity {
            uid: meta.uid().wrapping_add(1),
            gid: meta.gid(),
        };
        // The fallback lives in a directory the test user owns, which the
        // injected user may not use either: give it its own candidate list.
        let chosen = select(&candidates, me(), VetMode::Probe).unwrap();
        assert!(chosen.warnings().is_empty(), "the owner uses the first one");
        let error = select(&candidates, other, VetMode::Probe).unwrap_err();
        assert_eq!(error.refused[0].kind, RefusalKind::ForeignOwner);
        assert_eq!(error.refused[0].component, xdg);

        let selection = RuntimeDirSelection {
            dir: fallback.clone(),
            source: RuntimeDirSource::TempDir,
            refused: vec![error.refused[0].clone()],
            live_daemon: false,
            preferred: None,
        };
        let warnings = selection.warnings();
        assert_eq!(warnings.len(), 1);
        let line = &warnings[0];
        for part in [
            "(from XDG_RUNTIME_DIR) refused:",
            &format!(
                "is owned by another user (owner {}:{}, mode 0700)",
                meta.uid(),
                meta.gid()
            ),
            "unset XDG_RUNTIME_DIR if it was inherited from another user",
            "use a private directory you own (CRAFT_RUNTIME_DIR / XDG_RUNTIME_DIR)",
            "(the per-user temporary directory) instead",
        ] {
            assert!(line.contains(part), "missing {part:?} in {line}");
        }
        assert!(!xdg.join("craft").exists(), "nothing was created");
    }

    #[test]
    fn hostile_path_characters_are_not_echoed() {
        let shown = display_path(Path::new("/tmp/a\u{1b}[31m\nb"));
        assert_eq!(shown, "'/tmp/a??31m?b'");
    }
}
