//! Who may use which memory scope, and the [`Principal`]-checked client API.
//!
//! # Scope authorization
//!
//! A client names a **context** ([`MemoryContext`]): a session, a workspace,
//! a project, or nothing. The context resolves to the [`ApplicableScopes`]
//! the call may touch, after the principal's access is checked on every call
//! (no id in the request is authority on its own):
//!
//! | Context | Check (read / write) | Scopes |
//! |---|---|---|
//! | none | authenticated | `user` (the principal's own) |
//! | `project_id` | project access: any level / owner or editor | `user`, `project` |
//! | `workspace_id` | access to the workspace's project, as above | `user`, `project`, `workspace` |
//! | `session_id` | session access: observer / editor | `user`, the session's `project` and `workspace`, the session and its ancestors |
//!
//! The `user` scope is always the **principal's** user, never the session
//! owner's: a collaborator looking at someone else's session sees their own
//! user memories, not the owner's. Every session of a project resolves the
//! same project and workspace scopes, so every client and every session sees
//! the same memory (sessions are equivalent; nothing is narrowed between
//! them). The `agent` scope is added by the runtime for sessions whose
//! profile declares agent memory (WP12 T5).
//!
//! The model's tool gets its caller from [`AgenticMemoryService::session_caller`]:
//! the same scopes for the session's **owner**, plus write provenance.

use craft_domain::authz::Operation;
use craft_domain::entities::{
    ApplicableScopes, LinkRelation, MemoryActor, MemoryEntry, MemoryName, MemoryOrigin,
    MemoryRevision, MemoryScopeKind, MemoryType, Session,
};
use craft_domain::ids::{ProjectId, SessionId, ToolExecutionId, TurnId, WorkspaceId};
use craft_domain::names::ToolId;

use super::AgenticMemoryService;
use crate::ports::{
    MemoryCaller, MemoryChangePage, MemoryPatch, MemoryQuery, MemorySave, MemorySaved,
    MemoryStatusFilter, MemoryTarget, MemoryView, Page, PageRequest,
};
use crate::services::error::{ServiceError, ServiceResult};
use crate::services::principal::Principal;
use crate::services::project::{ProjectNeed, authorize_project};

/// Longest parent chain followed when resolving a session's ancestors.
const MAX_ANCESTORS: usize = 64;

/// The context a client call addresses (at most one of the three).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemoryContext {
    /// A session: its project, workspace, itself and its ancestors.
    pub session_id: Option<SessionId>,
    /// A workspace: its project and itself.
    pub workspace_id: Option<WorkspaceId>,
    /// A project.
    pub project_id: Option<ProjectId>,
}

/// Read or write.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemoryAccess {
    /// List, get, revisions, changes, export.
    Read,
    /// Save, update, delete, restore, link, import.
    Write,
}

/// Filter of [`AgenticMemoryService::list_as`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryListFilter {
    /// Scope kinds to include (empty: every applicable scope).
    pub scopes: Vec<MemoryScopeKind>,
    /// Types to include (empty: all).
    pub types: Vec<MemoryType>,
    /// Status filter.
    pub status: MemoryStatusFilter,
}

impl AgenticMemoryService {
    /// The caller of a client request: authorizes `access` on `context` for
    /// `principal` and returns the scopes it resolves to (see the module
    /// docs). Writes are recorded with actor `user` and, for a session
    /// context, that session.
    pub async fn caller_for(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        access: MemoryAccess,
    ) -> ServiceResult<MemoryCaller> {
        let given = [
            context.session_id.is_some(),
            context.workspace_id.is_some(),
            context.project_id.is_some(),
        ]
        .iter()
        .filter(|g| **g)
        .count();
        if given > 1 {
            return Err(ServiceError::validation(
                "context",
                "give at most one of session_id, workspace_id and project_id",
            ));
        }
        let need = match access {
            MemoryAccess::Read => ProjectNeed::Read,
            MemoryAccess::Write => ProjectNeed::Write,
        };
        let mut scopes = ApplicableScopes {
            user: Some(principal.user_id),
            ..ApplicableScopes::default()
        };
        let mut origin = MemoryOrigin::new(MemoryActor::User);
        if let Some(sid) = context.session_id {
            let op = match access {
                MemoryAccess::Read => Operation::Get,
                MemoryAccess::Write => Operation::SubmitInput,
            };
            let (session, _) = self.ctx.authorize_session(principal, &sid, op).await?;
            scopes.project = Some(session.value.project_id);
            scopes.workspace = Some(session.value.workspace_id);
            scopes.sessions = self.lineage(&session.value).await?;
            origin = origin.in_session(sid);
        } else if let Some(wid) = context.workspace_id {
            let ws = self.ctx.ports.workspaces.get(&wid).await?;
            authorize_project(&self.ctx, principal, &ws.project_id, need, "memory")
                .await
                .map_err(|e| {
                    if e.kind() == crate::services::ErrorKind::NotFound {
                        ServiceError::not_found("workspace", wid)
                    } else {
                        e
                    }
                })?;
            scopes.project = Some(ws.project_id);
            scopes.workspace = Some(wid);
        } else if let Some(pid) = context.project_id {
            authorize_project(&self.ctx, principal, &pid, need, "memory").await?;
            scopes.project = Some(pid);
        }
        Ok(MemoryCaller { origin, scopes })
    }

    /// The caller of the model's `memory` tool in `session_id`: the scopes of
    /// the session for its owner, and the provenance of the tool call
    /// (`tainted_by`: the untrusted-output tools the turn had used). Built by
    /// the control plane; nothing here comes from model input.
    pub async fn session_caller(
        &self,
        session_id: &SessionId,
        turn_id: Option<TurnId>,
        tool_execution_id: Option<ToolExecutionId>,
        tainted_by: Vec<ToolId>,
    ) -> ServiceResult<MemoryCaller> {
        let session = self.ctx.ports.sessions.get(session_id).await?;
        let scopes = self.session_scopes(&session.value).await?;
        let mut origin = MemoryOrigin::new(MemoryActor::Model)
            .in_session(*session_id)
            .tainted_by(tainted_by);
        origin.turn_id = turn_id;
        origin.tool_execution_id = tool_execution_id;
        Ok(MemoryCaller { origin, scopes })
    }

    /// The scopes a session's model resolves: its owner's user scope, its
    /// project and workspace, itself and its ancestors.
    pub async fn session_scopes(&self, session: &Session) -> ServiceResult<ApplicableScopes> {
        Ok(ApplicableScopes {
            user: Some(session.owner_id),
            project: Some(session.project_id),
            workspace: Some(session.workspace_id),
            sessions: self.lineage(session).await?,
            agent: None,
        })
    }

    /// The session first, then its ancestors up to the root.
    async fn lineage(&self, session: &Session) -> ServiceResult<Vec<SessionId>> {
        let mut out = vec![session.id];
        let mut parent = session.parent_session_id;
        while let Some(p) = parent {
            if out.contains(&p) || out.len() > MAX_ANCESTORS {
                break;
            }
            out.push(p);
            parent = match self.ctx.ports.sessions.get(&p).await {
                Ok(s) => s.value.parent_session_id,
                Err(crate::ports::PortError::NotFound { .. }) => None,
                Err(e) => return Err(e.into()),
            };
        }
        Ok(out)
    }

    // ---- client API -------------------------------------------------------------------------

    /// `memory.list`: entries of the context's scopes, in id order.
    pub async fn list_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        filter: MemoryListFilter,
        page: &PageRequest,
    ) -> ServiceResult<Page<MemoryEntry>> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Read)
            .await?;
        let scopes: Vec<_> = caller
            .scopes
            .scopes()
            .into_iter()
            .filter(|s| filter.scopes.is_empty() || filter.scopes.contains(&s.kind()))
            .collect();
        if scopes.is_empty() {
            // An empty list means "every scope" to the repository.
            return Ok(Page::last(Vec::new()));
        }
        let query = MemoryQuery {
            scopes,
            types: filter.types,
            status: filter.status,
        };
        Ok(self.repo.list(&query, page).await?)
    }

    /// `memory.get`.
    pub async fn get_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        target: &MemoryTarget,
        revision: Option<u32>,
    ) -> ServiceResult<MemoryView> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Read)
            .await?;
        Ok(self.do_view(&caller, target, revision).await?)
    }

    /// `memory.save` (actor `user`).
    pub async fn save_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        save: MemorySave,
    ) -> ServiceResult<MemorySaved> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Write)
            .await?;
        let cmd = self.client_command(principal, "memory.save");
        Ok(self.do_save(&caller, save, &cmd).await?)
    }

    /// `memory.update`.
    pub async fn update_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        patch: MemoryPatch,
    ) -> ServiceResult<MemoryEntry> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Write)
            .await?;
        let cmd = self.client_command(principal, "memory.update");
        Ok(self.do_update(&caller, patch, &cmd).await?)
    }

    /// `memory.delete` (tombstone; reversible with `memory.restore`).
    pub async fn delete_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        target: &MemoryTarget,
        expected_revision: Option<u32>,
        reason: Option<String>,
    ) -> ServiceResult<MemoryEntry> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Write)
            .await?;
        let cmd = self.client_command(principal, "memory.delete");
        Ok(self
            .do_delete(&caller, target, expected_revision, reason, &cmd)
            .await?)
    }

    /// `memory.restore`.
    pub async fn restore_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        target: &MemoryTarget,
        from_revision: u32,
        expected_revision: Option<u32>,
    ) -> ServiceResult<MemoryEntry> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Write)
            .await?;
        let cmd = self.client_command(principal, "memory.restore");
        Ok(self
            .do_restore(&caller, target, from_revision, expected_revision, &cmd)
            .await?)
    }

    /// `memory.link` (`add = false` removes the edge).
    pub async fn link_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        from: &MemoryTarget,
        to: MemoryName,
        relation: LinkRelation,
        add: bool,
    ) -> ServiceResult<MemoryEntry> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Write)
            .await?;
        let cmd = self.client_command(principal, "memory.link");
        Ok(self.do_link(&caller, from, to, relation, add, &cmd).await?)
    }

    /// `memory.revisions`, oldest first.
    pub async fn revisions_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        target: &MemoryTarget,
    ) -> ServiceResult<Vec<MemoryRevision>> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Read)
            .await?;
        let entry = self.resolve(&caller, target, true).await?;
        Ok(self.repo.revisions(&entry.id).await?)
    }

    /// `memory.changes`: the feed of the context's scopes after `since`.
    pub async fn changes_as(
        &self,
        principal: &Principal,
        context: &MemoryContext,
        since: u64,
        limit: u32,
    ) -> ServiceResult<MemoryChangePage> {
        let caller = self
            .caller_for(principal, context, MemoryAccess::Read)
            .await?;
        Ok(self.do_changes(&caller, since, limit).await?)
    }
}
