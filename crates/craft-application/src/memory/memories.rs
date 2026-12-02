//! In-memory [`MemoryRepository`] on [`MemoryStore`] (agentic memory, WP12).
//!
//! The memory aggregate has its own lock, apart from the session state, so
//! unit-of-work commits do not clone it. Every operation validates first and
//! applies second under that lock, so a failed call changes nothing and
//! concurrent writers are linearised exactly as SQLite's single writer does.

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{
    MemoryChange, MemoryChangeKind, MemoryClaim, MemoryClaimCheck, MemoryEntry, MemoryName,
    MemoryRevision, MemoryScope, MemoryStatus,
};
use craft_domain::ids::MemoryId;

use super::MemoryStore;
use crate::ports::{
    MEMORY_ENTITY, MemoryChangeFilter, MemoryChangePage, MemoryChanges, MemoryDelete,
    MemoryFeedBounds, MemoryQuery, MemoryRepository, MemoryRestore, MemoryUpdate, NewMemory, Page,
    PageCursor, PageRequest, PortError, PortResult, clamp_change_limit, memory_name_taken,
    memory_revision_conflict, memory_status_conflict,
};

/// The memory part of the in-memory backend.
#[derive(Debug, Default)]
pub(crate) struct MemoriesState {
    entries: BTreeMap<MemoryId, MemoryEntry>,
    revisions: HashMap<MemoryId, Vec<MemoryRevision>>,
    /// Latest checks per entry: (revision they apply to, checks by claim).
    checks: HashMap<MemoryId, (u32, BTreeMap<MemoryClaim, MemoryClaimCheck>)>,
    /// Retained feed, ascending.
    changes: Vec<MemoryChange>,
    head: u64,
    floor: u64,
}

impl MemoriesState {
    fn entry(&self, id: &MemoryId) -> PortResult<&MemoryEntry> {
        self.entries
            .get(id)
            .ok_or_else(|| PortError::not_found(MEMORY_ENTITY, id))
    }

    fn name_taken(
        &self,
        scope: &MemoryScope,
        name: &MemoryName,
        except: Option<&MemoryId>,
    ) -> bool {
        self.entries.values().any(|e| {
            e.is_active() && &e.scope == scope && &e.content.name == name && Some(&e.id) != except
        })
    }

    fn apply(
        &mut self,
        entry: MemoryEntry,
        revision: Option<MemoryRevision>,
        kind: MemoryChangeKind,
        at: DateTime<Utc>,
    ) -> MemoryEntry {
        self.head = entry.change_seq;
        self.changes.push(entry.change_record(kind, at));
        if let Some(r) = revision {
            self.revisions.entry(entry.id).or_default().push(r);
        }
        self.entries.insert(entry.id, entry.clone());
        entry
    }
}

fn check_expected(entry: &MemoryEntry, expected: Option<u32>) -> PortResult<()> {
    match expected {
        Some(r) if r != entry.revision => Err(memory_revision_conflict(r, entry.revision)),
        _ => Ok(()),
    }
}

fn require_status(entry: &MemoryEntry, status: MemoryStatus) -> PortResult<()> {
    if entry.status == status {
        Ok(())
    } else {
        Err(memory_status_conflict(status, entry.status))
    }
}

impl MemoryStore {
    fn lock_memories(&self) -> std::sync::MutexGuard<'_, MemoriesState> {
        self.shared
            .memories
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl MemoryRepository for MemoryStore {
    async fn create(&self, new: NewMemory) -> PortResult<MemoryEntry> {
        new.content.validate()?;
        let mut s = self.lock_memories();
        if s.entries.contains_key(&new.id) {
            return Err(PortError::already_exists(MEMORY_ENTITY, new.id));
        }
        if s.name_taken(&new.scope, &new.content.name, None) {
            return Err(memory_name_taken(&new.content.name));
        }
        let seq = s.head + 1;
        let (entry, rev) =
            MemoryEntry::first_revision(new.id, new.scope, new.content, new.origin, new.at, seq);
        Ok(s.apply(entry, Some(rev), MemoryChangeKind::Created, new.at))
    }

    async fn update(&self, u: MemoryUpdate) -> PortResult<MemoryEntry> {
        u.content.validate()?;
        let mut s = self.lock_memories();
        let current = s.entry(&u.id)?;
        require_status(current, MemoryStatus::Active)?;
        check_expected(current, u.expected_revision)?;
        if s.name_taken(&current.scope, &u.content.name, Some(&u.id)) {
            return Err(memory_name_taken(&u.content.name));
        }
        let seq = s.head + 1;
        let (entry, rev) = current.revise(
            u.content,
            MemoryStatus::Active,
            MemoryChangeKind::Updated,
            u.origin,
            None,
            u.at,
            seq,
        );
        Ok(s.apply(entry, Some(rev), MemoryChangeKind::Updated, u.at))
    }

    async fn delete(&self, d: MemoryDelete) -> PortResult<MemoryEntry> {
        let mut s = self.lock_memories();
        let current = s.entry(&d.id)?;
        require_status(current, MemoryStatus::Active)?;
        check_expected(current, d.expected_revision)?;
        let seq = s.head + 1;
        let (entry, rev) = current.revise(
            current.content.clone(),
            MemoryStatus::Deleted,
            MemoryChangeKind::Deleted,
            d.origin,
            d.reason,
            d.at,
            seq,
        );
        Ok(s.apply(entry, Some(rev), MemoryChangeKind::Deleted, d.at))
    }

    async fn restore(&self, r: MemoryRestore) -> PortResult<MemoryEntry> {
        let mut s = self.lock_memories();
        let current = s.entry(&r.id)?;
        check_expected(current, r.expected_revision)?;
        let source = s
            .revisions
            .get(&r.id)
            .and_then(|revs| revs.iter().find(|x| x.revision == r.from_revision))
            .ok_or_else(|| {
                PortError::not_found("memory revision", format!("{}@{}", r.id, r.from_revision))
            })?;
        if s.name_taken(&current.scope, &source.content.name, Some(&r.id)) {
            return Err(memory_name_taken(&source.content.name));
        }
        let seq = s.head + 1;
        let (entry, rev) = current.revise(
            source.content.clone(),
            MemoryStatus::Active,
            MemoryChangeKind::Restored,
            r.origin,
            Some(format!("restored from revision {}", r.from_revision)),
            r.at,
            seq,
        );
        Ok(s.apply(entry, Some(rev), MemoryChangeKind::Restored, r.at))
    }

    async fn mark_verified(
        &self,
        id: &MemoryId,
        expected_revision: u32,
        at: DateTime<Utc>,
    ) -> PortResult<MemoryEntry> {
        let mut s = self.lock_memories();
        let current = s.entry(id)?;
        require_status(current, MemoryStatus::Active)?;
        check_expected(current, Some(expected_revision))?;
        let mut entry = current.clone();
        entry.verified_at = Some(at);
        entry.change_seq = s.head + 1;
        Ok(s.apply(entry, None, MemoryChangeKind::Verified, at))
    }

    async fn get(&self, id: &MemoryId) -> PortResult<MemoryEntry> {
        self.lock_memories().entry(id).cloned()
    }

    async fn find_active(
        &self,
        scope: &MemoryScope,
        name: &MemoryName,
    ) -> PortResult<Option<MemoryEntry>> {
        Ok(self
            .lock_memories()
            .entries
            .values()
            .find(|e| e.is_active() && &e.scope == scope && &e.content.name == name)
            .cloned())
    }

    async fn list(&self, query: &MemoryQuery, page: &PageRequest) -> PortResult<Page<MemoryEntry>> {
        let after: Option<MemoryId> = match &page.cursor {
            None => None,
            Some(c) => Some(
                c.as_str()
                    .parse()
                    .map_err(|_| PortError::Constraint("malformed page cursor".to_owned()))?,
            ),
        };
        let limit = page.effective_limit();
        let s = self.lock_memories();
        let mut items: Vec<MemoryEntry> = s
            .entries
            .range((
                after.map_or(std::ops::Bound::Unbounded, std::ops::Bound::Excluded),
                std::ops::Bound::Unbounded,
            ))
            .map(|(_, e)| e)
            .filter(|e| query.matches(e))
            .take(limit + 1)
            .cloned()
            .collect();
        let next_cursor = if items.len() > limit {
            items.truncate(limit);
            items.last().map(|e| PageCursor::new(e.id.to_string()))
        } else {
            None
        };
        Ok(Page { items, next_cursor })
    }

    async fn list_as_of(
        &self,
        scopes: &[MemoryScope],
        watermark: u64,
    ) -> PortResult<Vec<MemoryEntry>> {
        let s = self.lock_memories();
        let mut out = Vec::new();
        for entry in s.entries.values() {
            if !scopes.is_empty() && !scopes.contains(&entry.scope) {
                continue;
            }
            let Some(revs) = s.revisions.get(&entry.id) else {
                continue;
            };
            let Some(first) = revs.first() else { continue };
            let Some(at) = revs.iter().rev().find(|r| r.change_seq <= watermark) else {
                continue;
            };
            if at.status == MemoryStatus::Active {
                out.push(entry.at_revision(at, first.recorded_at));
            }
        }
        Ok(out)
    }

    async fn revision(&self, id: &MemoryId, revision: u32) -> PortResult<MemoryRevision> {
        let s = self.lock_memories();
        s.entry(id)?;
        s.revisions
            .get(id)
            .and_then(|revs| revs.iter().find(|r| r.revision == revision))
            .cloned()
            .ok_or_else(|| PortError::not_found("memory revision", format!("{id}@{revision}")))
    }

    async fn revisions(&self, id: &MemoryId) -> PortResult<Vec<MemoryRevision>> {
        let s = self.lock_memories();
        s.entry(id)?;
        Ok(s.revisions.get(id).cloned().unwrap_or_default())
    }

    async fn backlinks(
        &self,
        scopes: &[MemoryScope],
        name: &MemoryName,
    ) -> PortResult<Vec<MemoryEntry>> {
        Ok(self
            .lock_memories()
            .entries
            .values()
            .filter(|e| {
                e.is_active()
                    && (scopes.is_empty() || scopes.contains(&e.scope))
                    && e.content.links.iter().any(|l| &l.to == name)
            })
            .cloned()
            .collect())
    }

    async fn record_claim_checks(
        &self,
        id: &MemoryId,
        revision: u32,
        checks: Vec<MemoryClaimCheck>,
    ) -> PortResult<()> {
        let mut s = self.lock_memories();
        let current = s.entry(id)?;
        if revision < current.revision {
            return Ok(());
        }
        if revision > current.revision {
            return Err(PortError::not_found(
                "memory revision",
                format!("{id}@{revision}"),
            ));
        }
        if let Some(bad) = checks
            .iter()
            .find(|c| !current.content.claims.contains(&c.claim))
        {
            return Err(PortError::Constraint(format!(
                "claim check for a {} claim the revision does not have",
                bad.claim.kind.as_str()
            )));
        }
        let slot = s
            .checks
            .entry(*id)
            .or_insert_with(|| (revision, BTreeMap::new()));
        if slot.0 != revision {
            *slot = (revision, BTreeMap::new());
        }
        for c in checks {
            slot.1.insert(c.claim.clone(), c);
        }
        Ok(())
    }

    async fn claim_checks(&self, id: &MemoryId) -> PortResult<Vec<MemoryClaimCheck>> {
        let s = self.lock_memories();
        let current = s.entry(id)?;
        Ok(match s.checks.get(id) {
            Some((rev, map)) if *rev == current.revision => map.values().cloned().collect(),
            _ => Vec::new(),
        })
    }

    async fn changes(
        &self,
        since: u64,
        filter: &MemoryChangeFilter,
        limit: u32,
    ) -> PortResult<MemoryChanges> {
        let s = self.lock_memories();
        let bounds = MemoryFeedBounds {
            floor: s.floor,
            head: s.head,
        };
        if let Some(resync) = MemoryChanges::check_cursor(since, bounds) {
            return Ok(MemoryChanges::Resync(resync));
        }
        let limit = clamp_change_limit(limit);
        let changes: Vec<MemoryChange> = s
            .changes
            .iter()
            .filter(|c| c.seq > since && filter.matches(c))
            .take(limit)
            .cloned()
            .collect();
        let full = changes.len() == limit;
        let next_since = if full {
            changes.last().map_or(s.head, |c| c.seq)
        } else {
            s.head
        };
        Ok(MemoryChanges::Page(MemoryChangePage {
            changes,
            next_since,
            head: s.head,
            has_more: full && next_since < s.head,
        }))
    }

    async fn feed_bounds(&self) -> PortResult<MemoryFeedBounds> {
        let s = self.lock_memories();
        Ok(MemoryFeedBounds {
            floor: s.floor,
            head: s.head,
        })
    }

    async fn prune_changes(&self, through: u64) -> PortResult<MemoryFeedBounds> {
        let mut s = self.lock_memories();
        let through = through.min(s.head);
        if through > s.floor {
            s.changes.retain(|c| c.seq > through);
            s.floor = through;
        }
        Ok(MemoryFeedBounds {
            floor: s.floor,
            head: s.head,
        })
    }
}
