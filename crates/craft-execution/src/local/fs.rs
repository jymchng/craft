//! `FileSystem` for the local executor.
//!
//! Every path goes through [`PathGuard`] first. Blocking `std::fs` calls run
//! on the blocking pool. See `policy::paths` for the TOCTOU discussion.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use super::LocalExecutor;
use crate::error::{ExecutionError, PathDenial, Result};
use crate::executor::{
    DirEntryInfo, DirListing, ExecContext, FileKind, FileStat, FileSystem, ListOptions,
    WriteOptions, WriteOutcome,
};
use crate::policy::{
    AccessKind, AuditAction, AuditDraft, AuditOutcome, ExecutionPolicy, FinalComponent,
};

fn kind_of(file_type: fs::FileType) -> FileKind {
    if file_type.is_symlink() {
        FileKind::Symlink
    } else if file_type.is_dir() {
        FileKind::Directory
    } else if file_type.is_file() {
        FileKind::File
    } else {
        FileKind::Other
    }
}

/// Open for reading without following a final symlink and without blocking
/// on FIFOs.
fn open_read(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .custom_flags((nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK).bits());
    }
    options.open(path)
}

fn is_symlink_loop(e: &io::Error) -> bool {
    #[cfg(unix)]
    {
        e.raw_os_error() == Some(nix::errno::Errno::ELOOP as i32)
    }
    #[cfg(not(unix))]
    {
        let _ = e;
        false
    }
}

fn map_io(op: &'static str, shown: &Path, e: io::Error) -> ExecutionError {
    if is_symlink_loop(&e) {
        return ExecutionError::PathDenied {
            path: shown.display().to_string(),
            reason: PathDenial::SymlinkLoop,
        };
    }
    ExecutionError::io(op, shown.display().to_string(), e)
}

fn read_blocking(
    policy: &ExecutionPolicy,
    resolved: &Path,
    shown: &Path,
    limit: u64,
) -> Result<Vec<u8>> {
    let mut file = open_read(resolved).map_err(|e| map_io("open", shown, e))?;
    policy.guard().verify_open(&file, shown, false)?;
    let meta = file.metadata().map_err(|e| map_io("stat", shown, e))?;
    if !meta.is_file() {
        return Err(ExecutionError::InvalidInput(format!(
            "`{}` is not a regular file",
            shown.display()
        )));
    }
    if meta.len() > limit {
        return Err(ExecutionError::TooLarge {
            path: shown.display().to_string(),
            size: meta.len(),
            limit,
        });
    }
    let mut data = Vec::with_capacity(usize::try_from(meta.len()).unwrap_or(0).min(1 << 20));
    // Guard against the file growing after the stat.
    (&mut file)
        .take(limit.saturating_add(1))
        .read_to_end(&mut data)
        .map_err(|e| map_io("read", shown, e))?;
    if data.len() as u64 > limit {
        return Err(ExecutionError::TooLarge {
            path: shown.display().to_string(),
            size: data.len() as u64,
            limit,
        });
    }
    Ok(data)
}

fn write_blocking(
    policy: &ExecutionPolicy,
    resolved: &Path,
    shown: &Path,
    contents: &[u8],
    options: &WriteOptions,
) -> Result<WriteOutcome> {
    let parent = resolved
        .parent()
        .ok_or_else(|| ExecutionError::PathDenied {
            path: shown.display().to_string(),
            reason: PathDenial::Invalid,
        })?;
    let file_name = resolved
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .ok_or_else(|| ExecutionError::PathDenied {
            path: shown.display().to_string(),
            reason: PathDenial::Invalid,
        })?;
    if options.create_parents {
        fs::create_dir_all(parent).map_err(|e| map_io("create_dir", shown, e))?;
    }
    let existing = match fs::symlink_metadata(resolved) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                // Resolution removed every symlink; one appearing now is a
                // race. Refuse rather than write through it.
                return Err(ExecutionError::PathDenied {
                    path: shown.display().to_string(),
                    reason: PathDenial::SymlinkLoop,
                });
            }
            if meta.is_dir() {
                return Err(ExecutionError::InvalidInput(format!(
                    "`{}` is a directory",
                    shown.display()
                )));
            }
            if !options.overwrite {
                return Err(ExecutionError::AlreadyExists {
                    path: shown.display().to_string(),
                });
            }
            Some(meta)
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(map_io("stat", shown, e)),
    };

    let temp = parent.join(format!(
        ".{file_name}.craft-tmp-{}",
        uuid::Uuid::now_v7().simple()
    ));
    let mut open = OpenOptions::new();
    // `create_new` is O_EXCL: it never follows a pre-planted symlink.
    open.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        open.mode(0o666);
    }
    let mut file = open.open(&temp).map_err(|e| map_io("create", shown, e))?;
    let result = (|| -> Result<()> {
        policy.guard().verify_open(&file, shown, true)?;
        if let Some(meta) = &existing {
            // Preserve the permissions of the file being replaced.
            file.set_permissions(meta.permissions())
                .map_err(|e| map_io("chmod", shown, e))?;
        }
        file.write_all(contents)
            .map_err(|e| map_io("write", shown, e))?;
        file.sync_all().map_err(|e| map_io("sync", shown, e))?;
        fs::rename(&temp, resolved).map_err(|e| map_io("rename", shown, e))?;
        Ok(())
    })();
    if let Err(e) = result {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    // Best effort: persist the rename.
    #[cfg(unix)]
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
    Ok(WriteOutcome {
        bytes_written: contents.len() as u64,
        created: existing.is_none(),
        path: resolved.to_path_buf(),
    })
}

fn list_blocking(
    policy: &ExecutionPolicy,
    resolved: &Path,
    shown: &Path,
    options: &ListOptions,
) -> Result<DirListing> {
    let meta = fs::metadata(resolved).map_err(|e| map_io("stat", shown, e))?;
    if !meta.is_dir() {
        return Err(ExecutionError::InvalidInput(format!(
            "`{}` is not a directory",
            shown.display()
        )));
    }
    let mut entries = Vec::new();
    let mut truncated = false;
    let mut stack: Vec<PathBuf> = vec![resolved.to_path_buf()];
    'outer: while let Some(dir) = stack.pop() {
        let mut children: Vec<_> = fs::read_dir(&dir)
            .map_err(|e| map_io("read_dir", shown, e))?
            .filter_map(std::result::Result::ok)
            .collect();
        children.sort_by_key(fs::DirEntry::file_name);
        for child in children {
            let path = child.path();
            // Hide sensitive entries and never descend into them.
            if policy.guard().is_sensitive(&path, false) {
                continue;
            }
            let Ok(file_type) = child.file_type() else {
                continue;
            };
            let kind = kind_of(file_type);
            let size = child.metadata().map(|m| m.len()).unwrap_or(0);
            if entries.len() >= options.max_entries {
                truncated = true;
                break 'outer;
            }
            let relative = path
                .strip_prefix(resolved)
                .unwrap_or(&path)
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            entries.push(DirEntryInfo {
                path: relative,
                kind,
                size,
            });
            if options.recursive && kind == FileKind::Directory {
                stack.push(path);
            }
        }
    }
    entries.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(DirListing { entries, truncated })
}

fn stat_blocking(resolved: &Path, shown: &Path) -> Result<FileStat> {
    let meta = fs::symlink_metadata(resolved).map_err(|e| map_io("stat", shown, e))?;
    Ok(FileStat {
        kind: kind_of(meta.file_type()),
        size: meta.len(),
        modified: meta.modified().ok().map(DateTime::<Utc>::from),
        readonly: meta.permissions().readonly(),
    })
}

async fn blocking<T, F>(f: F) -> Result<T>
where
    F: FnOnce() -> Result<T> + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(f)
        .await
        .map_err(|e| ExecutionError::Backend(format!("file task failed: {e}")))?
}

impl LocalExecutor {
    fn check_cancelled(ctx: &ExecContext) -> Result<()> {
        if ctx.cancel.is_cancelled() {
            Err(ExecutionError::Cancelled)
        } else {
            Ok(())
        }
    }

    /// Resolve, auditing denials. Reads that merely fail are not audited.
    fn resolve_audited(
        &self,
        ctx: &ExecContext,
        path: &Path,
        access: AccessKind,
        final_component: FinalComponent,
        action: AuditAction,
    ) -> Result<PathBuf> {
        self.policy()
            .guard()
            .resolve_with(path, access, final_component)
            .map(|r| r.path)
            .map_err(|e| {
                self.policy().audit_error(
                    &self.id,
                    &ctx.actor,
                    action,
                    &path.display().to_string(),
                    e,
                )
            })
    }

    /// Audit the outcome of a mutation.
    fn finish_mutation<T>(
        &self,
        ctx: &ExecContext,
        action: AuditAction,
        path: &Path,
        detail: Option<String>,
        result: Result<T>,
    ) -> Result<T> {
        let target = path.display().to_string();
        match result {
            Ok(v) => {
                let mut draft = AuditDraft::new(action, target, AuditOutcome::Success);
                draft.detail = detail;
                self.policy().emit(&self.id, &ctx.actor, draft);
                Ok(v)
            }
            Err(e) => Err(self
                .policy()
                .audit_error(&self.id, &ctx.actor, action, &target, e)),
        }
    }
}

#[async_trait]
impl FileSystem for LocalExecutor {
    async fn read_file(
        &self,
        path: &Path,
        max_bytes: Option<u64>,
        ctx: &ExecContext,
    ) -> Result<Vec<u8>> {
        Self::check_cancelled(ctx)?;
        let resolved = self.resolve_audited(
            ctx,
            path,
            AccessKind::Read,
            FinalComponent::Follow,
            AuditAction::ReadDenied,
        )?;
        let policy_cap = self.policy().limits().max_file_bytes;
        let limit = max_bytes.unwrap_or(policy_cap).min(policy_cap);
        let policy = Arc::clone(self.policy());
        let shown = path.to_path_buf();
        blocking(move || read_blocking(&policy, &resolved, &shown, limit)).await
    }

    async fn write_file(
        &self,
        path: &Path,
        contents: &[u8],
        options: WriteOptions,
        ctx: &ExecContext,
    ) -> Result<WriteOutcome> {
        Self::check_cancelled(ctx)?;
        let resolved = self.resolve_audited(
            ctx,
            path,
            AccessKind::Write,
            FinalComponent::Follow,
            AuditAction::FileWrite,
        )?;
        let policy = Arc::clone(self.policy());
        let shown = path.to_path_buf();
        let data = contents.to_vec();
        let result =
            blocking(move || write_blocking(&policy, &resolved, &shown, &data, &options)).await;
        let detail = result
            .as_ref()
            .ok()
            .map(|o| format!("bytes={} created={}", o.bytes_written, o.created));
        self.finish_mutation(ctx, AuditAction::FileWrite, path, detail, result)
    }

    async fn list_files(
        &self,
        path: &Path,
        options: ListOptions,
        ctx: &ExecContext,
    ) -> Result<DirListing> {
        Self::check_cancelled(ctx)?;
        let resolved = self.resolve_audited(
            ctx,
            path,
            AccessKind::List,
            FinalComponent::Follow,
            AuditAction::ReadDenied,
        )?;
        let policy = Arc::clone(self.policy());
        let shown = path.to_path_buf();
        blocking(move || list_blocking(&policy, &resolved, &shown, &options)).await
    }

    async fn stat(&self, path: &Path, ctx: &ExecContext) -> Result<FileStat> {
        Self::check_cancelled(ctx)?;
        let resolved = self.resolve_audited(
            ctx,
            path,
            AccessKind::Read,
            FinalComponent::Follow,
            AuditAction::ReadDenied,
        )?;
        let shown = path.to_path_buf();
        blocking(move || stat_blocking(&resolved, &shown)).await
    }

    async fn remove(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()> {
        Self::check_cancelled(ctx)?;
        let resolved = self.resolve_audited(
            ctx,
            path,
            AccessKind::Remove,
            FinalComponent::NoFollow,
            AuditAction::FileRemove,
        )?;
        let shown = path.to_path_buf();
        let result = blocking(move || {
            let meta = fs::symlink_metadata(&resolved).map_err(|e| map_io("stat", &shown, e))?;
            let outcome = if meta.is_dir() {
                if recursive {
                    fs::remove_dir_all(&resolved)
                } else {
                    fs::remove_dir(&resolved)
                }
            } else {
                // Regular files and symlinks (the link, never its target).
                fs::remove_file(&resolved)
            };
            outcome.map_err(|e| map_io("remove", &shown, e))
        })
        .await;
        self.finish_mutation(
            ctx,
            AuditAction::FileRemove,
            path,
            Some(format!("recursive={recursive}")),
            result,
        )
    }

    async fn create_dir(&self, path: &Path, recursive: bool, ctx: &ExecContext) -> Result<()> {
        Self::check_cancelled(ctx)?;
        let resolved = self.resolve_audited(
            ctx,
            path,
            AccessKind::Write,
            FinalComponent::Follow,
            AuditAction::DirCreate,
        )?;
        let shown = path.to_path_buf();
        let result = blocking(move || {
            let outcome = if recursive {
                fs::create_dir_all(&resolved)
            } else {
                fs::create_dir(&resolved)
            };
            outcome.map_err(|e| map_io("create_dir", &shown, e))
        })
        .await;
        self.finish_mutation(ctx, AuditAction::DirCreate, path, None, result)
    }
}
