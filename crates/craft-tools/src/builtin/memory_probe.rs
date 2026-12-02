//! Claim checks over the workspace executor (the [`ClaimProbe`] of WP12 T4).
//!
//! **Read-only and bounded.** Path claims are one `stat` each through the
//! executor's file system, so the executor's root, symlink and sensitive-path
//! policy applies (a path the policy refuses is `outside_workspace`, never
//! followed). Symbol claims are looked up with a breadth-first walk of the
//! workspace that skips VCS metadata, build output and vendored code
//! ([`craft_memory::verify::skip_dir`]) and reads only text sources
//! ([`searchable_file`](craft_memory::verify::searchable_file)), within
//! [`ProbeBudget`]: when the budget runs out before a symbol is found the
//! result is `unchecked`, never `missing`, so a large repository cannot make a
//! correct memory look stale.

use std::collections::VecDeque;
use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_application::ports::{ClaimProbe, MemoryWorkspace};
use craft_domain::entities::{ClaimCheckResult, ClaimKind, MemoryClaim};
use craft_execution::policy::Actor;
use craft_execution::{
    ExecContext, ExecutionError, Executor, ExecutorRegistry, FileKind, FileSystem, ListOptions,
};
use craft_memory::verify::{searchable_file, skip_dir, symbol_needle};

/// Bounds of one symbol walk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ProbeBudget {
    /// Directories listed.
    pub max_dirs: usize,
    /// Files read.
    pub max_files: usize,
    /// Largest file read.
    pub max_file_bytes: u64,
    /// Bytes read in total.
    pub max_total_bytes: u64,
    /// Wall-clock bound of the whole check.
    pub timeout: Duration,
}

impl Default for ProbeBudget {
    fn default() -> Self {
        Self {
            max_dirs: 2_000,
            max_files: 5_000,
            max_file_bytes: 512 * 1024,
            max_total_bytes: 32 * 1024 * 1024,
            timeout: Duration::from_secs(10),
        }
    }
}

fn ctx() -> ExecContext {
    ExecContext::new().with_actor(Actor {
        session_id: None,
        runtime_id: None,
        label: "memory-claims".to_owned(),
    })
}

/// A workspace-relative path without `..`, root or prefix components.
fn relative(value: &str) -> Option<&Path> {
    let p = Path::new(value);
    if value.is_empty() || value.contains('\0') || p.is_absolute() {
        return None;
    }
    p.components()
        .all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
        .then_some(p)
}

async fn check_path(files: &dyn FileSystem, root: &Path, value: &str) -> ClaimCheckResult {
    let Some(rel) = relative(value) else {
        return ClaimCheckResult::OutsideWorkspace;
    };
    match files.stat(&root.join(rel), &ctx()).await {
        Ok(_) => ClaimCheckResult::Found,
        Err(ExecutionError::NotFound { .. }) => ClaimCheckResult::Missing,
        Err(ExecutionError::PathDenied { .. }) => ClaimCheckResult::OutsideWorkspace,
        Err(_) => ClaimCheckResult::Unchecked,
    }
}

/// Look for every needle; `None` for a needle means "not found and the walk
/// was not complete".
async fn find_symbols(
    files: &dyn FileSystem,
    root: &Path,
    needles: &[String],
    budget: ProbeBudget,
) -> Vec<Option<bool>> {
    let mut found = vec![false; needles.len()];
    let mut complete = true;
    let (mut dirs_listed, mut files_read, mut bytes_read) = (0usize, 0usize, 0u64);
    let mut queue: VecDeque<PathBuf> = VecDeque::from([PathBuf::new()]);
    'walk: while let Some(dir) = queue.pop_front() {
        if dirs_listed >= budget.max_dirs {
            complete = false;
            break;
        }
        dirs_listed += 1;
        let listing = match files
            .list_files(
                &root.join(&dir),
                ListOptions {
                    recursive: false,
                    max_entries: 10_000,
                },
                &ctx(),
            )
            .await
        {
            Ok(l) => l,
            Err(_) => {
                complete = false;
                continue;
            }
        };
        if listing.truncated {
            complete = false;
        }
        for entry in listing.entries {
            let rel = dir.join(&entry.path);
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            match entry.kind {
                FileKind::Directory => {
                    if !skip_dir(&entry.path) {
                        queue.push_back(rel);
                    }
                }
                FileKind::File if searchable_file(&rel_str) => {
                    if entry.size > budget.max_file_bytes {
                        continue;
                    }
                    if files_read >= budget.max_files
                        || bytes_read + entry.size > budget.max_total_bytes
                    {
                        complete = false;
                        break 'walk;
                    }
                    files_read += 1;
                    bytes_read += entry.size;
                    let Ok(bytes) = files
                        .read_file(&root.join(&rel), Some(budget.max_file_bytes), &ctx())
                        .await
                    else {
                        continue;
                    };
                    let text = String::from_utf8_lossy(&bytes);
                    for (i, n) in needles.iter().enumerate() {
                        if !found[i] && text.contains(n.as_str()) {
                            found[i] = true;
                        }
                    }
                    if found.iter().all(|f| *f) {
                        break 'walk;
                    }
                }
                // Symlinks are never followed; other kinds are not text.
                _ => {}
            }
        }
    }
    found
        .into_iter()
        .map(|f| {
            if f {
                Some(true)
            } else if complete {
                Some(false)
            } else {
                None
            }
        })
        .collect()
}

/// Check `claims` in the workspace at `root` through `executor`.
pub async fn check_claims(
    executor: &dyn Executor,
    root: &Path,
    claims: &[MemoryClaim],
    budget: ProbeBudget,
) -> Vec<ClaimCheckResult> {
    let Some(files) = executor.files() else {
        return vec![ClaimCheckResult::Unchecked; claims.len()];
    };
    let work = async {
        let mut out = vec![ClaimCheckResult::Unchecked; claims.len()];
        let mut symbol_slots = Vec::new();
        let mut needles = Vec::new();
        for (i, c) in claims.iter().enumerate() {
            match c.kind {
                ClaimKind::Path => out[i] = check_path(files, root, &c.value).await,
                ClaimKind::Symbol => {
                    let n = symbol_needle(&c.value);
                    if n.is_empty() {
                        continue;
                    }
                    symbol_slots.push(i);
                    needles.push(n);
                }
            }
        }
        if !needles.is_empty() {
            let found = find_symbols(files, root, &needles, budget).await;
            for (slot, f) in symbol_slots.into_iter().zip(found) {
                out[slot] = match f {
                    Some(true) => ClaimCheckResult::Found,
                    Some(false) => ClaimCheckResult::Missing,
                    None => ClaimCheckResult::Unchecked,
                };
            }
        }
        out
    };
    tokio::time::timeout(budget.timeout, work)
        .await
        .unwrap_or_else(|_| vec![ClaimCheckResult::Unchecked; claims.len()])
}

/// [`ClaimProbe`] over one executor (the `memory` tool uses the executor of
/// its call).
#[derive(Clone)]
pub struct ExecutorClaimProbe {
    executor: Arc<dyn Executor>,
    budget: ProbeBudget,
}

impl fmt::Debug for ExecutorClaimProbe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExecutorClaimProbe")
            .field("executor", self.executor.id())
            .finish_non_exhaustive()
    }
}

impl ExecutorClaimProbe {
    /// Probe through `executor`.
    #[must_use]
    pub fn new(executor: Arc<dyn Executor>) -> Self {
        Self {
            executor,
            budget: ProbeBudget::default(),
        }
    }
}

#[async_trait]
impl ClaimProbe for ExecutorClaimProbe {
    async fn check(
        &self,
        workspace: &MemoryWorkspace,
        claims: &[MemoryClaim],
    ) -> Vec<ClaimCheckResult> {
        check_claims(
            self.executor.as_ref(),
            Path::new(&workspace.root),
            claims,
            self.budget,
        )
        .await
    }
}

/// [`ClaimProbe`] that resolves the workspace's executor from a registry
/// (the context contributors, which run outside a tool call).
#[derive(Clone)]
pub struct RegistryClaimProbe {
    executors: Arc<ExecutorRegistry>,
    budget: ProbeBudget,
}

impl fmt::Debug for RegistryClaimProbe {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegistryClaimProbe").finish_non_exhaustive()
    }
}

impl RegistryClaimProbe {
    /// Probe through the executors of `executors`.
    #[must_use]
    pub fn new(executors: Arc<ExecutorRegistry>) -> Self {
        Self {
            executors,
            budget: ProbeBudget::default(),
        }
    }
}

#[async_trait]
impl ClaimProbe for RegistryClaimProbe {
    async fn check(
        &self,
        workspace: &MemoryWorkspace,
        claims: &[MemoryClaim],
    ) -> Vec<ClaimCheckResult> {
        let Ok(executor) = self.executors.get(&workspace.executor_id) else {
            return vec![ClaimCheckResult::Unchecked; claims.len()];
        };
        check_claims(
            executor.as_ref(),
            Path::new(&workspace.root),
            claims,
            self.budget,
        )
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_only() {
        assert!(relative("src/lib.rs").is_some());
        assert!(relative("./a.rs").is_some());
        assert!(relative("../a.rs").is_none());
        assert!(relative("/etc/passwd").is_none());
        assert!(relative("").is_none());
        assert!(relative("a/../../b").is_none());
    }
}
