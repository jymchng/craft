//! Workspace snapshots stored as git objects.
//!
//! A snapshot captures `HEAD`, the index and the working tree (including
//! untracked, non-ignored files by default) **without touching the user's
//! working state**: no stash entry, no index change, no file change.
//!
//! ## Mechanism
//!
//! 1. Copy the real index to a private temporary index file inside the git
//!    directory and point `GIT_INDEX_FILE` at the copy.
//! 2. `git add -A` into the *temporary* index, then `git write-tree`
//!    produces the **worktree tree** `W`.
//! 3. Before step 2 adds anything, `git write-tree` on the temporary index
//!    produces the **index tree** `I` (the real index file is never rewritten).
//! 4. Two commits mirror `git stash`'s shape: an index commit over `I`, and
//!    the snapshot commit over `W` with parents `[HEAD, index-commit]`.
//!    Metadata (head, branch, index tree) is stored as trailers in the
//!    snapshot commit message.
//! 5. `refs/craft/snapshots/<snapshot-id>` points at the snapshot commit, so
//!    the objects are referenced and survive `git gc`.
//!
//! The temporary index is removed afterwards. Ignored files are not captured.

use std::path::PathBuf;

use chrono::{DateTime, TimeZone, Utc};
use craft_domain::ids::SnapshotId;

use crate::client::{Call, argv};
use crate::error::{GitError, GitResult};
use crate::refname::validate_branch_name;
use crate::repo::GitRepo;
use crate::types::DestructiveOk;

/// Namespace of snapshot refs.
pub const SNAPSHOT_REF_PREFIX: &str = "refs/craft/snapshots/";

/// Options for [`GitRepo::create_snapshot`].
#[derive(Debug, Clone, Copy)]
pub struct SnapshotOptions {
    /// Capture untracked (non-ignored) files. Default `true`.
    pub include_untracked: bool,
}

impl Default for SnapshotOptions {
    fn default() -> Self {
        Self {
            include_untracked: true,
        }
    }
}

/// A stored snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SnapshotRecord {
    /// Snapshot identity.
    pub id: SnapshotId,
    /// Full ref name (`refs/craft/snapshots/<id>`).
    pub ref_name: String,
    /// The snapshot commit.
    pub commit: String,
    /// Tree of the full working state.
    pub tree: String,
    /// Tree of the index at snapshot time.
    pub index_tree: String,
    /// `HEAD` at snapshot time (`None` on an unborn branch).
    pub head: Option<String>,
    /// Branch at snapshot time (`None` when detached or unborn).
    pub branch: Option<String>,
    /// The working state differed from `HEAD`.
    pub dirty: bool,
    /// Creation time.
    pub created_at: DateTime<Utc>,
}

fn is_oid(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Ref name for a snapshot id.
#[must_use]
pub fn snapshot_ref(id: &SnapshotId) -> String {
    format!("{SNAPSHOT_REF_PREFIX}{id}")
}

impl GitRepo {
    /// Capture the current state as a snapshot. See the module docs.
    ///
    /// # Errors
    /// git or I/O failures.
    pub async fn create_snapshot(
        &self,
        id: SnapshotId,
        opts: SnapshotOptions,
    ) -> GitResult<SnapshotRecord> {
        if self.info().is_bare() {
            return Err(GitError::Unsupported(
                "snapshots require a working tree".into(),
            ));
        }
        let client = self.client();
        let root = self.root();
        let ref_name = snapshot_ref(&id);
        if self.ref_exists(&ref_name).await? {
            return Err(GitError::Unsupported(format!(
                "snapshot {id} already exists"
            )));
        }
        let head = self.head().await?;
        let branch = self.current_branch().await?;

        // Private copy of the index.
        let index_out = client
            .exec_ok(
                root,
                argv!("rev-parse", "--path-format=absolute", "--git-path", "index"),
                Call::light(),
            )
            .await?;
        let real_index = PathBuf::from(index_out.stdout_lossy().trim_end_matches('\n'));
        let tmp_index = self
            .info()
            .git_dir
            .join(format!("craft-snapshot-{}.index", id.as_uuid().simple()));
        match tokio::fs::copy(&real_index, &tmp_index).await {
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(GitError::io("copying index for snapshot", e)),
        }
        let result = self
            .snapshot_with_index(&tmp_index, &id, &ref_name, head, branch, opts)
            .await;
        let _ = tokio::fs::remove_file(&tmp_index).await;
        result
    }

    async fn snapshot_with_index(
        &self,
        tmp_index: &std::path::Path,
        id: &SnapshotId,
        ref_name: &str,
        head: Option<String>,
        branch: Option<String>,
        opts: SnapshotOptions,
    ) -> GitResult<SnapshotRecord> {
        let client = self.client();
        let root = self.root();
        let ident = client.identity_or_craft();
        let commit_env = ident.env(true, true);
        let index_env = vec![(
            "GIT_INDEX_FILE".to_owned(),
            tmp_index
                .to_str()
                .ok_or_else(|| GitError::InvalidPath("git dir is not UTF-8".into()))?
                .to_owned(),
        )];

        // I: the index as it is now, written from the private copy so the real
        // index file is never rewritten (`write-tree` refreshes the cache-tree
        // extension). Conflicted indexes cannot be written; fall back to W.
        let index_tree = {
            let out = client
                .exec(
                    root,
                    argv!("write-tree"),
                    Call::light().with_env(index_env.clone()),
                )
                .await?;
            out.success().then(|| out.stdout_lossy().trim().to_owned())
        };

        // W: full working state via the temporary index.
        let add = if opts.include_untracked {
            argv!("add", "-A", "--")
        } else {
            argv!("add", "-u", "--")
        };
        client
            .exec_ok(root, add, Call::heavy().with_env(index_env.clone()))
            .await?;
        let tree = client
            .exec_ok(root, argv!("write-tree"), Call::light().with_env(index_env))
            .await?
            .stdout_lossy()
            .trim()
            .to_owned();
        let index_tree = index_tree.unwrap_or_else(|| tree.clone());

        let head_tree = match &head {
            Some(h) => Some(
                client
                    .exec_ok(
                        root,
                        argv!("rev-parse", format!("{h}^{{tree}}")),
                        Call::light(),
                    )
                    .await?
                    .stdout_lossy()
                    .trim()
                    .to_owned(),
            ),
            None => None,
        };
        let dirty = match &head_tree {
            Some(t) => *t != tree,
            None => tree != self.empty_tree().await?,
        };

        let mut idx_args = argv!("commit-tree", index_tree.as_str());
        if let Some(h) = &head {
            idx_args.extend(argv!("-p", h.as_str()));
        }
        idx_args.extend(argv!("-m", format!("index of craft snapshot {id}")));
        let index_commit = client
            .exec_ok(root, idx_args, Call::light().with_env(commit_env.clone()))
            .await?
            .stdout_lossy()
            .trim()
            .to_owned();

        let message = format!(
            "craft snapshot {id}\n\nhead: {}\nbranch: {}\nindex-tree: {index_tree}\ndirty: {dirty}\n",
            head.as_deref().unwrap_or("none"),
            branch.as_deref().unwrap_or("none"),
        );
        let mut snap_args = argv!("commit-tree", tree.as_str());
        if let Some(h) = &head {
            snap_args.extend(argv!("-p", h.as_str()));
        }
        snap_args.extend(argv!("-p", index_commit.as_str(), "-m", message));
        let commit = client
            .exec_ok(root, snap_args, Call::light().with_env(commit_env))
            .await?
            .stdout_lossy()
            .trim()
            .to_owned();

        client
            .exec_ok(
                root,
                argv!(
                    "update-ref",
                    "-m",
                    "craft snapshot",
                    ref_name,
                    commit.as_str(),
                    ""
                ),
                Call::light(),
            )
            .await?;
        self.snapshot(id).await
    }

    async fn ref_exists(&self, full_ref: &str) -> GitResult<bool> {
        let out = self
            .client()
            .exec(
                self.root(),
                argv!("show-ref", "--verify", "--quiet", full_ref),
                Call::light(),
            )
            .await?;
        Ok(out.success())
    }

    /// Load a stored snapshot.
    ///
    /// Metadata read back from the commit message is validated (object ids
    /// must be hex, the branch must be a valid name) because refs under
    /// `refs/craft/` may have been written by untrusted repository content.
    ///
    /// # Errors
    /// [`GitError::SnapshotNotFound`] or [`GitError::Parse`].
    pub async fn snapshot(&self, id: &SnapshotId) -> GitResult<SnapshotRecord> {
        let ref_name = snapshot_ref(id);
        if !self.ref_exists(&ref_name).await? {
            return Err(GitError::SnapshotNotFound(id.to_string()));
        }
        let info = self.commit_info(&ref_name).await?;
        let tree = self
            .client()
            .exec_ok(
                self.root(),
                argv!("rev-parse", format!("{}^{{tree}}", info.id)),
                Call::light(),
            )
            .await?
            .stdout_lossy()
            .trim()
            .to_owned();
        let (mut head, mut branch, mut index_tree, mut dirty) = (None, None, None, false);
        for line in info.body.lines() {
            if let Some(v) = line.strip_prefix("head: ") {
                head = (v != "none").then(|| v.to_owned());
            } else if let Some(v) = line.strip_prefix("branch: ") {
                branch = (v != "none").then(|| v.to_owned());
            } else if let Some(v) = line.strip_prefix("index-tree: ") {
                index_tree = Some(v.to_owned());
            } else if let Some(v) = line.strip_prefix("dirty: ") {
                dirty = v == "true";
            }
        }
        let index_tree =
            index_tree.ok_or_else(|| GitError::Parse("snapshot: missing index-tree".into()))?;
        if !is_oid(&index_tree) || head.as_deref().is_some_and(|h| !is_oid(h)) {
            return Err(GitError::Parse("snapshot: malformed object id".into()));
        }
        if let Some(b) = &branch {
            validate_branch_name(b)
                .map_err(|_| GitError::Parse("snapshot: malformed branch".into()))?;
        }
        Ok(SnapshotRecord {
            id: *id,
            ref_name,
            commit: info.id,
            tree,
            index_tree,
            head,
            branch,
            dirty,
            created_at: Utc
                .timestamp_opt(info.committer.time, 0)
                .single()
                .unwrap_or_default(),
        })
    }

    /// List snapshots in this repository, newest first.
    ///
    /// Refs whose names are not valid snapshot ids are ignored.
    ///
    /// # Errors
    /// git failures.
    pub async fn list_snapshots(&self) -> GitResult<Vec<SnapshotRecord>> {
        let out = self
            .client()
            .exec_ok(
                self.root(),
                argv!("for-each-ref", "--format=%(refname)", SNAPSHOT_REF_PREFIX),
                Call::light(),
            )
            .await?;
        let mut v = Vec::new();
        for line in out.stdout_lossy().lines() {
            let Some(id) = line
                .strip_prefix(SNAPSHOT_REF_PREFIX)
                .and_then(|s| s.parse::<SnapshotId>().ok())
            else {
                continue;
            };
            if let Ok(rec) = self.snapshot(&id).await {
                v.push(rec);
            }
        }
        v.sort_by(|a, b| b.created_at.cmp(&a.created_at).then(b.id.cmp(&a.id)));
        Ok(v)
    }

    /// Delete a snapshot ref. **Destructive**: the objects become collectable.
    ///
    /// # Errors
    /// [`GitError::SnapshotNotFound`] or git failures.
    pub async fn delete_snapshot(&self, id: &SnapshotId, ok: &DestructiveOk) -> GitResult<()> {
        let ref_name = snapshot_ref(id);
        if !self.ref_exists(&ref_name).await? {
            return Err(GitError::SnapshotNotFound(id.to_string()));
        }
        ok.log_use("snapshot delete");
        self.client()
            .exec_ok(
                self.root(),
                argv!("update-ref", "-d", ref_name),
                Call::light(),
            )
            .await?;
        Ok(())
    }

    /// Make the index and working tree of **this** worktree match a snapshot.
    ///
    /// Used on a freshly created worktree (safe) and, with a token, in place.
    /// Tracked files absent from the snapshot are removed; untracked files
    /// not in the snapshot are left alone.
    pub(crate) async fn apply_snapshot_state(&self, snap: &SnapshotRecord) -> GitResult<()> {
        let root = self.root();
        let client = self.client();
        client
            .exec_ok(
                root,
                argv!("read-tree", "-u", "--reset", snap.commit.as_str()),
                Call::heavy(),
            )
            .await?;
        client
            .exec_ok(
                root,
                argv!("read-tree", snap.index_tree.as_str()),
                Call::light(),
            )
            .await?;
        Ok(())
    }

    /// Move `HEAD` (and the checked-out branch) to `rev` without touching the
    /// index or working tree (`git reset --soft`).
    pub(crate) async fn soft_reset(&self, rev: &str) -> GitResult<()> {
        self.client()
            .exec_ok(
                self.root(),
                argv!("reset", "--soft", "--quiet", rev, "--"),
                Call::light(),
            )
            .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oid_check() {
        assert!(is_oid(&"a".repeat(40)));
        assert!(is_oid(&"0".repeat(64)));
        assert!(!is_oid("abc"));
        assert!(!is_oid(&"g".repeat(40)));
        assert!(!is_oid("-p"));
    }

    #[test]
    fn ref_name_shape() {
        let id = SnapshotId::new();
        let r = snapshot_ref(&id);
        assert!(r.starts_with("refs/craft/snapshots/snp_"));
        assert!(validate_branch_name(r.trim_start_matches("refs/heads/")).is_ok());
    }
}
