//! [`FileSnapshotRecorder`]: the [`FileMutationHook`] implementation that
//! records pre-images, post-images and shell caveats, and applies retention.

use std::collections::{BTreeSet, HashMap};
use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{SnapshotPruneReason, SnapshotPrunedPayload};
use craft_domain::ids::{SessionId, TurnId};

use super::SnapshotDeps;
use super::policy::{looks_binary, relative_to_root};
use crate::ports::{
    AppendOptions, FileEffect, FileMutation, FileMutationHook, FileSnapshot, FileState,
    NewFileSnapshot, PreImage, ShellCaveat,
};
use crate::services::context::ServiceContext;
use crate::services::error::{ServiceError, ServiceResult};

/// Records file snapshots for the tool runtime. Fail-open: every error is
/// logged and the affected path is simply not restorable.
#[derive(Clone)]
pub struct FileSnapshotRecorder {
    ctx: Arc<ServiceContext>,
    deps: SnapshotDeps,
    retention: Arc<tokio::sync::Mutex<()>>,
}

impl fmt::Debug for FileSnapshotRecorder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FileSnapshotRecorder")
            .field("policy", &self.deps.policy)
            .finish_non_exhaustive()
    }
}

impl FileSnapshotRecorder {
    /// A recorder over `deps`; events go through `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, deps: SnapshotDeps) -> Self {
        Self {
            ctx,
            deps,
            retention: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    async fn record_pre_image(&self, m: &FileMutation, abs: &std::path::Path) {
        let policy = &self.deps.policy;
        let base = |path: String| NewFileSnapshot {
            session_id: m.session_id,
            turn_id: m.turn_id,
            tool_execution_id: m.tool_execution_id,
            tool_name: m.tool_name.clone(),
            workspace_root: m.workspace_root.to_string_lossy().into_owned(),
            path,
            existed_before: true,
            mode: None,
            size: 0,
            blob_sha256: None,
            not_restorable: None,
            created_at: self.ctx.now(),
        };
        let Some(rel) = relative_to_root(&m.workspace_root, abs) else {
            let mut row = base(abs.to_string_lossy().into_owned());
            row.not_restorable = Some("outside the workspace root".to_owned());
            self.insert(row).await;
            return;
        };
        let mut row = base(rel.clone());
        if policy.is_ignored(&rel) {
            row.not_restorable = Some("ignored by the snapshot policy".to_owned());
            self.insert(row).await;
            return;
        }
        match self
            .deps
            .files
            .read_pre_image(&m.workspace_root, &rel, policy.max_file_bytes)
            .await
        {
            Ok(PreImage::Missing) => {
                row.existed_before = false;
            }
            Ok(PreImage::File { bytes, mode }) => {
                row.mode = mode;
                row.size = bytes.len() as u64;
                if policy.skip_binary && looks_binary(&bytes) {
                    row.not_restorable =
                        Some("binary file skipped by the snapshot policy".to_owned());
                } else {
                    match self.deps.blobs.put(&bytes).await {
                        Ok(sha) => row.blob_sha256 = Some(sha),
                        Err(e) => {
                            tracing::warn!(error = %e, "file snapshot blob could not be stored");
                            row.not_restorable = Some("pre-image could not be stored".to_owned());
                        }
                    }
                }
            }
            Ok(PreImage::TooLarge { size, mode }) => {
                row.size = size;
                row.mode = mode;
                row.not_restorable = Some(format!(
                    "larger than the {}-byte snapshot cap",
                    policy.max_file_bytes
                ));
            }
            Ok(PreImage::Other { what }) => {
                row.not_restorable = Some(format!("not a regular file ({what})"));
            }
            Err(e) => {
                tracing::warn!(error = %e, "file pre-image could not be read");
                row.not_restorable = Some("pre-image could not be read".to_owned());
            }
        }
        self.insert(row).await;
    }

    async fn insert(&self, row: NewFileSnapshot) {
        if let Err(e) = self.deps.repo.record_snapshot(row).await {
            tracing::warn!(error = %e, "file snapshot could not be recorded");
        }
    }

    async fn record_post_image(&self, m: &FileMutation, abs: &std::path::Path) {
        let Some(rel) = relative_to_root(&m.workspace_root, abs) else {
            return;
        };
        let state = match self.deps.files.current_state(&m.workspace_root, &rel).await {
            Ok(s) => s,
            Err(e) => {
                tracing::debug!(error = %e, "post-image could not be read");
                FileState::Other {
                    what: "unreadable".to_owned(),
                }
            }
        };
        if let Err(e) = self
            .deps
            .repo
            .record_post_image(&m.tool_execution_id, &rel, &state)
            .await
        {
            tracing::warn!(error = %e, "file post-image could not be recorded");
        }
    }

    /// Apply the retention policy to `session`: prune the oldest turns while
    /// the session keeps more than `keep_turns` turns with snapshots or more
    /// than `max_session_bytes` pre-image bytes. Emits `snapshot.pruned`.
    pub async fn apply_retention(&self, session: &SessionId) -> ServiceResult<()> {
        let _guard = self.retention.lock().await;
        let rows = self.deps.repo.list_snapshots(session).await?;
        let live: Vec<&FileSnapshot> = rows.iter().filter(|r| !r.pruned).collect();
        // Turns in order of their first snapshot.
        let mut order: Vec<TurnId> = Vec::new();
        let mut bytes: HashMap<TurnId, u64> = HashMap::new();
        for r in &live {
            let t = r.snapshot.turn_id;
            if !bytes.contains_key(&t) {
                order.push(t);
            }
            let add = if r.snapshot.blob_sha256.is_some() {
                r.snapshot.size
            } else {
                0
            };
            *bytes.entry(t).or_default() += add;
        }
        let policy = &self.deps.policy;
        let keep = usize::try_from(policy.keep_turns.max(1)).unwrap_or(usize::MAX);
        let mut total: u64 = bytes.values().sum();
        let mut pruned_turns = Vec::new();
        let mut reason = None;
        let mut idx = 0;
        while order.len() - idx > keep {
            let t = order[idx];
            total -= bytes.get(&t).copied().unwrap_or(0);
            pruned_turns.push(t);
            reason.get_or_insert(SnapshotPruneReason::TurnLimit);
            idx += 1;
        }
        while total > policy.max_session_bytes && order.len() - idx > 1 {
            let t = order[idx];
            total -= bytes.get(&t).copied().unwrap_or(0);
            pruned_turns.push(t);
            reason.get_or_insert(SnapshotPruneReason::ByteLimit);
            idx += 1;
        }
        let Some(reason) = reason else {
            return Ok(());
        };
        let set: BTreeSet<TurnId> = pruned_turns.iter().copied().collect();
        let victims: Vec<&FileSnapshot> = live
            .iter()
            .copied()
            .filter(|r| set.contains(&r.snapshot.turn_id))
            .collect();
        let seqs: Vec<i64> = victims.iter().map(|r| r.seq).collect();
        self.deps.repo.mark_pruned(&seqs).await?;
        let mut freed = 0u64;
        let shas: BTreeSet<&str> = victims
            .iter()
            .filter_map(|r| r.snapshot.blob_sha256.as_deref())
            .collect();
        for r in &victims {
            if r.snapshot.blob_sha256.is_some() {
                freed += r.snapshot.size;
            }
        }
        for sha in shas {
            if !self.deps.repo.blob_in_use(sha).await? {
                self.deps.blobs.delete(sha).await?;
            }
        }
        let cmd = self.ctx.system_command("snapshot.prune");
        let event = self.ctx.event(
            &cmd,
            *session,
            EventPayload::SnapshotPruned(SnapshotPrunedPayload {
                turn_ids: pruned_turns,
                snapshots: u32::try_from(seqs.len()).unwrap_or(u32::MAX),
                bytes: freed,
                reason,
            }),
        )?;
        self.ctx
            .ports
            .events
            .append(session, vec![event], AppendOptions::default())
            .await
            .map_err(ServiceError::from)?;
        Ok(())
    }
}

#[async_trait]
impl FileMutationHook for FileSnapshotRecorder {
    async fn before_mutation(&self, m: &FileMutation) {
        match &m.effect {
            FileEffect::Paths(paths) => {
                for p in paths {
                    self.record_pre_image(m, p).await;
                }
            }
            FileEffect::Unrestorable { reason } => {
                let caveat = ShellCaveat {
                    session_id: m.session_id,
                    turn_id: m.turn_id,
                    tool_execution_id: m.tool_execution_id,
                    tool_name: m.tool_name.clone(),
                    reason: reason.clone(),
                    created_at: self.ctx.now(),
                };
                if let Err(e) = self.deps.repo.record_caveat(caveat).await {
                    tracing::warn!(error = %e, "shell caveat could not be recorded");
                }
            }
        }
    }

    async fn after_mutation(&self, m: &FileMutation) {
        let FileEffect::Paths(paths) = &m.effect else {
            return;
        };
        for p in paths {
            self.record_post_image(m, p).await;
        }
        if let Err(e) = self.apply_retention(&m.session_id).await {
            tracing::warn!(error = %e, "snapshot retention failed");
        }
    }
}
