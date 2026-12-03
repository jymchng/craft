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
//!
//! # Fork lineage
//!
//! A session created by `session.fork` (or by a conversation rewind, ADR
//! 0021) starts with no items of its own. Its `metadata["forked_from"]`
//! names the source session and the fork point; `items` prepends the source's
//! items up to that point (inclusive, or exclusive when the lineage says
//! `exclusive`), recursively for forks of forks, and renumbers the ordinals of
//! the combined view `1..`. The inherited prefix never changes, so the view is
//! stable across calls.

use std::collections::HashMap;
use std::path::{Component, Path};
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{
    InstructionActivation, InstructionActivationRepo, MAX_PAGE_LIMIT, PageRequest, PortError,
    PortResult, TranscriptAnchor, TranscriptFilter,
};
use craft_application::services::Ports;
use craft_domain::entities::{ApprovalRule, CapturePolicy, Item, ProviderInvocation, Session};
use craft_domain::events::payloads::ForkPoint;
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::sequence::{Ordinal, Sequence};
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
    activations: Option<Arc<dyn InstructionActivationRepo>>,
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
            activations: None,
        }
    }

    /// Read durable on-demand instruction activations from `repo`
    /// (migration 0022).
    #[must_use]
    pub fn with_instruction_activations(
        mut self,
        repo: Arc<dyn InstructionActivationRepo>,
    ) -> Self {
        self.activations = Some(repo);
        self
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
        let own = self.own_items(session).await?;
        let record = self.ports.sessions.get(session).await?.value;
        let inherited = self.inherited_items(&record, MAX_LINEAGE_DEPTH).await?;
        Ok(splice_lineage(inherited, own))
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
        self.read_project_file_impl(workspace, relative, max_bytes)
            .await
    }

    async fn instruction_activations(
        &self,
        session: &SessionId,
    ) -> PortResult<Vec<InstructionActivation>> {
        let Some(repo) = &self.activations else {
            return Ok(Vec::new());
        };
        // A fork inherits the activations its source had, then its own.
        craft_application::services::session_activations(&self.ports, repo.as_ref(), session).await
    }
}

/// Forks nest at most this deep when their lineage is resolved.
const MAX_LINEAGE_DEPTH: u32 = 8;

/// The fork lineage recorded in `metadata["forked_from"]` by `session.fork`.
#[derive(Debug, serde::Deserialize)]
struct Lineage {
    session_id: String,
    fork_point: ForkPoint,
    #[serde(default)]
    exclusive: bool,
}

/// Inherited items first, then the session's own; ordinals are renumbered
/// `1..` so the view is in strict ordinal order (stable across calls, since
/// the inherited prefix never changes).
fn splice_lineage(inherited: Vec<Item>, own: Vec<Item>) -> Vec<Item> {
    if inherited.is_empty() {
        return own;
    }
    let mut all = inherited;
    all.extend(own);
    for (i, item) in all.iter_mut().enumerate() {
        if let Ok(o) = Ordinal::new(i as u64 + 1) {
            item.ordinal = o;
        }
    }
    all
}

impl RepoConversationSource {
    /// Items of the conversation `session` was forked from, up to its fork
    /// point (recursively, bounded). A session that is not a fork, or whose
    /// lineage cannot be read, inherits nothing.
    fn inherited_items<'a>(
        &'a self,
        session: &'a Session,
        depth: u32,
    ) -> futures::future::BoxFuture<'a, PortResult<Vec<Item>>> {
        Box::pin(async move {
            let Some(raw) = session.metadata.get("forked_from") else {
                return Ok(Vec::new());
            };
            let Ok(lineage) = serde_json::from_value::<Lineage>(raw.clone()) else {
                return Ok(Vec::new());
            };
            let Ok(source_id) = lineage.session_id.parse::<SessionId>() else {
                return Ok(Vec::new());
            };
            if depth == 0 || source_id == session.id {
                return Ok(Vec::new());
            }
            let source = match self.ports.sessions.get(&source_id).await {
                Ok(s) => s.value,
                Err(PortError::NotFound { .. }) => return Ok(Vec::new()),
                Err(e) => return Err(e),
            };
            let own = self.own_items(&source_id).await?;
            let cut = self
                .cut_items(&source_id, own, &lineage, session.created_at)
                .await?;
            let upstream = self.inherited_items(&source, depth - 1).await?;
            let mut all = upstream;
            all.extend(cut);
            Ok(all)
        })
    }

    /// The source's own items up to the fork point.
    async fn cut_items(
        &self,
        source: &SessionId,
        items: Vec<Item>,
        lineage: &Lineage,
        forked_at: chrono::DateTime<chrono::Utc>,
    ) -> PortResult<Vec<Item>> {
        Ok(match lineage.fork_point {
            ForkPoint::Turn(t) => {
                let turns = self.turn_ordinals(source).await?;
                let Some(limit) = turns.get(&t).copied() else {
                    return Ok(Vec::new());
                };
                items
                    .into_iter()
                    .filter(|i| {
                        turns.get(&i.turn_id).is_some_and(|o| {
                            if lineage.exclusive {
                                *o < limit
                            } else {
                                *o <= limit
                            }
                        })
                    })
                    .collect()
            }
            ForkPoint::Item(id) => {
                let Some(limit) = items.iter().find(|i| i.id == id).map(|i| i.ordinal) else {
                    return Ok(Vec::new());
                };
                items
                    .into_iter()
                    .filter(|i| {
                        if lineage.exclusive {
                            i.ordinal < limit
                        } else {
                            i.ordinal <= limit
                        }
                    })
                    .collect()
            }
            ForkPoint::EntireConversation | ForkPoint::Checkpoint(_) => items
                .into_iter()
                .filter(|i| i.created_at <= forked_at)
                .collect(),
        })
    }

    async fn turn_ordinals(&self, session: &SessionId) -> PortResult<HashMap<TurnId, u64>> {
        let mut out = HashMap::new();
        let mut page = PageRequest::first(MAX_PAGE_LIMIT);
        loop {
            let p = self.ports.turns.list_by_session(session, &page).await?;
            for t in p.items {
                out.insert(t.value.id, t.value.ordinal.get());
            }
            match p.next_cursor {
                Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                None => break,
            }
        }
        Ok(out)
    }

    async fn own_items(&self, session: &SessionId) -> PortResult<Vec<Item>> {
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

    async fn read_project_file_impl(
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
