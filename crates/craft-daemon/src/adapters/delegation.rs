//! [`OrchestrationBackend`]: the delegation tools over the application's
//! `OrchestrationService` and `TurnService`.
//!
//! The tools run in the execution plane; this adapter is the only way they
//! reach delegation state, and it goes through the same services (and the
//! same authorization, limits and durable writes) as the `agent.*` and
//! `turn.steer` protocol methods. The calling agent acts with the authority
//! of the parent session's owner.
//!
//! * Agent types: `default` plus every definition the agent catalog lists
//!   for the parent's workspace (built-in, user, project `.claude/agents`)
//!   is accepted; an unknown name is a model-visible error listing the
//!   valid ones. The application snapshots the definition onto the child.
//! * Budget: the `budget` parameter is the child's own budget, as given (a
//!   child is an equivalent session, not a fraction of its parent); a
//!   dimension left unset inherits the parent's configured value.
//! * Follow-up messages steer a working child (`turn.steer` semantics) or
//!   start a new delegation on an idle one (`agent.delegate` semantics).

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::UsageRepo;
use craft_application::services::{
    ChildOutcome, ChildView, ChildWorktree, DelegateTask, ErrorKind, InTurnResult,
    OrchestrationService, Principal, ServiceContext, ServiceError, ServiceResult, SpawnChild,
    TurnService,
};
use craft_domain::entities::{
    Budgets, DelegationContext, DelegationOrigin, MessageAuthor, OutputContract, ResultDelivery,
    Session,
};
use craft_domain::ids::DelegationId;
use craft_domain::names::{AgentId, ModelId};
use craft_tools::ToolError;
use craft_tools::delegation::{
    AgentType, DelegationBackend, DelegationCaller, DelegationPoll, DelegationReport,
    DelegationRequest, DelegationTicket, MessageOutcome,
};

/// Agent profile of a child when the model names none.
const DEFAULT_AGENT: &str = "default";

/// [`DelegationBackend`] over the application services.
#[derive(Clone)]
pub struct OrchestrationBackend {
    ctx: Arc<ServiceContext>,
    orchestration: OrchestrationService,
    turns: TurnService,
    usage: Arc<dyn UsageRepo>,
    agent_types: Vec<AgentType>,
}

impl std::fmt::Debug for OrchestrationBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OrchestrationBackend")
            .field("agent_types", &self.agent_types.len())
            .finish_non_exhaustive()
    }
}

impl OrchestrationBackend {
    /// A backend over the services of `ctx`; `usage` gives the sessions'
    /// consumption (per-child accounting); `agent_types` are
    /// the names a delegation may use (empty = any name).
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        usage: Arc<dyn UsageRepo>,
        agent_types: Vec<AgentType>,
    ) -> Self {
        Self {
            orchestration: OrchestrationService::new(Arc::clone(&ctx)),
            turns: TurnService::new(Arc::clone(&ctx)),
            ctx,
            usage,
            agent_types,
        }
    }

    async fn parent(&self, caller: &DelegationCaller) -> Result<(Session, Principal), ToolError> {
        let session = self
            .ctx
            .ports
            .sessions
            .get(&caller.session_id)
            .await
            .map_err(|e| tool_error(&e.into()))?
            .value;
        let principal = Principal::user(session.owner_id);
        Ok((session, principal))
    }

    /// The agent id for `requested`: `default`, or a definition the catalog
    /// lists for the parent's workspace (exact name, else a unique
    /// case-insensitive match).
    async fn agent(&self, parent: &Session, requested: Option<&str>) -> Result<AgentId, ToolError> {
        let Some(name) = requested else {
            return AgentId::new(DEFAULT_AGENT).map_err(|e| ToolError::invalid(e.message));
        };
        if name == DEFAULT_AGENT {
            return AgentId::new(name).map_err(|e| ToolError::invalid(e.message));
        }
        let root = self
            .ctx
            .ports
            .workspaces
            .get(&parent.workspace_id)
            .await
            .ok()
            .map(|w| std::path::PathBuf::from(w.repository_root.unwrap_or(w.working_directory)));
        let listing = self.ctx.agents.list(root.as_deref()).await;
        if let Some(found) = listing.resolve(name) {
            return Ok(found.definition.id.clone());
        }
        // Without a catalog (embedders, tests) the static list decides.
        if listing.agents.is_empty() && self.agent_types.iter().any(|t| t.name == name) {
            return AgentId::new(name).map_err(|e| ToolError::invalid(e.message));
        }
        let mut valid = vec![DEFAULT_AGENT.to_owned()];
        if listing.agents.is_empty() {
            valid.extend(self.agent_types.iter().map(|t| t.name.clone()));
        } else {
            valid.extend(listing.names());
        }
        valid.dedup();
        let shown: String = name.chars().filter(|c| !c.is_control()).take(64).collect();
        Err(ToolError::invalid(format!(
            "unknown subagent_type `{shown}`; available: {}",
            valid.join(", ")
        )))
    }

    async fn spawn(
        &self,
        caller: &DelegationCaller,
        principal: &Principal,
        agent: AgentId,
        request: DelegationRequest,
    ) -> ServiceResult<ChildView> {
        let mut spawn = SpawnChild::new(agent, request.prompt.clone());
        spawn.title = request.description.clone();
        spawn.output_contract = OutputContract {
            description: request.expected_output.clone().unwrap_or_default(),
            schema: request.output_schema.clone(),
        };
        if let Some(m) = &request.model {
            spawn.config.model = Some(
                ModelId::new(m.as_str())
                    .map_err(|e| ServiceError::validation("model", e.message))?,
            );
        }
        spawn.config.budgets = Budgets {
            max_tokens: request.budget.max_tokens,
            max_cost_micro_usd: request.budget.max_cost_micro_usd,
            max_duration_secs: request.budget.max_duration_secs,
        };
        spawn.delivery = if request.wait {
            ResultDelivery::AwaitInTurn
        } else {
            ResultDelivery::WakeParent
        };
        spawn.origin = Some(DelegationOrigin {
            turn_id: caller.turn_id,
            tool_execution_id: Some(caller.tool_execution_id),
        });
        spawn.worktree = request.worktree.then(|| ChildWorktree {
            branch: request.branch.clone(),
        });
        spawn.timeout_secs = request.timeout_secs;
        spawn.start_turn_input = Some(request.prompt);
        self.orchestration
            .spawn_child(principal, &caller.session_id, spawn)
            .await
    }

    async fn report(&self, view: &ChildView, outcome: Option<&ChildOutcome>) -> DelegationReport {
        let usage = self
            .usage
            .totals_for_session(&view.delegation.child_session_id)
            .await
            .ok();
        let mut r = report(view, outcome);
        r.tokens = usage.as_ref().map(|u| u.tokens.total());
        r.cost_micro_usd = usage.map(|u| u.cost_micro_usd);
        r
    }
}

/// A service error as a model-visible tool failure.
fn tool_error(e: &ServiceError) -> ToolError {
    let code = match e.kind() {
        ErrorKind::Validation => "delegation.invalid",
        ErrorKind::NotFound => "delegation.not_found",
        ErrorKind::Authorization | ErrorKind::Authentication => "delegation.forbidden",
        ErrorKind::SessionConflict => "delegation.conflict",
        ErrorKind::RateLimited | ErrorKind::Unavailable => "delegation.unavailable",
        _ => "delegation.failed",
    };
    ToolError::failed(code, e.message().to_owned())
}

fn report(view: &ChildView, outcome: Option<&ChildOutcome>) -> DelegationReport {
    let d = &view.delegation;
    let (summary, structured, artifact_ids, error_code) = match outcome {
        None => (None, None, Vec::new(), None),
        Some(ChildOutcome::Completed(r)) => (
            Some(r.summary.clone()),
            r.structured.clone(),
            r.artifact_ids.iter().map(ToString::to_string).collect(),
            None,
        ),
        Some(ChildOutcome::Failed(e) | ChildOutcome::Cancelled(e) | ChildOutcome::TimedOut(e)) => (
            Some(e.message.clone()),
            None,
            Vec::new(),
            Some(e.code.clone()),
        ),
    };
    let status = outcome.map_or(d.status, ChildOutcome::status);
    DelegationReport {
        delegation_id: d.id,
        child_session_id: d.child_session_id,
        agent: d.assigned_agent_id.to_string(),
        status: status.to_string(),
        task: d.task_description.chars().take(200).collect(),
        summary,
        structured,
        artifact_ids,
        error_code,
        tokens: None,
        cost_micro_usd: None,
    }
}

#[async_trait]
impl DelegationBackend for OrchestrationBackend {
    fn agent_types(&self) -> Vec<AgentType> {
        self.agent_types.clone()
    }

    async fn delegate(
        &self,
        caller: &DelegationCaller,
        request: DelegationRequest,
    ) -> Result<DelegationTicket, ToolError> {
        let (parent, principal) = self.parent(caller).await?;
        let agent = self.agent(&parent, request.agent.as_deref()).await?;
        let worktree = request.worktree;
        let view = self
            .spawn(caller, &principal, agent, request)
            .await
            .map_err(|e| tool_error(&e))?;
        let worktree = if worktree {
            self.ctx
                .ports
                .workspaces
                .get(&view.child.value.workspace_id)
                .await
                .ok()
                .map(|w| w.working_directory)
        } else {
            None
        };
        Ok(DelegationTicket {
            delegation_id: view.delegation.id,
            child_session_id: view.delegation.child_session_id,
            worktree,
        })
    }

    async fn take_result(
        &self,
        caller: &DelegationCaller,
        delegation: &DelegationId,
    ) -> Result<DelegationPoll, ToolError> {
        let (_, principal) = self.parent(caller).await?;
        let taken = self
            .orchestration
            .take_in_turn_result(&principal, &caller.session_id, delegation)
            .await
            .map_err(|e| tool_error(&e))?;
        Ok(match taken {
            InTurnResult::Pending => DelegationPoll::Pending,
            InTurnResult::DeliveredByWake => DelegationPoll::DeliveredLater,
            InTurnResult::Claimed(outcome) => {
                let view = self
                    .orchestration
                    .status(&principal, &caller.session_id, delegation)
                    .await
                    .map_err(|e| tool_error(&e))?;
                DelegationPoll::Finished(Box::new(self.report(&view, Some(&outcome)).await))
            }
        })
    }

    async fn status(
        &self,
        caller: &DelegationCaller,
        delegation: Option<&DelegationId>,
    ) -> Result<Vec<DelegationReport>, ToolError> {
        let (_, principal) = self.parent(caller).await?;
        let parent = &caller.session_id;
        let views = match delegation {
            Some(id) => vec![
                self.orchestration
                    .status(&principal, parent, id)
                    .await
                    .map_err(|e| tool_error(&e))?,
            ],
            None => self
                .orchestration
                .list_children(&principal, parent)
                .await
                .map_err(|e| tool_error(&e))?,
        };
        let mut out = Vec::with_capacity(views.len());
        for view in &views {
            let outcome = self
                .orchestration
                .outcome(&principal, parent, &view.delegation.id)
                .await
                .map_err(|e| tool_error(&e))?;
            out.push(self.report(view, outcome.as_ref()).await);
        }
        Ok(out)
    }

    async fn message(
        &self,
        caller: &DelegationCaller,
        delegation: &DelegationId,
        message: String,
    ) -> Result<MessageOutcome, ToolError> {
        let (_, principal) = self.parent(caller).await?;
        let parent = &caller.session_id;
        let view = self
            .orchestration
            .status(&principal, parent, delegation)
            .await
            .map_err(|e| tool_error(&e))?;
        let child = view.delegation.child_session_id;
        if view.delegation.is_active() {
            let author = MessageAuthor::Agent {
                session_id: caller.session_id,
                delegation_id: Some(*delegation),
            };
            let steered = self
                .turns
                .steer_as(&principal, &child, message, author)
                .await
                .map_err(|e| {
                    if e.kind() == ErrorKind::SessionConflict {
                        ToolError::failed(
                            "delegation.not_running",
                            "the child has not started working yet; try again shortly",
                        )
                    } else {
                        tool_error(&e)
                    }
                })?;
            return Ok(MessageOutcome::Queued {
                delivered: steered.delivered,
            });
        }
        let next = self
            .orchestration
            .delegate_existing(
                &principal,
                parent,
                &child,
                DelegateTask {
                    task_description: message,
                    input_context: DelegationContext::default(),
                    output_contract: view.delegation.output_contract.clone(),
                    delivery: ResultDelivery::WakeParent,
                    timeout_secs: None,
                },
            )
            .await
            .map_err(|e| tool_error(&e))?;
        Ok(MessageOutcome::Resumed(DelegationTicket {
            delegation_id: next.delegation.id,
            child_session_id: child,
            worktree: None,
        }))
    }
}
