//! File operation types.

use std::path::PathBuf;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Kind of a file-system entry. Symlinks are reported as such and never
/// traversed by listings.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileKind {
    /// Regular file.
    File,
    /// Directory.
    Directory,
    /// Symbolic link.
    Symlink,
    /// Anything else (socket, device, ...).
    Other,
}

/// Metadata for a path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStat {
    /// Kind.
    pub kind: FileKind,
    /// Size in bytes (0 for directories on some platforms).
    pub size: u64,
    /// Last modification time, when available.
    pub modified: Option<DateTime<Utc>>,
    /// Whether the entry is read-only.
    pub readonly: bool,
}

/// One entry of a directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntryInfo {
    /// Path relative to the listed directory, `/`-separated.
    pub path: String,
    /// Kind (symlinks are not followed).
    pub kind: FileKind,
    /// Size in bytes.
    pub size: u64,
}

/// A directory listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirListing {
    /// Entries, sorted by path.
    pub entries: Vec<DirEntryInfo>,
    /// Whether the listing stopped at `max_entries`.
    pub truncated: bool,
}

/// Options for listing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListOptions {
    /// Descend into subdirectories (never through symlinks).
    pub recursive: bool,
    /// Maximum number of entries returned.
    pub max_entries: usize,
}

impl Default for ListOptions {
    fn default() -> Self {
        Self {
            recursive: false,
            max_entries: 10_000,
        }
    }
}

/// Options for writing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteOptions {
    /// Create missing parent directories.
    pub create_parents: bool,
    /// Replace an existing file. When `false` and the file exists, the write
    /// fails with `AlreadyExists`.
    pub overwrite: bool,
}

impl Default for WriteOptions {
    fn default() -> Self {
        Self {
            create_parents: false,
            overwrite: true,
        }
    }
}

/// Outcome of a write.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WriteOutcome {
    /// Bytes written.
    pub bytes_written: u64,
    /// Whether the file did not exist before.
    pub created: bool,
    /// Final path as seen by the executor (resolved).
    pub path: PathBuf,
}
