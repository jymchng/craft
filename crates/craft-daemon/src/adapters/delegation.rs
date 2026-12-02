//! [`OrchestrationBackend`]: the delegation tools over the application's
//! `OrchestrationService` and `MessagingService`.
//!
//! The tools run in the execution plane; this adapter is the only way they
//! reach delegation state, and it goes through the same services (and the
//! same authorization, limits and durable writes) as the `agent.*` and
//! `turn.steer` protocol methods. The calling agent acts with the authority
//! of the parent session's owner.
//!
//! * Agent types: only the configured types (`subagent_type`) are accepted;
//!   an unknown name is a model-visible error listing the valid ones.
//! * Budget: a requested child budget is clamped to what the parent has
//!   **left** (its configured budget minus its recorded usage); an unlimited
//!   request inherits that remainder. `OrchestrationService` then clamps to
//!   the parent's configured budgets once more.
//! * Follow-up messages are `message` items from the parent's agent (WP11,
//!   `MessagingService`): queued for a working child, a new delegation on an
//!   idle one (`agent.delegate` semantics, the report reaches the parent
//!   again), refused for a child a person stopped.

use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::UsageRepo;
use craft_application::services::{
    ChildOutcome, ChildView, ChildWorktree, ErrorKind, InTurnResult, MessageOrigin,
    MessagingService, OrchestrationService, Principal, SendMessage, ServiceContext, ServiceError,
    ServiceResult, SpawnChild,
};
use craft_domain::entities::DeliveryOutcome;
use craft_domain::entities::{Budgets, DelegationOrigin, OutputContract, ResultDelivery, Session};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::DelegationId;
use craft_domain::names::{AgentId, ModelId};
use craft_tools::ToolError;
use craft_tools::delegation::{
    AgentType, DelegationBackend, DelegationBudget, DelegationCaller, DelegationPoll,
    DelegationReport, DelegationRequest, DelegationTicket, MessageOutcome,
};

/// Agent profile of a child when the model names none.
const DEFAULT_AGENT: &str = "default";

/// [`DelegationBackend`] over the application services.
#[derive(Clone)]
pub struct OrchestrationBackend {
    ctx: Arc<ServiceContext>,
    orchestration: OrchestrationService,
    messaging: MessagingService,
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
    /// consumption (budget clamping, per-child accounting); `agent_types` are
    /// the names a delegation may use (empty = any name).
    #[must_use]
    pub fn new(
        ctx: Arc<ServiceContext>,
        usage: Arc<dyn UsageRepo>,
        agent_types: Vec<AgentType>,
    ) -> Self {
        Self {
            orchestration: OrchestrationService::new(Arc::clone(&ctx)),
            messaging: MessagingService::new(Arc::clone(&ctx)),
            ctx,
            usage,
            agent_types,
        }
    }

    /// Route follow-up messages through `messaging` (shares its guard
    /// windows with the messaging tools).
    #[must_use]
    pub fn with_messaging(mut self, messaging: MessagingService) -> Self {
        self.messaging = messaging;
        self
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

    /// The parent's remaining budget (`None` per dimension = unlimited).
    async fn remaining(&self, parent: &Session) -> Budgets {
        let limits = parent.config.budgets;
        let used = self
            .usage
            .totals_for_session(&parent.id)
            .await
            .unwrap_or_default();
        Budgets {
            max_tokens: limits
                .max_tokens
                .map(|m| m.saturating_sub(used.tokens.total())),
            max_cost_micro_usd: limits
                .max_cost_micro_usd
                .map(|m| m.saturating_sub(used.cost_micro_usd)),
            max_duration_secs: limits.max_duration_secs,
        }
    }

    fn agent(&self, requested: Option<&str>) -> Result<AgentId, ToolError> {
        let name = requested.unwrap_or(DEFAULT_AGENT);
        if requested.is_some()
            && !self.agent_types.is_empty()
            && !self.agent_types.iter().any(|t| t.name == name)
        {
            let valid: Vec<&str> = self.agent_types.iter().map(|t| t.name.as_str()).collect();
            return Err(ToolError::invalid(format!(
                "unknown subagent_type `{name}`; available: {}",
                valid.join(", ")
            )));
        }
        AgentId::new(name).map_err(|e| ToolError::invalid(e.message))
    }

    async fn spawn(
        &self,
        caller: &DelegationCaller,
        principal: &Principal,
        parent: &Session,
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
        spawn.config.budgets = clamp(request.budget, self.remaining(parent).await);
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

fn min_opt(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (x, None) => x,
        (None, y) => y,
    }
}

fn clamp(requested: DelegationBudget, remaining: Budgets) -> Budgets {
    Budgets {
        max_tokens: min_opt(requested.max_tokens, remaining.max_tokens),
        max_cost_micro_usd: min_opt(requested.max_cost_micro_usd, remaining.max_cost_micro_usd),
        max_duration_secs: min_opt(requested.max_duration_secs, remaining.max_duration_secs),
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
        Some(ChildOutcome::Failed(e) | ChildOutcome::Cancelled(e)) => (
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
        let agent = self.agent(request.agent.as_deref())?;
        let worktree = request.worktree;
        let view = self
            .spawn(caller, &principal, &parent, agent, request)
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
        // A follow-up is a `message` from the parent's agent (never a user
        // message of the child, WP11): queued for a working child, a new
        // delegation on an idle one (its report reaches the parent again).
        let key = IdempotencyKey::new(format!("tool:{}", caller.tool_execution_id))
            .map_err(|e| ToolError::invalid(e.to_string()))?;
        let sent = self
            .messaging
            .send(
                &principal,
                SendMessage {
                    origin: MessageOrigin::Agent {
                        session_id: caller.session_id,
                        turn_id: caller.turn_id,
                    },
                    to: Some(child.to_string()),
                    body: message,
                    reply_to: None,
                    idempotency_key: Some(key),
                    notify_when_idle: false,
                },
            )
            .await
            .map_err(|e| super::messaging::tool_error(&e))?;
        match sent.outcome {
            // Delivery is acknowledged later (`message.delivered`), not by
            // the send.
            DeliveryOutcome::Queued => Ok(MessageOutcome::Queued { delivered: false }),
            DeliveryOutcome::Resumed => {
                let next = self
                    .ctx
                    .ports
                    .delegations
                    .list_active_by_parent(parent)
                    .await
                    .map_err(|e| tool_error(&e.into()))?
                    .into_iter()
                    .filter(|d| d.child_session_id == child)
                    .max_by_key(|d| d.created_at);
                Ok(MessageOutcome::Resumed(DelegationTicket {
                    delegation_id: next.map_or(*delegation, |d| d.id),
                    child_session_id: child,
                    worktree: None,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn budgets_clamp_to_the_remainder() {
        let remaining = Budgets {
            max_tokens: Some(1000),
            max_cost_micro_usd: None,
            max_duration_secs: Some(60),
        };
        let b = clamp(
            DelegationBudget {
                max_tokens: Some(5000),
                max_cost_micro_usd: Some(10),
                max_duration_secs: None,
            },
            remaining,
        );
        assert_eq!(b.max_tokens, Some(1000));
        assert_eq!(b.max_cost_micro_usd, Some(10));
        assert_eq!(b.max_duration_secs, Some(60));
        assert_eq!(
            clamp(DelegationBudget::default(), Budgets::default()),
            Budgets::default()
        );
    }
}
