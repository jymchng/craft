//! Session scratch directories on this host (ADR 0030): creation, admission
//! to the local executor, removal and the orphan sweep.
//!
//! [`ScratchStore`] is the only code that creates or deletes anything under
//! the scratch root (`<state_dir>/scratch`). The rules it keeps:
//!
//! * a session's directory is `<root>/<session-id>`, a **real directory**
//!   with mode `0700`; something else at that path (a file, a symlink) is
//!   never used, followed or replaced;
//! * a directory is created only for a session id, never for a path a client
//!   or the model supplied;
//! * removal addresses one direct child of the root by its session id and
//!   never follows a symlink, so nothing outside the root can be deleted;
//! * the sweep removes a directory only when its session is known to be gone
//!   or archived **and** nothing in it changed for the retention period. A
//!   session that cannot be looked up is left alone.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use async_trait::async_trait;
use craft_application::ports::{PortError, PortResult, ScratchSpace, SessionRepo};
use craft_domain::ids::SessionId;
use craft_tools::ScratchDirs;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::executors::WorkspaceExecutor;

/// The scratch directories of this host.
#[derive(Debug, Clone)]
pub struct ScratchStore {
    dirs: ScratchDirs,
    executor: Arc<WorkspaceExecutor>,
}

/// What became of one direct child of the scratch root during a sweep.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Verdict {
    /// The session is live, or the directory changed recently.
    Keep,
    /// The session is gone or archived and the directory is stale.
    Remove,
}

/// Result of one sweep.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SweepReport {
    /// Sessions whose directory was removed.
    pub removed: Vec<SessionId>,
    /// Directories kept (live session, or changed within the retention).
    pub kept: usize,
    /// Entries left alone because they are not session directories, or
    /// because their session could not be looked up.
    pub skipped: usize,
    /// Kept directories larger than the warning threshold, with their size.
    pub oversized: Vec<(SessionId, u64)>,
}

/// Tunables of the sweep (`[scratch]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SweepConfig {
    /// A directory of a missing or archived session is removed once nothing
    /// in it was modified for this long.
    pub retention: Duration,
    /// Period between sweeps.
    pub interval: Duration,
    /// Size above which a kept directory is reported (0: never).
    pub warn_bytes: u64,
}

impl SweepConfig {
    /// The sweep settings of `config`.
    #[must_use]
    pub fn from_config(config: &craft_config::ScratchConfig) -> Self {
        Self {
            retention: Duration::from_secs(u64::from(config.orphan_retention_hours) * 3600),
            interval: Duration::from_secs(config.sweep_interval_seconds.max(1)),
            warn_bytes: config.warn_bytes,
        }
    }
}

fn io_error(what: &str, path: &Path, e: &std::io::Error) -> std::io::Error {
    std::io::Error::new(e.kind(), format!("{what} `{}`: {e}", path.display()))
}

/// Create `path` as an owner-only directory, or re-assert the mode of an
/// existing real directory. Anything else at `path` is an error.
fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.is_dir() => {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if meta.permissions().mode() & 0o777 != 0o700 {
                    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))
                        .map_err(|e| io_error("cannot restrict", path, &e))?;
                }
            }
            Ok(())
        }
        Ok(_) => Err(std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            format!("`{}` exists and is not a directory", path.display()),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            let mut builder = std::fs::DirBuilder::new();
            builder.recursive(true);
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder
                .create(path)
                .map_err(|e| io_error("cannot create", path, &e))
        }
        Err(e) => Err(io_error("cannot inspect", path, &e)),
    }
}

/// Whether a session lookup (`Ok(archived)`) says the session's directory
/// has no owner any more: the session does not exist, or it is archived.
/// `None` when the lookup failed: unknown is not gone, so nothing is ever
/// deleted on a failed lookup.
fn is_orphan(lookup: &PortResult<bool>) -> Option<bool> {
    match lookup {
        Ok(archived) => Some(*archived),
        Err(PortError::NotFound { .. }) => Some(true),
        Err(_) => None,
    }
}

/// Size in bytes and newest modification time of everything under `dir`
/// (the directory itself included). Symlinks are counted, never followed.
fn measure(dir: &Path) -> std::io::Result<(u64, SystemTime)> {
    let meta = std::fs::symlink_metadata(dir)?;
    let mut newest = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
    let mut bytes = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let entries = match std::fs::read_dir(&current) {
            Ok(e) => e,
            // Raced with a removal, or unreadable: count what can be seen.
            Err(_) => continue,
        };
        for entry in entries.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if let Ok(m) = meta.modified() {
                newest = newest.max(m);
            }
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                bytes = bytes.saturating_add(meta.len());
            }
        }
    }
    Ok((bytes, newest))
}

impl ScratchStore {
    /// Scratch directories laid out by `dirs`, served to tools by `executor`.
    #[must_use]
    pub fn new(dirs: ScratchDirs, executor: Arc<WorkspaceExecutor>) -> Self {
        Self { dirs, executor }
    }

    /// The layout.
    #[must_use]
    pub fn dirs(&self) -> &ScratchDirs {
        &self.dirs
    }

    /// Make sure `session`'s directory exists (mode `0700`) and the executor
    /// serves it. Idempotent; called before every turn of the session.
    ///
    /// # Errors
    ///
    /// The directory cannot be created, something that is not a directory is
    /// in its place, or the executor refuses it.
    pub fn ensure(&self, session: SessionId) -> std::io::Result<PathBuf> {
        ensure_private_dir(self.dirs.root())?;
        let dir = self.dirs.session_dir(session);
        ensure_private_dir(&dir)?;
        self.executor
            .add_root(&dir)
            .map_err(|e| std::io::Error::other(format!("the executor refused it: {e}")))?;
        Ok(dir)
    }

    /// Remove `session`'s directory. `Ok(false)` when there was none.
    ///
    /// # Errors
    ///
    /// The entry exists and cannot be removed.
    pub fn remove_blocking(&self, session: SessionId) -> std::io::Result<bool> {
        let dir = self.dirs.session_dir(session);
        // The parent is the scratch root by construction; the name is a
        // session id, so it has no separator and no `..`.
        debug_assert_eq!(dir.parent(), Some(self.dirs.root()));
        self.executor.remove_root(&dir);
        match std::fs::symlink_metadata(&dir) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(io_error("cannot inspect", &dir, &e)),
            // `remove_dir_all` removes links inside without following them.
            Ok(meta) if meta.is_dir() => std::fs::remove_dir_all(&dir)
                .map(|()| true)
                .map_err(|e| io_error("cannot remove", &dir, &e)),
            // A file or a symlink where the directory should be: remove the
            // entry itself, never its target.
            Ok(_) => std::fs::remove_file(&dir)
                .map(|()| true)
                .map_err(|e| io_error("cannot remove", &dir, &e)),
        }
    }

    async fn verdict(
        sessions: &dyn SessionRepo,
        session: SessionId,
        newest: SystemTime,
        retention: Duration,
        now: SystemTime,
    ) -> Option<Verdict> {
        let lookup = sessions.get(&session).await.map(|s| s.value.is_archived());
        let orphan = is_orphan(&lookup)?;
        let stale = now.duration_since(newest).is_ok_and(|age| age >= retention);
        Some(if orphan && stale {
            Verdict::Remove
        } else {
            Verdict::Keep
        })
    }

    /// One sweep at `now`: remove the stale directories of sessions that no
    /// longer exist or are archived, and measure the rest.
    pub async fn sweep(
        &self,
        sessions: &dyn SessionRepo,
        config: SweepConfig,
        now: SystemTime,
    ) -> SweepReport {
        let mut report = SweepReport::default();
        let root = self.dirs.root().to_path_buf();
        let listed = tokio::task::spawn_blocking(move || {
            let mut out: Vec<(String, bool)> = Vec::new();
            if let Ok(entries) = std::fs::read_dir(&root) {
                for entry in entries.flatten() {
                    let is_dir = std::fs::symlink_metadata(entry.path()).is_ok_and(|m| m.is_dir());
                    out.push((entry.file_name().to_string_lossy().into_owned(), is_dir));
                }
            }
            out
        })
        .await
        .unwrap_or_default();

        for (name, is_dir) in listed {
            let Some(session) = ScratchDirs::session_of(&name).filter(|_| is_dir) else {
                // Not ours to judge: an operator's file, a symlink, a name
                // that is not a session id.
                tracing::debug!(component = "scratch", entry = %name, "left alone by the sweep");
                report.skipped += 1;
                continue;
            };
            let dir = self.dirs.session_dir(session);
            let measured = tokio::task::spawn_blocking(move || measure(&dir)).await;
            let Ok(Ok((bytes, newest))) = measured else {
                report.skipped += 1;
                continue;
            };
            match Self::verdict(sessions, session, newest, config.retention, now).await {
                None => report.skipped += 1,
                Some(Verdict::Keep) => {
                    report.kept += 1;
                    if config.warn_bytes > 0 && bytes > config.warn_bytes {
                        report.oversized.push((session, bytes));
                    }
                }
                Some(Verdict::Remove) => {
                    let store = self.clone();
                    let removed =
                        tokio::task::spawn_blocking(move || store.remove_blocking(session)).await;
                    match removed {
                        Ok(Ok(_)) => report.removed.push(session),
                        Ok(Err(e)) => {
                            tracing::warn!(component = "scratch", session_id = %session, error = %e, "could not remove an orphaned scratch directory");
                            report.skipped += 1;
                        }
                        Err(_) => report.skipped += 1,
                    }
                }
            }
        }
        report
    }

    /// Run [`sweep`](Self::sweep) now and then every `config.interval`, until
    /// the returned handle is shut down or dropped.
    #[must_use]
    pub fn start_sweeper(
        &self,
        sessions: Arc<dyn SessionRepo>,
        config: SweepConfig,
    ) -> ScratchSweeperHandle {
        let cancel = CancellationToken::new();
        let mut tasks = JoinSet::new();
        let store = self.clone();
        let stop = cancel.clone();
        tasks.spawn(async move {
            loop {
                let report = tokio::select! {
                    () = stop.cancelled() => return,
                    r = store.sweep(sessions.as_ref(), config, SystemTime::now()) => r,
                };
                if !report.removed.is_empty() {
                    tracing::info!(
                        component = "scratch",
                        removed = report.removed.len(),
                        kept = report.kept,
                        "removed orphaned scratch directories"
                    );
                }
                for (session, bytes) in &report.oversized {
                    tracing::warn!(
                        component = "scratch",
                        session_id = %session,
                        bytes,
                        limit = config.warn_bytes,
                        "a session scratch directory is larger than scratch.warn_bytes"
                    );
                }
                tokio::select! {
                    () = stop.cancelled() => return,
                    () = tokio::time::sleep(config.interval) => {}
                }
            }
        });
        ScratchSweeperHandle { cancel, tasks }
    }
}

#[async_trait]
impl ScratchSpace for ScratchStore {
    fn session_dir(&self, session: &SessionId) -> Option<PathBuf> {
        Some(self.dirs.session_dir(*session))
    }

    async fn remove(&self, session: &SessionId) -> PortResult<bool> {
        let store = self.clone();
        let session = *session;
        tokio::task::spawn_blocking(move || store.remove_blocking(session))
            .await
            .map_err(|e| PortError::Other(format!("scratch removal task failed: {e}")))?
            .map_err(|e| PortError::Unavailable(e.to_string()))
    }
}

/// Owner of the sweep task. Dropping it cancels and aborts the task.
#[derive(Debug)]
pub struct ScratchSweeperHandle {
    cancel: CancellationToken,
    tasks: JoinSet<()>,
}

impl ScratchSweeperHandle {
    /// Signal shutdown and wait up to `deadline`. `true` for a graceful stop.
    pub async fn shutdown(mut self, deadline: Duration) -> bool {
        self.cancel.cancel();
        let drained = tokio::time::timeout(deadline, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await
        .is_ok();
        if !drained {
            self.tasks.abort_all();
            while self.tasks.join_next().await.is_some() {}
        }
        drained
    }
}

impl Drop for ScratchSweeperHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tasks.abort_all();
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use craft_config::ExecutionConfig;
    use craft_domain::ids::ExecutorId;
    use craft_execution::{ExecContext, FileSystem};
    use craft_observability::Redactor;

    struct Fixture {
        tmp: tempfile::TempDir,
        store: ScratchStore,
        executor: Arc<WorkspaceExecutor>,
    }

    fn fixture() -> Fixture {
        let tmp = tempfile::tempdir().unwrap();
        let managed = tmp.path().join("managed");
        std::fs::create_dir(&managed).unwrap();
        let executor = Arc::new(
            WorkspaceExecutor::new(
                ExecutorId::new(),
                ExecutionConfig::default(),
                Arc::new(Redactor::new().unwrap()),
                &managed,
            )
            .unwrap(),
        );
        let store = ScratchStore::new(
            ScratchDirs::new(tmp.path().join("state/scratch")),
            Arc::clone(&executor),
        );
        Fixture {
            tmp,
            store,
            executor,
        }
    }

    #[cfg(unix)]
    fn mode(path: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    #[tokio::test]
    async fn ensure_creates_a_private_directory_and_admits_it() {
        let f = fixture();
        let session = SessionId::new();
        let ctx = ExecContext::new();
        let expected = f.store.dirs().session_dir(session);
        // Before: the executor does not serve the path.
        assert!(
            f.executor
                .write_file(&expected.join("a.txt"), b"x", Default::default(), &ctx)
                .await
                .is_err()
        );

        let dir = f.store.ensure(session).unwrap();
        assert_eq!(dir, expected);
        assert!(dir.is_dir());
        #[cfg(unix)]
        {
            assert_eq!(mode(&dir), 0o700);
            assert_eq!(mode(f.store.dirs().root()), 0o700);
        }
        f.executor
            .write_file(&dir.join("a.txt"), b"x", Default::default(), &ctx)
            .await
            .unwrap();
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"x");

        // Idempotent, and the content survives.
        assert_eq!(f.store.ensure(session).unwrap(), dir);
        assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"x");
        assert_eq!(f.store.session_dir(&session), Some(dir));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn ensure_restores_the_mode_and_refuses_a_planted_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let f = fixture();
        let session = SessionId::new();
        let dir = f.store.ensure(session).unwrap();
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        f.store.ensure(session).unwrap();
        assert_eq!(mode(&dir), 0o700);

        // Something planted a link where another session's directory goes.
        let outside = f.tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let victim = SessionId::new();
        std::os::unix::fs::symlink(&outside, f.store.dirs().session_dir(victim)).unwrap();
        assert!(f.store.ensure(victim).is_err());
        // A plain file in the way is refused too.
        let blocked = SessionId::new();
        std::fs::write(f.store.dirs().session_dir(blocked), b"x").unwrap();
        assert!(f.store.ensure(blocked).is_err());
    }

    #[tokio::test]
    async fn a_new_store_over_the_same_root_finds_the_directory_again() {
        // A daemon restart: new executor, new store, same state directory.
        let f = fixture();
        let session = SessionId::new();
        let dir = f.store.ensure(session).unwrap();
        std::fs::write(dir.join("notes.txt"), b"kept").unwrap();

        let managed = f.tmp.path().join("managed");
        let executor = Arc::new(
            WorkspaceExecutor::new(
                ExecutorId::new(),
                ExecutionConfig::default(),
                Arc::new(Redactor::new().unwrap()),
                &managed,
            )
            .unwrap(),
        );
        let restarted = ScratchStore::new(f.store.dirs().clone(), Arc::clone(&executor));
        let ctx = ExecContext::new();
        // Not served until the session's next turn is admitted.
        assert!(
            executor
                .read_file(&dir.join("notes.txt"), None, &ctx)
                .await
                .is_err()
        );
        assert_eq!(restarted.ensure(session).unwrap(), dir);
        assert_eq!(
            executor
                .read_file(&dir.join("notes.txt"), None, &ctx)
                .await
                .unwrap(),
            b"kept"
        );
    }

    #[tokio::test]
    async fn remove_deletes_only_the_sessions_directory() {
        let f = fixture();
        let (a, b) = (SessionId::new(), SessionId::new());
        let dir_a = f.store.ensure(a).unwrap();
        let dir_b = f.store.ensure(b).unwrap();
        std::fs::create_dir_all(dir_a.join("deep/er")).unwrap();
        std::fs::write(dir_a.join("deep/er/x"), b"x").unwrap();
        std::fs::write(dir_b.join("y"), b"y").unwrap();

        assert!(f.store.remove(&a).await.unwrap());
        assert!(!dir_a.exists());
        assert!(dir_b.join("y").exists());
        assert!(f.store.dirs().root().is_dir());
        // The executor stopped serving it.
        assert!(
            f.executor
                .write_file(
                    &dir_a.join("z"),
                    b"z",
                    Default::default(),
                    &ExecContext::new()
                )
                .await
                .is_err()
        );
        // Nothing left: not an error.
        assert!(!f.store.remove(&a).await.unwrap());
        assert!(!f.store.remove(&SessionId::new()).await.unwrap());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn remove_never_follows_symlinks_out_of_the_root() {
        use std::os::unix::fs::symlink;
        let f = fixture();
        let outside = f.tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep.txt"), b"keep").unwrap();

        // A link inside a session directory.
        let a = SessionId::new();
        let dir = f.store.ensure(a).unwrap();
        symlink(&outside, dir.join("link")).unwrap();
        assert!(f.store.remove(&a).await.unwrap());
        assert!(outside.join("keep.txt").exists());

        // A link in place of a session directory: the link goes, the target
        // stays.
        let b = SessionId::new();
        symlink(&outside, f.store.dirs().session_dir(b)).unwrap();
        assert!(f.store.remove(&b).await.unwrap());
        assert!(std::fs::symlink_metadata(f.store.dirs().session_dir(b)).is_err());
        assert!(outside.join("keep.txt").exists());
    }

    #[test]
    fn measure_counts_bytes_and_ignores_link_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("d");
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("sub/b"), vec![0u8; 50]).unwrap();
        let big = tmp.path().join("big");
        std::fs::write(&big, vec![0u8; 10_000]).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&big, dir.join("link")).unwrap();
        let (bytes, newest) = measure(&dir).unwrap();
        assert!((150..1000).contains(&bytes), "{bytes}");
        assert!(newest > SystemTime::UNIX_EPOCH);
    }

    #[test]
    fn sweep_config_follows_the_configuration() {
        let c = SweepConfig::from_config(&craft_config::ScratchConfig::default());
        assert_eq!(c.retention, Duration::from_secs(168 * 3600));
        assert_eq!(c.interval, Duration::from_secs(3600));
        assert_eq!(c.warn_bytes, 1024 * 1024 * 1024);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod sweep_tests {
    use super::*;
    use craft_application::memory::MemoryStore;
    use craft_config::ExecutionConfig;
    use craft_domain::entities::{ExecutionMode, NewSession, Session, SessionConfig};
    use craft_domain::ids::{ExecutorId, ProjectId, UserId, WorkspaceId};
    use craft_observability::Redactor;

    const DAY: Duration = Duration::from_secs(24 * 3600);

    fn config(retention: Duration) -> SweepConfig {
        SweepConfig {
            retention,
            interval: Duration::from_secs(3600),
            warn_bytes: 0,
        }
    }

    fn store(tmp: &tempfile::TempDir) -> ScratchStore {
        let managed = tmp.path().join("managed");
        std::fs::create_dir(&managed).unwrap();
        let executor = Arc::new(
            WorkspaceExecutor::new(
                ExecutorId::new(),
                ExecutionConfig::default(),
                Arc::new(Redactor::new().unwrap()),
                &managed,
            )
            .unwrap(),
        );
        ScratchStore::new(ScratchDirs::new(tmp.path().join("scratch")), executor)
    }

    async fn session(sessions: &MemoryStore, archived: bool) -> SessionId {
        let now = chrono::Utc::now();
        let new = Session::new_root(
            ProjectId::new(),
            WorkspaceId::new(),
            UserId::new(),
            NewSession {
                title: None,
                description: String::new(),
                execution_mode: ExecutionMode::default(),
                config: SessionConfig::default(),
                tags: Vec::new(),
            },
            now,
        )
        .unwrap();
        let (stored, _) = SessionRepo::create(sessions, new, Vec::new())
            .await
            .unwrap();
        if archived {
            let mut s = stored.value.clone();
            s.archive(now).unwrap();
            SessionRepo::update(sessions, s, stored.revision, Vec::new())
                .await
                .unwrap();
        }
        stored.value.id
    }

    #[tokio::test]
    async fn stale_directories_of_missing_and_archived_sessions_are_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = store(&tmp);
        let sessions = MemoryStore::new();
        let live = session(&sessions, false).await;
        let archived = session(&sessions, true).await;
        let gone = SessionId::new();
        for s in [live, archived, gone] {
            let dir = scratch.ensure(s).unwrap();
            std::fs::write(dir.join("f"), b"x").unwrap();
        }

        // Fresh directories are never touched, whatever their session.
        let now = SystemTime::now();
        let report = scratch.sweep(&sessions, config(7 * DAY), now).await;
        assert!(report.removed.is_empty(), "{report:?}");
        assert_eq!(report.kept, 3);

        // Eight days later nothing has been modified.
        let later = now + 8 * DAY;
        let report = scratch.sweep(&sessions, config(7 * DAY), later).await;
        let mut removed = report.removed.clone();
        removed.sort();
        let mut expected = vec![archived, gone];
        expected.sort();
        assert_eq!(removed, expected);
        assert_eq!(report.kept, 1);
        assert!(scratch.dirs().session_dir(live).join("f").exists());
        assert!(!scratch.dirs().session_dir(archived).exists());
        assert!(!scratch.dirs().session_dir(gone).exists());
        assert!(scratch.dirs().root().is_dir());

        // Idempotent.
        let report = scratch.sweep(&sessions, config(7 * DAY), later).await;
        assert!(report.removed.is_empty());
        assert_eq!(report.kept, 1);
    }

    #[tokio::test]
    async fn the_retention_boundary_is_respected() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = store(&tmp);
        let sessions = MemoryStore::new();
        let gone = SessionId::new();
        scratch.ensure(gone).unwrap();
        let now = SystemTime::now();
        // Just under the retention: kept. A clock that went backwards: kept.
        for at in [now + 7 * DAY - Duration::from_secs(3600), now - DAY] {
            let report = scratch.sweep(&sessions, config(7 * DAY), at).await;
            assert!(report.removed.is_empty(), "{report:?}");
        }
        let report = scratch
            .sweep(&sessions, config(7 * DAY), now + 7 * DAY + DAY)
            .await;
        assert_eq!(report.removed, vec![gone]);
    }

    #[test]
    fn a_failing_session_lookup_never_makes_an_orphan() {
        assert_eq!(is_orphan(&Ok(false)), Some(false));
        assert_eq!(is_orphan(&Ok(true)), Some(true));
        assert_eq!(
            is_orphan(&Err(PortError::not_found("session", SessionId::new()))),
            Some(true)
        );
        for e in [
            PortError::Unavailable("database is locked".to_owned()),
            PortError::Corrupt("row".to_owned()),
            PortError::Other("boom".to_owned()),
        ] {
            assert_eq!(is_orphan(&Err(e)), None);
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn foreign_entries_and_symlinks_are_left_alone() {
        use std::os::unix::fs::symlink;
        let tmp = tempfile::tempdir().unwrap();
        let scratch = store(&tmp);
        let sessions = MemoryStore::new();
        let root = scratch.dirs().root().to_path_buf();
        std::fs::create_dir_all(&root).unwrap();
        let outside = tmp.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("keep"), b"k").unwrap();

        // An operator's directory, a stray file, a session-named file and a
        // session-named symlink that points out of the root.
        std::fs::create_dir(root.join("notes")).unwrap();
        std::fs::write(root.join("README"), b"r").unwrap();
        std::fs::write(root.join(SessionId::new().to_string()), b"f").unwrap();
        let linked = SessionId::new();
        symlink(&outside, root.join(linked.to_string())).unwrap();

        let report = scratch
            .sweep(&sessions, config(DAY), SystemTime::now() + 30 * DAY)
            .await;
        assert!(report.removed.is_empty(), "{report:?}");
        assert_eq!(report.skipped, 4);
        assert!(root.join("notes").is_dir());
        assert!(root.join("README").exists());
        assert!(outside.join("keep").exists());
        assert!(std::fs::symlink_metadata(root.join(linked.to_string())).is_ok());
    }

    #[tokio::test]
    async fn large_directories_are_reported_not_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = store(&tmp);
        let sessions = MemoryStore::new();
        let live = session(&sessions, false).await;
        let dir = scratch.ensure(live).unwrap();
        std::fs::write(dir.join("big"), vec![0u8; 4096]).unwrap();
        let mut cfg = config(DAY);
        cfg.warn_bytes = 1024;
        let report = scratch.sweep(&sessions, cfg, SystemTime::now()).await;
        assert_eq!(report.oversized.len(), 1);
        assert_eq!(report.oversized[0].0, live);
        assert!(report.oversized[0].1 >= 4096);
        assert!(dir.join("big").exists());
        // The warning can be switched off.
        cfg.warn_bytes = 0;
        let report = scratch.sweep(&sessions, cfg, SystemTime::now()).await;
        assert!(report.oversized.is_empty());
    }

    #[tokio::test]
    async fn a_missing_scratch_root_is_an_empty_sweep() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = store(&tmp);
        let report = scratch
            .sweep(&MemoryStore::new(), config(DAY), SystemTime::now())
            .await;
        assert_eq!(report, SweepReport::default());
    }

    #[tokio::test(start_paused = true)]
    async fn the_sweeper_task_runs_at_start_and_stops_on_request() {
        let tmp = tempfile::tempdir().unwrap();
        let scratch = store(&tmp);
        let sessions: Arc<dyn SessionRepo> = Arc::new(MemoryStore::new());
        let handle = scratch.start_sweeper(sessions, config(DAY));
        tokio::time::sleep(Duration::from_secs(2 * 3600)).await;
        assert!(handle.shutdown(Duration::from_secs(5)).await);
    }
}
