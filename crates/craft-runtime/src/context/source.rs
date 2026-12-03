//! [`ConversationSource`]: read-only access to the durable session state the
//! agent loop needs.
//!
//! The runtime lives in the execution plane and never owns durable state
//! (CLAUDE.md §6.1). Everything it **writes** goes through the fenced
//! `WorkerGateway`; everything it **reads** about the session (the transcript,
//! session configuration, interrupted provider attempts, project instruction
//! files) goes through this trait. The supervisor side implements it over the
//! repositories (or over the wire for a remote worker); tests use
//! [`InMemoryConversationSource`] or a store-backed implementation.
//!
//! Reads are *never* used to bypass fencing: a stale worker reading is harmless,
//! its writes are rejected.

use std::collections::BTreeMap;
use std::fmt::Debug;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use craft_application::ports::{InstructionActivation, PortError, PortResult};
use craft_domain::entities::{
    ApprovalRule, CapturePolicy, Item, PartialStreamPolicy, ProviderInvocation, SessionConfig,
};
use craft_domain::ids::{ProjectId, SessionId, TurnId, UserId};
use craft_domain::sequence::Sequence;

use crate::seam::WorkspaceRef;

/// Session facts the agent loop needs to run a turn.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionInfo {
    /// Session identity.
    pub session_id: SessionId,
    /// Owning project.
    pub project_id: ProjectId,
    /// Effective session configuration (model, tools, budgets, context).
    pub config: SessionConfig,
    /// What the session records about provider traffic.
    pub capture_policy: CapturePolicy,
    /// How partially streamed messages are persisted.
    pub partial_stream_policy: PartialStreamPolicy,
    /// User on whose behalf the session runs (audit only).
    pub actor: Option<UserId>,
    /// Who may resolve approvals raised by this session.
    pub approval_rule: ApprovalRule,
    /// How long an approval stays open, in seconds.
    pub approval_ttl_secs: i64,
    /// Depth of this session in the delegation tree (root = 0).
    pub delegation_depth: u32,
}

impl SessionInfo {
    /// A root session with default policies.
    #[must_use]
    pub fn new(session_id: SessionId, project_id: ProjectId) -> Self {
        Self {
            session_id,
            project_id,
            config: SessionConfig::default(),
            capture_policy: CapturePolicy::default(),
            partial_stream_policy: PartialStreamPolicy::default(),
            actor: None,
            approval_rule: ApprovalRule::AnyApprover,
            approval_ttl_secs: 600,
            delegation_depth: 0,
        }
    }
}

/// Read-only access to the durable conversation. See the module docs.
#[async_trait]
pub trait ConversationSource: Send + Sync + Debug {
    /// Configuration and policies of the session.
    async fn session_info(&self, session: &SessionId) -> PortResult<SessionInfo>;

    /// Every item of the session in ordinal order (including items of earlier
    /// turns, interrupted partial items and compaction summaries).
    async fn items(&self, session: &SessionId) -> PortResult<Vec<Item>>;

    /// Highest durable event sequence of the session, if any. Used to stamp
    /// checkpoints of a fresh turn (a resumed turn uses the resume context).
    async fn head_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>>;

    /// Every provider attempt of `turn`, in start order (all statuses). Resume
    /// uses it to find an attempt that was in flight when the runtime died and
    /// to learn how the last completed response ended.
    async fn provider_invocations(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<Vec<ProviderInvocation>>;

    /// Read a project instruction file (for example `AGENTS.md`) below the
    /// workspace root through the workspace's executor. `relative` is a
    /// workspace-relative path chosen by the runtime (never by the model).
    /// `Ok(None)` when the file does not exist. The content is truncated to
    /// `max_bytes` by the implementation.
    async fn read_project_file(
        &self,
        workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>>;

    /// The session's durable on-demand instruction activations (nested
    /// instruction files and path-scoped rules), in activation order. The
    /// default has none (a source without an activation store).
    async fn instruction_activations(
        &self,
        session: &SessionId,
    ) -> PortResult<Vec<InstructionActivation>> {
        let _ = session;
        Ok(Vec::new())
    }
}

#[derive(Debug, Default)]
struct MemoryState {
    info: BTreeMap<SessionId, SessionInfo>,
    items: BTreeMap<SessionId, Vec<Item>>,
    head: BTreeMap<SessionId, Sequence>,
    invocations: BTreeMap<SessionId, Vec<ProviderInvocation>>,
    files: BTreeMap<String, String>,
    activations: BTreeMap<SessionId, Vec<InstructionActivation>>,
}

/// A simple in-memory [`ConversationSource`] for tests and examples. It is a
/// *separate* store from whatever the gateway writes to; use it when the test
/// seeds the transcript by hand.
#[derive(Debug, Default)]
pub struct InMemoryConversationSource {
    state: Mutex<MemoryState>,
}

impl InMemoryConversationSource {
    /// An empty source.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, MemoryState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Register (or replace) the session facts.
    pub fn set_session_info(&self, info: SessionInfo) {
        self.lock().info.insert(info.session_id, info);
    }

    /// Append an item (kept sorted by ordinal).
    pub fn push_item(&self, item: Item) {
        let mut st = self.lock();
        let list = st.items.entry(item.session_id).or_default();
        list.retain(|i| i.id != item.id);
        list.push(item);
        list.sort_by_key(|i| i.ordinal);
    }

    /// Set the head event sequence.
    pub fn set_head(&self, session: SessionId, head: Sequence) {
        self.lock().head.insert(session, head);
    }

    /// Register a provider attempt.
    pub fn push_invocation(&self, invocation: ProviderInvocation) {
        self.lock()
            .invocations
            .entry(invocation.session_id)
            .or_default()
            .push(invocation);
    }

    /// Provide a project file by workspace-relative path.
    pub fn set_file(&self, relative: impl Into<String>, content: impl Into<String>) {
        self.lock().files.insert(relative.into(), content.into());
    }

    /// Record a durable instruction activation (unique per session and path).
    pub fn push_activation(&self, activation: InstructionActivation) {
        let mut st = self.lock();
        let list = st.activations.entry(activation.session_id).or_default();
        if !list.iter().any(|a| a.path == activation.path) {
            list.push(activation);
        }
    }
}

#[async_trait]
impl ConversationSource for InMemoryConversationSource {
    async fn session_info(&self, session: &SessionId) -> PortResult<SessionInfo> {
        self.lock()
            .info
            .get(session)
            .cloned()
            .ok_or_else(|| PortError::not_found("session", session))
    }

    async fn items(&self, session: &SessionId) -> PortResult<Vec<Item>> {
        Ok(self.lock().items.get(session).cloned().unwrap_or_default())
    }

    async fn head_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        Ok(self.lock().head.get(session).copied())
    }

    async fn provider_invocations(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        let mut v: Vec<ProviderInvocation> = self
            .lock()
            .invocations
            .get(session)
            .map(|l| {
                l.iter()
                    .filter(|i| i.turn_id.as_ref() == Some(turn))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        v.sort_by_key(|i| (i.started_at, i.attempt));
        Ok(v)
    }

    async fn read_project_file(
        &self,
        _workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>> {
        Ok(self
            .lock()
            .files
            .get(relative)
            .map(|c| truncate_to_bytes(c, max_bytes)))
    }

    async fn instruction_activations(
        &self,
        session: &SessionId,
    ) -> PortResult<Vec<InstructionActivation>> {
        Ok(self
            .lock()
            .activations
            .get(session)
            .cloned()
            .unwrap_or_default())
    }
}

/// Truncate `text` to at most `max_bytes` on a character boundary.
#[must_use]
pub fn truncate_to_bytes(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncation_respects_char_boundaries() {
        assert_eq!(truncate_to_bytes("héllo", 2), "h");
        assert_eq!(truncate_to_bytes("héllo", 3), "hé");
        assert_eq!(truncate_to_bytes("abc", 10), "abc");
    }

    #[tokio::test]
    async fn memory_source_round_trips() {
        let src = InMemoryConversationSource::new();
        let s = SessionId::new();
        assert!(src.session_info(&s).await.is_err());
        src.set_session_info(SessionInfo::new(s, ProjectId::new()));
        assert!(src.session_info(&s).await.is_ok());
        assert!(src.items(&s).await.unwrap().is_empty());
        assert_eq!(src.head_sequence(&s).await.unwrap(), None);
    }
}
