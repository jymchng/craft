//! Agentic memory (migration 0020, WP12 T1): [`MemoryRepository`] on SQLite.
//!
//! Every write runs in one `BEGIN IMMEDIATE` transaction on the single writer:
//! precondition checks (revision, status, active-name uniqueness), the entry
//! row, the revision row, the derived link and claim rows, the change-feed row
//! and the feed head move together or not at all. Reads of the feed take the
//! bounds and the rows from one read transaction (one snapshot).
//!
//! The JSON `doc` columns are authoritative; the typed columns are indexes.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    MEMORY_ENTITY, MemoryChangeFilter, MemoryChangePage, MemoryChanges, MemoryDelete,
    MemoryFeedBounds, MemoryQuery, MemoryRepository, MemoryRestore, MemoryStatusFilter,
    MemoryUpdate, NewMemory, Page, PageCursor, PageRequest, PortError, PortResult,
    clamp_change_limit, memory_name_taken, memory_revision_conflict, memory_status_conflict,
};
use craft_domain::entities::{
    ClaimCheckResult, ClaimKind, MemoryChange, MemoryChangeKind, MemoryClaim, MemoryClaimCheck,
    MemoryEntry, MemoryName, MemoryRevision, MemoryScope, MemoryScopeKind, MemoryStatus,
};
use craft_domain::ids::MemoryId;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row, Sqlite, SqliteConnection};

use crate::codec::{DbId, from_doc, from_ts, to_doc, ts};
use crate::error::{corrupt, db};
use crate::store::SqliteStore;

mod search;

/// Largest stored entry or revision document (a 16 KiB body plus metadata;
/// generous so a raised body limit does not need a schema change).
const MAX_DOC_BYTES: usize = 1024 * 1024;

fn i64_of(v: u64) -> PortResult<i64> {
    i64::try_from(v).map_err(|_| PortError::Constraint("sequence out of range".to_owned()))
}

fn u64_of(v: i64, what: &str) -> PortResult<u64> {
    u64::try_from(v).map_err(|_| corrupt(what))
}

fn entry_from_row(row: &SqliteRow) -> PortResult<MemoryEntry> {
    let doc: String = row.try_get("doc").map_err(db)?;
    from_doc("memory entry", &doc)
}

async fn load_entry(c: &mut SqliteConnection, id: &MemoryId) -> PortResult<Option<MemoryEntry>> {
    let row = sqlx::query("SELECT doc FROM memory_entries WHERE memory_id = ?")
        .bind(id.to_db())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
    row.as_ref().map(entry_from_row).transpose()
}

async fn require_entry(c: &mut SqliteConnection, id: &MemoryId) -> PortResult<MemoryEntry> {
    load_entry(c, id)
        .await?
        .ok_or_else(|| PortError::not_found(MEMORY_ENTITY, id))
}

async fn bounds(c: &mut SqliteConnection) -> PortResult<MemoryFeedBounds> {
    let row = sqlx::query("SELECT head_seq, floor_seq FROM memory_feed WHERE id = 1")
        .fetch_one(&mut *c)
        .await
        .map_err(db)?;
    Ok(MemoryFeedBounds {
        head: u64_of(row.try_get("head_seq").map_err(db)?, "memory feed head")?,
        floor: u64_of(row.try_get("floor_seq").map_err(db)?, "memory feed floor")?,
    })
}

async fn name_taken(
    c: &mut SqliteConnection,
    scope: &MemoryScope,
    name: &MemoryName,
    except: Option<&MemoryId>,
) -> PortResult<bool> {
    let row = sqlx::query(
        "SELECT memory_id FROM memory_entries WHERE scope_kind = ? AND scope_id = ? AND name = ? \
         AND status = 'active'",
    )
    .bind(scope.kind().as_str())
    .bind(scope.key())
    .bind(name.as_str())
    .fetch_optional(&mut *c)
    .await
    .map_err(db)?;
    match row {
        None => Ok(false),
        Some(r) => {
            let found = MemoryId::from_db(&r.try_get::<Vec<u8>, _>("memory_id").map_err(db)?)?;
            Ok(Some(&found) != except)
        }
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

/// Persist `entry` (and its new `revision`, if any) and append the change.
async fn persist(
    c: &mut SqliteConnection,
    entry: &MemoryEntry,
    revision: Option<&MemoryRevision>,
    kind: MemoryChangeKind,
    at: DateTime<Utc>,
) -> PortResult<()> {
    let seq = i64_of(entry.change_seq)?;
    let doc = to_doc("memory entry", entry, MAX_DOC_BYTES)?;
    let verified = entry.verified_at.map(ts).transpose()?;
    sqlx::query(
        "INSERT INTO memory_entries (memory_id, scope_kind, scope_id, name, memory_type, status, \
         revision, change_seq, created_at, modified_at, verified_at, doc) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT (memory_id) DO UPDATE SET name = excluded.name, \
         memory_type = excluded.memory_type, status = excluded.status, \
         revision = excluded.revision, change_seq = excluded.change_seq, \
         modified_at = excluded.modified_at, verified_at = excluded.verified_at, \
         doc = excluded.doc",
    )
    .bind(entry.id.to_db())
    .bind(entry.scope.kind().as_str())
    .bind(entry.scope.key())
    .bind(entry.content.name.as_str())
    .bind(entry.content.memory_type.as_str())
    .bind(entry.status.as_str())
    .bind(i64::from(entry.revision))
    .bind(seq)
    .bind(ts(entry.created_at)?)
    .bind(ts(entry.modified_at)?)
    .bind(verified)
    .bind(doc)
    .execute(&mut *c)
    .await
    .map_err(|e| remap_unique(&e, &entry.content.name))?;

    if let Some(rev) = revision {
        let rdoc = to_doc("memory revision", rev, MAX_DOC_BYTES)?;
        sqlx::query(
            "INSERT INTO memory_revisions (memory_id, revision, status, change_kind, \
             content_sha256, change_seq, actor, session_id, turn_id, tool_execution_id, \
             recorded_at, doc) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(rev.memory_id.to_db())
        .bind(i64::from(rev.revision))
        .bind(rev.status.as_str())
        .bind(rev.change.as_str())
        .bind(&rev.content_sha256)
        .bind(i64_of(rev.change_seq)?)
        .bind(rev.origin.actor.as_str())
        .bind(rev.origin.session_id.map(DbId::to_db))
        .bind(rev.origin.turn_id.map(DbId::to_db))
        .bind(rev.origin.tool_execution_id.map(DbId::to_db))
        .bind(ts(rev.recorded_at)?)
        .bind(rdoc)
        .execute(&mut *c)
        .await
        .map_err(db)?;

        sqlx::query("DELETE FROM memory_links WHERE memory_id = ?")
            .bind(entry.id.to_db())
            .execute(&mut *c)
            .await
            .map_err(db)?;
        if !entry.content.links.is_empty() {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "INSERT INTO memory_links (memory_id, to_name, relation, source) ",
            );
            qb.push_values(&entry.content.links, |mut b, l| {
                b.push_bind(entry.id.to_db())
                    .push_bind(l.to.as_str().to_owned())
                    .push_bind(l.relation.as_str())
                    .push_bind(match l.source {
                        craft_domain::entities::LinkSource::Body => "body",
                        craft_domain::entities::LinkSource::Explicit => "explicit",
                    });
            });
            qb.build().execute(&mut *c).await.map_err(db)?;
        }
        if !rev.content.claims.is_empty() {
            let mut qb = QueryBuilder::<Sqlite>::new(
                "INSERT INTO memory_claims (memory_id, revision, kind, value) ",
            );
            qb.push_values(&rev.content.claims, |mut b, cl| {
                b.push_bind(entry.id.to_db())
                    .push_bind(i64::from(rev.revision))
                    .push_bind(cl.kind.as_str())
                    .push_bind(cl.value.clone());
            });
            qb.build().execute(&mut *c).await.map_err(db)?;
        }
    }

    sqlx::query(
        "INSERT INTO memory_changes (change_seq, memory_id, revision, kind, scope_kind, scope_id, \
         name, at) VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(seq)
    .bind(entry.id.to_db())
    .bind(i64::from(entry.revision))
    .bind(kind.as_str())
    .bind(entry.scope.kind().as_str())
    .bind(entry.scope.key())
    .bind(entry.content.name.as_str())
    .bind(ts(at)?)
    .execute(&mut *c)
    .await
    .map_err(db)?;
    sqlx::query("UPDATE memory_feed SET head_seq = ? WHERE id = 1")
        .bind(seq)
        .execute(&mut *c)
        .await
        .map_err(db)?;
    Ok(())
}

/// The partial unique index is the backstop of the name check.
fn remap_unique(e: &sqlx::Error, name: &MemoryName) -> PortError {
    match crate::error::map_db(e) {
        PortError::AlreadyExists { .. } => memory_name_taken(name),
        other => other,
    }
}

async fn next_seq(c: &mut SqliteConnection) -> PortResult<u64> {
    Ok(bounds(c).await?.head + 1)
}

fn push_scopes(qb: &mut QueryBuilder<Sqlite>, column_prefix: &str, scopes: &[MemoryScope]) {
    if scopes.is_empty() {
        return;
    }
    qb.push(" AND (");
    for (i, s) in scopes.iter().enumerate() {
        if i > 0 {
            qb.push(" OR ");
        }
        qb.push(format!("({column_prefix}scope_kind = "))
            .push_bind(s.kind().as_str())
            .push(format!(" AND {column_prefix}scope_id = "))
            .push_bind(s.key())
            .push(")");
    }
    qb.push(")");
}

fn change_from_row(row: &SqliteRow) -> PortResult<MemoryChange> {
    let kind: String = row.try_get("kind").map_err(db)?;
    let scope_kind: String = row.try_get("scope_kind").map_err(db)?;
    let scope_id: String = row.try_get("scope_id").map_err(db)?;
    let name: String = row.try_get("name").map_err(db)?;
    let scope_kind =
        MemoryScopeKind::parse(&scope_kind).map_err(|_| corrupt("memory change scope"))?;
    Ok(MemoryChange {
        seq: u64_of(row.try_get("change_seq").map_err(db)?, "memory change")?,
        memory_id: MemoryId::from_db(&row.try_get::<Vec<u8>, _>("memory_id").map_err(db)?)?,
        revision: u32::try_from(row.try_get::<i64, _>("revision").map_err(db)?)
            .map_err(|_| corrupt("memory change revision"))?,
        kind: MemoryChangeKind::parse(&kind).map_err(|_| corrupt("memory change kind"))?,
        scope: MemoryScope::from_key(scope_kind, &scope_id)
            .map_err(|_| corrupt("memory change scope"))?,
        name: MemoryName::new(name).map_err(|_| corrupt("memory change name"))?,
        at: from_ts(row.try_get("at").map_err(db)?),
    })
}

#[async_trait]
impl MemoryRepository for SqliteStore {
    async fn create(&self, new: NewMemory) -> PortResult<MemoryEntry> {
        new.content.validate()?;
        let mut tx = self.begin_write().await?;
        let r = async {
            if load_entry(&mut tx, &new.id).await?.is_some() {
                return Err(PortError::already_exists(MEMORY_ENTITY, new.id));
            }
            if name_taken(&mut tx, &new.scope, &new.content.name, None).await? {
                return Err(memory_name_taken(&new.content.name));
            }
            let seq = next_seq(&mut tx).await?;
            let at = new.at;
            let (entry, rev) =
                MemoryEntry::first_revision(new.id, new.scope, new.content, new.origin, at, seq);
            persist(&mut tx, &entry, Some(&rev), MemoryChangeKind::Created, at).await?;
            Ok(entry)
        }
        .await;
        tx.finish(r).await
    }

    async fn update(&self, u: MemoryUpdate) -> PortResult<MemoryEntry> {
        u.content.validate()?;
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = require_entry(&mut tx, &u.id).await?;
            require_status(&current, MemoryStatus::Active)?;
            check_expected(&current, u.expected_revision)?;
            if name_taken(&mut tx, &current.scope, &u.content.name, Some(&u.id)).await? {
                return Err(memory_name_taken(&u.content.name));
            }
            let seq = next_seq(&mut tx).await?;
            let (entry, rev) = current.revise(
                u.content,
                MemoryStatus::Active,
                MemoryChangeKind::Updated,
                u.origin,
                None,
                u.at,
                seq,
            );
            persist(&mut tx, &entry, Some(&rev), MemoryChangeKind::Updated, u.at).await?;
            Ok(entry)
        }
        .await;
        tx.finish(r).await
    }

    async fn delete(&self, d: MemoryDelete) -> PortResult<MemoryEntry> {
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = require_entry(&mut tx, &d.id).await?;
            require_status(&current, MemoryStatus::Active)?;
            check_expected(&current, d.expected_revision)?;
            let seq = next_seq(&mut tx).await?;
            let (entry, rev) = current.revise(
                current.content.clone(),
                MemoryStatus::Deleted,
                MemoryChangeKind::Deleted,
                d.origin,
                d.reason,
                d.at,
                seq,
            );
            persist(&mut tx, &entry, Some(&rev), MemoryChangeKind::Deleted, d.at).await?;
            Ok(entry)
        }
        .await;
        tx.finish(r).await
    }

    async fn restore(&self, r: MemoryRestore) -> PortResult<MemoryEntry> {
        let mut tx = self.begin_write().await?;
        let res = async {
            let current = require_entry(&mut tx, &r.id).await?;
            check_expected(&current, r.expected_revision)?;
            let source = load_revision(&mut tx, &r.id, r.from_revision).await?;
            if name_taken(&mut tx, &current.scope, &source.content.name, Some(&r.id)).await? {
                return Err(memory_name_taken(&source.content.name));
            }
            let seq = next_seq(&mut tx).await?;
            let (entry, rev) = current.revise(
                source.content,
                MemoryStatus::Active,
                MemoryChangeKind::Restored,
                r.origin,
                Some(format!("restored from revision {}", r.from_revision)),
                r.at,
                seq,
            );
            persist(
                &mut tx,
                &entry,
                Some(&rev),
                MemoryChangeKind::Restored,
                r.at,
            )
            .await?;
            Ok(entry)
        }
        .await;
        tx.finish(res).await
    }

    async fn mark_verified(
        &self,
        id: &MemoryId,
        expected_revision: u32,
        at: DateTime<Utc>,
    ) -> PortResult<MemoryEntry> {
        let mut tx = self.begin_write().await?;
        let r = async {
            let mut entry = require_entry(&mut tx, id).await?;
            require_status(&entry, MemoryStatus::Active)?;
            check_expected(&entry, Some(expected_revision))?;
            entry.verified_at = Some(at);
            entry.change_seq = next_seq(&mut tx).await?;
            persist(&mut tx, &entry, None, MemoryChangeKind::Verified, at).await?;
            Ok(entry)
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &MemoryId) -> PortResult<MemoryEntry> {
        let mut c = self.read_conn().await?;
        require_entry(&mut c, id).await
    }

    async fn find_active(
        &self,
        scope: &MemoryScope,
        name: &MemoryName,
    ) -> PortResult<Option<MemoryEntry>> {
        let mut c = self.read_conn().await?;
        let row = sqlx::query(
            "SELECT doc FROM memory_entries WHERE scope_kind = ? AND scope_id = ? AND name = ? \
             AND status = 'active'",
        )
        .bind(scope.kind().as_str())
        .bind(scope.key())
        .bind(name.as_str())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
        row.as_ref().map(entry_from_row).transpose()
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
        let mut qb = QueryBuilder::<Sqlite>::new("SELECT doc FROM memory_entries WHERE 1 = 1");
        if let Some(a) = after {
            qb.push(" AND memory_id > ").push_bind(a.to_db());
        }
        push_scopes(&mut qb, "", &query.scopes);
        if !query.types.is_empty() {
            qb.push(" AND memory_type IN (");
            let mut sep = qb.separated(", ");
            for t in &query.types {
                sep.push_bind(t.as_str());
            }
            qb.push(")");
        }
        match query.status {
            MemoryStatusFilter::Active => {
                qb.push(" AND status = 'active'");
            }
            MemoryStatusFilter::Deleted => {
                qb.push(" AND status = 'deleted'");
            }
            MemoryStatusFilter::Any => {}
        }
        qb.push(" ORDER BY memory_id LIMIT ")
            .push_bind(i64::try_from(limit + 1).unwrap_or(i64::MAX));
        let mut c = self.read_conn().await?;
        let rows = qb.build().fetch_all(&mut *c).await.map_err(db)?;
        let mut items = rows
            .iter()
            .map(entry_from_row)
            .collect::<PortResult<Vec<_>>>()?;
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
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT e.doc AS doc, r.doc AS rdoc FROM memory_revisions r \
             JOIN memory_entries e ON e.memory_id = r.memory_id \
             WHERE r.change_seq = (SELECT MAX(r2.change_seq) FROM memory_revisions r2 \
             WHERE r2.memory_id = r.memory_id AND r2.change_seq <= ",
        );
        qb.push_bind(i64_of(watermark)?);
        qb.push(") AND r.status = 'active'");
        push_scopes(&mut qb, "e.", scopes);
        qb.push(" ORDER BY e.memory_id");
        let mut c = self.read_conn().await?;
        let rows = qb.build().fetch_all(&mut *c).await.map_err(db)?;
        rows.iter()
            .map(|row| {
                let entry = entry_from_row(row)?;
                let rdoc: String = row.try_get("rdoc").map_err(db)?;
                let rev: MemoryRevision = from_doc("memory revision", &rdoc)?;
                Ok(entry.at_revision(&rev, entry.created_at))
            })
            .collect()
    }

    async fn revision(&self, id: &MemoryId, revision: u32) -> PortResult<MemoryRevision> {
        let mut c = self.read_conn().await?;
        require_entry(&mut c, id).await?;
        load_revision(&mut c, id, revision).await
    }

    async fn revisions(&self, id: &MemoryId) -> PortResult<Vec<MemoryRevision>> {
        let mut c = self.read_conn().await?;
        require_entry(&mut c, id).await?;
        let rows =
            sqlx::query("SELECT doc FROM memory_revisions WHERE memory_id = ? ORDER BY revision")
                .bind(id.to_db())
                .fetch_all(&mut *c)
                .await
                .map_err(db)?;
        rows.iter()
            .map(|r| {
                let doc: String = r.try_get("doc").map_err(db)?;
                from_doc("memory revision", &doc)
            })
            .collect()
    }

    async fn backlinks(
        &self,
        scopes: &[MemoryScope],
        name: &MemoryName,
    ) -> PortResult<Vec<MemoryEntry>> {
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT e.doc AS doc FROM memory_entries e WHERE e.status = 'active' \
             AND EXISTS (SELECT 1 FROM memory_links l WHERE l.memory_id = e.memory_id \
             AND l.to_name = ",
        );
        qb.push_bind(name.as_str().to_owned());
        qb.push(")");
        push_scopes(&mut qb, "e.", scopes);
        qb.push(" ORDER BY e.memory_id");
        let mut c = self.read_conn().await?;
        let rows = qb.build().fetch_all(&mut *c).await.map_err(db)?;
        rows.iter().map(entry_from_row).collect()
    }

    async fn record_claim_checks(
        &self,
        id: &MemoryId,
        revision: u32,
        checks: Vec<MemoryClaimCheck>,
    ) -> PortResult<()> {
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = require_entry(&mut tx, id).await?;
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
            for check in &checks {
                sqlx::query(
                    "UPDATE memory_claims SET last_checked_at = ?, last_result = ? \
                     WHERE memory_id = ? AND revision = ? AND kind = ? AND value = ?",
                )
                .bind(ts(check.checked_at)?)
                .bind(check.result.as_str())
                .bind(id.to_db())
                .bind(i64::from(revision))
                .bind(check.claim.kind.as_str())
                .bind(&check.claim.value)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            }
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn claim_checks(&self, id: &MemoryId) -> PortResult<Vec<MemoryClaimCheck>> {
        let mut c = self.read_tx().await?;
        let current = require_entry(&mut c, id).await?;
        let rows = sqlx::query(
            "SELECT kind, value, last_checked_at, last_result FROM memory_claims \
             WHERE memory_id = ? AND revision = ? AND last_result IS NOT NULL \
             ORDER BY kind, value",
        )
        .bind(id.to_db())
        .bind(i64::from(current.revision))
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        rows.iter()
            .map(|r| {
                let kind: String = r.try_get("kind").map_err(db)?;
                let value: String = r.try_get("value").map_err(db)?;
                let result: String = r.try_get("last_result").map_err(db)?;
                let at: Option<i64> = r.try_get("last_checked_at").map_err(db)?;
                Ok(MemoryClaimCheck {
                    claim: MemoryClaim {
                        kind: ClaimKind::parse(&kind).map_err(|_| corrupt("memory claim"))?,
                        value,
                    },
                    result: ClaimCheckResult::parse(&result)
                        .map_err(|_| corrupt("memory claim check"))?,
                    checked_at: from_ts(at.ok_or_else(|| corrupt("memory claim check"))?),
                })
            })
            .collect()
    }

    async fn changes(
        &self,
        since: u64,
        filter: &MemoryChangeFilter,
        limit: u32,
    ) -> PortResult<MemoryChanges> {
        let mut c = self.read_tx().await?;
        let b = bounds(&mut c).await?;
        if let Some(resync) = MemoryChanges::check_cursor(since, b) {
            return Ok(MemoryChanges::Resync(resync));
        }
        let limit = clamp_change_limit(limit);
        let mut qb = QueryBuilder::<Sqlite>::new(
            "SELECT change_seq, memory_id, revision, kind, scope_kind, scope_id, name, at \
             FROM memory_changes WHERE change_seq > ",
        );
        qb.push_bind(i64_of(since)?);
        push_scopes(&mut qb, "", &filter.scopes);
        qb.push(" ORDER BY change_seq LIMIT ")
            .push_bind(i64::try_from(limit).unwrap_or(i64::MAX));
        let rows = qb.build().fetch_all(&mut *c).await.map_err(db)?;
        let changes = rows
            .iter()
            .map(change_from_row)
            .collect::<PortResult<Vec<_>>>()?;
        let full = changes.len() == limit;
        let next_since = if full {
            changes.last().map_or(b.head, |x| x.seq)
        } else {
            b.head
        };
        Ok(MemoryChanges::Page(MemoryChangePage {
            changes,
            next_since,
            head: b.head,
            has_more: full && next_since < b.head,
        }))
    }

    async fn feed_bounds(&self) -> PortResult<MemoryFeedBounds> {
        let mut c = self.read_conn().await?;
        bounds(&mut c).await
    }

    async fn prune_changes(&self, through: u64) -> PortResult<MemoryFeedBounds> {
        let mut tx = self.begin_write().await?;
        let r = async {
            let b = bounds(&mut tx).await?;
            let through = through.min(b.head);
            if through <= b.floor {
                return Ok(b);
            }
            sqlx::query("DELETE FROM memory_changes WHERE change_seq <= ?")
                .bind(i64_of(through)?)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            sqlx::query("UPDATE memory_feed SET floor_seq = ? WHERE id = 1")
                .bind(i64_of(through)?)
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(MemoryFeedBounds {
                floor: through,
                head: b.head,
            })
        }
        .await;
        tx.finish(r).await
    }
}

async fn load_revision(
    c: &mut SqliteConnection,
    id: &MemoryId,
    revision: u32,
) -> PortResult<MemoryRevision> {
    let row = sqlx::query("SELECT doc FROM memory_revisions WHERE memory_id = ? AND revision = ?")
        .bind(id.to_db())
        .bind(i64::from(revision))
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?
        .ok_or_else(|| PortError::not_found("memory revision", format!("{id}@{revision}")))?;
    let doc: String = row.try_get("doc").map_err(db)?;
    from_doc("memory revision", &doc)
}
