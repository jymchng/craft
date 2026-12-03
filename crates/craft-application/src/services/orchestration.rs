//! [`OrchestrationService`]: parent / child agent sessions and delegations.
//!
//! A child agent is a **genuine durable session** (own history, status,
//! runtime) linked to its parent by `parent_session_id` and by an
//! [`AgentDelegation`] record. All commands are authorized on the **parent**
//! session; durable writes of a command touch the *child* only, plus explicit
//! delegation result events on the parent.
//!
//! # Invariant: child outcomes never mutate the parent
//!
//! A child that fails, is cancelled or is interrupted changes **its own**
//! session/turn state. The parent session's status, turns and items are never
//! written because of it. The only things that ever reach the parent are the
//! explicit delegation events `agent.delegated`, `agent.completed` and
//! `agent.failed` (cancellation is reported as `agent.failed` with error code
//! `delegation.cancelled`), appended to the parent's log under idempotency
//! keys so the parent's runtime decides what a child's outcome means.
//!
//! # Order of writes (crash safety)
//!
//! [`DelegationRepo`](crate::ports::DelegationRepo) is not part of a
//! [`WriteBatch`], so spawning is two commits, ordered so that a crash leaves
//! only a *detectable, harmless* orphan:
//!
//! 1. one batch: child session (`MustNotExist`) + child `session.created` +
//!    parent `agent.delegated` + a revision-guarded touch of the parent (this
//!    serializes concurrent spawns, making the fan-out limit race-free);
//! 2. the delegation record (`Pending`).
//!
//! A crash between 1 and 2 leaves a *child without delegation*, reported by
//! the diagnostics service (`child_without_delegation`) with the action to
//! cancel it. A failure of step 2 compensates by cancelling the fresh child.
//! Delegation state changes (`Running`, `Completed`, ...) are a repository CAS
//! (`expected_status`) followed by the idempotent parent event;
//! [`OrchestrationService::reconcile_delegation_events`] re-appends a missing
//! result event.
//!
//! Execution of a child is handed to the
//! [`TurnScheduler`](super::TurnScheduler): this service creates the child's
//! first turn in `queued` state and enqueues it, nothing more.
//!
//! How a child's outcome travels back to the parent (result events, waking
//! the parent, exactly-once under restarts) is described in [`report`].

pub mod activity;
pub mod report;
pub mod timeout;

pub use activity::{ChildActivity, TreeUsage};
pub use report::{ChildOutcome, InTurnResult};
pub use timeout::{DelegationSweeper, DelegationSweeperHandle};

use std::sync::Arc;

use craft_domain::authz::Operation;
use craft_domain::entities::{
    AgentDefinition, AgentDelegation, DelegationContext, DelegationOrigin,
    EnvironmentConfiguration, ErrorInfo, ExecutionMode, Item, ItemPayload, NewSession,
    OutputContract, ResultDelivery, Session, SessionConfig, Turn, UserMessage,
};
use craft_domain::events::payloads::{
    AgentCompletedPayload, AgentDelegatedPayload, AgentFailedPayload, ItemCreatedPayload,
    ReasonPayload, SessionCreatedPayload, TurnCreatedPayload,
};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ArtifactId, DelegationId, SessionId, WorkspaceId};
use craft_domain::names::AgentId;
use craft_domain::sequence::Ordinal;
use craft_domain::state::{DelegationStatus, SessionStatus, TurnStatus};

use super::context::{CommandCtx, ServiceContext};
use super::error::{ServiceError, ServiceResult};
use super::external::ControlAck;
use super::external::WorkspaceSource;
use super::principal::Principal;
use super::project::{CreateWorkspace, WorkspaceService};
use super::transitions::move_session;
use crate::ports::{
    AppendOptions, MAX_PAGE_LIMIT, PageRequest, Precondition, Versioned, WriteBatch,
};

/// Maximum characters of the task copied into `agent.delegated`.
const TASK_SUMMARY_CHARS: usize = 200;

/// Parameters of [`OrchestrationService::spawn_child`].
#[derive(Debug, Clone, PartialEq)]
pub struct SpawnChild {
    /// Agent profile the child runs.
    pub agent_id: AgentId,
    /// What the child must do.
    pub task_description: String,
    /// Context handed to the child.
    pub input_context: DelegationContext,
    /// What the child must hand back.
    pub output_contract: OutputContract,
    /// Child title (derived from the task when absent).
    pub title: Option<String>,
    /// Config overrides, overlaid on the parent's: what is set here wins,
    /// what is unset is inherited (nothing is clamped or narrowed).
    pub config: SessionConfig,
    /// Workspace of the child (defaults to the parent's; must belong to the
    /// same project).
    pub workspace_id: Option<WorkspaceId>,
    /// Execution mode of the child (defaults to background).
    pub execution_mode: Option<ExecutionMode>,
    /// When set, queue the child's first turn with this input immediately.
    pub start_turn_input: Option<String>,
    /// How the result reaches the parent (default: event only).
    pub delivery: ResultDelivery,
    /// The parent turn / tool call delegating (agent-initiated delegation).
    /// A repeated spawn with the same `tool_execution_id` returns the
    /// existing delegation instead of creating a second child.
    pub origin: Option<DelegationOrigin>,
    /// Give the child its own Git worktree of the parent's repository
    /// (ignored when `workspace_id` is set).
    pub worktree: Option<ChildWorktree>,
    /// Requested wall-clock limit of the delegation, in seconds (clamped by
    /// [`DelegationTimeouts`](super::DelegationTimeouts); see
    /// [`timeout`]).
    pub timeout_secs: Option<u64>,
}

/// A Git worktree provisioned for a child (see [`SpawnChild::worktree`]).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ChildWorktree {
    /// Branch to create; derived from the delegation when absent.
    pub branch: Option<String>,
}

/// Parameters of [`OrchestrationService::delegate_existing`]: a new task for
/// an existing child session.
#[derive(Debug, Clone, PartialEq)]
pub struct DelegateTask {
    /// What the child must do (also the input of its new turn).
    pub task_description: String,
    /// Context handed to the child.
    pub input_context: DelegationContext,
    /// What the child must hand back.
    pub output_contract: OutputContract,
    /// How the result reaches the parent.
    pub delivery: ResultDelivery,
    /// Requested wall-clock limit, in seconds.
    pub timeout_secs: Option<u64>,
}

impl SpawnChild {
    /// Minimal request: `agent_id` performs `task`.
    #[must_use]
    pub fn new(agent_id: AgentId, task: impl Into<String>) -> Self {
        Self {
            agent_id,
            task_description: task.into(),
            input_context: DelegationContext::default(),
            output_contract: OutputContract::default(),
            title: None,
            config: SessionConfig::default(),
            workspace_id: None,
            execution_mode: None,
            start_turn_input: None,
            delivery: ResultDelivery::Notify,
            origin: None,
            worktree: None,
            timeout_secs: None,
        }
    }
}

/// A delegation with its child session.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildView {
    /// The delegation record.
    pub delegation: AgentDelegation,
    /// The child session.
    pub child: Versioned<Session>,
}

/// Detailed look at one child.
#[derive(Debug, Clone, PartialEq)]
pub struct ChildInspection {
    /// Delegation and child session.
    pub view: ChildView,
    /// The child's executing turn, if any.
    pub active_turn: Option<Turn>,
    /// Number of the child's pending approvals.
    pub pending_approvals: usize,
}

/// A child's result handed to [`OrchestrationService::collect_result`].
#[derive(Debug, Clone, PartialEq)]
pub struct CollectedResult {
    /// Human-readable summary (required, non-empty).
    pub summary: String,
    /// Structured result; when the output contract has a `schema` this must be
    /// an object containing the schema's `required` keys.
    pub structured: Option<serde_json::Value>,
    /// Artifacts produced for the parent.
    pub artifact_ids: Vec<ArtifactId>,
}

/// What a stop request did to a child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChildStop {
    /// The runtime was asked to stop; it reports back through its gateway.
    Requested,
    /// No runtime existed; durable state was finalized directly.
    Applied,
    /// Nothing was running.
    NothingToDo,
}

/// Parent/child use cases.
#[derive(Debug, Clone)]
pub struct OrchestrationService {
    ctx: Arc<ServiceContext>,
}

impl OrchestrationService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    // ---- spawning ---------------------------------------------------------

    /// Create a child session and its delegation (see the module docs for the
    /// write order). Limits: depth, fan-out and cycle checks come from
    /// [`ServiceLimits::delegation`](super::ServiceLimits::delegation) via
    /// [`Session::new_child`].
    pub async fn spawn_child(
        &self,
        principal: &Principal,
        parent_id: &SessionId,
        req: SpawnChild,
    ) -> ServiceResult<ChildView> {
        let cmd = self.ctx.command(principal, "orchestration.spawn_child");
        self.ctx
            .traced(&cmd, Some(*parent_id), async {
                self.ctx
                    .authorize_session(principal, parent_id, Operation::SubmitInput)
                    .await?;
                if let Some(existing) = self.find_by_origin(parent_id, req.origin).await? {
                    // A replayed tool call: never a second child.
                    if existing.status == DelegationStatus::Pending
                        && let Some(input) = req.start_turn_input
                    {
                        return self
                            .start_delegation_inner(
                                &cmd,
                                parent_id,
                                &existing.id,
                                Some(user_input(input)),
                            )
                            .await;
                    }
                    return self.view(existing).await;
                }
                let mut req = req;
                let definition = self.resolve_definition(parent_id, &req.agent_id).await?;
                if let Some(d) = &definition {
                    // Canonical spelling (`Explore` resolves to `explore`).
                    req.agent_id = d.id.clone();
                    if d.worktree_isolation && req.worktree.is_none() {
                        req.worktree = Some(ChildWorktree::default());
                    }
                }
                if req.workspace_id.is_none()
                    && let Some(wt) = req.worktree.clone()
                {
                    req.workspace_id = Some(
                        self.provision_worktree(principal, parent_id, &req, &wt)
                            .await?,
                    );
                }
                let (child, delegation) = self
                    .ctx
                    .retry_races(|| self.spawn_attempt(&cmd, parent_id, &req, definition.as_ref()))
                    .await?;
                if let Err(e) = self.ctx.ports.delegations.create(delegation.clone()).await {
                    self.compensate_orphan(&cmd, &child).await;
                    return Err(e.into());
                }
                let view = ChildView {
                    delegation,
                    child: self.ctx.ports.sessions.get(&child.id).await?,
                };
                if let Some(input) = req.start_turn_input {
                    return self
                        .start_delegation_inner(
                            &cmd,
                            parent_id,
                            &view.delegation.id,
                            Some(user_input(input)),
                        )
                        .await;
                }
                Ok(view)
            })
            .await
    }

    async fn spawn_attempt(
        &self,
        cmd: &CommandCtx,
        parent_id: &SessionId,
        req: &SpawnChild,
        definition: Option<&AgentDefinition>,
    ) -> ServiceResult<(Session, AgentDelegation)> {
        let ctx = &self.ctx;
        let parent = ctx.ports.sessions.get(parent_id).await?;
        if parent.value.status == SessionStatus::Cancelled {
            return Err(ServiceError::conflict("parent session is cancelled"));
        }
        if parent.value.is_archived() {
            return Err(ServiceError::conflict("parent session is archived"));
        }
        let workspace = req.workspace_id.unwrap_or(parent.value.workspace_id);
        if workspace != parent.value.workspace_id {
            let ws = ctx.ports.workspaces.get(&workspace).await?;
            if ws.project_id != parent.value.project_id {
                return Err(ServiceError::validation(
                    "workspace_id",
                    "workspace belongs to another project",
                ));
            }
        }
        let ancestors = ctx.ports.sessions.ancestors(parent_id).await?;
        let active = ctx.ports.sessions.count_active_children(parent_id).await?;
        // Live descendants of the whole tree (Claude Code's concurrency cap).
        let root_id = ancestors.last().copied().unwrap_or(*parent_id);
        let live = ctx
            .ports
            .sessions
            .descendants(&root_id, None)
            .await?
            .iter()
            .filter(|s| activity::is_live(s.status))
            .count();
        ctx.limits
            .delegation
            .validate_live_descendants(u32::try_from(live).unwrap_or(u32::MAX))?;
        let root = if root_id == *parent_id {
            None
        } else {
            Some(ctx.ports.sessions.get(&root_id).await?)
        };
        let config = child_config(&parent.value.config, req, definition);
        let title = req.title.clone().unwrap_or_else(|| {
            let t: String = req
                .task_description
                .chars()
                .filter(|c| !c.is_control())
                .take(60)
                .collect();
            format!("Delegated: {t}")
        });
        let child = Session::new_child(
            &parent.value,
            workspace,
            NewSession {
                title: Some(title),
                description: req.task_description.clone(),
                execution_mode: req.execution_mode.unwrap_or(ExecutionMode::Background),
                config,
                tags: vec![],
            },
            &ancestors,
            active,
            &ctx.limits.delegation,
            ctx.now(),
        )?;
        let mut delegation = AgentDelegation::new(
            parent.value.id,
            child.id,
            req.agent_id.clone(),
            req.task_description.clone(),
            req.input_context.clone(),
            req.output_contract.clone(),
            ctx.now(),
        )?;
        delegation.delivery = req.delivery;
        delegation.origin = req.origin;
        delegation.timeout_secs = ctx
            .limits
            .delegation_timeouts
            .effective(req.timeout_secs, req.config.budgets.max_duration_secs);
        let created = ctx.event(
            cmd,
            child.id,
            EventPayload::SessionCreated(SessionCreatedPayload {
                project_id: child.project_id,
                workspace_id: child.workspace_id,
                owner_id: child.owner_id,
                parent_session_id: Some(parent.value.id),
                title: child.title.clone(),
                execution_mode: child.execution_mode,
            }),
        )?;
        let delegated = ctx.event(
            cmd,
            parent.value.id,
            EventPayload::AgentDelegated(AgentDelegatedPayload {
                delegation_id: delegation.id,
                child_session_id: child.id,
                assigned_agent_id: req.agent_id.clone(),
                task_summary: summarize(&req.task_description),
            }),
        )?;
        let mut touched = parent.value.clone();
        touched.updated_at = ctx.now();
        let mut batch = WriteBatch::new().session(touched, Precondition::Revision(parent.revision));
        if let Some(root) = root {
            // Serializes spawns anywhere in the tree, so the live-descendant
            // cap is race-free like the per-parent fan-out cap.
            let mut r = root.value.clone();
            r.updated_at = ctx.now();
            batch = batch.session(r, Precondition::Revision(root.revision));
        }
        let batch = batch
            .session(child.clone(), Precondition::MustNotExist)
            .append_events(child.id, vec![created], AppendOptions::default())
            .append_events(parent.value.id, vec![delegated], AppendOptions::default());
        ctx.ports.uow.commit(batch).await?;
        Ok((child, delegation))
    }

    /// Cancel a child that was created but never got its delegation record.
    async fn compensate_orphan(&self, cmd: &CommandCtx, child: &Session) {
        let result = async {
            let current = self.ctx.ports.sessions.get(&child.id).await?;
            let mut s = current.value.clone();
            let ev = move_session(
                &self.ctx,
                cmd,
                &mut s,
                SessionStatus::Cancelled,
                Some("delegation record could not be stored"),
            )?;
            self.ctx
                .ports
                .sessions
                .update(s, current.revision, ev.into_iter().collect())
                .await?;
            Ok::<(), ServiceError>(())
        }
        .await;
        if let Err(e) = result {
            tracing::warn!(
                component = "application",
                operation = cmd.operation,
                session_id = %child.id,
                error = %e,
                "could not cancel orphaned child session"
            );
        }
    }

    /// Queue the child's turn (first run, or a retry's new attempt) and hand
    /// it to the scheduler; marks the delegation `Running`. Idempotent for a
    /// delegation that already runs.
    pub async fn start_delegation(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
        input: Option<String>,
    ) -> ServiceResult<ChildView> {
        let cmd = self
            .ctx
            .command(principal, "orchestration.start_delegation");
        self.ctx
            .traced(&cmd, Some(*parent), async {
                self.ctx
                    .authorize_session(principal, parent, Operation::SubmitInput)
                    .await?;
                self.start_delegation_inner(&cmd, parent, delegation, input.map(user_input))
                    .await
            })
            .await
    }

    async fn start_delegation_inner(
        &self,
        cmd: &CommandCtx,
        parent: &SessionId,
        delegation_id: &DelegationId,
        input: Option<ItemPayload>,
    ) -> ServiceResult<ChildView> {
        let mut d = self.load_delegation(parent, delegation_id).await?;
        match d.status {
            DelegationStatus::Running => {
                return self.view(d).await;
            }
            DelegationStatus::Pending => {}
            other => {
                return Err(ServiceError::conflict(format!("delegation is {other}")));
            }
        }
        let input = input.unwrap_or_else(|| user_input(d.task_description.clone()));
        let turn = self
            .queue_turn(cmd, &d.child_session_id, &d.id, input, d.attempt)
            .await?;
        d.transition(DelegationStatus::Running, self.ctx.now())?;
        self.ctx
            .ports
            .delegations
            .update(d.clone(), DelegationStatus::Pending)
            .await?;
        if let Err(e) = self
            .ctx
            .collab
            .scheduler
            .enqueue(&d.child_session_id, &turn.id)
            .await
        {
            tracing::warn!(
                component = "application",
                operation = cmd.operation,
                session_id = %d.child_session_id,
                error = %e,
                "scheduler hand-off failed; the turn stays queued durably"
            );
        }
        self.view(d).await
    }

    /// Create the child's turn + input item + events and queue the session in
    /// one batch. Re-entrant: if this attempt already has a turn (crash
    /// before the delegation update) it is reused. The input is a user
    /// message (a task) or a `message` item (a follow-up message from the
    /// parent, WP11).
    async fn queue_turn(
        &self,
        cmd: &CommandCtx,
        child: &SessionId,
        delegation: &DelegationId,
        input: ItemPayload,
        attempt: u32,
    ) -> ServiceResult<Turn> {
        let ctx = &self.ctx;
        let key = IdempotencyKey::new(report::delegation_turn_key(delegation, attempt))?;
        ctx.retry_races(|| {
            let key = key.clone();
            let input = input.clone();
            async move {
                if let Some(existing) = ctx.ports.turns.find_by_idempotency_key(child, &key).await?
                {
                    return Ok(existing.value);
                }
                let session = ctx.ports.sessions.get(child).await?;
                let ordinal = next_turn_ordinal(ctx, child).await?;
                let item_ordinal = ctx.ports.items.next_ordinal(child).await?;
                let now = ctx.now();
                let mut turn = Turn::new(*child, ordinal, None, Some(key), now);
                let mut item = Item::new(*child, turn.id, item_ordinal, input, now);
                item.complete(None, now)?;
                turn.input_item_id = Some(item.id);
                turn.queue(now)?;
                let mut s = session.value.clone();
                let mut events = vec![
                    ctx.event(
                        cmd,
                        *child,
                        EventPayload::TurnCreated(TurnCreatedPayload {
                            ordinal,
                            input_item_id: Some(item.id),
                        }),
                    )?
                    .with_turn(turn.id),
                    ctx.event(
                        cmd,
                        *child,
                        EventPayload::ItemCreated(ItemCreatedPayload {
                            item_id: item.id,
                            ordinal: item_ordinal,
                            kind: item.kind(),
                            payload: item.payload.clone(),
                        }),
                    )?
                    .with_turn(turn.id),
                    ctx.event(
                        cmd,
                        *child,
                        EventPayload::TurnQueued(craft_domain::events::payloads::EmptyPayload {}),
                    )?
                    .with_turn(turn.id),
                ];
                if matches!(
                    s.status,
                    SessionStatus::Created
                        | SessionStatus::Completed
                        | SessionStatus::Failed
                        | SessionStatus::Interrupted
                ) && let Some(ev) =
                    move_session(ctx, cmd, &mut s, SessionStatus::Queued, Some("turn queued"))?
                {
                    events.push(ev);
                }
                s.updated_at = now;
                let batch = WriteBatch::new()
                    .session(s, Precondition::Revision(session.revision))
                    .turn(turn.clone(), Precondition::MustNotExist)
                    .item(item)
                    .append_events(*child, events, AppendOptions::default());
                ctx.ports.uow.commit(batch).await?;
                Ok::<Turn, ServiceError>(turn)
            }
        })
        .await
    }

    // ---- inspection -------------------------------------------------------

    /// A delegation of `parent` with its child session.
    pub async fn status(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
    ) -> ServiceResult<ChildView> {
        self.ctx
            .authorize_session(principal, parent, Operation::Get)
            .await?;
        let d = self.load_delegation(parent, delegation).await?;
        self.view(d).await
    }

    /// Every delegation of `parent` with its child.
    pub async fn list_children(
        &self,
        principal: &Principal,
        parent: &SessionId,
    ) -> ServiceResult<Vec<ChildView>> {
        self.ctx
            .authorize_session(principal, parent, Operation::Get)
            .await?;
        let mut out = Vec::new();
        for d in self.ctx.ports.delegations.list_by_parent(parent).await? {
            out.push(self.view(d).await?);
        }
        Ok(out)
    }

    /// Delegation, child, the child's executing turn and pending approvals.
    pub async fn inspect_child(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
    ) -> ServiceResult<ChildInspection> {
        let view = self.status(principal, parent, delegation).await?;
        let child = view.delegation.child_session_id;
        let active_turn = self
            .ctx
            .ports
            .turns
            .active_turn(&child)
            .await?
            .map(|t| t.value);
        let pending_approvals = self.ctx.ports.approvals.list_pending(&child).await?.len();
        Ok(ChildInspection {
            view,
            active_turn,
            pending_approvals,
        })
    }

    // ---- control ----------------------------------------------------------

    /// Interrupt the child's current turn. Authorized on the parent
    /// (`interrupt`); only the child is written.
    pub async fn interrupt_child(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
        reason: Option<&str>,
    ) -> ServiceResult<ChildStop> {
        let cmd = self.ctx.command(principal, "orchestration.interrupt_child");
        self.ctx
            .traced(&cmd, Some(*parent), async {
                self.ctx
                    .authorize_session(principal, parent, Operation::Interrupt)
                    .await?;
                let d = self.load_delegation(parent, delegation).await?;
                let child = d.child_session_id;
                let Some(turn) = self.ctx.ports.turns.active_turn(&child).await? else {
                    return Ok(ChildStop::NothingToDo);
                };
                let ack = self
                    .ctx
                    .collab
                    .runtime_control
                    .interrupt_turn(&child, &turn.value.id, reason)
                    .await?;
                if ack == ControlAck::Delivered {
                    return Ok(ChildStop::Requested);
                }
                // No runtime: finalize the child's durable state ourselves.
                self.ctx
                    .retry_races(|| async {
                        let session = self.ctx.ports.sessions.get(&child).await?;
                        let Some(t) = self.ctx.ports.turns.active_turn(&child).await? else {
                            return Ok(ChildStop::NothingToDo);
                        };
                        let mut turn = t.value.clone();
                        turn.interrupt(self.ctx.now())?;
                        let mut s = session.value.clone();
                        s.end_turn(turn.id, self.ctx.now());
                        let mut events = vec![
                            self.ctx
                                .event(
                                    &cmd,
                                    child,
                                    EventPayload::TurnInterrupted(ReasonPayload {
                                        reason: reason.map(str::to_owned),
                                    }),
                                )?
                                .with_turn(turn.id),
                        ];
                        events.extend(move_session(
                            &self.ctx,
                            &cmd,
                            &mut s,
                            SessionStatus::Interrupted,
                            reason,
                        )?);
                        let batch = WriteBatch::new()
                            .session(s, Precondition::Revision(session.revision))
                            .turn(turn, Precondition::Revision(t.revision))
                            .append_events(child, events, AppendOptions::default());
                        self.ctx.ports.uow.commit(batch).await?;
                        Ok(ChildStop::Applied)
                    })
                    .await
            })
            .await
    }

    /// Cancel the child (its queued and active work, then the session) and the
    /// delegation. The parent receives one explicit `agent.failed` event with
    /// error code `delegation.cancelled`; its status and turns are untouched.
    pub async fn cancel_child(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
        reason: Option<&str>,
    ) -> ServiceResult<ChildView> {
        let cmd = self.ctx.command(principal, "orchestration.cancel_child");
        self.ctx
            .traced(&cmd, Some(*parent), async {
                self.ctx
                    .authorize_session(principal, parent, Operation::Cancel)
                    .await?;
                let mut d = self.load_delegation(parent, delegation).await?;
                if d.status == DelegationStatus::Cancelled {
                    return self.view(d).await;
                }
                if !d.is_active() {
                    return Err(ServiceError::conflict(format!(
                        "delegation is {}",
                        d.status
                    )));
                }
                let child = d.child_session_id;
                self.cancel_child_session(&cmd, &child, reason).await?;
                if let Err(e) = self
                    .ctx
                    .collab
                    .runtime_control
                    .cancel_work(&child, reason)
                    .await
                {
                    tracing::warn!(
                        component = "application",
                        operation = cmd.operation,
                        session_id = %child,
                        error = %e,
                        "runtime cancel command failed; child state is already cancelled"
                    );
                }
                let expected = d.status;
                d.transition(DelegationStatus::Cancelled, self.ctx.now())?;
                d.result_summary = reason.map(str::to_owned);
                d.result_error = Some(ErrorInfo::new(
                    report::CANCELLED_CODE,
                    reason.unwrap_or("delegation was cancelled"),
                ));
                self.ctx
                    .ports
                    .delegations
                    .update(d.clone(), expected)
                    .await?;
                self.append_result_event(&cmd, &d, reason).await?;
                self.view(d).await
            })
            .await
    }

    /// Cancel queued/active turns of the child and the child session.
    async fn cancel_child_session(
        &self,
        cmd: &CommandCtx,
        child: &SessionId,
        reason: Option<&str>,
    ) -> ServiceResult<()> {
        let ctx = &self.ctx;
        ctx.retry_races(|| async {
            let session = ctx.ports.sessions.get(child).await?;
            if session.value.status == SessionStatus::Cancelled {
                return Ok(());
            }
            let mut s = session.value.clone();
            let mut batch = WriteBatch::new();
            let mut events: Vec<NewEvent> = Vec::new();
            let mut page = PageRequest::first(MAX_PAGE_LIMIT);
            loop {
                let turns = ctx.ports.turns.list_by_session(child, &page).await?;
                for t in &turns.items {
                    if matches!(
                        t.value.status,
                        TurnStatus::Pending
                            | TurnStatus::Queued
                            | TurnStatus::Running
                            | TurnStatus::WaitingForApproval
                            | TurnStatus::WaitingForInput
                            | TurnStatus::Interrupted
                    ) {
                        let mut turn = t.value.clone();
                        turn.cancel(ctx.now())?;
                        s.end_turn(turn.id, ctx.now());
                        events.push(
                            ctx.event(
                                cmd,
                                *child,
                                EventPayload::TurnCancelled(ReasonPayload {
                                    reason: reason.map(str::to_owned),
                                }),
                            )?
                            .with_turn(turn.id),
                        );
                        batch = batch.turn(turn, Precondition::Revision(t.revision));
                    }
                }
                match turns.next_cursor {
                    Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                    None => break,
                }
            }
            events.extend(move_session(
                ctx,
                cmd,
                &mut s,
                SessionStatus::Cancelled,
                reason,
            )?);
            batch = batch
                .session(s, Precondition::Revision(session.revision))
                .append_events(*child, events, AppendOptions::default());
            ctx.ports.uow.commit(batch).await?;
            Ok(())
        })
        .await
    }

    // ---- results ----------------------------------------------------------

    /// Accept the child's result: validate against the output contract,
    /// complete the delegation and emit `agent.completed` on the parent.
    pub async fn collect_result(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
        result: CollectedResult,
    ) -> ServiceResult<ChildView> {
        let cmd = self.ctx.command(principal, "orchestration.collect_result");
        self.ctx
            .traced(&cmd, Some(*parent), async {
                self.ctx
                    .authorize_session(principal, parent, Operation::SubmitInput)
                    .await?;
                let d = self.load_delegation(parent, delegation).await?;
                validate_result(&d.output_contract, &result)?;
                let expected = d.status;
                if expected != DelegationStatus::Running {
                    return Err(ServiceError::conflict(format!(
                        "delegation is {expected}; only a running delegation can complete"
                    )));
                }
                self.settle(&cmd, d, ChildOutcome::Completed(result)).await
            })
            .await
    }

    /// Record that the child's work failed: `Running -> Failed` and an
    /// `agent.failed` event on the parent (the parent's own status is left to
    /// its runtime).
    pub async fn fail_delegation(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
        error: ErrorInfo,
    ) -> ServiceResult<ChildView> {
        let cmd = self.ctx.command(principal, "orchestration.fail_delegation");
        self.ctx
            .traced(&cmd, Some(*parent), async {
                self.ctx
                    .authorize_session(principal, parent, Operation::SubmitInput)
                    .await?;
                let d = self.load_delegation(parent, delegation).await?;
                // Validates the transition before anything is written.
                d.clone()
                    .transition(DelegationStatus::Failed, self.ctx.now())?;
                self.settle(&cmd, d, ChildOutcome::Failed(error)).await
            })
            .await
    }

    /// Retry a failed delegation on the **same child session** (`Failed ->
    /// Pending`, attempt + 1, a new queued turn). A cancelled child cannot be
    /// reused: spawn a new delegation.
    pub async fn retry_delegation(
        &self,
        principal: &Principal,
        parent: &SessionId,
        delegation: &DelegationId,
        input: Option<String>,
    ) -> ServiceResult<ChildView> {
        let cmd = self
            .ctx
            .command(principal, "orchestration.retry_delegation");
        self.ctx
            .traced(&cmd, Some(*parent), async {
                self.ctx
                    .authorize_session(principal, parent, Operation::SubmitInput)
                    .await?;
                let mut d = self.load_delegation(parent, delegation).await?;
                let child = self.ctx.ports.sessions.get(&d.child_session_id).await?;
                if child.value.status == SessionStatus::Cancelled {
                    return Err(ServiceError::conflict(
                        "child session is cancelled; spawn a new delegation",
                    ));
                }
                let expected = d.status;
                d.retry()?;
                self.ctx
                    .ports
                    .delegations
                    .update(d.clone(), expected)
                    .await?;
                self.start_delegation_inner(&cmd, parent, delegation, input.map(user_input))
                    .await
            })
            .await
    }

    /// Re-append any missing delegation result event of `parent` (completed,
    /// failed or cancelled delegations). Idempotent; operator only.
    pub async fn reconcile_delegation_events(
        &self,
        principal: &Principal,
        parent: &SessionId,
    ) -> ServiceResult<u32> {
        principal.require_operator("orchestration.reconcile")?;
        let cmd = self.ctx.command(principal, "orchestration.reconcile");
        let mut n = 0;
        for d in self.ctx.ports.delegations.list_by_parent(parent).await? {
            if !d.is_active() {
                let reason = (d.status != DelegationStatus::Completed)
                    .then(|| d.result_summary.clone())
                    .flatten();
                self.append_result_event(&cmd, &d, reason.as_deref())
                    .await?;
                n += 1;
            }
        }
        Ok(n)
    }

    // ---- helpers ----------------------------------------------------------

    async fn append_result_event(
        &self,
        cmd: &CommandCtx,
        d: &AgentDelegation,
        detail: Option<&str>,
    ) -> ServiceResult<()> {
        let payload = match d.status {
            DelegationStatus::Completed => EventPayload::AgentCompleted(AgentCompletedPayload {
                delegation_id: d.id,
                child_session_id: d.child_session_id,
                summary: d.result_summary.clone().unwrap_or_default(),
            }),
            DelegationStatus::Failed | DelegationStatus::Cancelled => {
                let (code, default) = if d.status == DelegationStatus::Cancelled {
                    ("delegation.cancelled", "delegation was cancelled")
                } else {
                    ("delegation.failed", "delegated work failed")
                };
                EventPayload::AgentFailed(AgentFailedPayload {
                    delegation_id: d.id,
                    child_session_id: d.child_session_id,
                    error: ErrorInfo::new(code, detail.unwrap_or(default)),
                })
            }
            _ => return Ok(()),
        };
        let key = IdempotencyKey::new(format!("delegation-result:{}:{}", d.id, d.attempt))?;
        let ev = self.ctx.event(cmd, d.parent_session_id, payload)?;
        self.ctx
            .ports
            .events
            .append(
                &d.parent_session_id,
                vec![ev],
                AppendOptions::idempotent(key),
            )
            .await?;
        Ok(())
    }

    /// The delegation of `parent` created by the tool call in `origin`.
    async fn find_by_origin(
        &self,
        parent: &SessionId,
        origin: Option<DelegationOrigin>,
    ) -> ServiceResult<Option<AgentDelegation>> {
        let Some(call) = origin.and_then(|o| o.tool_execution_id) else {
            return Ok(None);
        };
        Ok(self
            .ctx
            .ports
            .delegations
            .list_by_parent(parent)
            .await?
            .into_iter()
            .find(|d| d.origin.and_then(|o| o.tool_execution_id) == Some(call)))
    }

    /// Create a Git worktree workspace of the parent's repository for a new
    /// child (through [`WorkspaceService`], i.e. the `WorkspaceOps` port).
    async fn provision_worktree(
        &self,
        principal: &Principal,
        parent_id: &SessionId,
        req: &SpawnChild,
        wt: &ChildWorktree,
    ) -> ServiceResult<WorkspaceId> {
        let parent = self.ctx.ports.sessions.get(parent_id).await?.value;
        let ws = self.ctx.ports.workspaces.get(&parent.workspace_id).await?;
        let repository_root = ws
            .repository_root
            .clone()
            .unwrap_or_else(|| ws.working_directory.clone());
        let id = DelegationId::new().to_string();
        let suffix = id.get(id.len().saturating_sub(8)..).unwrap_or(&id);
        let branch = match &wt.branch {
            Some(b) => b.clone(),
            None => format!("craft/{}-{suffix}", req.agent_id),
        };
        let name = format!("child-{}-{suffix}", req.agent_id);
        let created = WorkspaceService::new(Arc::clone(&self.ctx))
            .create(
                principal,
                &parent.project_id,
                CreateWorkspace {
                    name,
                    source: WorkspaceSource::GitWorktree {
                        repository_root,
                        branch,
                        base_ref: ws.git_branch.clone(),
                    },
                    executor_id: ws.executor_id,
                    environment: EnvironmentConfiguration::default(),
                },
            )
            .await?;
        Ok(created.id)
    }

    /// Delegate a new task to an **existing** child of `parent` (a new
    /// delegation record on the same child session, its turn queued at once).
    /// Refused while the child has another active delegation, or when it is
    /// cancelled or archived.
    pub async fn delegate_existing(
        &self,
        principal: &Principal,
        parent: &SessionId,
        child: &SessionId,
        task: DelegateTask,
    ) -> ServiceResult<ChildView> {
        self.delegate_existing_with_input(principal, parent, child, task, None)
            .await
    }

    /// [`delegate_existing`](Self::delegate_existing) whose child turn starts
    /// with `input` instead of a user message carrying the task text (a
    /// parent's follow-up `message` item, WP11).
    pub async fn delegate_existing_with_input(
        &self,
        principal: &Principal,
        parent: &SessionId,
        child: &SessionId,
        task: DelegateTask,
        input: Option<ItemPayload>,
    ) -> ServiceResult<ChildView> {
        let cmd = self
            .ctx
            .command(principal, "orchestration.delegate_existing");
        self.ctx
            .traced(&cmd, Some(*parent), async {
                self.ctx
                    .authorize_session(principal, parent, Operation::SubmitInput)
                    .await?;
                let child_session = self.ctx.ports.sessions.get(child).await?.value;
                if child_session.parent_session_id != Some(*parent) {
                    return Err(ServiceError::not_found("child session", child));
                }
                if child_session.status == SessionStatus::Cancelled {
                    return Err(ServiceError::conflict("child session is cancelled"));
                }
                if child_session.is_archived() {
                    return Err(ServiceError::conflict("child session is archived"));
                }
                let busy = self
                    .ctx
                    .ports
                    .delegations
                    .list_active_by_parent(parent)
                    .await?
                    .into_iter()
                    .any(|d| d.child_session_id == *child);
                if busy {
                    return Err(ServiceError::conflict(
                        "the child already works on an active delegation",
                    ));
                }
                let agent =
                    child_session.config.agent_profile.clone().ok_or_else(|| {
                        ServiceError::conflict("child session has no agent profile")
                    })?;
                let mut d = AgentDelegation::new(
                    *parent,
                    *child,
                    agent.clone(),
                    task.task_description.clone(),
                    task.input_context,
                    task.output_contract,
                    self.ctx.now(),
                )?;
                d.delivery = task.delivery;
                d.timeout_secs = self
                    .ctx
                    .limits
                    .delegation_timeouts
                    .effective(task.timeout_secs, None);
                let delegated = self.ctx.event(
                    &cmd,
                    *parent,
                    EventPayload::AgentDelegated(AgentDelegatedPayload {
                        delegation_id: d.id,
                        child_session_id: *child,
                        assigned_agent_id: agent,
                        task_summary: summarize(&task.task_description),
                    }),
                )?;
                self.ctx.ports.delegations.create(d.clone()).await?;
                self.ctx
                    .ports
                    .events
                    .append(parent, vec![delegated], AppendOptions::default())
                    .await?;
                self.start_delegation_inner(&cmd, parent, &d.id, input)
                    .await
            })
            .await
    }

    /// The definition `agent` names in the catalog of `parent`'s workspace
    /// (`None` when the catalog has no such definition: the child then runs
    /// the runner's profile of that id, e.g. `default`).
    async fn resolve_definition(
        &self,
        parent: &SessionId,
        agent: &AgentId,
    ) -> ServiceResult<Option<AgentDefinition>> {
        let session = self.ctx.ports.sessions.get(parent).await?.value;
        let root = super::agent_catalog::workspace_root(&self.ctx, &session.workspace_id).await?;
        let listing = self.ctx.agents.list(Some(&root)).await;
        Ok(listing
            .resolve(agent.as_str())
            .map(|a| a.definition.clone()))
    }

    async fn load_delegation(
        &self,
        parent: &SessionId,
        id: &DelegationId,
    ) -> ServiceResult<AgentDelegation> {
        let d = self.ctx.ports.delegations.get(id).await?;
        if d.parent_session_id != *parent {
            return Err(ServiceError::not_found("delegation", id));
        }
        Ok(d)
    }

    async fn view(&self, delegation: AgentDelegation) -> ServiceResult<ChildView> {
        let child = self
            .ctx
            .ports
            .sessions
            .get(&delegation.child_session_id)
            .await?;
        Ok(ChildView { delegation, child })
    }
}

/// The configuration of a new child: the request overlaid on the parent's
/// configuration (a child is equivalent to its parent: it inherits what it
/// does not set and is not narrowed against the parent). The child's agent
/// definition is snapshotted onto it (never inherited from the parent); its
/// own `tools` list is the definition's chosen tool set and is applied by
/// the runtime from that snapshot. The definition's model and effort apply
/// unless the request names its own.
fn child_config(
    parent: &SessionConfig,
    req: &SpawnChild,
    definition: Option<&AgentDefinition>,
) -> SessionConfig {
    let mut requested = req.config.clone();
    if let Some(d) = definition {
        if requested.model.is_none() {
            requested.model.clone_from(&d.default_model);
        }
        if requested.reasoning_effort.is_none() {
            requested.reasoning_effort = d.reasoning_effort;
        }
    }
    let mut config = requested.overlay_on(parent);
    config.agent_profile = Some(req.agent_id.clone());
    config.agent_definition = definition.cloned().map(Box::new);
    config
}

fn user_input(text: String) -> ItemPayload {
    ItemPayload::UserMessage(UserMessage {
        text,
        author: None,
        file_references: Vec::new(),
    })
}

fn summarize(task: &str) -> String {
    task.chars()
        .filter(|c| !c.is_control())
        .take(TASK_SUMMARY_CHARS)
        .collect()
}

async fn next_turn_ordinal(ctx: &ServiceContext, session: &SessionId) -> ServiceResult<Ordinal> {
    let mut page = PageRequest::first(MAX_PAGE_LIMIT);
    let mut last = 0u64;
    loop {
        let turns = ctx.ports.turns.list_by_session(session, &page).await?;
        if let Some(t) = turns.items.last() {
            last = last.max(t.value.ordinal.get());
        }
        match turns.next_cursor {
            Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
            None => break,
        }
    }
    Ok(Ordinal::new(last + 1)?)
}

/// Light structural validation of a child's result against its contract.
fn validate_result(contract: &OutputContract, result: &CollectedResult) -> ServiceResult<()> {
    if result.summary.trim().is_empty() {
        return Err(ServiceError::validation("summary", "must not be empty"));
    }
    let Some(schema) = &contract.schema else {
        return Ok(());
    };
    let Some(obj) = result.structured.as_ref().and_then(|v| v.as_object()) else {
        return Err(ServiceError::validation(
            "structured",
            "the output contract requires a structured object result",
        ));
    };
    if let Some(required) = schema.get("required").and_then(|r| r.as_array()) {
        for key in required.iter().filter_map(|k| k.as_str()) {
            if !obj.contains_key(key) {
                return Err(ServiceError::validation(
                    "structured",
                    format!("missing required key `{key}`"),
                ));
            }
        }
    }
    Ok(())
}
