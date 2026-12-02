//! [`RepoConversationSource`]: the agent loop's read-only view of a session,
//! over the repository ports and the executor registry.
//!
//! The loop never reads a repository itself (ADR 0007): everything it knows
//! about a session comes through `ConversationSource`. This implementation
//! reads the same store the fenced `StoreGateway` writes, so a runner that
//! resumes after a restart sees exactly what was committed.
//!
//! Project instruction files (`AGENTS.md`, `CLAUDE.md`, `.craft/instructions.md`)
//! are read **through the workspace's executor**, never with `std::fs`: the
//! executor's path guard confines the read to the workspace root, resolves
//! symlinks and applies the sensitive-path rules. The relative name is also
//! checked lexically here (no absolute path, no `..`).

use std::path::{Component, Path};
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{PortError, PortResult, TranscriptAnchor, TranscriptFilter};
use craft_application::services::Ports;
use craft_domain::entities::{ApprovalRule, CapturePolicy, Item, ProviderInvocation};
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::sequence::Sequence;
use craft_execution::{Actor, ExecContext, ExecutionError, ExecutorExt, ExecutorRegistry};
use craft_runtime::context::source::truncate_to_bytes;
use craft_runtime::context::{ConversationSource, SessionInfo};
use craft_runtime::seam::WorkspaceRef;

/// Transcript page size used when loading a whole conversation.
const ITEM_PAGE: u32 = 500;

/// How long approvals raised by a session stay open by default.
const DEFAULT_APPROVAL_TTL_SECS: i64 = 600;

/// `ConversationSource` over the durable store.
#[derive(Clone)]
pub struct RepoConversationSource {
    ports: Ports,
    executors: Arc<ExecutorRegistry>,
    approval_ttl_secs: i64,
}

impl std::fmt::Debug for RepoConversationSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RepoConversationSource")
            .field("approval_ttl_secs", &self.approval_ttl_secs)
            .finish_non_exhaustive()
    }
}

impl RepoConversationSource {
    /// Read sessions from `ports`; read project files through `executors`.
    #[must_use]
    pub fn new(ports: Ports, executors: Arc<ExecutorRegistry>) -> Self {
        Self {
            ports,
            executors,
            approval_ttl_secs: DEFAULT_APPROVAL_TTL_SECS,
        }
    }

    /// Override how long approvals stay open.
    #[must_use]
    pub fn with_approval_ttl_secs(mut self, secs: i64) -> Self {
        self.approval_ttl_secs = secs.max(1);
        self
    }
}

/// A workspace-relative file name with nothing that could leave the root.
fn safe_relative(relative: &str) -> bool {
    let path = Path::new(relative);
    !relative.is_empty()
        && !relative.contains('\0')
        && path.components().all(|c| matches!(c, Component::Normal(_)))
}

#[async_trait]
impl ConversationSource for RepoConversationSource {
    async fn session_info(&self, session: &SessionId) -> PortResult<SessionInfo> {
        let stored = self.ports.sessions.get(session).await?.value;
        Ok(SessionInfo {
            session_id: stored.id,
            project_id: stored.project_id,
            config: stored.config,
            capture_policy: CapturePolicy::default(),
            partial_stream_policy: self.ports.transcript.partial_stream_policy(),
            actor: Some(stored.owner_id),
            approval_rule: ApprovalRule::AnyApprover,
            approval_ttl_secs: self.approval_ttl_secs,
            delegation_depth: u32::from(stored.depth.get()),
        })
    }

    async fn items(&self, session: &SessionId) -> PortResult<Vec<Item>> {
        // Page backwards from the newest item; the result is in ordinal order.
        let mut all: Vec<Item> = Vec::new();
        let mut anchor = TranscriptAnchor::Latest;
        loop {
            let page = self
                .ports
                .transcript
                .page(session, anchor, ITEM_PAGE, &TranscriptFilter::default())
                .await?;
            let first = page.first_ordinal();
            let more = page.has_more_before;
            let mut items = page.items;
            items.extend(all);
            all = items;
            match (more, first) {
                (true, Some(f)) => anchor = TranscriptAnchor::Before(f),
                _ => break,
            }
        }
        Ok(all)
    }

    async fn head_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        self.ports.events.last_sequence(session).await
    }

    async fn provider_invocations(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        let all = self.ports.provider_invocations.list_by_turn(turn).await?;
        // A turn id names one session; never hand out another session's rows.
        Ok(all
            .into_iter()
            .filter(|i| i.session_id == *session)
            .collect())
    }

    async fn read_project_file(
        &self,
        workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>> {
        read_project_file(&self.executors, workspace, relative, max_bytes).await
    }
}

/// Project instruction files read through the local executors. The daemon's
/// [`RepoConversationSource`] and an out-of-process worker (whose durable
/// reads go over the worker channel) share this.
#[derive(Clone)]
pub struct ExecutorProjectFiles {
    executors: Arc<ExecutorRegistry>,
}

impl std::fmt::Debug for ExecutorProjectFiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutorProjectFiles")
            .finish_non_exhaustive()
    }
}

impl ExecutorProjectFiles {
    /// Read through `executors`.
    #[must_use]
    pub fn new(executors: Arc<ExecutorRegistry>) -> Self {
        Self { executors }
    }
}

#[async_trait]
impl craft_runtime::worker::remote::ProjectFileReader for ExecutorProjectFiles {
    async fn read_project_file(
        &self,
        workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>> {
        read_project_file(&self.executors, workspace, relative, max_bytes).await
    }
}

async fn read_project_file(
    executors: &ExecutorRegistry,
    workspace: &WorkspaceRef,
    relative: &str,
    max_bytes: usize,
) -> PortResult<Option<String>> {
    {
        if !safe_relative(relative) {
            return Err(PortError::Constraint(
                "project file names must be workspace-relative".to_owned(),
            ));
        }
        let executor = match executors.get(&workspace.executor_id) {
            Ok(e) => e,
            Err(_) => executors
                .default_executor()
                .map_err(|e| PortError::Unavailable(format!("no executor: {e}")))?,
        };
        let files = executor
            .require_files()
            .map_err(|e| PortError::Unsupported(e.to_string()))?;
        let path = workspace.root.join(relative);
        let ctx = ExecContext::new().with_actor(Actor {
            session_id: None,
            runtime_id: None,
            label: "project-instructions".to_owned(),
        });
        // No per-call limit: the executor's own file cap bounds the read, and a
        // file longer than `max_bytes` is truncated here instead of dropped.
        match files.read_file(&path, None, &ctx).await {
            Ok(bytes) => Ok(Some(truncate_to_bytes(
                &String::from_utf8_lossy(&bytes),
                max_bytes,
            ))),
            // Absent, unreadable-by-policy and oversized files are simply not
            // contributed; the turn does not fail on project instructions.
            Err(
                ExecutionError::NotFound { .. }
                | ExecutionError::PathDenied { .. }
                | ExecutionError::TooLarge { .. },
            ) => Ok(None),
            Err(e) => Err(PortError::Unavailable(format!(
                "cannot read project file `{relative}`: {e}"
            ))),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_names_cannot_escape() {
        assert!(safe_relative("AGENTS.md"));
        assert!(safe_relative(".craft/instructions.md"));
        assert!(!safe_relative(""));
        assert!(!safe_relative("/etc/passwd"));
        assert!(!safe_relative("../secret"));
        assert!(!safe_relative("a/../../b"));
        assert!(!safe_relative("./a"));
        assert!(!safe_relative("a\0b"));
    }
}
