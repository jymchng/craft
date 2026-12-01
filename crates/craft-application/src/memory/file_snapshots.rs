//! In-memory doubles of the file snapshot ports (ADR 0018), for tests.
//!
//! [`MemoryWorkspaceFiles`] models a workspace as a map from `(root, path)`
//! to an entry. It applies the same path rules as the real adapter (no
//! absolute paths, no `..`, never through a symlink), so service tests
//! exercise the refusal paths too.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::{SessionId, ToolExecutionId};
use sha2::{Digest, Sha256};

use crate::ports::{
    FileSnapshot, FileSnapshotRepo, FileState, NewFileSnapshot, PortError, PortResult, PreImage,
    RewindRecord, RewindStatus, ShellCaveat, SnapshotBlobStore, WorkspaceFiles,
};
use crate::services::rewind::is_safe_relative;

/// Lowercase hex SHA-256 of `bytes`.
#[must_use]
pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(64);
    for b in digest {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Default)]
struct RepoState {
    next_seq: i64,
    rows: Vec<FileSnapshot>,
    caveats: Vec<ShellCaveat>,
    rewinds: Vec<RewindRecord>,
}

/// In-memory [`FileSnapshotRepo`].
#[derive(Debug, Default)]
pub struct MemoryFileSnapshotRepo {
    state: Mutex<RepoState>,
}

impl MemoryFileSnapshotRepo {
    /// Empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }
}

#[async_trait]
impl FileSnapshotRepo for MemoryFileSnapshotRepo {
    async fn record_snapshot(&self, snapshot: NewFileSnapshot) -> PortResult<Option<FileSnapshot>> {
        let mut s = lock(&self.state);
        if s.rows.iter().any(|r| {
            r.snapshot.tool_execution_id == snapshot.tool_execution_id
                && r.snapshot.path == snapshot.path
        }) {
            return Ok(None);
        }
        s.next_seq += 1;
        let row = FileSnapshot {
            seq: s.next_seq,
            snapshot,
            post: None,
            pruned: false,
        };
        s.rows.push(row.clone());
        Ok(Some(row))
    }

    async fn record_post_image(
        &self,
        tool_execution: &ToolExecutionId,
        path: &str,
        state: &FileState,
    ) -> PortResult<()> {
        let mut s = lock(&self.state);
        for r in &mut s.rows {
            if r.snapshot.tool_execution_id == *tool_execution && r.snapshot.path == path {
                r.post = Some(state.clone());
            }
        }
        Ok(())
    }

    async fn record_caveat(&self, caveat: ShellCaveat) -> PortResult<()> {
        let mut s = lock(&self.state);
        if !s
            .caveats
            .iter()
            .any(|c| c.tool_execution_id == caveat.tool_execution_id)
        {
            s.caveats.push(caveat);
        }
        Ok(())
    }

    async fn list_snapshots(&self, session: &SessionId) -> PortResult<Vec<FileSnapshot>> {
        Ok(lock(&self.state)
            .rows
            .iter()
            .filter(|r| r.snapshot.session_id == *session)
            .cloned()
            .collect())
    }

    async fn list_caveats(&self, session: &SessionId) -> PortResult<Vec<ShellCaveat>> {
        Ok(lock(&self.state)
            .caveats
            .iter()
            .filter(|c| c.session_id == *session)
            .cloned()
            .collect())
    }

    async fn mark_pruned(&self, seqs: &[i64]) -> PortResult<()> {
        let mut s = lock(&self.state);
        for r in &mut s.rows {
            if seqs.contains(&r.seq) {
                r.pruned = true;
            }
        }
        Ok(())
    }

    async fn blob_in_use(&self, sha256: &str) -> PortResult<bool> {
        Ok(lock(&self.state)
            .rows
            .iter()
            .any(|r| !r.pruned && r.snapshot.blob_sha256.as_deref() == Some(sha256)))
    }

    async fn begin_rewind(&self, record: RewindRecord) -> PortResult<()> {
        let mut s = lock(&self.state);
        if s.rewinds.iter().any(|r| r.rewind_id == record.rewind_id) {
            return Err(PortError::AlreadyExists {
                entity: "rewind",
                id: record.rewind_id,
            });
        }
        s.rewinds.push(record);
        Ok(())
    }

    async fn finish_rewind(
        &self,
        rewind_id: &str,
        status: RewindStatus,
        summary: serde_json::Value,
        at: DateTime<Utc>,
    ) -> PortResult<()> {
        let mut s = lock(&self.state);
        let r = s
            .rewinds
            .iter_mut()
            .find(|r| r.rewind_id == rewind_id)
            .ok_or_else(|| PortError::NotFound {
                entity: "rewind",
                id: rewind_id.to_owned(),
            })?;
        r.status = status;
        r.summary = Some(summary);
        r.finished_at = Some(at);
        Ok(())
    }

    async fn list_rewinds(&self, session: &SessionId) -> PortResult<Vec<RewindRecord>> {
        Ok(lock(&self.state)
            .rewinds
            .iter()
            .filter(|r| r.session_id == *session)
            .cloned()
            .collect())
    }
}

/// In-memory [`SnapshotBlobStore`].
#[derive(Debug, Default)]
pub struct MemorySnapshotBlobs {
    blobs: Mutex<HashMap<String, Vec<u8>>>,
}

impl MemorySnapshotBlobs {
    /// Empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Number of stored blobs.
    #[must_use]
    pub fn len(&self) -> usize {
        lock(&self.blobs).len()
    }

    /// Whether no blob is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Overwrite a blob's bytes (corruption tests).
    pub fn corrupt(&self, sha256: &str, bytes: Vec<u8>) {
        lock(&self.blobs).insert(sha256.to_owned(), bytes);
    }
}

#[async_trait]
impl SnapshotBlobStore for MemorySnapshotBlobs {
    async fn put(&self, bytes: &[u8]) -> PortResult<String> {
        let sha = sha256_hex(bytes);
        lock(&self.blobs)
            .entry(sha.clone())
            .or_insert_with(|| bytes.to_vec());
        Ok(sha)
    }

    async fn get(&self, sha256: &str) -> PortResult<Vec<u8>> {
        let bytes = lock(&self.blobs)
            .get(sha256)
            .cloned()
            .ok_or_else(|| PortError::NotFound {
                entity: "snapshot_blob",
                id: sha256.to_owned(),
            })?;
        if sha256_hex(&bytes) != sha256 {
            return Err(PortError::Corrupt(format!(
                "snapshot blob {sha256} does not match its hash"
            )));
        }
        Ok(bytes)
    }

    async fn delete(&self, sha256: &str) -> PortResult<()> {
        lock(&self.blobs).remove(sha256);
        Ok(())
    }
}

/// One entry of a [`MemoryWorkspaceFiles`] workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MemoryEntry {
    /// A regular file.
    File {
        /// Content.
        bytes: Vec<u8>,
        /// Permission bits.
        mode: u32,
    },
    /// A symlink (never followed).
    Symlink {
        /// Target, informational.
        target: String,
    },
    /// A directory.
    Dir,
}

/// In-memory [`WorkspaceFiles`].
#[derive(Debug, Default)]
pub struct MemoryWorkspaceFiles {
    entries: Mutex<BTreeMap<(PathBuf, String), MemoryEntry>>,
}

impl MemoryWorkspaceFiles {
    /// Empty.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Put a file (test setup or an "outside" modification).
    pub fn put(&self, root: &Path, rel: &str, bytes: &[u8], mode: u32) {
        lock(&self.entries).insert(
            (root.to_path_buf(), rel.to_owned()),
            MemoryEntry::File {
                bytes: bytes.to_vec(),
                mode,
            },
        );
    }

    /// Put an arbitrary entry.
    pub fn put_entry(&self, root: &Path, rel: &str, entry: MemoryEntry) {
        lock(&self.entries).insert((root.to_path_buf(), rel.to_owned()), entry);
    }

    /// Remove an entry.
    pub fn delete(&self, root: &Path, rel: &str) {
        lock(&self.entries).remove(&(root.to_path_buf(), rel.to_owned()));
    }

    /// Read an entry.
    #[must_use]
    pub fn get(&self, root: &Path, rel: &str) -> Option<MemoryEntry> {
        lock(&self.entries)
            .get(&(root.to_path_buf(), rel.to_owned()))
            .cloned()
    }

    fn check(&self, root: &Path, rel: &str) -> PortResult<()> {
        if !is_safe_relative(rel) {
            return Err(PortError::Constraint(
                "path must be workspace-relative without `..`".to_owned(),
            ));
        }
        let entries = lock(&self.entries);
        let parts: Vec<&str> = rel.split('/').collect();
        for i in 1..parts.len() {
            let prefix = parts[..i].join("/");
            if matches!(
                entries.get(&(root.to_path_buf(), prefix)),
                Some(MemoryEntry::Symlink { .. })
            ) {
                return Err(PortError::Constraint(
                    "a parent directory is a symlink".to_owned(),
                ));
            }
        }
        Ok(())
    }
}

#[async_trait]
impl WorkspaceFiles for MemoryWorkspaceFiles {
    async fn read_pre_image(
        &self,
        root: &Path,
        rel: &str,
        max_bytes: u64,
    ) -> PortResult<PreImage> {
        self.check(root, rel)?;
        Ok(match self.get(root, rel) {
            None => PreImage::Missing,
            Some(MemoryEntry::File { bytes, mode }) => {
                if bytes.len() as u64 > max_bytes {
                    PreImage::TooLarge {
                        size: bytes.len() as u64,
                        mode: Some(mode),
                    }
                } else {
                    PreImage::File {
                        bytes,
                        mode: Some(mode),
                    }
                }
            }
            Some(MemoryEntry::Symlink { .. }) => PreImage::Other {
                what: "symlink".to_owned(),
            },
            Some(MemoryEntry::Dir) => PreImage::Other {
                what: "directory".to_owned(),
            },
        })
    }

    async fn current_state(&self, root: &Path, rel: &str) -> PortResult<FileState> {
        self.check(root, rel)?;
        Ok(match self.get(root, rel) {
            None => FileState::Missing,
            Some(MemoryEntry::File { bytes, .. }) => FileState::File {
                sha256: sha256_hex(&bytes),
            },
            Some(MemoryEntry::Symlink { .. }) => FileState::Other {
                what: "symlink".to_owned(),
            },
            Some(MemoryEntry::Dir) => FileState::Other {
                what: "directory".to_owned(),
            },
        })
    }

    async fn write_file(
        &self,
        root: &Path,
        rel: &str,
        bytes: &[u8],
        mode: Option<u32>,
    ) -> PortResult<()> {
        self.check(root, rel)?;
        if matches!(
            self.get(root, rel),
            Some(MemoryEntry::Symlink { .. } | MemoryEntry::Dir)
        ) {
            return Err(PortError::Constraint("not a regular file".to_owned()));
        }
        self.put(root, rel, bytes, mode.unwrap_or(0o644));
        Ok(())
    }

    async fn remove_file(&self, root: &Path, rel: &str) -> PortResult<()> {
        self.check(root, rel)?;
        match self.get(root, rel) {
            None => Ok(()),
            Some(MemoryEntry::File { .. }) => {
                self.delete(root, rel);
                Ok(())
            }
            Some(_) => Err(PortError::Constraint("not a regular file".to_owned())),
        }
    }
}
