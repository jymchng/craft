//! [`BasicMemoryService`]: a small, correct [`MemoryService`] over any
//! [`MemoryRepository`], **for tests** of the memory tool, the context
//! contributors and the daemon wiring (WP12 T4). The production service with
//! idempotency, write-rate limits, settings, export and import is WP12 T3's
//! `services::memory`; this double implements only the contract those
//! consumers rely on:
//!
//! * every scope touched must be one of the caller's
//!   ([`ApplicableScopes::contains`](craft_domain::entities::ApplicableScopes::contains));
//! * writes go through [`craft_memory::prepare`] (sanitiser, secret rejection,
//!   links, claims, limits);
//! * a name clash is `AlreadyExists` with the clashing entry as the first
//!   near duplicate; a stale `expected_revision` is `RevisionConflict` with
//!   the current entry;
//! * a save reports index guidance when the scope's index is near its caps.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::clock::Clock;
use craft_domain::entities::{LinkRelation, MemoryEntry, MemoryName, MemoryRevision, MemoryScope};
use craft_domain::ids::MemoryId;
use craft_memory::{
    BuiltinSecretDetector, IndexLimits, IndexLine, MemoryDraft, MemoryLimits, prepare, render_index,
};

use crate::ports::{
    BodyEdit, MemoryCaller, MemoryChangeFilter, MemoryChangePage, MemoryDelete, MemoryPatch,
    MemoryQuery, MemoryRepository, MemorySave, MemorySaved, MemoryService, MemoryServiceError,
    MemoryTarget, MemoryUpdate, MemoryView, NewMemory, PageRequest, PortError,
};

/// See the module docs.
#[derive(Clone)]
pub struct BasicMemoryService {
    repo: Arc<dyn MemoryRepository>,
    clock: Arc<dyn Clock>,
    limits: MemoryLimits,
    index_limits: IndexLimits,
}

impl fmt::Debug for BasicMemoryService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BasicMemoryService").finish_non_exhaustive()
    }
}

fn port(e: PortError) -> MemoryServiceError {
    MemoryServiceError::Port(e)
}

impl BasicMemoryService {
    /// Serve over `repo`.
    #[must_use]
    pub fn new(repo: Arc<dyn MemoryRepository>, clock: Arc<dyn Clock>) -> Self {
        Self {
            repo,
            clock,
            limits: MemoryLimits::DEFAULT,
            index_limits: IndexLimits::DEFAULT,
        }
    }

    /// Replace the index caps (tests of the pressure guidance).
    #[must_use]
    pub fn with_index_limits(mut self, limits: IndexLimits) -> Self {
        self.index_limits = limits;
        self
    }

    async fn active(
        &self,
        scopes: Vec<MemoryScope>,
    ) -> Result<Vec<MemoryEntry>, MemoryServiceError> {
        let mut out = Vec::new();
        let mut page = PageRequest::first(500);
        let query = MemoryQuery::active_in(scopes);
        loop {
            let p = self.repo.list(&query, &page).await.map_err(port)?;
            out.extend(p.items);
            match p.next_cursor {
                Some(c) => page = PageRequest::after(c, 500),
                None => return Ok(out),
            }
        }
    }

    async fn resolve(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        match target {
            MemoryTarget::Id(id) => {
                let entry = self.repo.get(id).await.map_err(|e| match e {
                    PortError::NotFound { .. } => MemoryServiceError::NotFound(id.to_string()),
                    other => port(other),
                })?;
                if caller.scopes.contains(&entry.scope) {
                    Ok(entry)
                } else {
                    Err(MemoryServiceError::NotFound(id.to_string()))
                }
            }
            MemoryTarget::Name { name, scope } => {
                for s in caller.scopes.scopes() {
                    if scope.is_some_and(|k| s.kind() != k) {
                        continue;
                    }
                    if let Some(e) = self.repo.find_active(&s, name).await.map_err(port)? {
                        return Ok(e);
                    }
                }
                Err(MemoryServiceError::NotFound(name.to_string()))
            }
        }
    }

    fn content(
        &self,
        draft: &MemoryDraft,
    ) -> Result<craft_domain::entities::MemoryContent, MemoryServiceError> {
        prepare(draft, &self.limits, &BuiltinSecretDetector)
            .map_err(|e| MemoryServiceError::Invalid(e.to_string()))
    }

    async fn conflict_or(
        &self,
        e: PortError,
        id: &MemoryId,
        expected: Option<u32>,
    ) -> MemoryServiceError {
        match e {
            PortError::Conflict { .. } => match (expected, self.repo.get(id).await) {
                (Some(expected), Ok(current)) => MemoryServiceError::RevisionConflict {
                    expected,
                    current: Box::new(current),
                },
                _ => MemoryServiceError::Invalid("the memory is not active".to_owned()),
            },
            other => port(other),
        }
    }
}

#[async_trait]
impl MemoryService for BasicMemoryService {
    async fn index(&self, caller: &MemoryCaller) -> Result<Vec<MemoryEntry>, MemoryServiceError> {
        self.active(caller.scopes.scopes()).await
    }

    async fn view(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        revision: Option<u32>,
    ) -> Result<MemoryView, MemoryServiceError> {
        let entry = self.resolve(caller, target).await?;
        let claim_checks = self.repo.claim_checks(&entry.id).await.map_err(port)?;
        let entry = match revision {
            Some(r) if r != entry.revision => {
                let rev: MemoryRevision =
                    self.repo
                        .revision(&entry.id, r)
                        .await
                        .map_err(|e| match e {
                            PortError::NotFound { .. } => {
                                MemoryServiceError::NotFound(format!("{} revision {r}", entry.id))
                            }
                            other => port(other),
                        })?;
                entry.at_revision(&rev, entry.created_at)
            }
            _ => entry,
        };
        Ok(MemoryView {
            entry,
            claim_checks,
        })
    }

    async fn save(
        &self,
        caller: &MemoryCaller,
        save: MemorySave,
    ) -> Result<MemorySaved, MemoryServiceError> {
        let kind = save
            .scope
            .unwrap_or_else(|| save.memory_type.default_scope_kind());
        let scope = caller
            .scopes
            .scope_of(kind)
            .ok_or(MemoryServiceError::Forbidden)?;
        if let Some(existing) = self
            .repo
            .find_active(&scope, &save.name)
            .await
            .map_err(port)?
        {
            return Err(MemoryServiceError::AlreadyExists {
                name: save.name,
                near_duplicates: vec![existing],
            });
        }
        let mut draft = MemoryDraft::new(save.name, save.memory_type, save.description, save.body);
        draft.explicit_links = save.links;
        let content = self.content(&draft)?;
        let entry = self
            .repo
            .create(NewMemory {
                id: MemoryId::new(),
                scope: scope.clone(),
                content,
                origin: caller.origin.clone(),
                at: self.clock.now(),
            })
            .await
            .map_err(|e| match e {
                PortError::AlreadyExists { .. } => MemoryServiceError::AlreadyExists {
                    name: draft.name.clone(),
                    near_duplicates: Vec::new(),
                },
                other => port(other),
            })?;
        let lines = IndexLine::from_active(&self.active(vec![scope]).await?);
        let rendered = render_index(&lines, self.clock.now(), &self.index_limits);
        Ok(MemorySaved {
            entry,
            index_guidance: rendered.guidance(&self.index_limits),
        })
    }

    async fn update(
        &self,
        caller: &MemoryCaller,
        patch: MemoryPatch,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, &patch.target).await?;
        if let Some(expected) = patch.expected_revision
            && expected != entry.revision
        {
            return Err(MemoryServiceError::RevisionConflict {
                expected,
                current: Box::new(entry),
            });
        }
        let mut draft = MemoryDraft::from_content(&entry.content);
        if let Some(name) = patch.name {
            draft.name = name;
        }
        if let Some(d) = patch.description {
            draft.description = d;
        }
        match patch.body {
            None => {}
            Some(BodyEdit::Replace(b)) => draft.body = b,
            Some(BodyEdit::StrReplace { old, new }) => {
                let n = draft.body.matches(old.as_str()).count();
                if n != 1 {
                    return Err(MemoryServiceError::Invalid(format!(
                        "old_str must occur exactly once in the body (found {n})"
                    )));
                }
                draft.body = draft.body.replacen(old.as_str(), &new, 1);
            }
            Some(BodyEdit::Insert { line, text }) => {
                let mut lines: Vec<&str> = draft.body.lines().collect();
                if line > lines.len() {
                    return Err(MemoryServiceError::Invalid(format!(
                        "insert_line {line} is past the end of the body ({} lines)",
                        lines.len()
                    )));
                }
                lines.insert(line, &text);
                draft.body = lines.join("\n");
            }
        }
        let content = self.content(&draft)?;
        self.repo
            .update(MemoryUpdate {
                id: entry.id,
                expected_revision: Some(entry.revision),
                content,
                origin: caller.origin.clone(),
                at: self.clock.now(),
            })
            .await
            .map_err(|e| match e {
                PortError::AlreadyExists { .. } => MemoryServiceError::AlreadyExists {
                    name: draft.name.clone(),
                    near_duplicates: Vec::new(),
                },
                other => port(other),
            })
    }

    async fn delete(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        expected_revision: Option<u32>,
        reason: Option<String>,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, target).await?;
        match self
            .repo
            .delete(MemoryDelete {
                id: entry.id,
                expected_revision,
                origin: caller.origin.clone(),
                reason,
                at: self.clock.now(),
            })
            .await
        {
            Ok(e) => Ok(e),
            Err(e) => Err(self.conflict_or(e, &entry.id, expected_revision).await),
        }
    }

    async fn restore(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        from_revision: u32,
        expected_revision: Option<u32>,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, target).await?;
        self.repo
            .restore(crate::ports::MemoryRestore {
                id: entry.id,
                from_revision,
                expected_revision,
                origin: caller.origin.clone(),
                at: self.clock.now(),
            })
            .await
            .map_err(port)
    }

    async fn link(
        &self,
        caller: &MemoryCaller,
        from: &MemoryTarget,
        to: MemoryName,
        relation: LinkRelation,
        add: bool,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, from).await?;
        let mut draft = MemoryDraft::from_content(&entry.content);
        draft
            .explicit_links
            .retain(|(n, r)| !(n == &to && *r == relation));
        if add {
            draft.explicit_links.push((to, relation));
        }
        let content = self.content(&draft)?;
        self.repo
            .update(MemoryUpdate {
                id: entry.id,
                expected_revision: Some(entry.revision),
                content,
                origin: caller.origin.clone(),
                at: self.clock.now(),
            })
            .await
            .map_err(port)
    }

    async fn revisions(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
    ) -> Result<Vec<MemoryRevision>, MemoryServiceError> {
        let entry = self.resolve(caller, target).await?;
        self.repo.revisions(&entry.id).await.map_err(port)
    }

    async fn changes(
        &self,
        caller: &MemoryCaller,
        since: u64,
        limit: u32,
    ) -> Result<MemoryChangePage, MemoryServiceError> {
        let filter = MemoryChangeFilter {
            scopes: caller.scopes.scopes(),
        };
        self.repo
            .changes(since, &filter, limit)
            .await
            .map_err(port)?
            .into_page()
            .map_err(MemoryServiceError::Resync)
    }
}
