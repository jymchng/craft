//! [`ReplayConversationSource`]: the conversation a replay turn sees.
//!
//! A replay session contains only the replayed turn. Its context must be the
//! source conversation **before** that turn, so this source prepends the
//! source session's prefix items to the replay session's own items. The
//! replay session's items are numbered after the prefix (the replay turn's
//! input takes the replayed turn's original ordinal), so ordinals stay
//! unique and increasing across the combined view and the loop allocates
//! new ordinals in the replay session without collisions.

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::PortResult;
use craft_domain::entities::{Item, ProviderInvocation};
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::sequence::Sequence;
use craft_runtime::context::{ConversationSource, SessionInfo};
use craft_runtime::seam::WorkspaceRef;

/// Prefix + replay-session items for one replay session.
#[derive(Debug)]
pub struct ReplayConversationSource {
    inner: Arc<dyn ConversationSource>,
    replay_session: SessionId,
    prefix: Vec<Item>,
}

impl ReplayConversationSource {
    /// `prefix` (source items before the replayed turn, ordinal order) is
    /// shown before the items of `replay_session`.
    #[must_use]
    pub fn new(
        inner: Arc<dyn ConversationSource>,
        replay_session: SessionId,
        prefix: Vec<Item>,
    ) -> Self {
        Self {
            inner,
            replay_session,
            prefix,
        }
    }
}

#[async_trait]
impl ConversationSource for ReplayConversationSource {
    async fn session_info(&self, session: &SessionId) -> PortResult<SessionInfo> {
        self.inner.session_info(session).await
    }

    async fn items(&self, session: &SessionId) -> PortResult<Vec<Item>> {
        let own = self.inner.items(session).await?;
        if *session != self.replay_session {
            return Ok(own);
        }
        let first_own = own.iter().map(|i| i.ordinal).min();
        let mut out: Vec<Item> = self
            .prefix
            .iter()
            .filter(|i| first_own.is_none_or(|f| i.ordinal < f))
            .cloned()
            .collect();
        out.extend(own);
        Ok(out)
    }

    async fn head_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        self.inner.head_sequence(session).await
    }

    async fn provider_invocations(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        self.inner.provider_invocations(session, turn).await
    }

    async fn read_project_file(
        &self,
        workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>> {
        self.inner
            .read_project_file(workspace, relative, max_bytes)
            .await
    }

    async fn instruction_activations(
        &self,
        session: &SessionId,
    ) -> PortResult<Vec<craft_application::ports::InstructionActivation>> {
        self.inner.instruction_activations(session).await
    }
}
