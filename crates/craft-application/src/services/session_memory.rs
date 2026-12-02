//! [`SessionMemoryService`]: the control-plane side of the
//! [`SessionMemory`] port (WP12 T4), used by the `memory` model tool and the
//! memory context contributors of every session.
//!
//! It composes the [`MemoryService`] (access, limits, revisions), the
//! [`MemorySearch`] index and the memory repository (feed head, claim checks)
//! with the session records:
//!
//! * **Scopes** are resolved from the durable session: its owner (`user`),
//!   project, workspace, the session and its ancestors (`session` scopes are
//!   visible to descendants). Every session of a project resolves the same
//!   user, project and workspace scopes, so delegated children, forks and
//!   teammates see the same index (every session is equivalent). Agent scope
//!   is resolved by WP12 T5 and only ever adds.
//! * **Provenance**: a write must come from a recorded tool call of the
//!   session (`tool_execution_id`); the revision records the session, turn and
//!   call, and `tainted_by` lists the untrusted-output tools (`http_fetch`,
//!   MCP tools, delegation results) the turn had used before.
//! * **Index freshness**: the index is cached per scope set and keyed by the
//!   change-feed head and a claim-check epoch, so it is re-read exactly when a
//!   memory changed (by any session or client) and never served stale. This
//!   is the deliberate difference from Claude Code's start-of-session snapshot
//!   (study O13).
//! * **Near-duplicate hints**: a save reports up to three similar active
//!   entries (full-text candidates filtered by term overlap) so the model can
//!   update instead of duplicating.

use std::collections::HashMap;
use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use async_trait::async_trait;
use craft_domain::clock::Clock;
use craft_domain::entities::{
    ApplicableScopes, MemoryActor, MemoryEntry, MemoryOrigin, MemoryScope, Session,
};
use craft_domain::ids::SessionId;
use craft_domain::names::ToolId;
use craft_memory::search::{MAX_QUERY_TERMS, query_terms, similarity, snippet};
use craft_memory::verify::suspect_reason;
use tokio::sync::Mutex;

use crate::ports::{
    CheckedMemory, IndexedMemory, MemoryCallContext, MemoryCaller, MemoryHit, MemoryIndexSnapshot,
    MemoryRepository, MemoryRequest, MemoryResponse, MemorySaveOutcome, MemorySearch,
    MemorySearchQuery, MemoryService, MemoryTarget, SessionMemory, SessionMemoryError, SessionRepo,
    ToolExecutionRepo, clamp_search_limit, memory_port,
};

/// Deepest ancestor chain resolved for `session` scopes.
pub const MAX_SESSION_ANCESTORS: usize = 16;
/// Most near-duplicate hints returned by a save.
pub const MAX_NEAR_DUPLICATES: usize = 3;
/// Most entries one auto-recall returns.
pub const MAX_RECALL_ENTRIES: u32 = 10;
/// Index snapshots kept (one per distinct scope set); the cache is cleared
/// when full.
const INDEX_CACHE_SLOTS: usize = 256;
/// Snippet length of a search hit.
const SNIPPET_CHARS: usize = 160;

/// Tunables of [`SessionMemoryService`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SessionMemoryConfig {
    /// Memory on for the sessions this service serves (`[memory] enabled`).
    pub enabled: bool,
    /// Term overlap (Jaccard of name and description) at or above which an
    /// entry is reported as a near duplicate.
    pub near_duplicate_threshold: f64,
}

impl Default for SessionMemoryConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            near_duplicate_threshold: 0.34,
        }
    }
}

/// Whether output of `tool` is untrusted for memory provenance: content from
/// the network, MCP servers or child agents may carry injected instructions.
#[must_use]
pub fn untrusted_output_tool(tool: &ToolId) -> bool {
    let t = tool.as_str();
    t == "http_fetch"
        || t.starts_with("mcp__")
        || matches!(t, "delegate" | "delegation_status" | "delegation_message")
}

/// The ports [`SessionMemoryService`] composes.
#[derive(Clone)]
pub struct SessionMemoryPorts {
    /// The memory service (access, limits, revisions).
    pub memory: Arc<dyn MemoryService>,
    /// The repository (feed head, claim checks, backlinks).
    pub repository: Arc<dyn MemoryRepository>,
    /// Full-text search.
    pub search: Arc<dyn MemorySearch>,
    /// Session records (scope resolution).
    pub sessions: Arc<dyn SessionRepo>,
    /// Tool call records (provenance and taint).
    pub tool_executions: Arc<dyn ToolExecutionRepo>,
    /// Time of verification marks.
    pub clock: Arc<dyn Clock>,
}

impl fmt::Debug for SessionMemoryPorts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionMemoryPorts").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone)]
struct CachedIndex {
    head: u64,
    epoch: u64,
    snapshot: MemoryIndexSnapshot,
}

/// See the module docs.
pub struct SessionMemoryService {
    ports: SessionMemoryPorts,
    config: SessionMemoryConfig,
    /// Bumped whenever claim checks are recorded (they do not advance the
    /// change feed but change the index's suspect annotations).
    epoch: AtomicU64,
    cache: Mutex<HashMap<Vec<MemoryScope>, CachedIndex>>,
}

impl fmt::Debug for SessionMemoryService {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionMemoryService")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

impl SessionMemoryService {
    /// Serve over `ports`.
    #[must_use]
    pub fn new(ports: SessionMemoryPorts, config: SessionMemoryConfig) -> Self {
        Self {
            ports,
            config,
            epoch: AtomicU64::new(0),
            cache: Mutex::new(HashMap::new()),
        }
    }

    /// The scopes of `session`: owner, project, workspace, the session and its
    /// ancestors (bounded; a missing ancestor ends the chain).
    ///
    /// # Errors
    ///
    /// The session cannot be read.
    pub async fn applicable_scopes(
        &self,
        session: &Session,
    ) -> Result<ApplicableScopes, SessionMemoryError> {
        let mut sessions = vec![session.id];
        let mut parent = session.parent_session_id;
        while let Some(p) = parent {
            if sessions.len() >= MAX_SESSION_ANCESTORS || sessions.contains(&p) {
                break;
            }
            sessions.push(p);
            parent = match self.ports.sessions.get(&p).await {
                Ok(s) => s.value.parent_session_id,
                Err(_) => None,
            };
        }
        Ok(ApplicableScopes {
            user: Some(session.owner_id),
            project: Some(session.project_id),
            workspace: Some(session.workspace_id),
            sessions,
            agent: None,
        })
    }

    async fn session(&self, id: &SessionId) -> Result<Session, SessionMemoryError> {
        Ok(memory_port(self.ports.sessions.get(id).await)?.value)
    }

    /// The caller for `ctx`. Writes need a recorded tool call of the session
    /// and its turn; the taint of the turn is read from its tool calls.
    async fn caller(
        &self,
        ctx: &MemoryCallContext,
        write: bool,
    ) -> Result<MemoryCaller, SessionMemoryError> {
        let session = self.session(&ctx.session_id).await?;
        let scopes = self.applicable_scopes(&session).await?;
        let mut origin = MemoryOrigin::new(MemoryActor::Model).in_session(session.id);
        match (ctx.turn_id, ctx.tool_execution_id) {
            (Some(turn), Some(call)) => {
                let record = memory_port(self.ports.tool_executions.get(&call).await)?;
                if record.session_id != session.id || record.turn_id != turn {
                    return Err(SessionMemoryError::Forbidden);
                }
                let turn_calls = memory_port(self.ports.tool_executions.list_by_turn(&turn).await)?;
                let tainted: Vec<ToolId> = turn_calls
                    .iter()
                    .filter(|t| t.id != call && untrusted_output_tool(&t.tool_id))
                    .map(|t| t.tool_id.clone())
                    .collect();
                origin = origin.from_tool(turn, call).tainted_by(tainted);
            }
            _ if write => {
                return Err(SessionMemoryError::invalid(
                    "memory writes from a session must come from a recorded tool call",
                ));
            }
            _ => {}
        }
        Ok(MemoryCaller { origin, scopes })
    }

    async fn suspect_of(&self, entry: &MemoryEntry) -> Option<String> {
        if entry.content.claims.is_empty() {
            return None;
        }
        match self.ports.repository.claim_checks(&entry.id).await {
            Ok(checks) => suspect_reason(&checks),
            Err(e) => {
                tracing::debug!(memory_id = %entry.id, error = %e, "claim checks unreadable");
                None
            }
        }
    }

    async fn index(
        &self,
        caller: &MemoryCaller,
    ) -> Result<MemoryIndexSnapshot, SessionMemoryError> {
        // Read the head and the epoch *before* the entries: a write racing
        // with this read is at worst cached under the older key and re-read on
        // the next call, never missed.
        let head = memory_port(self.ports.repository.feed_bounds().await)?.head;
        let epoch = self.epoch.load(Ordering::Acquire);
        let key = caller.scopes.scopes();
        if let Some(hit) = self.cache.lock().await.get(&key)
            && hit.head == head
            && hit.epoch == epoch
        {
            return Ok(hit.snapshot.clone());
        }
        let entries = self.ports.memory.index(caller).await?;
        let mut lines = Vec::with_capacity(entries.len());
        for e in entries.iter().filter(|e| e.is_active()) {
            lines.push(IndexedMemory::of(e, self.suspect_of(e).await));
        }
        let snapshot = MemoryIndexSnapshot {
            entries: lines,
            head,
        };
        let mut cache = self.cache.lock().await;
        if cache.len() >= INDEX_CACHE_SLOTS {
            cache.clear();
        }
        cache.insert(
            key,
            CachedIndex {
                head,
                epoch,
                snapshot: snapshot.clone(),
            },
        );
        Ok(snapshot)
    }

    async fn checked(
        &self,
        caller: &MemoryCaller,
        entry: MemoryEntry,
        checks: Vec<craft_domain::entities::MemoryClaimCheck>,
    ) -> CheckedMemory {
        let backlinks = match self
            .ports
            .repository
            .backlinks(&caller.scopes.scopes(), &entry.content.name)
            .await
        {
            Ok(v) => {
                let mut names: Vec<_> = v
                    .into_iter()
                    .filter(|b| b.id != entry.id)
                    .map(|b| b.content.name)
                    .collect();
                names.sort();
                names.dedup();
                names
            }
            Err(_) => Vec::new(),
        };
        CheckedMemory {
            suspect: suspect_reason(&checks),
            entry,
            checks,
            backlinks,
        }
    }

    async fn hits(
        &self,
        caller: &MemoryCaller,
        query: &str,
        scope: Option<craft_domain::entities::MemoryScopeKind>,
        types: Vec<craft_domain::entities::MemoryType>,
        limit: u32,
    ) -> Result<Vec<MemoryHit>, SessionMemoryError> {
        let terms = query_terms(query, MAX_QUERY_TERMS);
        if terms.is_empty() {
            return Ok(Vec::new());
        }
        let scopes: Vec<MemoryScope> = caller
            .scopes
            .scopes()
            .into_iter()
            .filter(|s| scope.is_none_or(|k| s.kind() == k))
            .collect();
        let found = memory_port(
            self.ports
                .search
                .search(&MemorySearchQuery {
                    scopes,
                    types,
                    terms: terms.clone(),
                    limit: clamp_search_limit(limit),
                })
                .await,
        )?;
        let mut out = Vec::with_capacity(found.len());
        for h in found {
            let suspect = self.suspect_of(&h.entry).await;
            out.push(MemoryHit {
                snippet: snippet(&h.entry.content.body, &terms, SNIPPET_CHARS),
                entry: h.entry,
                score: h.score,
                suspect,
            });
        }
        Ok(out)
    }

    /// Similar active entries of the caller's scopes (excluding `entry`).
    async fn near_duplicates(
        &self,
        caller: &MemoryCaller,
        entry: &MemoryEntry,
    ) -> Vec<MemoryEntry> {
        let text = format!(
            "{} {}",
            entry.content.name.as_str().replace('-', " "),
            entry.content.description
        );
        let Ok(hits) = self
            .hits(
                caller,
                &text,
                None,
                Vec::new(),
                2 * MAX_NEAR_DUPLICATES as u32 + 4,
            )
            .await
        else {
            return Vec::new();
        };
        let mut scored: Vec<(f64, MemoryEntry)> = hits
            .into_iter()
            .filter(|h| h.entry.id != entry.id)
            .map(|h| {
                let other = format!(
                    "{} {}",
                    h.entry.content.name.as_str().replace('-', " "),
                    h.entry.content.description
                );
                (similarity(&text, &other), h.entry)
            })
            .filter(|(s, _)| *s >= self.config.near_duplicate_threshold)
            .collect();
        scored.sort_by(|a, b| {
            b.0.total_cmp(&a.0)
                .then_with(|| a.1.content.name.cmp(&b.1.content.name))
                .then_with(|| a.1.id.cmp(&b.1.id))
        });
        scored
            .into_iter()
            .take(MAX_NEAR_DUPLICATES)
            .map(|(_, e)| e)
            .collect()
    }

    async fn record_checks(
        &self,
        ctx: &MemoryCallContext,
        caller: &MemoryCaller,
        memory_id: craft_domain::ids::MemoryId,
        revision: u32,
        checks: Vec<craft_domain::entities::MemoryClaimCheck>,
        mark_verified: bool,
    ) -> Result<CheckedMemory, SessionMemoryError> {
        // Access check: the entry must be visible to the session.
        let view = self
            .ports
            .memory
            .view(caller, &MemoryTarget::Id(memory_id), None)
            .await?;
        memory_port(
            self.ports
                .repository
                .record_claim_checks(&memory_id, revision, checks)
                .await,
        )?;
        self.epoch.fetch_add(1, Ordering::AcqRel);
        let mut entry = view.entry;
        if mark_verified {
            if ctx.tool_execution_id.is_none() {
                return Err(SessionMemoryError::invalid(
                    "marking a memory verified must come from a recorded tool call",
                ));
            }
            if entry.revision == revision {
                entry = memory_port(
                    self.ports
                        .repository
                        .mark_verified(&memory_id, revision, self.ports.clock.now())
                        .await,
                )?;
            }
        }
        let checks = memory_port(self.ports.repository.claim_checks(&memory_id).await)?;
        Ok(self.checked(caller, entry, checks).await)
    }
}

#[async_trait]
impl SessionMemory for SessionMemoryService {
    async fn call(
        &self,
        ctx: &MemoryCallContext,
        request: MemoryRequest,
    ) -> Result<MemoryResponse, SessionMemoryError> {
        if !self.config.enabled {
            return Err(SessionMemoryError::Disabled);
        }
        let mark_verified = matches!(
            request,
            MemoryRequest::RecordChecks {
                mark_verified: true,
                ..
            }
        );
        let caller = self
            .caller(ctx, request.is_write() || mark_verified)
            .await?;
        tracing::debug!(
            session_id = %ctx.session_id,
            op = request.name(),
            tainted = caller.origin.is_tainted(),
            "memory call"
        );
        match request {
            MemoryRequest::Index => Ok(MemoryResponse::Index(self.index(&caller).await?)),
            MemoryRequest::View { target, revision } => {
                let view = self.ports.memory.view(&caller, &target, revision).await?;
                Ok(MemoryResponse::Checked(
                    self.checked(&caller, view.entry, view.claim_checks).await,
                ))
            }
            MemoryRequest::Search {
                query,
                scope,
                types,
                limit,
            } => Ok(MemoryResponse::Hits {
                hits: self.hits(&caller, &query, scope, types, limit).await?,
            }),
            MemoryRequest::Save { save } => {
                let saved = self.ports.memory.save(&caller, save).await?;
                let near_duplicates = self.near_duplicates(&caller, &saved.entry).await;
                Ok(MemoryResponse::Saved(MemorySaveOutcome {
                    entry: saved.entry,
                    near_duplicates,
                    index_guidance: saved.index_guidance,
                }))
            }
            MemoryRequest::Update { patch } => Ok(MemoryResponse::Entry(
                self.ports.memory.update(&caller, patch).await?,
            )),
            MemoryRequest::Delete {
                target,
                expected_revision,
                reason,
            } => Ok(MemoryResponse::Entry(
                self.ports
                    .memory
                    .delete(&caller, &target, expected_revision, reason)
                    .await?,
            )),
            MemoryRequest::Link {
                from,
                to,
                relation,
                add,
            } => Ok(MemoryResponse::Entry(
                self.ports
                    .memory
                    .link(&caller, &from, to, relation, add)
                    .await?,
            )),
            MemoryRequest::RecordChecks {
                memory_id,
                revision,
                checks,
                mark_verified,
            } => Ok(MemoryResponse::Checked(
                self.record_checks(ctx, &caller, memory_id, revision, checks, mark_verified)
                    .await?,
            )),
            MemoryRequest::Recall { text, max_entries } => Ok(MemoryResponse::Hits {
                hits: self
                    .hits(
                        &caller,
                        &text,
                        None,
                        Vec::new(),
                        max_entries.min(MAX_RECALL_ENTRIES),
                    )
                    .await?,
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn untrusted_tools() {
        for t in ["http_fetch", "mcp__github__get_issue", "delegate"] {
            assert!(untrusted_output_tool(
                &ToolId::new(t).unwrap_or_else(|_| unreachable!())
            ));
        }
        for t in ["fs_read", "shell_run", "memory"] {
            assert!(!untrusted_output_tool(
                &ToolId::new(t).unwrap_or_else(|_| unreachable!())
            ));
        }
    }
}
