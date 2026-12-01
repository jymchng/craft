//! Workspace provisioning and file-copy snapshots for the local executor.
//!
//! # Snapshots
//!
//! The local [`Snapshotter`] is a plain recursive copy into the configured
//! snapshot directory: regular files are copied, symlinks are recreated as
//! links (never followed), and `exclude`d names are skipped (and preserved by
//! `restore`). It is intended for non-git workspaces; for git repositories
//! prefer `craft-git` (stash or temporary refs), which understands history
//! and is far cheaper. Snapshots are bounded by [`MAX_SNAPSHOT_FILES`] and
//! [`MAX_SNAPSHOT_BYTES`]. Snapshot data may include files the sensitive-path
//! denylist would hide from tools, so the snapshot directory is created with
//! mode `0700` on Unix and should live in the daemon's private data directory.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use super::LocalExecutor;
use crate::error::{ExecutionError, Result};
use crate::executor::{
    DestroyOptions, ExecContext, SnapshotInfo, SnapshotRequest, Snapshotter, WorkspaceInfo,
    WorkspaceProvisioner, WorkspaceSpec,
};
use crate::policy::{AccessKind, AuditAction, AuditDraft, AuditOutcome};

/// Maximum number of files in one snapshot.
pub const MAX_SNAPSHOT_FILES: u64 = 200_000;
/// Maximum total bytes in one snapshot.
pub const MAX_SNAPSHOT_BYTES: u64 = 2 * 1024 * 1024 * 1024;

const MANIFEST: &str = "manifest.json";
const TREE: &str = "tree";

#[derive(Debug, Serialize, Deserialize)]
struct Manifest {
    workspace: PathBuf,
    exclude: Vec<String>,
}

fn io_err(op: &'static str, path: &Path, e: io::Error) -> ExecutionError {
    ExecutionError::io(op, path.display().to_string(), e)
}

fn has_content(dir: &Path) -> bool {
    fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

fn describe(path: &Path) -> WorkspaceInfo {
    let exists = path.is_dir();
    WorkspaceInfo {
        path: path.to_path_buf(),
        exists,
        is_git_repository: exists && path.join(".git").exists(),
        has_content: exists && has_content(path),
        backend_id: None,
    }
}

async fn blocking<T, F>(f: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ExecutionError::Backend(format!("workspace task failed: {e}")))?
}

#[async_trait]
impl WorkspaceProvisioner for LocalExecutor {
    async fn create_workspace(
        &self,
        spec: WorkspaceSpec,
        ctx: &ExecContext,
    ) -> Result<WorkspaceInfo> {
        let shown = spec.path.display().to_string();
        let result = (|| {
            let resolved = self
                .policy()
                .guard()
                .resolve(&spec.path, AccessKind::Write)?;
            fs::create_dir_all(&resolved.path).map_err(|e| io_err("create_dir", &spec.path, e))?;
            Ok(describe(&resolved.path))
        })();
        self.audit_workspace(ctx, AuditAction::WorkspaceCreate, &shown, result)
    }

    async fn inspect_workspace(&self, path: &Path, _ctx: &ExecContext) -> Result<WorkspaceInfo> {
        let resolved = self.policy().guard().resolve(path, AccessKind::Read)?;
        Ok(describe(&resolved.path))
    }

    async fn destroy_workspace(
        &self,
        path: &Path,
        options: DestroyOptions,
        ctx: &ExecContext,
    ) -> Result<()> {
        let shown = path.display().to_string();
        let result = (|| {
            let resolved = self.policy().guard().resolve(path, AccessKind::Remove)?;
            if !resolved.path.exists() {
                return Err(ExecutionError::NotFound {
                    path: shown.clone(),
                });
            }
            if has_content(&resolved.path) && !options.force {
                return Err(ExecutionError::InvalidState(format!(
                    "workspace `{shown}` has content; destroying it requires force"
                )));
            }
            fs::remove_dir_all(&resolved.path).map_err(|e| io_err("remove", path, e))
        })();
        self.audit_workspace(ctx, AuditAction::WorkspaceDestroy, &shown, result)
    }
}

impl LocalExecutor {
    fn audit_workspace<T>(
        &self,
        ctx: &ExecContext,
        action: AuditAction,
        target: &str,
        result: Result<T>,
    ) -> Result<T> {
        match result {
            Ok(v) => {
                self.policy().emit(
                    &self.id,
                    &ctx.actor,
                    AuditDraft::new(action, target.to_owned(), AuditOutcome::Success),
                );
                Ok(v)
            }
            Err(e) => Err(self
                .policy()
                .audit_error(&self.id, &ctx.actor, action, target, e)),
        }
    }

    fn snapshot_root(&self) -> Result<&Path> {
        self.snapshot_dir
            .as_deref()
            .ok_or(ExecutionError::unsupported(
                crate::error::Capability::Snapshots,
            ))
    }
}

fn valid_snapshot_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

#[derive(Default)]
struct Totals {
    files: u64,
    bytes: u64,
}

fn copy_tree(
    src: &Path,
    dst: &Path,
    exclude: &BTreeSet<String>,
    totals: &mut Totals,
) -> Result<()> {
    fs::create_dir_all(dst).map_err(|e| io_err("create_dir", dst, e))?;
    for entry in fs::read_dir(src).map_err(|e| io_err("read_dir", src, e))? {
        let entry = entry.map_err(|e| io_err("read_dir", src, e))?;
        let name = entry.file_name();
        if exclude.contains(name.to_string_lossy().as_ref()) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&name);
        let file_type = entry.file_type().map_err(|e| io_err("stat", &from, e))?;
        if file_type.is_dir() {
            copy_tree(&from, &to, exclude, totals)?;
        } else if file_type.is_symlink() {
            copy_symlink(&from, &to)?;
            totals.files += 1;
        } else if file_type.is_file() {
            let n = fs::copy(&from, &to).map_err(|e| io_err("copy", &from, e))?;
            totals.files += 1;
            totals.bytes += n;
        }
        if totals.files > MAX_SNAPSHOT_FILES || totals.bytes > MAX_SNAPSHOT_BYTES {
            return Err(ExecutionError::LimitExceeded {
                limit: "snapshot size",
                max: MAX_SNAPSHOT_BYTES,
            });
        }
    }
    Ok(())
}

#[cfg(unix)]
fn copy_symlink(from: &Path, to: &Path) -> Result<()> {
    let target = fs::read_link(from).map_err(|e| io_err("read_link", from, e))?;
    match fs::remove_file(to) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(io_err("remove", to, e)),
    }
    std::os::unix::fs::symlink(target, to).map_err(|e| io_err("symlink", to, e))
}

#[cfg(not(unix))]
fn copy_symlink(_from: &Path, _to: &Path) -> Result<()> {
    Ok(())
}

/// Remove `path` itself if it is a symlink or file, or recursively if a
/// directory, without following links.
fn remove_entry(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path).map_err(|e| io_err("stat", path, e))?;
    let outcome = if meta.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    outcome.map_err(|e| io_err("remove", path, e))
}

/// Delete workspace entries that the snapshot does not contain.
fn prune(workspace: &Path, tree: &Path, exclude: &BTreeSet<String>) -> Result<()> {
    for entry in fs::read_dir(workspace).map_err(|e| io_err("read_dir", workspace, e))? {
        let entry = entry.map_err(|e| io_err("read_dir", workspace, e))?;
        let name = entry.file_name();
        if exclude.contains(name.to_string_lossy().as_ref()) {
            continue;
        }
        let in_ws = entry.path();
        let in_snap = tree.join(&name);
        let ws_is_dir = entry
            .file_type()
            .map_err(|e| io_err("stat", &in_ws, e))?
            .is_dir();
        match fs::symlink_metadata(&in_snap) {
            Ok(snap_meta) => {
                if ws_is_dir && snap_meta.is_dir() {
                    prune(&in_ws, &in_snap, exclude)?;
                } else if ws_is_dir != snap_meta.is_dir() {
                    remove_entry(&in_ws)?;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => remove_entry(&in_ws)?,
            Err(e) => return Err(io_err("stat", &in_snap, e)),
        }
    }
    Ok(())
}

/// Copy the snapshot tree over the workspace, replacing symlinks and
/// mismatched entries instead of writing through them.
fn overlay(tree: &Path, workspace: &Path) -> Result<()> {
    fs::create_dir_all(workspace).map_err(|e| io_err("create_dir", workspace, e))?;
    for entry in fs::read_dir(tree).map_err(|e| io_err("read_dir", tree, e))? {
        let entry = entry.map_err(|e| io_err("read_dir", tree, e))?;
        let from = entry.path();
        let to = workspace.join(entry.file_name());
        let file_type = entry.file_type().map_err(|e| io_err("stat", &from, e))?;
        let existing = fs::symlink_metadata(&to).ok();
        if file_type.is_dir() {
            if existing.as_ref().is_some_and(|m| !m.is_dir()) {
                remove_entry(&to)?;
            }
            overlay(&from, &to)?;
        } else if file_type.is_symlink() {
            copy_symlink(&from, &to)?;
        } else {
            if existing.is_some() {
                remove_entry(&to)?;
            }
            fs::copy(&from, &to).map_err(|e| io_err("copy", &from, e))?;
        }
    }
    Ok(())
}

#[async_trait]
impl Snapshotter for LocalExecutor {
    async fn snapshot(&self, request: SnapshotRequest, ctx: &ExecContext) -> Result<SnapshotInfo> {
        let shown = request.workspace.display().to_string();
        let result = async {
            let root = self.snapshot_root()?.to_path_buf();
            let resolved = self
                .policy()
                .guard()
                .resolve(&request.workspace, AccessKind::Read)?
                .path;
            let id = uuid::Uuid::now_v7().simple().to_string();
            let created_at = self.policy().clock().now();
            let exclude = request.exclude.clone();
            let ws = resolved.clone();
            blocking(move || {
                fs::create_dir_all(&root).map_err(|e| io_err("create_dir", &root, e))?;
                let root = fs::canonicalize(&root).map_err(|e| io_err("canonicalize", &root, e))?;
                if root.starts_with(&ws) || ws.starts_with(&root) {
                    return Err(ExecutionError::InvalidInput(
                        "snapshot directory and workspace must not contain each other".to_owned(),
                    ));
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = fs::set_permissions(&root, fs::Permissions::from_mode(0o700));
                }
                let dir = root.join(&id);
                let outcome = (|| {
                    let names: BTreeSet<String> = exclude.iter().cloned().collect();
                    let mut totals = Totals::default();
                    copy_tree(&ws, &dir.join(TREE), &names, &mut totals)?;
                    let manifest = Manifest {
                        workspace: ws.clone(),
                        exclude: exclude.clone(),
                    };
                    let json = serde_json::to_vec_pretty(&manifest)
                        .map_err(|e| ExecutionError::Backend(e.to_string()))?;
                    fs::write(dir.join(MANIFEST), json)
                        .map_err(|e| io_err("write", &dir.join(MANIFEST), e))?;
                    Ok(totals)
                })();
                match outcome {
                    Ok(totals) => Ok(SnapshotInfo {
                        id,
                        workspace: ws,
                        created_at,
                        file_count: totals.files,
                        total_bytes: totals.bytes,
                        exclude,
                    }),
                    Err(e) => {
                        let _ = fs::remove_dir_all(&dir);
                        Err(e)
                    }
                }
            })
            .await
        }
        .await;
        self.audit_workspace(ctx, AuditAction::SnapshotCreate, &shown, result)
    }

    async fn restore(&self, snapshot: &SnapshotInfo, ctx: &ExecContext) -> Result<()> {
        let shown = snapshot.workspace.display().to_string();
        let result = async {
            let root = self.snapshot_root()?.to_path_buf();
            if !valid_snapshot_id(&snapshot.id) {
                return Err(ExecutionError::InvalidInput(
                    "invalid snapshot id".to_owned(),
                ));
            }
            let policy = Arc::clone(self.policy());
            let id = snapshot.id.clone();
            blocking(move || {
                let dir = root.join(&id);
                let raw = fs::read(dir.join(MANIFEST)).map_err(|e| {
                    if e.kind() == io::ErrorKind::NotFound {
                        ExecutionError::NotFound {
                            path: format!("snapshot {id}"),
                        }
                    } else {
                        io_err("read", &dir.join(MANIFEST), e)
                    }
                })?;
                let manifest: Manifest = serde_json::from_slice(&raw).map_err(|e| {
                    ExecutionError::Backend(format!("corrupt snapshot manifest: {e}"))
                })?;
                // The manifest records where the snapshot came from; the
                // current policy must still allow writing there.
                let workspace = policy
                    .guard()
                    .resolve(&manifest.workspace, AccessKind::Write)?
                    .path;
                let names: BTreeSet<String> = manifest.exclude.iter().cloned().collect();
                let tree = dir.join(TREE);
                fs::create_dir_all(&workspace).map_err(|e| io_err("create_dir", &workspace, e))?;
                prune(&workspace, &tree, &names)?;
                overlay(&tree, &workspace)
            })
            .await
        }
        .await;
        self.audit_workspace(ctx, AuditAction::SnapshotRestore, &shown, result)
    }
}
