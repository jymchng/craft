//! [`AgenticMemoryService`]: the agentic memory service (WP12 T3,
//! `docs/architecture/memory.md` §11).
//!
//! It implements the [`MemoryService`] port that the model-facing `memory`
//! tool and the context contributors consume, and offers the same operations
//! to clients through [`Principal`]-checked methods (`list_as`, `save_as`,
//! ...; see [`access`]). Every write:
//!
//! 1. resolves the target inside the caller's [`ApplicableScopes`] only (an
//!    entry outside them is `not_found`, never a hint that it exists);
//! 2. normalises the content once with [`craft_memory::prepare`]: markup
//!    neutralised, secrets rejected by the configured [`SecretDetector`]
//!    (the daemon passes one backed by its `Redactor`), sizes capped;
//! 3. enforces the scope caps (entries and body bytes per scope) and, for
//!    model writes, the per-turn and per-session write caps;
//! 4. records provenance (actor, session, turn, tool execution, `tainted_by`)
//!    on the revision;
//! 5. commits through the [`MemoryRepository`] (one revision, one change-feed
//!    record, atomically);
//! 6. when the write came from a session, appends a durable, metadata-only
//!    `memory.*` event to that session's log (ids, revision, scope, name,
//!    change sequence; never a description or a body).
//!
//! The event is appended **after** the memory commit. The change feed is the
//! authority for "what changed"; the session event is the record that this
//! session did it. If the append fails the write stands, a warning is logged
//! (ids only) and the caller still gets its result: failing the call would
//! make a model retry a write that already happened.

mod access;
mod errors;
mod rate;
mod similar;
mod transfer;

use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::entities::{
    LinkRelation, MemoryClaimCheck, MemoryContent, MemoryEntry, MemoryName, MemoryOrigin,
    MemoryScope,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    MemoryChangedPayload, MemoryClaimFailedPayload, MemoryLinkedPayload, MemoryRecallHit,
    MemoryRecalledPayload,
};
use craft_domain::ids::MemoryId;
use craft_memory::{
    BuiltinSecretDetector, IndexLimits, IndexLine, MemoryDraft, MemoryInputError, MemoryLimits,
    SanitizeError, SecretDetector, neutralize, prepare, render_index,
};

use super::context::{CommandCtx, ServiceContext};
use super::principal::Principal;
use crate::ports::{
    AppendOptions, BodyEdit, MemoryCaller, MemoryChangeFilter, MemoryChangePage, MemoryChanges,
    MemoryDelete, MemoryPatch, MemoryQuery, MemoryRecall, MemoryRepository, MemoryRestore,
    MemorySave, MemorySaved, MemoryService, MemoryServiceError, MemoryStatusFilter, MemoryTarget,
    MemoryUpdate, MemoryView, NewMemory, PageRequest, PortError,
};

pub use access::{MemoryAccess, MemoryContext, MemoryListFilter};
pub use transfer::{
    ExportedFile, ImportConflict, ImportFile, ImportOutcome, ImportRequest, ImportResult,
    TransferLimits,
};

/// Longest delete reason kept (characters).
const MAX_REASON_CHARS: usize = 200;
/// Pages read when a listing must be complete (500 entries each).
const MAX_LIST_PAGES: usize = 200;

/// Limits and knobs of the service.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryServiceConfig {
    /// Entry, scope and write-rate limits.
    pub limits: MemoryLimits,
    /// Index caps (for the guidance returned by `save`).
    pub index: IndexLimits,
    /// Most near-duplicate candidates returned with `already_exists`.
    pub near_duplicates: usize,
    /// Export and import bounds.
    pub transfer: TransferLimits,
}

impl Default for MemoryServiceConfig {
    fn default() -> Self {
        Self {
            limits: MemoryLimits::DEFAULT,
            index: IndexLimits::DEFAULT,
            near_duplicates: 3,
            transfer: TransferLimits::default(),
        }
    }
}

/// The agentic memory service. Cheap to clone (shared state behind `Arc`s).
#[derive(Clone)]
pub struct AgenticMemoryService {
    ctx: Arc<ServiceContext>,
    repo: Arc<dyn MemoryRepository>,
    detector: Arc<dyn SecretDetector>,
    config: MemoryServiceConfig,
    rates: Arc<rate::WriteRates>,
}

impl std::fmt::Debug for AgenticMemoryService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AgenticMemoryService")
            .field("config", &self.config)
            .field("detector", &self.detector)
            .finish_non_exhaustive()
    }
}

impl AgenticMemoryService {
    /// A service over `repo` with the built-in secret detector and the
    /// default limits.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, repo: Arc<dyn MemoryRepository>) -> Self {
        Self {
            ctx,
            repo,
            detector: Arc::new(BuiltinSecretDetector),
            config: MemoryServiceConfig::default(),
            rates: Arc::new(rate::WriteRates::default()),
        }
    }

    /// Use `detector` to refuse secret-shaped content (the daemon passes one
    /// backed by its configured `Redactor`).
    #[must_use]
    pub fn with_detector(mut self, detector: Arc<dyn SecretDetector>) -> Self {
        self.detector = detector;
        self
    }

    /// Replace the limits.
    #[must_use]
    pub fn with_config(mut self, config: MemoryServiceConfig) -> Self {
        self.config = config;
        self
    }

    /// The limits in effect.
    #[must_use]
    pub const fn config(&self) -> &MemoryServiceConfig {
        &self.config
    }

    /// The repository (for the daemon's retention and diagnostics).
    #[must_use]
    pub fn repository(&self) -> &Arc<dyn MemoryRepository> {
        &self.repo
    }

    // ---- shared helpers -----------------------------------------------------------------------

    fn prepare(&self, draft: &MemoryDraft) -> Result<MemoryContent, MemoryServiceError> {
        prepare(draft, &self.config.limits, self.detector.as_ref()).map_err(input_error)
    }

    /// Every entry matching `query`. `query.scopes` must be non-empty: an
    /// empty scope list means "all scopes" to the repository, which no caller
    /// may ask for.
    async fn list_all(&self, query: MemoryQuery) -> Result<Vec<MemoryEntry>, MemoryServiceError> {
        if query.scopes.is_empty() {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut page = PageRequest::first(500);
        for _ in 0..MAX_LIST_PAGES {
            let p = self.repo.list(&query, &page).await?;
            out.extend(p.items);
            match p.next_cursor {
                Some(c) => page = PageRequest::after(c, 500),
                None => return Ok(out),
            }
        }
        Ok(out)
    }

    async fn scope_entries(
        &self,
        scope: &MemoryScope,
    ) -> Result<Vec<MemoryEntry>, MemoryServiceError> {
        self.list_all(MemoryQuery::active_in(vec![scope.clone()]))
            .await
    }

    /// Resolve a target inside the caller's scopes. Tombstones are found
    /// only with `deleted_ok`.
    async fn resolve(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        deleted_ok: bool,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        match target {
            MemoryTarget::Id(id) => {
                let entry = match self.repo.get(id).await {
                    Ok(e) => e,
                    Err(PortError::NotFound { .. }) => {
                        return Err(MemoryServiceError::NotFound(id.to_string()));
                    }
                    Err(e) => return Err(e.into()),
                };
                if !caller.scopes.contains(&entry.scope) {
                    return Err(MemoryServiceError::NotFound(id.to_string()));
                }
                if !deleted_ok && !entry.is_active() {
                    return Err(deleted(&entry));
                }
                Ok(entry)
            }
            MemoryTarget::Name { name, scope } => {
                let scopes: Vec<MemoryScope> = caller
                    .scopes
                    .scopes()
                    .into_iter()
                    .filter(|s| scope.is_none_or(|k| s.kind() == k))
                    .collect();
                for s in &scopes {
                    if let Some(e) = self.repo.find_active(s, name).await? {
                        return Ok(e);
                    }
                }
                if deleted_ok {
                    let deleted = self
                        .list_all(MemoryQuery {
                            scopes,
                            types: Vec::new(),
                            status: MemoryStatusFilter::Deleted,
                        })
                        .await?;
                    if let Some(e) = deleted
                        .into_iter()
                        .filter(|e| &e.content.name == name)
                        .max_by(|a, b| a.modified_at.cmp(&b.modified_at).then(a.id.cmp(&b.id)))
                    {
                        return Ok(e);
                    }
                }
                Err(MemoryServiceError::NotFound(name.to_string()))
            }
        }
    }

    /// The caps of one scope, checked before a write that leaves `content`
    /// in place of `replacing` (`None` for a new or undeleted entry).
    fn check_capacity(
        &self,
        scope_entries: &[MemoryEntry],
        replacing: Option<&MemoryEntry>,
        content: &MemoryContent,
    ) -> Result<(), MemoryServiceError> {
        let limits = &self.config.limits;
        let others = scope_entries
            .iter()
            .filter(|e| replacing.is_none_or(|r| r.id != e.id));
        let (count, bytes) = others.fold((0usize, 0usize), |(n, b), e| {
            (n + 1, b + e.content.body.len())
        });
        if count + 1 > limits.max_entries_per_scope {
            return Err(MemoryServiceError::LimitExceeded {
                what: "memories per scope".to_owned(),
                limit: limits.max_entries_per_scope as u64,
            });
        }
        if bytes + content.body.len() > limits.max_scope_body_bytes {
            return Err(MemoryServiceError::LimitExceeded {
                what: "body bytes per scope".to_owned(),
                limit: limits.max_scope_body_bytes as u64,
            });
        }
        Ok(())
    }

    async fn conflict(&self, id: &MemoryId, expected: u32) -> MemoryServiceError {
        match self.repo.get(id).await {
            Ok(current) if current.is_active() => MemoryServiceError::RevisionConflict {
                expected,
                current: Box::new(current),
            },
            Ok(current) => deleted(&current),
            Err(e) => e.into(),
        }
    }

    /// Append a metadata-only event to the writing session, if any.
    async fn emit(&self, cmd: &CommandCtx, origin: &MemoryOrigin, payload: EventPayload) {
        let Some(session) = origin.session_id else {
            return;
        };
        let event = match self.ctx.event(cmd, session, payload) {
            Ok(e) => e,
            Err(e) => {
                tracing::warn!(component = "memory", session_id = %session, error = %e, "memory event could not be built");
                return;
            }
        };
        let event = match origin.turn_id {
            Some(t) => event.with_turn(t),
            None => event,
        };
        if let Err(e) = self
            .ctx
            .ports
            .events
            .append(&session, vec![event], AppendOptions::default())
            .await
        {
            tracing::warn!(
                component = "memory",
                session_id = %session,
                error = %e,
                "memory event not recorded; the change feed holds the write"
            );
        }
    }

    // ---- operations (shared by the port and the client API) ------------------------------------

    async fn do_index(
        &self,
        caller: &MemoryCaller,
    ) -> Result<Vec<MemoryEntry>, MemoryServiceError> {
        self.list_all(MemoryQuery::active_in(caller.scopes.scopes()))
            .await
    }

    async fn do_view(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        revision: Option<u32>,
    ) -> Result<MemoryView, MemoryServiceError> {
        let entry = self.resolve(caller, target, true).await?;
        match revision {
            Some(r) if r != entry.revision => {
                let rev = match self.repo.revision(&entry.id, r).await {
                    Ok(rev) => rev,
                    Err(PortError::NotFound { .. }) => {
                        return Err(MemoryServiceError::NotFound(format!(
                            "{} revision {r}",
                            entry.id
                        )));
                    }
                    Err(e) => return Err(e.into()),
                };
                Ok(MemoryView {
                    entry: entry.at_revision(&rev, entry.created_at),
                    claim_checks: Vec::new(),
                })
            }
            _ => {
                let claim_checks = self.repo.claim_checks(&entry.id).await?;
                Ok(MemoryView {
                    entry,
                    claim_checks,
                })
            }
        }
    }

    async fn do_save(
        &self,
        caller: &MemoryCaller,
        save: MemorySave,
        cmd: &CommandCtx,
    ) -> Result<MemorySaved, MemoryServiceError> {
        let kind = save
            .scope
            .unwrap_or_else(|| save.memory_type.default_scope_kind());
        let scope = caller
            .scopes
            .scope_of(kind)
            .ok_or(MemoryServiceError::Forbidden)?;
        let mut draft = MemoryDraft::new(save.name, save.memory_type, save.description, save.body);
        draft.explicit_links = save.links;
        let content = self.prepare(&draft)?;
        let existing = self.scope_entries(&scope).await?;
        if existing.iter().any(|e| e.content.name == content.name) {
            return Err(MemoryServiceError::AlreadyExists {
                near_duplicates: similar::near_duplicates(
                    &existing,
                    &content,
                    self.config.near_duplicates,
                ),
                name: content.name,
            });
        }
        self.check_capacity(&existing, None, &content)?;
        let reservation = self.rates.reserve(&caller.origin, &self.config.limits)?;
        let created = self
            .repo
            .create(NewMemory {
                id: MemoryId::new(),
                scope: scope.clone(),
                content: content.clone(),
                origin: caller.origin.clone(),
                at: self.ctx.now(),
            })
            .await;
        let entry = match created {
            Ok(e) => e,
            Err(PortError::AlreadyExists { .. }) => {
                let existing = self.scope_entries(&scope).await.unwrap_or_default();
                return Err(MemoryServiceError::AlreadyExists {
                    near_duplicates: similar::near_duplicates(
                        &existing,
                        &content,
                        self.config.near_duplicates,
                    ),
                    name: content.name,
                });
            }
            Err(e) => return Err(e.into()),
        };
        reservation.commit();
        self.emit(
            cmd,
            &caller.origin,
            EventPayload::MemorySaved(MemoryChangedPayload::of(&entry)),
        )
        .await;
        let mut all = existing;
        all.push(entry.clone());
        let rendered = render_index(
            &IndexLine::from_active(&all),
            self.ctx.now(),
            &self.config.index,
        );
        Ok(MemorySaved {
            entry,
            index_guidance: rendered.guidance(&self.config.index),
        })
    }

    async fn do_update(
        &self,
        caller: &MemoryCaller,
        patch: MemoryPatch,
        cmd: &CommandCtx,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, &patch.target, false).await?;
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
        if let Some(description) = patch.description {
            draft.description = description;
        }
        if let Some(edit) = patch.body {
            draft.body = apply_body_edit(&entry.content.body, edit)?;
        }
        let content = self.prepare(&draft)?;
        if content == entry.content {
            return Ok(entry);
        }
        self.write_revision(caller, entry, content, cmd, |e| {
            EventPayload::MemoryUpdated(MemoryChangedPayload::of(e))
        })
        .await
    }

    /// Write `content` over the active `entry` (update and link).
    async fn write_revision(
        &self,
        caller: &MemoryCaller,
        entry: MemoryEntry,
        content: MemoryContent,
        cmd: &CommandCtx,
        event: impl FnOnce(&MemoryEntry) -> EventPayload + Send,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let scope_entries = self.scope_entries(&entry.scope).await?;
        if content.name != entry.content.name
            && let Some(clash) = scope_entries
                .iter()
                .find(|e| e.content.name == content.name)
        {
            return Err(MemoryServiceError::AlreadyExists {
                name: content.name.clone(),
                near_duplicates: vec![clash.clone()],
            });
        }
        self.check_capacity(&scope_entries, Some(&entry), &content)?;
        let reservation = self.rates.reserve(&caller.origin, &self.config.limits)?;
        let written = self
            .repo
            .update(MemoryUpdate {
                id: entry.id,
                expected_revision: Some(entry.revision),
                content: content.clone(),
                origin: caller.origin.clone(),
                at: self.ctx.now(),
            })
            .await;
        let updated = match written {
            Ok(e) => e,
            Err(PortError::Conflict { .. }) => {
                return Err(self.conflict(&entry.id, entry.revision).await);
            }
            Err(PortError::AlreadyExists { .. }) => {
                return Err(MemoryServiceError::AlreadyExists {
                    name: content.name,
                    near_duplicates: Vec::new(),
                });
            }
            Err(e) => return Err(e.into()),
        };
        reservation.commit();
        self.emit(cmd, &caller.origin, event(&updated)).await;
        Ok(updated)
    }

    async fn do_delete(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        expected_revision: Option<u32>,
        reason: Option<String>,
        cmd: &CommandCtx,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, target, true).await?;
        if !entry.is_active() {
            // Deletes are naturally idempotent: the tombstone is the answer.
            return Ok(entry);
        }
        if let Some(expected) = expected_revision
            && expected != entry.revision
        {
            return Err(MemoryServiceError::RevisionConflict {
                expected,
                current: Box::new(entry),
            });
        }
        let reason = self.clean_reason(reason)?;
        let reservation = self.rates.reserve(&caller.origin, &self.config.limits)?;
        let deleted = match self
            .repo
            .delete(MemoryDelete {
                id: entry.id,
                expected_revision: Some(entry.revision),
                origin: caller.origin.clone(),
                reason,
                at: self.ctx.now(),
            })
            .await
        {
            Ok(e) => e,
            Err(PortError::Conflict { .. }) => {
                return Err(self.conflict(&entry.id, entry.revision).await);
            }
            Err(e) => return Err(e.into()),
        };
        reservation.commit();
        self.emit(
            cmd,
            &caller.origin,
            EventPayload::MemoryDeleted(MemoryChangedPayload::of(&deleted)),
        )
        .await;
        Ok(deleted)
    }

    fn clean_reason(&self, reason: Option<String>) -> Result<Option<String>, MemoryServiceError> {
        let Some(reason) = reason else {
            return Ok(None);
        };
        let one_line = neutralize(&reason)
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if one_line.is_empty() {
            return Ok(None);
        }
        if self.detector.detect(&one_line).is_some() {
            return Err(MemoryServiceError::Invalid(
                "the delete reason contains a value that looks like a secret".to_owned(),
            ));
        }
        Ok(Some(one_line.chars().take(MAX_REASON_CHARS).collect()))
    }

    async fn do_restore(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        from_revision: u32,
        expected_revision: Option<u32>,
        cmd: &CommandCtx,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, target, true).await?;
        if let Some(expected) = expected_revision
            && expected != entry.revision
        {
            return Err(MemoryServiceError::RevisionConflict {
                expected,
                current: Box::new(entry),
            });
        }
        let source = match self.repo.revision(&entry.id, from_revision).await {
            Ok(r) => r,
            Err(PortError::NotFound { .. }) => {
                return Err(MemoryServiceError::NotFound(format!(
                    "{} revision {from_revision}",
                    entry.id
                )));
            }
            Err(e) => return Err(e.into()),
        };
        let scope_entries = self.scope_entries(&entry.scope).await?;
        if let Some(clash) = scope_entries
            .iter()
            .find(|e| e.id != entry.id && e.content.name == source.content.name)
        {
            return Err(MemoryServiceError::AlreadyExists {
                name: source.content.name.clone(),
                near_duplicates: vec![clash.clone()],
            });
        }
        let replacing = entry.is_active().then_some(&entry);
        self.check_capacity(&scope_entries, replacing, &source.content)?;
        let reservation = self.rates.reserve(&caller.origin, &self.config.limits)?;
        let restored = match self
            .repo
            .restore(MemoryRestore {
                id: entry.id,
                from_revision,
                expected_revision: Some(entry.revision),
                origin: caller.origin.clone(),
                at: self.ctx.now(),
            })
            .await
        {
            Ok(e) => e,
            Err(PortError::Conflict { .. }) => {
                return Err(self.conflict(&entry.id, entry.revision).await);
            }
            Err(PortError::AlreadyExists { .. }) => {
                return Err(MemoryServiceError::AlreadyExists {
                    name: source.content.name,
                    near_duplicates: Vec::new(),
                });
            }
            Err(e) => return Err(e.into()),
        };
        reservation.commit();
        self.emit(
            cmd,
            &caller.origin,
            EventPayload::MemoryRestored(
                MemoryChangedPayload::of(&restored).restored_from(from_revision),
            ),
        )
        .await;
        Ok(restored)
    }

    async fn do_link(
        &self,
        caller: &MemoryCaller,
        from: &MemoryTarget,
        to: MemoryName,
        relation: LinkRelation,
        add: bool,
        cmd: &CommandCtx,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let entry = self.resolve(caller, from, false).await?;
        if to == entry.content.name {
            return Err(MemoryServiceError::Invalid(
                "a memory cannot link to itself".to_owned(),
            ));
        }
        let mut draft = MemoryDraft::from_content(&entry.content);
        let edge = (to.clone(), relation);
        let present = draft.explicit_links.contains(&edge);
        match (add, present) {
            (true, true) | (false, false) => return Ok(entry),
            (true, false) => draft.explicit_links.push(edge),
            (false, true) => draft.explicit_links.retain(|l| l != &edge),
        }
        let content = self.prepare(&draft)?;
        self.write_revision(caller, entry, content, cmd, |e| {
            EventPayload::MemoryLinked(MemoryLinkedPayload {
                memory_id: e.id,
                revision: e.revision,
                scope: (&e.scope).into(),
                name: e.content.name.clone(),
                to,
                relation,
                added: add,
                change_seq: e.change_seq,
                actor: e.origin.actor,
            })
        })
        .await
    }

    async fn do_changes(
        &self,
        caller: &MemoryCaller,
        since: u64,
        limit: u32,
    ) -> Result<MemoryChangePage, MemoryServiceError> {
        let scopes = caller.scopes.scopes();
        if scopes.is_empty() {
            // Never ask the repository for "every scope".
            let bounds = self.repo.feed_bounds().await?;
            if let Some(resync) = MemoryChanges::check_cursor(since, bounds) {
                return Err(MemoryServiceError::Resync(resync));
            }
            return Ok(MemoryChangePage {
                changes: Vec::new(),
                next_since: bounds.head,
                head: bounds.head,
                has_more: false,
            });
        }
        self.repo
            .changes(since, &MemoryChangeFilter { scopes }, limit)
            .await?
            .into_page()
            .map_err(MemoryServiceError::Resync)
    }
}

fn deleted(entry: &MemoryEntry) -> MemoryServiceError {
    MemoryServiceError::Invalid(format!(
        "memory {} is deleted; restore it first",
        entry.content.name
    ))
}

fn input_error(e: MemoryInputError) -> MemoryServiceError {
    match e {
        MemoryInputError::Sanitize(SanitizeError::TooLarge {
            field, limit, unit, ..
        }) => MemoryServiceError::LimitExceeded {
            what: format!("{field} {unit}"),
            limit: limit as u64,
        },
        MemoryInputError::Sanitize(SanitizeError::TooManyLines { field, limit, .. }) => {
            MemoryServiceError::LimitExceeded {
                what: format!("{field} lines"),
                limit: limit as u64,
            }
        }
        MemoryInputError::TooManyLinks { limit, .. } => MemoryServiceError::LimitExceeded {
            what: "explicit links".to_owned(),
            limit: limit as u64,
        },
        other => MemoryServiceError::Invalid(other.to_string()),
    }
}

/// Apply a body edit to `body`.
fn apply_body_edit(body: &str, edit: BodyEdit) -> Result<String, MemoryServiceError> {
    match edit {
        BodyEdit::Replace(b) => Ok(b),
        BodyEdit::StrReplace { old, new } => {
            if old.is_empty() {
                return Err(MemoryServiceError::Invalid(
                    "the text to replace must not be empty".to_owned(),
                ));
            }
            match body.matches(old.as_str()).count() {
                0 => Err(MemoryServiceError::Invalid(
                    "the text to replace does not occur in the body".to_owned(),
                )),
                1 => Ok(body.replacen(old.as_str(), &new, 1)),
                n => Err(MemoryServiceError::Invalid(format!(
                    "the text to replace occurs {n} times; include more context so it is unique"
                ))),
            }
        }
        BodyEdit::Insert { line, text } => {
            let lines: Vec<&str> = if body.is_empty() {
                Vec::new()
            } else {
                body.split('\n').collect()
            };
            if line > lines.len() {
                return Err(MemoryServiceError::Invalid(format!(
                    "insert line {line} is past the end of the body ({} lines)",
                    lines.len()
                )));
            }
            let mut out: Vec<&str> = Vec::with_capacity(lines.len() + 1);
            out.extend_from_slice(&lines[..line]);
            out.push(text.as_str());
            out.extend_from_slice(&lines[line..]);
            Ok(out.join("\n"))
        }
    }
}

#[async_trait]
impl MemoryService for AgenticMemoryService {
    async fn index(&self, caller: &MemoryCaller) -> Result<Vec<MemoryEntry>, MemoryServiceError> {
        self.do_index(caller).await
    }

    async fn view(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        revision: Option<u32>,
    ) -> Result<MemoryView, MemoryServiceError> {
        self.do_view(caller, target, revision).await
    }

    async fn save(
        &self,
        caller: &MemoryCaller,
        save: MemorySave,
    ) -> Result<MemorySaved, MemoryServiceError> {
        let cmd = self.ctx.system_command("memory.save");
        self.do_save(caller, save, &cmd).await
    }

    async fn update(
        &self,
        caller: &MemoryCaller,
        patch: MemoryPatch,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let cmd = self.ctx.system_command("memory.update");
        self.do_update(caller, patch, &cmd).await
    }

    async fn delete(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        expected_revision: Option<u32>,
        reason: Option<String>,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let cmd = self.ctx.system_command("memory.delete");
        self.do_delete(caller, target, expected_revision, reason, &cmd)
            .await
    }

    async fn restore(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
        from_revision: u32,
        expected_revision: Option<u32>,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let cmd = self.ctx.system_command("memory.restore");
        self.do_restore(caller, target, from_revision, expected_revision, &cmd)
            .await
    }

    async fn link(
        &self,
        caller: &MemoryCaller,
        from: &MemoryTarget,
        to: MemoryName,
        relation: LinkRelation,
        add: bool,
    ) -> Result<MemoryEntry, MemoryServiceError> {
        let cmd = self.ctx.system_command("memory.link");
        self.do_link(caller, from, to, relation, add, &cmd).await
    }

    async fn revisions(
        &self,
        caller: &MemoryCaller,
        target: &MemoryTarget,
    ) -> Result<Vec<craft_domain::entities::MemoryRevision>, MemoryServiceError> {
        let entry = self.resolve(caller, target, true).await?;
        Ok(self.repo.revisions(&entry.id).await?)
    }

    async fn changes(
        &self,
        caller: &MemoryCaller,
        since: u64,
        limit: u32,
    ) -> Result<MemoryChangePage, MemoryServiceError> {
        self.do_changes(caller, since, limit).await
    }

    async fn record_recall(
        &self,
        caller: &MemoryCaller,
        recall: MemoryRecall,
    ) -> Result<(), MemoryServiceError> {
        // Only ids the caller may see are recorded.
        let mut hits = Vec::with_capacity(recall.hits.len());
        for (memory_id, revision, score) in recall.hits {
            let entry = self
                .resolve(caller, &MemoryTarget::Id(memory_id), true)
                .await?;
            hits.push(MemoryRecallHit {
                memory_id: entry.id,
                revision,
                score,
            });
        }
        let cmd = self.ctx.system_command("memory.recall");
        self.emit(
            &cmd,
            &caller.origin,
            EventPayload::MemoryRecalled(MemoryRecalledPayload {
                trigger: recall.trigger,
                hits,
                memory_watermark: recall.watermark,
            }),
        )
        .await;
        Ok(())
    }

    async fn record_claim_failures(
        &self,
        caller: &MemoryCaller,
        entry: &MemoryEntry,
        checks: &[MemoryClaimCheck],
    ) -> Result<(), MemoryServiceError> {
        if !caller.scopes.contains(&entry.scope) {
            return Err(MemoryServiceError::NotFound(entry.id.to_string()));
        }
        let cmd = self.ctx.system_command("memory.verify");
        for check in checks.iter().filter(|c| c.result.is_failure()) {
            self.emit(
                &cmd,
                &caller.origin,
                EventPayload::MemoryClaimFailed(MemoryClaimFailedPayload {
                    memory_id: entry.id,
                    revision: entry.revision,
                    name: entry.content.name.clone(),
                    claim: check.claim.clone(),
                    result: check.result,
                }),
            )
            .await;
        }
        Ok(())
    }
}

impl AgenticMemoryService {
    /// The command context of a client call: its events carry the request's
    /// correlation id.
    fn client_command(&self, principal: &Principal, operation: &'static str) -> CommandCtx {
        self.ctx.command(principal, operation)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn body_edits() {
        assert_eq!(
            apply_body_edit(
                "a b a",
                BodyEdit::StrReplace {
                    old: "b".into(),
                    new: "c".into()
                }
            )
            .unwrap(),
            "a c a"
        );
        assert!(
            apply_body_edit(
                "a b a",
                BodyEdit::StrReplace {
                    old: "a".into(),
                    new: "c".into()
                }
            )
            .is_err()
        );
        assert!(
            apply_body_edit(
                "a",
                BodyEdit::StrReplace {
                    old: "z".into(),
                    new: "c".into()
                }
            )
            .is_err()
        );
        assert_eq!(
            apply_body_edit(
                "one\ntwo",
                BodyEdit::Insert {
                    line: 1,
                    text: "mid".into()
                }
            )
            .unwrap(),
            "one\nmid\ntwo"
        );
        assert_eq!(
            apply_body_edit(
                "one",
                BodyEdit::Insert {
                    line: 0,
                    text: "top".into()
                }
            )
            .unwrap(),
            "top\none"
        );
        assert!(
            apply_body_edit(
                "one",
                BodyEdit::Insert {
                    line: 5,
                    text: "x".into()
                }
            )
            .is_err()
        );
    }
}
