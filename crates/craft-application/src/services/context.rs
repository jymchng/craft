//! [`ServiceContext`]: everything a service needs, bundled once.
//!
//! The context holds the ports (`Arc<dyn Port>` only: no concrete backend is
//! named here), the time source, the id source, the configured limits and the
//! out-calls to the execution plane. It is cheap to share (`Arc`) and has no
//! behaviour of its own beyond small helpers every service uses: command
//! correlation, event construction, session authorization and the
//! optimistic-concurrency retry loop.

use std::fmt;
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_domain::authz::Operation;
use craft_domain::clock::Clock;
use craft_domain::entities::Session;
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::hierarchy::DelegationLimits;
use craft_domain::ids::{CausationId, CorrelationId, SessionId};
use tracing::Instrument;

use super::agent_catalog::{AgentCatalog, NoAgentCatalog};
use super::error::{ServiceError, ServiceResult};
use super::external::{ApprovalPolicyEngine, RuntimeControl, TurnScheduler, WorkspaceOps};
use super::principal::{Principal, SessionAccess};
use crate::ports::{
    ApprovalRepo, AttachmentRepo, CheckpointStore, ClientRepo, DelegationRepo, EventStore,
    ExecutionRepo, IdGenerator, IdempotencyStore, ItemRepo, LeaseRepo, NoopTelemetrySink,
    OutboxStore, ProcessRepo, ProjectRepo, ProviderInvocationRepo, ReplayStore, RuntimeRepo,
    SessionRepo, SpanStore, TelemetrySink, ToolExecutionRepo, TranscriptStore, TurnRepo,
    UnitOfWork, UserRepo, Versioned, WorkerRepo, WorkspaceRepo,
};

/// What to do with a turn started while another is active.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueuePolicy {
    /// Reject with `session_conflict` (one active turn, no queue).
    Reject,
    /// Queue up to `max_queued` turns behind the active one, when the request
    /// also asks for it (`queue_if_busy`).
    Queue {
        /// Maximum turns waiting per session.
        max_queued: u32,
    },
}

/// Bounds for subscriptions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SubscriptionLimits {
    /// Per-subscriber live buffer (events). Overflow terminates the
    /// subscription with `ResyncRequired`; it never grows.
    pub buffer: usize,
    /// Events read from the store per replay page.
    pub replay_page: u32,
    /// Maximum concurrent subscriptions per session.
    pub max_per_session: usize,
    /// Maximum ephemeral frames queued per subscriber before older ones are
    /// coalesced away.
    pub ephemeral_buffer: usize,
}

impl Default for SubscriptionLimits {
    fn default() -> Self {
        Self {
            buffer: 256,
            replay_page: 200,
            max_per_session: 64,
            ephemeral_buffer: 64,
        }
    }
}

/// Outbox relay settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RelayConfig {
    /// Rows fetched per pass.
    pub batch_size: u32,
    /// Sleep when the outbox is empty.
    pub poll_interval: Duration,
    /// Pause after a failed pass before retrying.
    pub retry_backoff: Duration,
    /// Deadline for graceful shutdown.
    pub shutdown_deadline: Duration,
}

impl Default for RelayConfig {
    fn default() -> Self {
        Self {
            batch_size: 100,
            poll_interval: Duration::from_millis(50),
            retry_backoff: Duration::from_millis(200),
            shutdown_deadline: Duration::from_secs(5),
        }
    }
}

/// Approval sweeper settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApprovalConfig {
    /// How often due approvals are expired.
    pub sweep_interval: Duration,
}

impl Default for ApprovalConfig {
    fn default() -> Self {
        Self {
            sweep_interval: Duration::from_secs(5),
        }
    }
}

/// Diagnostics settings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DiagnosticsConfig {
    /// Pending outbox rows above which a finding is raised.
    pub outbox_backlog_warn: u64,
    /// Recent events included by `inspect_session`.
    pub recent_events: u32,
    /// A runtime without heartbeat for this long is reported stalled.
    pub heartbeat_timeout: chrono::Duration,
}

impl Default for DiagnosticsConfig {
    fn default() -> Self {
        Self {
            outbox_backlog_warn: 1000,
            recent_events: 20,
            heartbeat_timeout: chrono::Duration::seconds(60),
        }
    }
}

/// Wall-clock limits of delegations (`[agent.delegation]`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DelegationTimeouts {
    /// Timeout of a delegation that names none (`None` = no limit).
    pub default_secs: Option<u64>,
    /// Largest accepted timeout (`None` = no cap).
    pub max_secs: Option<u64>,
    /// How often overdue delegations are timed out.
    pub sweep_interval: Duration,
}

impl Default for DelegationTimeouts {
    fn default() -> Self {
        Self {
            default_secs: None,
            max_secs: None,
            sweep_interval: Duration::from_secs(5),
        }
    }
}

impl DelegationTimeouts {
    /// The effective timeout of a delegation that asked for `requested`
    /// (the smallest of the request, the budget's duration and the cap; the
    /// default when nothing was asked).
    #[must_use]
    pub fn effective(&self, requested: Option<u64>, budget_secs: Option<u64>) -> Option<u64> {
        let asked = match (requested, budget_secs) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        }
        .or(self.default_secs)
        .filter(|s| *s > 0);
        match (asked, self.max_secs) {
            (Some(a), Some(m)) => Some(a.min(m)),
            (a, _) => a,
        }
    }
}

/// Configurable limits for all services.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ServiceLimits {
    /// Behaviour when a turn is started while another is active.
    pub queue_policy: QueuePolicy,
    /// How long an idempotency key is remembered.
    pub idempotency_ttl: chrono::Duration,
    /// Delegation depth / fan-out / live-descendant limits.
    pub delegation: DelegationLimits,
    /// Delegation wall-clock limits.
    pub delegation_timeouts: DelegationTimeouts,
    /// Subscription bounds.
    pub subscription: SubscriptionLimits,
    /// Outbox relay.
    pub relay: RelayConfig,
    /// Approval sweeper.
    pub approvals: ApprovalConfig,
    /// Diagnostics.
    pub diagnostics: DiagnosticsConfig,
    /// Attempts for optimistic read-modify-write loops.
    pub max_conflict_retries: u32,
    /// Messaging guards (`[messaging]`, WP11).
    pub messaging: super::messaging::MessagingLimits,
}

impl Default for ServiceLimits {
    fn default() -> Self {
        Self {
            queue_policy: QueuePolicy::Queue { max_queued: 8 },
            idempotency_ttl: chrono::Duration::hours(24),
            delegation: DelegationLimits::default(),
            delegation_timeouts: DelegationTimeouts::default(),
            subscription: SubscriptionLimits::default(),
            relay: RelayConfig::default(),
            approvals: ApprovalConfig::default(),
            diagnostics: DiagnosticsConfig::default(),
            max_conflict_retries: 8,
            messaging: super::messaging::MessagingLimits::default(),
        }
    }
}

/// Every port the services consume, as trait objects.
#[derive(Clone)]
#[allow(missing_docs)]
pub struct Ports {
    pub users: Arc<dyn UserRepo>,
    pub projects: Arc<dyn ProjectRepo>,
    pub workspaces: Arc<dyn WorkspaceRepo>,
    pub sessions: Arc<dyn SessionRepo>,
    pub turns: Arc<dyn TurnRepo>,
    pub items: Arc<dyn ItemRepo>,
    pub transcript: Arc<dyn TranscriptStore>,
    pub runtimes: Arc<dyn RuntimeRepo>,
    pub workers: Arc<dyn WorkerRepo>,
    pub leases: Arc<dyn LeaseRepo>,
    pub executions: Arc<dyn ExecutionRepo>,
    pub tool_executions: Arc<dyn ToolExecutionRepo>,
    pub provider_invocations: Arc<dyn ProviderInvocationRepo>,
    pub processes: Arc<dyn ProcessRepo>,
    pub clients: Arc<dyn ClientRepo>,
    pub attachments: Arc<dyn AttachmentRepo>,
    pub approvals: Arc<dyn ApprovalRepo>,
    pub delegations: Arc<dyn DelegationRepo>,
    pub events: Arc<dyn EventStore>,
    pub outbox: Arc<dyn OutboxStore>,
    pub uow: Arc<dyn UnitOfWork>,
    pub idempotency: Arc<dyn IdempotencyStore>,
    pub checkpoints: Arc<dyn CheckpointStore>,
    /// Replay manifests (PRD 04 §11).
    pub replays: Arc<dyn ReplayStore>,
    /// Locally recorded trace spans (PRD 04 §6.2).
    pub spans: Arc<dyn SpanStore>,
}

impl fmt::Debug for Ports {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ports").finish_non_exhaustive()
    }
}

impl Ports {
    /// Wire every port to one backend that implements them all (the
    /// in-memory store, or a SQLite store sharing one pool).
    #[must_use]
    pub fn from_backend<S>(backend: Arc<S>) -> Self
    where
        S: UserRepo
            + ProjectRepo
            + WorkspaceRepo
            + SessionRepo
            + TurnRepo
            + ItemRepo
            + TranscriptStore
            + RuntimeRepo
            + WorkerRepo
            + LeaseRepo
            + ExecutionRepo
            + ToolExecutionRepo
            + ProviderInvocationRepo
            + ProcessRepo
            + ClientRepo
            + AttachmentRepo
            + ApprovalRepo
            + DelegationRepo
            + EventStore
            + OutboxStore
            + UnitOfWork
            + IdempotencyStore
            + CheckpointStore
            + ReplayStore
            + SpanStore
            + 'static,
    {
        Self {
            users: backend.clone(),
            projects: backend.clone(),
            workspaces: backend.clone(),
            sessions: backend.clone(),
            turns: backend.clone(),
            items: backend.clone(),
            transcript: backend.clone(),
            runtimes: backend.clone(),
            workers: backend.clone(),
            leases: backend.clone(),
            executions: backend.clone(),
            tool_executions: backend.clone(),
            provider_invocations: backend.clone(),
            processes: backend.clone(),
            clients: backend.clone(),
            attachments: backend.clone(),
            approvals: backend.clone(),
            delegations: backend.clone(),
            events: backend.clone(),
            outbox: backend.clone(),
            uow: backend.clone(),
            idempotency: backend.clone(),
            checkpoints: backend.clone(),
            replays: backend.clone(),
            spans: backend,
        }
    }
}

/// The out-calls to the execution plane and external adapters.
#[derive(Clone)]
pub struct Collaborators {
    /// Stop / steer / wake runtimes.
    pub runtime_control: Arc<dyn RuntimeControl>,
    /// Hand queued turns to the scheduler.
    pub scheduler: Arc<dyn TurnScheduler>,
    /// Workspace provisioning.
    pub workspace_ops: Arc<dyn WorkspaceOps>,
    /// Extra approval veto.
    pub approval_policy: Arc<dyn ApprovalPolicyEngine>,
}

impl fmt::Debug for Collaborators {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Collaborators").finish_non_exhaustive()
    }
}

/// Correlation of one command: every event it emits shares these ids.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandCtx {
    /// Groups all events caused by the originating request.
    pub correlation_id: CorrelationId,
    /// The command itself, as the cause of its events.
    pub causation_id: CausationId,
    /// Operation name for tracing, e.g. `turn.start`.
    pub operation: &'static str,
}

/// Shared service environment.
#[derive(Clone)]
pub struct ServiceContext {
    /// Ports.
    pub ports: Ports,
    /// Execution-plane out-calls.
    pub collab: Collaborators,
    /// Time source.
    pub clock: Arc<dyn Clock>,
    /// Id source for envelopes.
    pub ids: Arc<dyn IdGenerator>,
    /// Limits.
    pub limits: ServiceLimits,
    /// Best-effort telemetry (never required for correctness).
    pub telemetry: Arc<dyn TelemetrySink>,
    /// Agent definitions (built-in, user, project).
    pub agents: Arc<dyn AgentCatalog>,
    /// Session scratch directories (ADR 0030).
    pub scratch: Arc<dyn crate::ports::ScratchSpace>,
}

impl fmt::Debug for ServiceContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServiceContext")
            .field("limits", &self.limits)
            .finish_non_exhaustive()
    }
}

impl ServiceContext {
    /// Build a context with no-op telemetry.
    #[must_use]
    pub fn new(
        ports: Ports,
        collab: Collaborators,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdGenerator>,
        limits: ServiceLimits,
    ) -> Self {
        Self {
            ports,
            collab,
            clock,
            ids,
            limits,
            telemetry: Arc::new(NoopTelemetrySink),
            agents: Arc::new(NoAgentCatalog),
            scratch: Arc::new(crate::ports::NoScratchSpace),
        }
    }

    /// Use `catalog` for agent definitions.
    #[must_use]
    pub fn with_agent_catalog(mut self, catalog: Arc<dyn AgentCatalog>) -> Self {
        self.agents = catalog;
        self
    }

    /// Use `scratch` for session scratch directories.
    #[must_use]
    pub fn with_scratch(mut self, scratch: Arc<dyn crate::ports::ScratchSpace>) -> Self {
        self.scratch = scratch;
        self
    }

    /// Use `sink` for telemetry.
    #[must_use]
    pub fn with_telemetry(mut self, sink: Arc<dyn TelemetrySink>) -> Self {
        self.telemetry = sink;
        self
    }

    /// Current time.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// Start a command: allocate (or adopt) correlation ids.
    #[must_use]
    pub fn command(&self, principal: &Principal, operation: &'static str) -> CommandCtx {
        CommandCtx {
            correlation_id: principal
                .correlation_id
                .unwrap_or_else(|| self.ids.correlation_id()),
            causation_id: self.ids.causation_id(),
            operation,
        }
    }

    /// A system-initiated command (no caller).
    #[must_use]
    pub fn system_command(&self, operation: &'static str) -> CommandCtx {
        CommandCtx {
            correlation_id: self.ids.correlation_id(),
            causation_id: self.ids.causation_id(),
            operation,
        }
    }

    /// Run `fut` inside a tracing span carrying the conventional fields
    /// (`component`, `operation`, `session_id`, `correlation_id`). Never log
    /// payloads or credentials from inside.
    pub async fn traced<T, Fut>(&self, cmd: &CommandCtx, session: Option<SessionId>, fut: Fut) -> T
    where
        Fut: Future<Output = T>,
    {
        let span = tracing::info_span!(
            "service",
            component = "application",
            operation = cmd.operation,
            session_id = session.map(|s| s.to_string()).unwrap_or_default(),
            correlation_id = %cmd.correlation_id,
        );
        fut.instrument(span).await
    }

    /// Build a stamped event for `session` within `cmd`.
    pub fn event(
        &self,
        cmd: &CommandCtx,
        session: SessionId,
        payload: EventPayload,
    ) -> ServiceResult<NewEvent> {
        let event = NewEvent::new(
            session,
            payload,
            cmd.correlation_id,
            cmd.causation_id,
            self.now(),
        )?;
        Ok(self.ids.stamp(event))
    }

    /// Load `id` and authorize `op` for `principal`.
    ///
    /// Returns `NotFound` when the principal has no access at all (the
    /// session is not visible) and `Authorization` when it has access that
    /// does not cover `op`.
    pub async fn authorize_session(
        &self,
        principal: &Principal,
        id: &SessionId,
        op: Operation,
    ) -> ServiceResult<(Versioned<Session>, SessionAccess)> {
        let session = self.ports.sessions.get(id).await?;
        let access = self.session_access(principal, &session.value).await?;
        if !access.is_visible() {
            return Err(ServiceError::not_found("session", id));
        }
        access.require(op)?;
        Ok((session, access))
    }

    /// Resolve (without requiring anything) what `principal` may do with
    /// `session`.
    pub async fn session_access(
        &self,
        principal: &Principal,
        session: &Session,
    ) -> ServiceResult<SessionAccess> {
        let base = principal.base_levels(session);
        let mut cap = None;
        if let (false, Some(client)) = (base.is_empty(), principal.client_id)
            && let Some(att) = self
                .ports
                .attachments
                .find_connected(&session.id, &client)
                .await?
            && att.user_id == principal.user_id
        {
            cap = Some(att.access_level);
        }
        Ok(SessionAccess::new(base, cap))
    }

    /// Run `attempt` until it stops losing optimistic-concurrency races (at
    /// most `limits.max_conflict_retries` times). The closure must re-read
    /// whatever it decides on.
    pub async fn retry_races<T, F, Fut>(&self, mut attempt: F) -> ServiceResult<T>
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = ServiceResult<T>>,
    {
        let max = self.limits.max_conflict_retries.max(1);
        let mut n = 0;
        loop {
            n += 1;
            match attempt().await {
                Err(e) if e.is_race() && n < max => {
                    tokio::task::yield_now().await;
                }
                other => return other,
            }
        }
    }
}
