//! The control plane's handle on session scratch directories (ADR 0030).
//!
//! A scratch directory is a per-session directory on the host that runs the
//! session's tools, owned by the control plane: it decides where the
//! directory is, tells clients, and removes it when the session is deleted.
//! The directory is plain files; nothing about it is stored in the database,
//! because its path is a pure function of the session id.

use std::fmt;
use std::path::PathBuf;

use async_trait::async_trait;
use craft_domain::ids::SessionId;

use super::PortResult;

/// Where session scratch directories are and how they are removed.
#[async_trait]
pub trait ScratchSpace: Send + Sync + fmt::Debug {
    /// Absolute path of `session`'s scratch directory. `None` when scratch
    /// directories are not offered. The directory is created lazily, before
    /// the session's first turn runs, so it may not exist yet.
    fn session_dir(&self, session: &SessionId) -> Option<PathBuf>;

    /// Remove `session`'s scratch directory and stop serving it to tools.
    /// `Ok(true)` when something was removed, `Ok(false)` when there was
    /// nothing to remove. Never touches anything outside the scratch root.
    async fn remove(&self, session: &SessionId) -> PortResult<bool>;
}

/// A deployment without scratch directories.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoScratchSpace;

#[async_trait]
impl ScratchSpace for NoScratchSpace {
    fn session_dir(&self, _session: &SessionId) -> Option<PathBuf> {
        None
    }

    async fn remove(&self, _session: &SessionId) -> PortResult<bool> {
        Ok(false)
    }
}
