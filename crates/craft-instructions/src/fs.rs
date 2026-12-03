//! [`InstructionFs`]: the only way the resolver reads anything.
//!
//! The resolver has no I/O of its own. The daemon implements this port over
//! the workspace's executor (whose path guard confines reads to the allowed
//! roots, resolves symlinks and applies the sensitive-path rules); tests use
//! [`MemoryFs`].
//!
//! Paths are absolute and `/`-separated. Implementations must not follow a
//! symlink out of the roots they serve: an escape is reported as
//! [`FsError::Denied`], never read.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;

/// Why a read failed. Absent files are `Ok(None)`, not errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FsError {
    /// The path is outside what the reader may serve (path guard, sensitive
    /// path, symlink escape).
    #[error("access denied: {0}")]
    Denied(String),
    /// The file is larger than the requested cap.
    #[error("file is larger than {max_bytes} bytes")]
    TooLarge {
        /// The cap that was exceeded.
        max_bytes: u64,
    },
    /// Anything else (executor unavailable, I/O failure). Never contains
    /// file content.
    #[error("{0}")]
    Unavailable(String),
}

/// Read-only file access for the resolver. See the module docs.
#[async_trait]
pub trait InstructionFs: Send + Sync + Debug {
    /// The bytes of the regular file at `path`, or `Ok(None)` when nothing
    /// (or a directory) is there. Fails with [`FsError::TooLarge`] rather than
    /// truncating when the file exceeds `max_bytes`.
    async fn read(&self, path: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, FsError>;

    /// Markdown files (`*.md`) below `dir`, recursively, as `/`-separated
    /// paths relative to `dir`, sorted. `Ok(empty)` when `dir` does not
    /// exist. Implementations bound the walk.
    async fn list_markdown(&self, dir: &str) -> Result<Vec<String>, FsError>;
}

#[derive(Debug, Default)]
struct MemoryState {
    files: BTreeMap<String, Vec<u8>>,
    denied: BTreeSet<String>,
    reads: u64,
}

/// An in-memory [`InstructionFs`] for tests and examples.
#[derive(Debug, Default)]
pub struct MemoryFs {
    state: Mutex<MemoryState>,
}

impl MemoryFs {
    /// An empty file system.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, MemoryState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Create or replace a file.
    pub fn set(&self, path: impl Into<String>, content: impl Into<Vec<u8>>) {
        self.lock().files.insert(path.into(), content.into());
    }

    /// Remove a file.
    pub fn remove(&self, path: &str) {
        self.lock().files.remove(path);
    }

    /// Deny every path below `prefix` (as a path guard would).
    pub fn deny(&self, prefix: impl Into<String>) {
        self.lock().denied.insert(prefix.into());
    }

    /// How many `read` calls were served.
    #[must_use]
    pub fn reads(&self) -> u64 {
        self.lock().reads
    }
}

fn under(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    path == dir || path.strip_prefix(dir).is_some_and(|r| r.starts_with('/'))
}

#[async_trait]
impl InstructionFs for MemoryFs {
    async fn read(&self, path: &str, max_bytes: u64) -> Result<Option<Vec<u8>>, FsError> {
        let mut st = self.lock();
        st.reads += 1;
        if st.denied.iter().any(|d| under(path, d)) {
            return Err(FsError::Denied(path.to_owned()));
        }
        match st.files.get(path) {
            Some(b) if b.len() as u64 > max_bytes => Err(FsError::TooLarge { max_bytes }),
            Some(b) => Ok(Some(b.clone())),
            None => Ok(None),
        }
    }

    async fn list_markdown(&self, dir: &str) -> Result<Vec<String>, FsError> {
        let st = self.lock();
        if st.denied.iter().any(|d| under(dir, d)) {
            return Err(FsError::Denied(dir.to_owned()));
        }
        let prefix = format!("{}/", dir.trim_end_matches('/'));
        Ok(st
            .files
            .keys()
            .filter_map(|p| p.strip_prefix(&prefix))
            .filter(|rel| rel.ends_with(".md"))
            .map(str::to_owned)
            .collect())
    }
}
