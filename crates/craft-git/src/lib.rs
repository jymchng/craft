//! # craft-git
//!
//! Git integration and the workspace manager for craft (PRD 15.3, 15.4).
//!
//! ## Layers
//!
//! | Layer | Types | Purpose |
//! |---|---|---|
//! | Process seam | [`GitCommandRunner`], [`GitInvocation`], [`LocalGitRunner`] | The only place a process is spawned. Argv-only; a later Executor-backed runner can run git wherever the workspace lives. |
//! | Hardened client | [`GitClient`], [`GitOptions`] | Prepends security overrides to every command and neutralises executable repository config. |
//! | Repository | [`GitRepo`] | Detection, status, diff, log, branches, add, commit, snapshots. |
//! | Worktrees | [`WorktreeManager`] | `<root>/<project>/<worktree-id>` lifecycle with locking. |
//! | Workspaces | [`WorkspaceManager`] | Produces [`craft_domain::entities::Workspace`] values; clone, cleanup, snapshot, restore. |
//!
//! ## Safety properties
//!
//! * **No shell, no flag injection.** Arguments are argv entries; paths follow
//!   `--`; branch names and revisions are validated ([`validate_branch_name`],
//!   [`validate_revision`]) and may not start with `-`.
//! * **Untrusted repositories.** Hooks, `core.fsmonitor`, filters, textconv,
//!   external diff, `core.sshCommand`, credential helpers and the `ext::`
//!   transport are neutralised for every command. See
//!   `docs/architecture/workspaces-and-git.md`.
//! * **No destructive operations without a token.** Anything that can lose
//!   data takes a [`DestructiveOk`].
//! * **No credentials in output.** URLs with embedded credentials are
//!   rejected by [`UrlPolicy`]; stderr is redacted ([`redact_text`]).
//!
//! Git itself is **not** a sandbox: tools that run commands in a workspace
//! do not get these protections. Use an isolating executor for that.
//!
//! ## Example
//!
//! ```no_run
//! use craft_git::{CommitRequest, GitClient, GitIdentity, GitOptions, GitRepo, RunnerConfig, StatusOptions};
//!
//! # async fn demo() -> Result<(), craft_git::GitError> {
//! let options = GitOptions {
//!     identity: Some(GitIdentity::new("Craft Agent", "agent@example.com")?),
//!     ..GitOptions::default()
//! };
//! let client = GitClient::local(RunnerConfig::default(), options);
//! let repo = GitRepo::init(&client, std::path::Path::new("/tmp/demo"), false, Some("main")).await?;
//! tokio::fs::write(repo.root().join("hello.txt"), "hi\n").await.map_err(|e| craft_git::GitError::io("write", e))?;
//! let status = repo.status(StatusOptions::default()).await?;
//! assert_eq!(status.untracked().count(), 1);
//! let commit = repo.commit(&CommitRequest::all("add hello")).await?;
//! println!("committed {}", commit.id);
//! # Ok(())
//! # }
//! ```
//!
//! Worktree isolation (AC-020):
//!
//! ```no_run
//! use craft_git::{BranchSpec, GitClient, GitOptions, GitRepo, RunnerConfig, WorktreeManager, WorktreeRequest};
//!
//! # async fn demo(repo: GitRepo) -> Result<(), craft_git::GitError> {
//! let client = GitClient::local(RunnerConfig::default(), GitOptions::default());
//! let manager = WorktreeManager::new(client, "/var/lib/craft/worktrees").await?;
//! let wt = manager
//!     .create(
//!         &repo,
//!         &WorktreeRequest {
//!             project: "my-project".into(),
//!             id: None,
//!             branch: BranchSpec::New { name: "craft/session-1".into(), start_point: None },
//!         },
//!     )
//!     .await?;
//! println!("session workspace at {}", wt.path.display());
//! # Ok(())
//! # }
//! ```

#![warn(missing_docs)]

mod client;
mod error;
mod parse;
mod redact;
mod refname;
mod repo;
mod runner;
mod snapshot;
mod status;
mod types;
mod url;
mod workspace;
mod worktree;

pub use client::{
    GitClient, GitIdentity, GitOptions, HookPolicy, RepoTrust, dynamic_overrides, static_overrides,
};
pub use error::{GitError, GitResult, MAX_ERROR_STDERR_BYTES};
pub use parse::{parse_name_status, parse_nul_paths, parse_numstat};
pub use redact::{REDACTED, redact_text, sanitize_output, truncate_text};
pub use refname::{relative_pathspec, validate_branch_name, validate_revision, validate_segment};
pub use repo::GitRepo;
pub use runner::{
    DEFAULT_MAX_OUTPUT, DEFAULT_TIMEOUT, GitCommandRunner, GitInvocation, GitOutput,
    GlobalConfigPolicy, LocalGitRunner, RunnerConfig, null_device, sanitized_env,
};
pub use snapshot::{SNAPSHOT_REF_PREFIX, SnapshotOptions, SnapshotRecord, snapshot_ref};
pub use status::{
    BranchStatus, ChangeKind, EntryKind, RepoStatus, StatusEntry, SubmoduleState, parse_status_v2,
};
pub use types::{
    BranchInfo, BranchScope, ChangeBase, ChangedFile, CommitDetail, CommitInfo, CommitRequest,
    CommitScope, DestructiveOk, DiffRequest, DiffResult, DiffTarget, FileList, FileStat,
    LogRequest, RepoInfo, RepoKind, Signature, StatusOptions, UntrackedMode,
};
pub use url::{RemoteKind, UrlPolicy, ValidatedUrl, redact_url, repo_stem};
pub use workspace::{
    CleanupMode, CloneRequest, RestoreOutcome, RestoreTarget, WorkspaceManager,
    WorkspaceManagerConfig,
};
pub use worktree::{
    BranchSpec, RemoveMode, Worktree, WorktreeDetail, WorktreeInfo, WorktreeManager,
    WorktreeRequest, parse_worktree_list,
};
