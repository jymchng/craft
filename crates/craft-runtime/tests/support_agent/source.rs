use std::collections::BTreeMap;
use std::sync::Mutex;

use async_trait::async_trait;
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    EventStore, PortResult, ProviderInvocationRepo, TranscriptAnchor, TranscriptFilter,
    TranscriptStore,
};
use craft_domain::entities::{Item, ProviderInvocation};
use craft_domain::ids::{ProjectId, SessionId, TurnId};
use craft_domain::sequence::Sequence;
use craft_runtime::context::{ConversationSource, SessionInfo};
use craft_runtime::seam::WorkspaceRef;

/// A `ConversationSource` reading the same `MemoryStore` the gateway writes.
/// Session configuration lives here so tests can tweak it freely.
#[derive(Debug)]
pub struct StoreSource {
    store: MemoryStore,
    info: Mutex<SessionInfo>,
    files: Mutex<BTreeMap<String, String>>,
}

impl StoreSource {
    pub fn new(store: MemoryStore, session: SessionId, project: ProjectId) -> Self {
        Self {
            store,
            info: Mutex::new(SessionInfo::new(session, project)),
            files: Mutex::new(BTreeMap::new()),
        }
    }

    pub fn configure(&self, f: impl FnOnce(&mut SessionInfo)) {
        if let Ok(mut i) = self.info.lock() {
            f(&mut i);
        }
    }

    pub fn set_file(&self, rel: &str, content: &str) {
        if let Ok(mut f) = self.files.lock() {
            f.insert(rel.to_owned(), content.to_owned());
        }
    }
}

#[async_trait]
impl ConversationSource for StoreSource {
    async fn session_info(&self, _session: &SessionId) -> PortResult<SessionInfo> {
        Ok(self
            .info
            .lock()
            .map(|i| i.clone())
            .unwrap_or_else(|p| p.into_inner().clone()))
    }

    async fn items(&self, session: &SessionId) -> PortResult<Vec<Item>> {
        let mut all: Vec<Item> = Vec::new();
        let mut anchor = TranscriptAnchor::Latest;
        loop {
            let page = TranscriptStore::page(
                &self.store,
                session,
                anchor,
                500,
                &TranscriptFilter::default(),
            )
            .await?;
            let first = page.first_ordinal();
            let mut items = page.items;
            items.extend(all);
            all = items;
            match (page.has_more_before, first) {
                (true, Some(f)) => anchor = TranscriptAnchor::Before(f),
                _ => break,
            }
        }
        Ok(all)
    }

    async fn head_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        EventStore::last_sequence(&self.store, session).await
    }

    async fn provider_invocations(
        &self,
        _session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        ProviderInvocationRepo::list_by_turn(&self.store, turn).await
    }

    async fn read_project_file(
        &self,
        _workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>> {
        let content = self
            .files
            .lock()
            .ok()
            .and_then(|f| f.get(relative).cloned());
        Ok(content.map(|c| craft_runtime::context::source::truncate_to_bytes(&c, max_bytes)))
    }
}
