//! [`SessionService`]: session lifecycle (PRD 01 §6).
//!
//! Every method authorizes through [`ServiceContext::authorize_session`] (or,
//! for creation, project access) and commits state **together with** its
//! events:
//!
//! * `create` -> [`SessionRepo::create`] (`session.created`, plus
//!   `session.permission_mode_changed` when a configuration profile or
//!   `permissions.default_mode` starts it in another mode), the session is
//!   durable before any turn exists;
//! * `update` / `archive` / `unarchive` / `set_execution_mode` ->
//!   [`SessionRepo::update`] with the new record, its revision guard and the
//!   events in one call;
//! * `delete` -> [`SessionRepo::delete`] with an explicit `session.deleted`
//!   tombstone (never silent; history removal stays a retention concern).
//!
//! Status changes happen only through the domain state machine via
//! [`move_session`](super::transitions::move_session).

use std::sync::Arc;

use craft_domain::authz::Operation;
use craft_domain::entities::AttachmentState;
use craft_domain::entities::{
    ExecutionMode, NewSession, PermissionMode, Session, SessionConfig, SessionStatusView,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    ForkPoint, SessionArchivedPayload, SessionCreatedPayload, SessionDeletedPayload,
    SessionExecutionModeChangedPayload, SessionForkedPayload, SessionPermissionModeChangedPayload,
    SessionUpdatedPayload,
};
use craft_domain::ids::{ProjectId, SessionId, WorkspaceId};
use craft_domain::state::SessionStatus;

use super::config_profiles::apply_for_create;
use super::context::ServiceContext;
use super::control::{self, StopOutcome};
use super::error::{ServiceError, ServiceResult};
use super::principal::Principal;
use super::project::{ProjectNeed, authorize_project};
use crate::ports::{
    ArchivedFilter, ConfigProfileCatalog, Page, PageRequest, ParentFilter, Revision, SessionFilter,
    SessionQuery, Versioned,
};

/// Fields for creating a root session.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct CreateSession {
    /// Owning project.
    pub project_id: Option<ProjectId>,
    /// Workspace the session runs in (must belong to the project).
    pub workspace_id: Option<WorkspaceId>,
    /// Title (defaults to "Untitled session").
    pub title: Option<String>,
    /// Description / initial instructions.
    pub description: String,
    /// Foreground / background / scheduled.
    pub execution_mode: ExecutionMode,
    /// Model, provider, agent, budgets, tool permissions...
    pub config: SessionConfig,
    /// Free-form tags.
    pub tags: Vec<String>,
    /// Configuration profile (ADR 0031) to start from. `None` uses the
    /// daemon's selection, if any. Values set in `config` win over the
    /// profile's.
    pub profile: Option<String>,
    /// Permission mode to start in; `None` takes the profile's, then the
    /// daemon's `permissions.default_mode`, then `default`.
    pub permission_mode: Option<PermissionMode>,
}

/// Fields to change; `None` leaves a field untouched.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SessionPatch {
    /// New title.
    pub title: Option<String>,
    /// New description.
    pub description: Option<String>,
    /// New configuration (replaces the whole config).
    pub config: Option<SessionConfig>,
    /// New tag set.
    pub tags: Option<Vec<String>>,
    /// Optimistic-concurrency guard: fail with `session_conflict` unless the
    /// stored revision matches.
    pub expected_revision: Option<Revision>,
}

/// Fork / clone parameters.
#[derive(Debug, Clone, PartialEq)]
pub struct ForkRequest {
    /// Where in the source conversation to branch.
    pub point: ForkPoint,
    /// Title of the new session (defaults to "<source title> (fork)").
    pub title: Option<String>,
    /// Use another workspace of the same project (e.g. a new Git worktree).
    pub workspace_id: Option<WorkspaceId>,
    /// Config overrides, overlaid on the source's config.
    pub config: Option<SessionConfig>,
    /// Execution mode of the new session (default: the source's).
    pub execution_mode: Option<ExecutionMode>,
}

impl Default for ForkRequest {
    fn default() -> Self {
        Self {
            point: ForkPoint::EntireConversation,
            title: None,
            workspace_id: None,
            config: None,
            execution_mode: None,
        }
    }
}

/// Session use cases.
#[derive(Clone)]
pub struct SessionService {
    ctx: Arc<ServiceContext>,
    profiles: Option<Arc<dyn ConfigProfileCatalog>>,
}

impl std::fmt::Debug for SessionService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SessionService")
            .field("profiles", &self.profiles.is_some())
            .finish_non_exhaustive()
    }
}

impl SessionService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self {
            ctx,
            profiles: None,
        }
    }

    /// Resolve configuration profiles (ADR 0031) on [`create`](Self::create)
    /// through `catalog`.
    #[must_use]
    pub fn with_config_profiles(mut self, catalog: Arc<dyn ConfigProfileCatalog>) -> Self {
        self.profiles = Some(catalog);
        self
    }

    /// Create a root session (persisted, with `session.created`, before any
    /// turn can start).
    pub async fn create(
        &self,
        principal: &Principal,
        req: CreateSession,
    ) -> ServiceResult<Versioned<Session>> {
        let cmd = self.ctx.command(principal, "session.create");
        self.ctx
            .traced(&cmd, None, async {
                let project_id = req
                    .project_id
                    .ok_or_else(|| ServiceError::validation("project_id", "is required"))?;
                let workspace_id = req
                    .workspace_id
                    .ok_or_else(|| ServiceError::validation("workspace_id", "is required"))?;
                authorize_project(
                    &self.ctx,
                    principal,
                    &project_id,
                    ProjectNeed::Write,
                    Operation::Create.as_str(),
                )
                .await?;
                let ws = self.ctx.ports.workspaces.get(&workspace_id).await?;
                if ws.project_id != project_id {
                    return Err(ServiceError::validation(
                        "workspace_id",
                        "workspace belongs to another project",
                    ));
                }
                validate_tags(&req.tags)?;
                let applied = apply_for_create(
                    self.profiles.as_deref(),
                    Some(std::path::Path::new(&ws.working_directory)),
                    req.profile.as_deref(),
                    req.config,
                    req.permission_mode,
                )
                .await?;
                if applied.permission_mode == Some(PermissionMode::Bypass)
                    && !self.ctx.collab.approval_policy.bypass_mode_enabled()
                {
                    return Err(ServiceError::unsupported(
                        "permission mode `bypass` is disabled by the daemon configuration \
                         (permissions.allow_bypass_mode)",
                    ));
                }
                let now = self.ctx.now();
                let mut session = Session::new_root(
                    project_id,
                    workspace_id,
                    principal.user_id,
                    NewSession {
                        title: req.title,
                        description: req.description,
                        execution_mode: req.execution_mode,
                        config: applied.config,
                        tags: req.tags,
                    },
                    now,
                )?;
                // The creator owns the session, so it holds the approval
                // rights a pre-approving mode needs.
                let from = session.permission_mode;
                let mode_changed = applied
                    .permission_mode
                    .filter(|mode| session.set_permission_mode(*mode, now));
                let created = self.ctx.event(
                    &cmd,
                    session.id,
                    EventPayload::SessionCreated(SessionCreatedPayload {
                        project_id,
                        workspace_id,
                        owner_id: session.owner_id,
                        parent_session_id: None,
                        title: session.title.clone(),
                        execution_mode: session.execution_mode,
                    }),
                )?;
                let mut events = vec![created];
                if let Some(to) = mode_changed {
                    let reason = match &session.config.config_profile {
                        Some(name) => format!("configuration profile `{name}`"),
                        None => "permissions.default_mode".to_owned(),
                    };
                    events.push(self.ctx.event(
                        &cmd,
                        session.id,
                        EventPayload::SessionPermissionModeChanged(
                            SessionPermissionModeChangedPayload {
                                from,
                                to,
                                changed_by: Some(principal.user_id),
                                reason: Some(reason),
                            },
                        ),
                    )?);
                }
                let (stored, _) = self.ctx.ports.sessions.create(session, events).await?;
                Ok(stored)
            })
            .await
    }

    /// Fetch a session the caller can see.
    pub async fn get(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<Versioned<Session>> {
        Ok(self
            .ctx
            .authorize_session(principal, id, Operation::Get)
            .await?
            .0)
    }

    /// The two-axis status view (execution status x attachment state).
    pub async fn status_view(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<SessionStatusView> {
        let (session, _) = self
            .ctx
            .authorize_session(principal, id, Operation::Get)
            .await?;
        let connected = self.ctx.ports.attachments.list_by_session(id, true).await?;
        Ok(SessionStatusView {
            status: session.value.status,
            execution_mode: session.value.execution_mode,
            attachment: if connected.is_empty() {
                AttachmentState::Detached
            } else {
                AttachmentState::Attached
            },
            archived: session.value.is_archived(),
        })
    }

    /// List the sessions the caller can see, filtered, sorted and paginated.
    ///
    /// Operators see everything. Other callers see sessions they own plus
    /// those shared through grants; the repository query is narrowed to the
    /// caller's own sessions when they hold no grants, otherwise results are
    /// post-filtered (a page may then be shorter than requested while
    /// `next_cursor` is still set: follow the cursor until it is `None`).
    pub async fn list(
        &self,
        principal: &Principal,
        mut query: SessionQuery,
    ) -> ServiceResult<Page<Versioned<Session>>> {
        if principal.is_operator() {
            return Ok(self.ctx.ports.sessions.list(&query).await?);
        }
        let has_grants = principal.grants.iter().any(|g| {
            matches!(
                g,
                super::Grant::Session { .. } | super::Grant::Project { .. }
            )
        });
        if !has_grants {
            match query.filter.owner_id {
                Some(o) if o != principal.user_id => {
                    return Ok(Page::last(Vec::new()));
                }
                _ => query.filter.owner_id = Some(principal.user_id),
            }
            return Ok(self.ctx.ports.sessions.list(&query).await?);
        }
        // Grants present: filter by visibility; scan a bounded number of pages
        // so a mostly-invisible tail does not return endless empty pages.
        for _ in 0..16 {
            let page = self.ctx.ports.sessions.list(&query).await?;
            let items: Vec<_> = page
                .items
                .into_iter()
                .filter(|s| !principal.base_levels(&s.value).is_empty())
                .collect();
            if !items.is_empty() || page.next_cursor.is_none() {
                return Ok(Page {
                    items,
                    next_cursor: page.next_cursor,
                });
            }
            if let Some(c) = page.next_cursor {
                query.page = PageRequest::after(c, query.page.limit);
            }
        }
        Ok(Page::last(Vec::new()))
    }

    /// Update title, description, config or tags.
    pub async fn update(
        &self,
        principal: &Principal,
        id: &SessionId,
        patch: SessionPatch,
    ) -> ServiceResult<Versioned<Session>> {
        let cmd = self.ctx.command(principal, "session.update");
        self.ctx
            .traced(&cmd, Some(*id), async {
                if let Some(tags) = &patch.tags {
                    validate_tags(tags)?;
                }
                self.ctx
                    .retry_races(|| {
                        let patch = patch.clone();
                        async move {
                            let (current, _) = self
                                .ctx
                                .authorize_session(principal, id, Operation::Update)
                                .await?;
                            if let Some(want) = patch.expected_revision
                                && want != current.revision
                            {
                                // A caller-supplied guard is not retried.
                                return Err(ServiceError::conflict(format!(
                                    "session changed: expected {want}, found {}",
                                    current.revision
                                )));
                            }
                            let mut s = current.value.clone();
                            let mut changed = Vec::new();
                            let now = self.ctx.now();
                            if let Some(title) = patch.title
                                && title != s.title
                            {
                                s.set_title(title, now)?;
                                changed.push("title".to_owned());
                            }
                            if let Some(d) = patch.description
                                && d != s.description
                            {
                                s.description = d;
                                changed.push("description".to_owned());
                            }
                            // The agent definition snapshot of a delegated
                            // child is control-plane state, never part of a
                            // client's configuration: keep it while the
                            // agent profile stays the same.
                            let patch_config = patch.config.map(|mut c| {
                                if c.agent_definition.is_none()
                                    && c.agent_profile == s.config.agent_profile
                                {
                                    c.agent_definition.clone_from(&s.config.agent_definition);
                                }
                                // The configuration profile label changes only
                                // through `session.set_profile`, which applies
                                // the profile's values with it.
                                c.config_profile.clone_from(&s.config.config_profile);
                                c
                            });
                            if let Some(c) = patch_config
                                && c != s.config
                            {
                                s.update_config(c, now)?;
                                changed.push("config".to_owned());
                            }
                            if let Some(t) = patch.tags
                                && t != s.tags
                            {
                                s.tags = t;
                                changed.push("tags".to_owned());
                            }
                            if changed.is_empty() {
                                return Ok(current);
                            }
                            s.updated_at = now;
                            let ev = self.ctx.event(
                                &cmd,
                                s.id,
                                EventPayload::SessionUpdated(SessionUpdatedPayload {
                                    changed_fields: changed,
                                }),
                            )?;
                            let (stored, _) = self
                                .ctx
                                .ports
                                .sessions
                                .update(s, current.revision, vec![ev])
                                .await?;
                            Ok(stored)
                        }
                    })
                    .await
            })
            .await
    }

    /// Daemon-side title suggestion (agent hub §10.12 item 7): when the
    /// session still carries its placeholder title and its first turn has a
    /// user message, derive a short title from that message deterministically
    /// ([`suggested_title`](super::overview::suggested_title)) and record it
    /// with `title_source = suggested` in an ordinary `session.updated` event.
    ///
    /// A title set by a person is **never** replaced: the check and the write
    /// are one compare-and-set on the session revision, and a concurrent
    /// rename makes the attempt re-read and stop. Returns the updated session,
    /// or `None` when nothing was changed. Runs as the daemon (no principal).
    pub async fn suggest_title(&self, id: &SessionId) -> ServiceResult<Option<Versioned<Session>>> {
        let cmd = self.ctx.system_command("session.suggest_title");
        self.ctx
            .traced(&cmd, Some(*id), async {
                self.ctx
                    .retry_races(|| async {
                        let current = self.ctx.ports.sessions.get(id).await?;
                        if current.value.title_source
                            != craft_domain::entities::TitleSource::Placeholder
                        {
                            return Ok(None);
                        }
                        let Some(text) = self.first_user_message(id).await? else {
                            return Ok(None);
                        };
                        let Some(title) = super::overview::suggested_title(&text) else {
                            return Ok(None);
                        };
                        let mut s = current.value.clone();
                        if !s.apply_suggested_title(title, self.ctx.now())? {
                            return Ok(None);
                        }
                        let ev = self.ctx.event(
                            &cmd,
                            s.id,
                            EventPayload::SessionUpdated(SessionUpdatedPayload {
                                changed_fields: vec!["title".to_owned()],
                            }),
                        )?;
                        let (stored, _) = self
                            .ctx
                            .ports
                            .sessions
                            .update(s, current.revision, vec![ev])
                            .await?;
                        Ok(Some(stored))
                    })
                    .await
            })
            .await
    }

    /// Text of the user message that started the session's first turn.
    async fn first_user_message(&self, id: &SessionId) -> ServiceResult<Option<String>> {
        let turns = self
            .ctx
            .ports
            .turns
            .list_by_session(id, &PageRequest::first(1))
            .await?;
        let Some(item_id) = turns.items.first().and_then(|t| t.value.input_item_id) else {
            return Ok(None);
        };
        let item = self.ctx.ports.items.get(&item_id).await?;
        Ok(match item.value.payload {
            craft_domain::entities::ItemPayload::UserMessage(m) => Some(m.text),
            _ => None,
        })
    }

    /// Archive: remove from active listings, keep history. Idempotent;
    /// rejected while the session is active.
    pub async fn archive(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<Versioned<Session>> {
        let cmd = self.ctx.command(principal, "session.archive");
        self.ctx
            .traced(&cmd, Some(*id), async {
                self.ctx
                    .retry_races(|| async move {
                        let (current, _) = self
                            .ctx
                            .authorize_session(principal, id, Operation::Archive)
                            .await?;
                        if current.value.is_archived() {
                            return Ok(current);
                        }
                        let mut s = current.value;
                        let now = self.ctx.now();
                        s.archive(now)?;
                        let ev = self.ctx.event(
                            &cmd,
                            s.id,
                            EventPayload::SessionArchived(SessionArchivedPayload {
                                archived_at: now,
                            }),
                        )?;
                        Ok(self
                            .ctx
                            .ports
                            .sessions
                            .update(s, current.revision, vec![ev])
                            .await?
                            .0)
                    })
                    .await
            })
            .await
    }

    /// Reverse an archive. Idempotent. Recorded as `session.updated` with
    /// `archived_at` among the changed fields.
    pub async fn unarchive(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<Versioned<Session>> {
        let cmd = self.ctx.command(principal, "session.unarchive");
        self.ctx
            .traced(&cmd, Some(*id), async {
                self.ctx
                    .retry_races(|| async move {
                        let (current, _) = self
                            .ctx
                            .authorize_session(principal, id, Operation::Unarchive)
                            .await?;
                        if !current.value.is_archived() {
                            return Ok(current);
                        }
                        let mut s = current.value;
                        s.unarchive(self.ctx.now())?;
                        let ev = self.ctx.event(
                            &cmd,
                            s.id,
                            EventPayload::SessionUpdated(SessionUpdatedPayload {
                                changed_fields: vec!["archived_at".to_owned()],
                            }),
                        )?;
                        Ok(self
                            .ctx
                            .ports
                            .sessions
                            .update(s, current.revision, vec![ev])
                            .await?
                            .0)
                    })
                    .await
            })
            .await
    }

    /// Delete a session: owner only, explicit `confirm`, never while active
    /// or while child sessions exist. Appends a `session.deleted` tombstone.
    pub async fn delete(
        &self,
        principal: &Principal,
        id: &SessionId,
        confirm: bool,
    ) -> ServiceResult<()> {
        let cmd = self.ctx.command(principal, "session.delete");
        self.ctx
            .traced(&cmd, Some(*id), async {
                let (current, _) = self
                    .ctx
                    .authorize_session(principal, id, Operation::Delete)
                    .await?;
                if !confirm {
                    return Err(ServiceError::validation(
                        "confirm",
                        "deleting a session is destructive and must be confirmed",
                    ));
                }
                if current.value.status.is_active() {
                    return Err(ServiceError::conflict(
                        "session is active; cancel or interrupt it before deleting",
                    ));
                }
                let children = self
                    .ctx
                    .ports
                    .sessions
                    .children(id, &PageRequest::first(1))
                    .await?;
                if !children.items.is_empty() {
                    return Err(ServiceError::conflict("session has child sessions"));
                }
                let tombstone = self.ctx.event(
                    &cmd,
                    *id,
                    EventPayload::SessionDeleted(SessionDeletedPayload {
                        deleted_by: principal.user_id,
                    }),
                )?;
                self.ctx
                    .ports
                    .sessions
                    .delete(id, current.revision, tombstone)
                    .await?;
                Ok(())
            })
            .await
    }

    /// Branch a new, independent session from `source` at `req.point`.
    ///
    /// The fork is a **new root session** (`Created`, no runtime, no turns, no
    /// processes) owned by the caller; the source is not written. Lineage is
    /// recorded in the `session.forked` event and in the new session's
    /// `metadata["forked_from"]`; the transcript up to the fork point is
    /// resolved from that lineage by readers (no history is copied, so a fork
    /// can never duplicate live work).
    pub async fn fork(
        &self,
        principal: &Principal,
        source: &SessionId,
        req: ForkRequest,
    ) -> ServiceResult<Versioned<Session>> {
        self.derive(
            principal,
            source,
            req,
            Operation::Fork,
            "session.fork",
            false,
        )
        .await
    }

    /// Like [`fork`](Self::fork), but the fork point itself is **excluded**:
    /// the new conversation ends just before `req.point` (used by
    /// `session.rewind` with boundary `before`, ADR 0021). Recorded as
    /// `metadata["forked_from"]["exclusive"] = true`.
    pub async fn fork_before(
        &self,
        principal: &Principal,
        source: &SessionId,
        req: ForkRequest,
    ) -> ServiceResult<Versioned<Session>> {
        self.derive(
            principal,
            source,
            req,
            Operation::Fork,
            "session.fork",
            true,
        )
        .await
    }

    /// Clone the entire conversation (a fork at `EntireConversation`).
    pub async fn clone_session(
        &self,
        principal: &Principal,
        source: &SessionId,
        title: Option<String>,
    ) -> ServiceResult<Versioned<Session>> {
        self.derive(
            principal,
            source,
            ForkRequest {
                title,
                ..ForkRequest::default()
            },
            Operation::Clone,
            "session.clone",
            false,
        )
        .await
    }

    async fn derive(
        &self,
        principal: &Principal,
        source: &SessionId,
        req: ForkRequest,
        op: Operation,
        name: &'static str,
        exclusive: bool,
    ) -> ServiceResult<Versioned<Session>> {
        let cmd = self.ctx.command(principal, name);
        self.ctx
            .traced(&cmd, Some(*source), async {
                let (src, _) = self.ctx.authorize_session(principal, source, op).await?;
                let src = src.value;
                self.validate_fork_point(&src, &req.point).await?;
                let workspace_id = req.workspace_id.unwrap_or(src.workspace_id);
                if workspace_id != src.workspace_id {
                    let ws = self.ctx.ports.workspaces.get(&workspace_id).await?;
                    if ws.project_id != src.project_id {
                        return Err(ServiceError::validation(
                            "workspace_id",
                            "workspace belongs to another project",
                        ));
                    }
                    authorize_project(
                        &self.ctx,
                        principal,
                        &src.project_id,
                        ProjectNeed::Write,
                        op.as_str(),
                    )
                    .await?;
                }
                let config = match req.config {
                    Some(c) => c.overlay_on(&src.config),
                    None => src.config.clone(),
                };
                let head = self.ctx.ports.events.last_sequence(source).await?;
                let mut new = Session::new_root(
                    src.project_id,
                    workspace_id,
                    principal.user_id,
                    NewSession {
                        title: Some(req.title.unwrap_or_else(|| default_fork_title(&src.title))),
                        description: src.description.clone(),
                        execution_mode: req.execution_mode.unwrap_or(src.execution_mode),
                        config,
                        tags: src.tags.clone(),
                    },
                    self.ctx.now(),
                )?;
                new.metadata.insert(
                    "forked_from".to_owned(),
                    serde_json::json!({
                        "session_id": src.id.to_string(),
                        "fork_point": serde_json::to_value(req.point)
                            .map_err(ServiceError::internal)?,
                        "source_head_sequence": head.map(craft_domain::sequence::Sequence::get),
                    }),
                );
                if exclusive
                    && let Some(serde_json::Value::Object(lineage)) =
                        new.metadata.get_mut("forked_from")
                {
                    lineage.insert("exclusive".to_owned(), serde_json::Value::Bool(true));
                }
                let created = self.ctx.event(
                    &cmd,
                    new.id,
                    EventPayload::SessionCreated(SessionCreatedPayload {
                        project_id: new.project_id,
                        workspace_id: new.workspace_id,
                        owner_id: new.owner_id,
                        parent_session_id: None,
                        title: new.title.clone(),
                        execution_mode: new.execution_mode,
                    }),
                )?;
                let forked = self.ctx.event(
                    &cmd,
                    new.id,
                    EventPayload::SessionForked(SessionForkedPayload {
                        source_session_id: src.id,
                        fork_point: req.point,
                    }),
                )?;
                let (stored, _) = self
                    .ctx
                    .ports
                    .sessions
                    .create(new, vec![created, forked])
                    .await?;
                Ok(stored)
            })
            .await
    }

    async fn validate_fork_point(&self, src: &Session, point: &ForkPoint) -> ServiceResult<()> {
        let mismatch = |what: &str| {
            ServiceError::validation(
                "fork_point",
                format!("{what} does not belong to the source session"),
            )
        };
        match point {
            ForkPoint::EntireConversation => Ok(()),
            ForkPoint::Turn(t) => {
                let turn = self.ctx.ports.turns.get(t).await?;
                if turn.value.session_id == src.id {
                    Ok(())
                } else {
                    Err(mismatch("turn"))
                }
            }
            ForkPoint::Item(i) => {
                let item = self.ctx.ports.items.get(i).await?;
                if item.value.session_id == src.id {
                    Ok(())
                } else {
                    Err(mismatch("item"))
                }
            }
            ForkPoint::Checkpoint(c) => {
                let cp = self.ctx.ports.checkpoints.get(c).await?;
                if cp.session_id == src.id {
                    Ok(())
                } else {
                    Err(mismatch("checkpoint"))
                }
            }
        }
    }

    /// Change foreground / background / scheduled. Idempotent.
    pub async fn set_execution_mode(
        &self,
        principal: &Principal,
        id: &SessionId,
        mode: ExecutionMode,
    ) -> ServiceResult<Versioned<Session>> {
        let cmd = self.ctx.command(principal, "session.set_execution_mode");
        self.ctx
            .traced(&cmd, Some(*id), async {
                self.ctx
                    .retry_races(|| async move {
                        let (current, _) = self
                            .ctx
                            .authorize_session(principal, id, Operation::SetExecutionMode)
                            .await?;
                        let mut s = current.value.clone();
                        let from = s.execution_mode;
                        if !s.set_execution_mode(mode, self.ctx.now()) {
                            return Ok(current);
                        }
                        let ev = self.ctx.event(
                            &cmd,
                            s.id,
                            EventPayload::SessionExecutionModeChanged(
                                SessionExecutionModeChangedPayload { from, to: mode },
                            ),
                        )?;
                        Ok(self
                            .ctx
                            .ports
                            .sessions
                            .update(s, current.revision, vec![ev])
                            .await?
                            .0)
                    })
                    .await
            })
            .await
    }

    // ---- tree queries -------------------------------------------------------

    /// Direct children of `id` (sub-agent sessions).
    pub async fn children(
        &self,
        principal: &Principal,
        id: &SessionId,
        page: &PageRequest,
    ) -> ServiceResult<Page<Versioned<Session>>> {
        self.ctx
            .authorize_session(principal, id, Operation::Get)
            .await?;
        Ok(self.ctx.ports.sessions.children(id, page).await?)
    }

    /// Ancestors of `id`, nearest first.
    pub async fn ancestors(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<Vec<SessionId>> {
        self.ctx
            .authorize_session(principal, id, Operation::Get)
            .await?;
        Ok(self.ctx.ports.sessions.ancestors(id).await?)
    }

    /// Descendants of `id`, breadth first, down to `max_depth` levels.
    pub async fn descendants(
        &self,
        principal: &Principal,
        id: &SessionId,
        max_depth: Option<u32>,
    ) -> ServiceResult<Vec<Session>> {
        self.ctx
            .authorize_session(principal, id, Operation::Get)
            .await?;
        Ok(self.ctx.ports.sessions.descendants(id, max_depth).await?)
    }

    /// Root sessions only (convenience over [`list`](Self::list)).
    pub async fn list_roots(
        &self,
        principal: &Principal,
        page: PageRequest,
    ) -> ServiceResult<Page<Versioned<Session>>> {
        self.list(
            principal,
            SessionQuery {
                filter: SessionFilter {
                    parent: ParentFilter::RootsOnly,
                    archived: ArchivedFilter::Exclude,
                    ..SessionFilter::default()
                },
                page,
                ..SessionQuery::default()
            },
        )
        .await
    }

    // ---- control (PRD 01 section 6.2) -------------------------------------------

    /// Interrupt: stop the current turn. See [`control`].
    pub async fn interrupt(
        &self,
        principal: &Principal,
        id: &SessionId,
        reason: Option<&str>,
    ) -> ServiceResult<StopOutcome> {
        control::interrupt_session(&self.ctx, principal, id, reason).await
    }

    /// Cancel: cancel queued and active work; the session becomes `Cancelled`.
    pub async fn cancel(
        &self,
        principal: &Principal,
        id: &SessionId,
        reason: Option<&str>,
    ) -> ServiceResult<StopOutcome> {
        control::cancel_session(&self.ctx, principal, id, reason).await
    }

    /// Terminate: stop the runtime; the session parks in `Interrupted`.
    pub async fn terminate(
        &self,
        principal: &Principal,
        id: &SessionId,
        reason: Option<&str>,
    ) -> ServiceResult<StopOutcome> {
        control::terminate_session(&self.ctx, principal, id, reason).await
    }

    /// Resume an interrupted session.
    pub async fn resume(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<StopOutcome> {
        control::resume_session(&self.ctx, principal, id).await
    }

    /// Whether `status` is one a turn can be started from without queueing.
    #[must_use]
    pub const fn accepts_new_turn(status: SessionStatus) -> bool {
        matches!(
            status,
            SessionStatus::Created
                | SessionStatus::Completed
                | SessionStatus::Failed
                | SessionStatus::Interrupted
        )
    }
}

fn default_fork_title(source: &str) -> String {
    let suffix = " (fork)";
    let max = 256 - suffix.len();
    let mut t: String = source.chars().take(max).collect();
    t.push_str(suffix);
    t
}

fn validate_tags(tags: &[String]) -> ServiceResult<()> {
    for t in tags {
        if t.trim().is_empty() || t.chars().count() > 64 || t.chars().any(char::is_control) {
            return Err(ServiceError::validation(
                "tags",
                "tags must be 1-64 printable characters",
            ));
        }
    }
    Ok(())
}
