//! [`WorktreeManager`]: managed `git worktree` lifecycle.
//!
//! Worktrees live under a configured root with the layout
//! `<root>/<project>/<worktree-id>`. This gives each session (or child
//! session) its own working directory, index and `HEAD` while sharing the
//! object database, so uncommitted changes in one worktree are invisible to
//! the others (PRD AC-020).
//!
//! Concurrency: creation is serialised per target path and per repository
//! inside one manager (async mutexes), and git's own `*.lock` contention
//! between processes is retried with backoff by [`crate::GitClient`].

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use crate::client::{Call, GitClient, argv};
use crate::error::{GitError, GitResult};
use crate::refname::{validate_branch_name, validate_segment};
use crate::repo::GitRepo;
use crate::types::{DestructiveOk, StatusOptions};

/// A set of async mutexes keyed by path.
#[derive(Debug, Default)]
pub(crate) struct KeyedLocks {
    map: Mutex<HashMap<PathBuf, Arc<AsyncMutex<()>>>>,
}

impl KeyedLocks {
    pub(crate) async fn lock(&self, key: &Path) -> OwnedMutexGuard<()> {
        let m = {
            let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
            // Drop entries nobody holds or waits on.
            map.retain(|_, v| Arc::strong_count(v) > 1);
            Arc::clone(map.entry(key.to_path_buf()).or_default())
        };
        m.lock_owned().await
    }
}

/// Which branch a new worktree checks out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BranchSpec {
    /// Create `name` at `start_point` (default `HEAD`) and check it out.
    New {
        /// New branch name.
        name: String,
        /// Starting revision.
        start_point: Option<String>,
    },
    /// Check out an existing local branch (must not be checked out elsewhere).
    Existing(String),
}

/// Request for [`WorktreeManager::create`].
#[derive(Debug, Clone)]
pub struct WorktreeRequest {
    /// Project directory name under the worktrees root (`[A-Za-z0-9._-]`).
    pub project: String,
    /// Worktree id (directory name). Generated when `None`.
    pub id: Option<String>,
    /// Branch to check out.
    pub branch: BranchSpec,
}

/// A worktree created by the manager.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Worktree id (the last path component).
    pub id: String,
    /// Project directory name.
    pub project: String,
    /// Absolute, canonical path.
    pub path: PathBuf,
    /// Checked-out branch.
    pub branch: String,
    /// Commit checked out.
    pub head: Option<String>,
    /// Working tree root of the repository the worktree belongs to.
    pub repository_root: PathBuf,
}

/// One entry of `git worktree list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WorktreeInfo {
    /// Worktree path.
    pub path: PathBuf,
    /// Checked-out commit.
    pub head: Option<String>,
    /// Checked-out branch (short name).
    pub branch: Option<String>,
    /// Bare repository entry.
    pub bare: bool,
    /// Detached HEAD.
    pub detached: bool,
    /// Locked (with the reason, possibly empty).
    pub locked: Option<String>,
    /// Prunable (with the reason).
    pub prunable: Option<String>,
    /// The main worktree (first entry).
    pub is_main: bool,
}

/// A worktree plus its current dirtiness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeDetail {
    /// Registration info.
    pub info: WorktreeInfo,
    /// Number of changed or untracked entries.
    pub dirty_entries: usize,
}

/// How to remove a worktree.
#[derive(Debug, Clone, Copy)]
pub enum RemoveMode<'a> {
    /// Refuse if the worktree is dirty or locked.
    Safe,
    /// Remove regardless of local changes. **Discards uncommitted work.**
    Force(&'a DestructiveOk),
}

/// Parse `git worktree list --porcelain -z`.
///
/// # Errors
/// [`GitError::Parse`] on malformed input.
pub fn parse_worktree_list(raw: &[u8]) -> GitResult<Vec<WorktreeInfo>> {
    let mut out: Vec<WorktreeInfo> = Vec::new();
    let mut cur: Option<WorktreeInfo> = None;
    for tok in raw.split(|b| *b == 0) {
        if tok.is_empty() {
            if let Some(w) = cur.take() {
                out.push(w);
            }
            continue;
        }
        let line = String::from_utf8_lossy(tok);
        let (key, value) = line
            .split_once(' ')
            .map_or((line.as_ref(), ""), |(k, v)| (k, v));
        if key == "worktree" {
            if let Some(w) = cur.take() {
                out.push(w);
            }
            cur = Some(WorktreeInfo {
                path: crate::parse::path_from_bytes(&tok[key.len() + 1..]),
                ..WorktreeInfo::default()
            });
            continue;
        }
        let Some(w) = cur.as_mut() else {
            return Err(GitError::Parse(
                "worktree list: attribute before worktree".into(),
            ));
        };
        match key {
            "HEAD" => w.head = Some(value.to_owned()).filter(|h| !h.chars().all(|c| c == '0')),
            "branch" => {
                w.branch = Some(
                    value
                        .strip_prefix("refs/heads/")
                        .unwrap_or(value)
                        .to_owned(),
                )
            }
            "bare" => w.bare = true,
            "detached" => w.detached = true,
            "locked" => w.locked = Some(value.to_owned()),
            "prunable" => w.prunable = Some(value.to_owned()),
            _ => {}
        }
    }
    if let Some(w) = cur.take() {
        out.push(w);
    }
    if let Some(first) = out.first_mut() {
        first.is_main = true;
    }
    Ok(out)
}

/// Creates, lists, inspects and removes worktrees under a managed root.
#[derive(Debug, Clone)]
pub struct WorktreeManager {
    client: GitClient,
    root: PathBuf,
    locks: Arc<KeyedLocks>,
}

impl WorktreeManager {
    /// Manage worktrees under `root` (created if missing, then canonicalised).
    ///
    /// # Errors
    /// I/O failures.
    pub async fn new(client: GitClient, root: impl AsRef<Path>) -> GitResult<Self> {
        let root = root.as_ref();
        tokio::fs::create_dir_all(root)
            .await
            .map_err(|e| GitError::io(format!("creating worktrees root {}", root.display()), e))?;
        let root = tokio::fs::canonicalize(root)
            .await
            .map_err(|e| GitError::io(format!("resolving worktrees root {}", root.display()), e))?;
        Ok(Self {
            client,
            root,
            locks: Arc::new(KeyedLocks::default()),
        })
    }

    /// The canonical worktrees root.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// The git client in use.
    #[must_use]
    pub fn client(&self) -> &GitClient {
        &self.client
    }

    /// Create the project directory and verify it is a real directory inside the root.
    async fn project_dir(&self, project: &str) -> GitResult<PathBuf> {
        validate_segment(project)?;
        let dir = self.root.join(project);
        match tokio::fs::symlink_metadata(&dir).await {
            Ok(m) if m.file_type().is_symlink() || !m.is_dir() => {
                return Err(GitError::PathEscape { path: dir });
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                tokio::fs::create_dir(&dir)
                    .await
                    .or_else(|e| {
                        if e.kind() == std::io::ErrorKind::AlreadyExists {
                            Ok(())
                        } else {
                            Err(e)
                        }
                    })
                    .map_err(|e| GitError::io(format!("creating {}", dir.display()), e))?;
            }
            Err(e) => return Err(GitError::io(format!("inspecting {}", dir.display()), e)),
        }
        let canon = tokio::fs::canonicalize(&dir)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", dir.display()), e))?;
        if canon.parent() != Some(self.root.as_path()) {
            return Err(GitError::PathEscape { path: dir });
        }
        Ok(canon)
    }

    /// Create a worktree for a new or existing branch.
    ///
    /// # Errors
    /// [`GitError::BranchExists`], [`GitError::BranchCheckedOut`],
    /// [`GitError::WorktreeExists`], [`GitError::InvalidRef`],
    /// [`GitError::PathEscape`], or git failures.
    pub async fn create(&self, repo: &GitRepo, req: &WorktreeRequest) -> GitResult<Worktree> {
        let id = match &req.id {
            Some(id) => {
                validate_segment(id)?;
                id.clone()
            }
            None => generate_id(),
        };
        let branch_name = match &req.branch {
            BranchSpec::New { name, .. } | BranchSpec::Existing(name) => {
                validate_branch_name(name)?;
                name.clone()
            }
        };
        let project_dir = self.project_dir(&req.project).await?;
        let target = project_dir.join(&id);

        let _path_guard = self.locks.lock(&target).await;
        if tokio::fs::symlink_metadata(&target).await.is_ok() {
            return Err(GitError::WorktreeExists { path: target });
        }
        let _repo_guard = self.locks.lock(&repo.info().common_dir).await;

        let target_str = target
            .to_str()
            .ok_or_else(|| GitError::InvalidPath("worktree path is not UTF-8".into()))?
            .to_owned();
        let exists = repo.branch_exists(&branch_name).await?;
        let args = match &req.branch {
            BranchSpec::New { name, start_point } => {
                if exists {
                    return Err(GitError::BranchExists(name.clone()));
                }
                let start = match start_point {
                    Some(s) => repo.rev_parse(s).await?,
                    None => repo
                        .head()
                        .await?
                        .ok_or_else(|| GitError::RevisionNotFound("HEAD (unborn branch)".into()))?,
                };
                argv!(
                    "worktree",
                    "add",
                    "--no-track",
                    "-b",
                    name.as_str(),
                    "--",
                    target_str.as_str(),
                    start.as_str()
                )
            }
            BranchSpec::Existing(name) => {
                if !exists {
                    return Err(GitError::RevisionNotFound(name.clone()));
                }
                argv!("worktree", "add", "--", target_str.as_str(), name.as_str())
            }
        };
        match self
            .client
            .exec_ok(&repo.info().root, args, Call::heavy())
            .await
        {
            Ok(_) => {}
            Err(GitError::CommandFailed { stderr, .. })
                if stderr.contains("already checked out")
                    || stderr.contains("already used by worktree") =>
            {
                return Err(GitError::BranchCheckedOut(branch_name));
            }
            Err(e) => {
                // git removes what it created on failure; drop an empty leftover.
                let _ = tokio::fs::remove_dir(&target).await;
                return Err(e);
            }
        }
        let path = tokio::fs::canonicalize(&target)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", target.display()), e))?;
        let wt_repo = GitRepo::open(&self.client, &path).await?;
        Ok(Worktree {
            id,
            project: req.project.clone(),
            head: wt_repo.head().await?,
            path,
            branch: branch_name,
            repository_root: repo.info().root.clone(),
        })
    }

    /// List all worktrees registered with `repo` (including the main one).
    ///
    /// # Errors
    /// git or parse failures.
    pub async fn list(&self, repo: &GitRepo) -> GitResult<Vec<WorktreeInfo>> {
        let out = self
            .client
            .exec_ok(
                &repo.info().root,
                argv!("worktree", "list", "--porcelain", "-z"),
                Call::light(),
            )
            .await?;
        parse_worktree_list(&out.stdout)
    }

    async fn find(&self, repo: &GitRepo, path: &Path) -> GitResult<(PathBuf, WorktreeInfo)> {
        let canonical = tokio::fs::canonicalize(path)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
        for info in self.list(repo).await? {
            if tokio::fs::canonicalize(&info.path).await.ok().as_deref()
                == Some(canonical.as_path())
            {
                return Ok((canonical, info));
            }
        }
        Err(GitError::UnknownWorktree { path: canonical })
    }

    /// Inspect one worktree, including how many entries are dirty.
    ///
    /// # Errors
    /// [`GitError::UnknownWorktree`] or git failures.
    pub async fn inspect(&self, repo: &GitRepo, path: &Path) -> GitResult<WorktreeDetail> {
        let (canonical, info) = self.find(repo, path).await?;
        let wt = GitRepo::open(&self.client, &canonical).await?;
        let dirty_entries = wt.status(StatusOptions::default()).await?.dirty_count();
        Ok(WorktreeDetail {
            info,
            dirty_entries,
        })
    }

    /// Remove a worktree that lives under this manager's root.
    ///
    /// The branch is **kept**. With [`RemoveMode::Safe`] the call fails with
    /// [`GitError::DirtyWorktree`] if there are uncommitted or untracked
    /// changes and refuses locked worktrees.
    ///
    /// # Errors
    /// [`GitError::PathEscape`] for paths outside the root,
    /// [`GitError::UnknownWorktree`], [`GitError::DirtyWorktree`], or git failures.
    pub async fn remove(&self, repo: &GitRepo, path: &Path, mode: RemoveMode<'_>) -> GitResult<()> {
        let canonical = tokio::fs::canonicalize(path)
            .await
            .map_err(|e| GitError::io(format!("resolving {}", path.display()), e))?;
        if !canonical.starts_with(&self.root) || canonical == self.root {
            return Err(GitError::PathEscape { path: canonical });
        }
        let _guard = self.locks.lock(&canonical).await;
        let (canonical, info) = self.find(repo, &canonical).await?;
        if info.is_main {
            return Err(GitError::PathEscape { path: canonical });
        }
        let mut args = argv!("worktree", "remove");
        match mode {
            RemoveMode::Safe => {
                if info.locked.is_some() {
                    return Err(GitError::command_failed(
                        "worktree remove",
                        None,
                        b"worktree is locked",
                    ));
                }
                let wt = GitRepo::open(&self.client, &canonical).await?;
                let entries = wt.status(StatusOptions::default()).await?.dirty_count();
                if entries > 0 {
                    return Err(GitError::DirtyWorktree {
                        path: canonical,
                        entries,
                    });
                }
            }
            RemoveMode::Force(token) => {
                token.log_use("worktree remove --force");
                args.extend(argv!("--force", "--force"));
            }
        }
        args.push("--".into());
        args.push(
            canonical
                .to_str()
                .ok_or_else(|| GitError::InvalidPath("worktree path is not UTF-8".into()))?
                .to_owned(),
        );
        let _repo_guard = self.locks.lock(&repo.info().common_dir).await;
        self.client
            .exec_ok(&repo.info().root, args, Call::light())
            .await?;
        Ok(())
    }

    /// Prune administrative data of worktrees whose directory is gone.
    ///
    /// # Errors
    /// git failures.
    pub async fn prune(&self, repo: &GitRepo) -> GitResult<()> {
        let _repo_guard = self.locks.lock(&repo.info().common_dir).await;
        self.client
            .exec_ok(&repo.info().root, argv!("worktree", "prune"), Call::light())
            .await?;
        Ok(())
    }
}

fn generate_id() -> String {
    let simple = uuid::Uuid::now_v7().simple().to_string();
    format!("wt-{}", &simple[simple.len() - 12..])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_list() {
        let raw = b"worktree /repo\0HEAD aaaa\0branch refs/heads/main\0\0worktree /wt/one two\0HEAD bbbb\0detached\0locked because\0\0worktree /bare\0bare\0\0";
        let v = parse_worktree_list(raw).unwrap();
        assert_eq!(v.len(), 3);
        assert!(v[0].is_main);
        assert_eq!(v[0].branch.as_deref(), Some("main"));
        assert_eq!(v[1].path, PathBuf::from("/wt/one two"));
        assert!(v[1].detached);
        assert_eq!(v[1].locked.as_deref(), Some("because"));
        assert!(!v[1].is_main);
        assert!(v[2].bare);
        assert!(parse_worktree_list(b"").unwrap().is_empty());
        assert!(parse_worktree_list(b"HEAD abc\0").is_err());
    }

    #[test]
    fn generated_ids_are_valid_and_unique() {
        let a = generate_id();
        let b = generate_id();
        assert!(validate_segment(&a).is_ok());
        assert_ne!(a, b);
    }

    #[tokio::test]
    async fn keyed_locks_serialise_same_key() {
        let locks = Arc::new(KeyedLocks::default());
        let g = locks.lock(Path::new("/k")).await;
        let l2 = Arc::clone(&locks);
        let t = tokio::spawn(async move {
            let _g = l2.lock(Path::new("/k")).await;
        });
        tokio::task::yield_now().await;
        assert!(!t.is_finished());
        // A different key is independent.
        let _other = locks.lock(Path::new("/other")).await;
        drop(g);
        t.await.unwrap();
    }
}
