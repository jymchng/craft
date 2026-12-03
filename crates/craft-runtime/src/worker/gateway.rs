//! [`StoreGateway`]: the production [`WorkerGateway`] over the application
//! ports.
//!
//! # Contract
//!
//! * **Fence first.** Every method validates the [`FencingToken`] against the
//!   durable state *before* it writes: the session's execution lease (session,
//!   runtime, generation, worker, expiry -- expiry is exclusive) **and** the
//!   runtime record (same session, same generation, same worker, status accepts
//!   worker writes). A stale writer gets the typed [`fenced`] error and nothing
//!   changes. Transient store failures are *not* fenced errors: the caller may
//!   retry them.
//! * **Atomic where the ports allow it.** A state change and the events that
//!   describe it ([`finish_turn`](WorkerGateway::finish_turn),
//!   [`request_approval`](WorkerGateway::request_approval)) commit in one
//!   [`UnitOfWork`](craft_application::ports::UnitOfWork) batch whose event append
//!   carries the token as `AppendOptions.fencing`, so the store re-validates the
//!   lease *inside* the commit. Event publication
//!   ([`publish_events`](WorkerGateway::publish_events)) is fenced the same way.
//!   Record-only writes (`put_*`, `save_checkpoint`, heartbeat) are
//!   validate-then-write: the ports have no fenced operation for them (see
//!   `docs/architecture/runtime-supervision.md`, "Known port gaps").
//! * **Monotonic records.** A settled item, a terminal tool execution or a
//!   terminal provider invocation is never replaced by an older or different
//!   state; a stale re-delivery is an idempotent no-op.
//! * **Session isolation.** A token authorises exactly one session. Any record,
//!   event or request naming another session is rejected as fenced.
//! * **No durable event per heartbeat.** `runtime.heartbeat` is telemetry-only:
//!   a heartbeat renews the lease, updates the runtime and worker rows and
//!   emits a telemetry record.
//! * **No durable event per stream chunk.** Events of ephemeral-stream types
//!   (`item.delta`, `tool.execution.output`, `process.output`,
//!   `agent.progress`) handed to
//!   [`publish_events`](WorkerGateway::publish_events) are **never appended**
//!   and never consume a sequence number. They are offered to the
//!   [`EphemeralSink`] wired with
//!   [`StoreGateway::with_ephemeral_sink`] (the subscription hub in a
//!   daemon); without one they are counted and dropped. The durable events of
//!   the same batch are appended as before and are the only ones returned.
//!   Fencing still applies: see the "Fencing" section of the private
//!   `ephemeral` module docs (summarised on [`EphemeralRouting`]) for the
//!   cached check and its bound.
//!
//! The gateway has no authority beyond these methods; the worker host and the
//! agent loop only ever see `dyn WorkerGateway`.

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::Duration;
use craft_application::ports::{
    AppendOptions, EphemeralSink, EventFilter, InstructionActivation, InstructionActivationRepo,
    MAX_PAGE_LIMIT, NoopTelemetrySink, PageRequest, PortError, PortResult, Precondition,
    ResumeContext, StreamKey, TelemetryKind, TelemetryRecord, TelemetrySink, TurnOutcome,
    WorkerGateway, WriteBatch,
};
use craft_application::services::Ports;
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ErrorInfo, ExecutionLease, FencingToken, Item, ItemPayload,
    NewApprovalRequest, ProcessRecord, ProviderInvocation, ResourceUsage, Runtime, Session,
    ToolExecution, Turn,
};
use craft_domain::events::payloads::{
    CheckpointCreatedPayload, ErrorPayload, ExecutionFailedPayload, ExecutionInterruptedPayload,
    ExecutionRefPayload, PermissionRequestedPayload, ReasonPayload, SessionStatusChangedPayload,
    TurnCompletedPayload,
};
use craft_domain::events::{Event, EventPayload, NewEvent};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ApprovalId, SessionId, TurnId};
use craft_domain::sequence::Sequence;
use craft_domain::state::{
    ExecutionStatus, ItemStatus, ProcessStatus, ProviderInvocationStatus, SessionStatus,
    ToolExecutionStatus, TurnStatus,
};

use super::envelope::EventFactory;
use super::ephemeral::{
    Dropped, EphemeralRouteStats, EphemeralRouter, EphemeralRouting, ItemView, is_ephemeral,
};
use super::fenced::{fenced, is_fenced};

/// Tunables of the [`StoreGateway`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GatewayConfig {
    /// Lease time-to-live granted on every renewal.
    pub lease_ttl: Duration,
    /// Attempts for optimistic read-modify-write loops before giving up.
    pub max_conflict_retries: u32,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            lease_ttl: Duration::seconds(45),
            max_conflict_retries: 8,
        }
    }
}

#[derive(Clone)]
struct GatewayCore {
    ports: Ports,
    events: EventFactory,
    telemetry: Arc<dyn TelemetrySink>,
    config: GatewayConfig,
    /// Ephemeral path: shared by every clone of the gateway.
    router: Arc<EphemeralRouter>,
    /// Durable on-demand instruction activations (`None`: unsupported).
    activations: Option<Arc<dyn InstructionActivationRepo>>,
}

impl fmt::Debug for GatewayCore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("GatewayCore")
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// What the fence check established.
struct Authorized {
    runtime: Runtime,
}

impl GatewayCore {
    /// New gateway.
    #[must_use]
    pub fn new(ports: Ports, events: EventFactory, config: GatewayConfig) -> Self {
        Self {
            ports,
            events,
            telemetry: Arc::new(NoopTelemetrySink),
            config,
            router: Arc::new(EphemeralRouter::new(None, EphemeralRouting::default())),
            activations: None,
        }
    }

    /// Record heartbeat telemetry to `sink`.
    #[must_use]
    pub fn with_telemetry(mut self, sink: Arc<dyn TelemetrySink>) -> Self {
        self.telemetry = sink;
        self
    }

    /// Store on-demand instruction activations in `repo`.
    #[must_use]
    pub fn with_instruction_activations(
        mut self,
        repo: Arc<dyn InstructionActivationRepo>,
    ) -> Self {
        self.activations = Some(repo);
        self
    }

    /// Offer ephemeral stream events to `sink` (tracked state starts empty).
    #[must_use]
    pub fn with_ephemeral_sink(mut self, sink: Arc<dyn EphemeralSink>) -> Self {
        self.router = Arc::new(EphemeralRouter::new(Some(sink), self.router.config()));
        self
    }

    /// Tune the ephemeral path (tracked state starts empty).
    #[must_use]
    pub fn with_ephemeral_routing(mut self, routing: EphemeralRouting) -> Self {
        self.router = Arc::new(EphemeralRouter::new(self.router.sink(), routing));
        self
    }

    /// The configuration in force.
    #[must_use]
    pub fn config(&self) -> GatewayConfig {
        self.config
    }

    // ---- fencing ---------------------------------------------------------

    /// Validate `token` against the durable lease and runtime, and remember
    /// the verdict for the ephemeral path.
    async fn authorize(&self, token: &FencingToken) -> PortResult<Authorized> {
        let result = self.authorize_uncached(token).await;
        match &result {
            Ok(_) => self.router.note_authorized(token, self.events.now()),
            Err(e) if is_fenced(e) => self.router.note_fenced(token),
            // A transient store failure says nothing about the fence.
            Err(_) => {}
        }
        result
    }

    /// The fence check for a batch that contains only ephemeral stream
    /// events: the cached verdict when it is fresh and every entity is
    /// already known, the full check otherwise.
    async fn authorize_stream(&self, token: &FencingToken, events: &[NewEvent]) -> PortResult<()> {
        if self.router.sink().is_none() {
            // Nothing will be delivered: the cached verdict is enough, and
            // without one the full check keeps a stale worker's error typed.
            if self.router.fence_is_fresh(token, self.events.now()) {
                return Ok(());
            }
            return self.authorize(token).await.map(|_| ());
        }
        let fresh = self.router.fence_is_fresh(token, self.events.now());
        if fresh && events.iter().all(|e| self.router.knows(e)) {
            return Ok(());
        }
        self.authorize(token).await?;
        // First update of an entity (or an expired verdict): refresh the
        // ordering hint, and seed item streams this gateway has no state for
        // from their stored snapshot.
        // (Best effort: the hint is not worth failing a stream update for.)
        if let Ok(head) = self.ports.events.last_sequence(&token.session_id).await {
            self.router.note_head(token.session_id, head);
        }
        for e in events {
            if self.router.knows(e) {
                continue;
            }
            if let EventPayload::ItemDelta(p) = &e.payload
                && p.delta_index > 1
                && let Ok(stored) = self.ports.items.get(&p.item_id).await
                && stored.value.session_id == token.session_id
            {
                self.router.note_item(&stored.value);
            }
        }
        Ok(())
    }

    /// Offer the ephemeral events of a batch to the sink, in order.
    fn route_ephemeral(&self, events: Vec<NewEvent>) {
        for e in events {
            if let Err(dropped) = self.router.route(e) {
                self.record_dropped(dropped, 1);
            }
        }
    }

    fn record_dropped(&self, dropped: Dropped, count: usize) {
        #[allow(clippy::cast_precision_loss)]
        let value = count as f64;
        self.telemetry.record(
            TelemetryRecord::new(
                "worker_gateway.ephemeral_dropped",
                TelemetryKind::Counter,
                value,
                self.events.now(),
            )
            .label("component", "worker_gateway")
            .label("reason", dropped.reason()),
        );
    }

    /// Validate `token` against the durable lease and runtime.
    async fn authorize_uncached(&self, token: &FencingToken) -> PortResult<Authorized> {
        let now = self.events.now();
        match self.ports.leases.validate(token, now).await {
            Ok(_) => {}
            Err(PortError::Conflict {
                expected, actual, ..
            }) => return Err(fenced(format!("{expected}; {actual}"))),
            Err(PortError::NotFound { .. }) => return Err(fenced("no execution lease")),
            Err(other) => return Err(other),
        }
        let runtime = match self.ports.runtimes.get(&token.runtime_id).await {
            Ok(r) => r,
            Err(PortError::NotFound { .. }) => return Err(fenced("runtime does not exist")),
            Err(other) => return Err(other),
        };
        if runtime.session_id != token.session_id {
            return Err(fenced("runtime belongs to another session"));
        }
        if runtime.generation != token.generation {
            return Err(fenced(format!(
                "stale generation {} (current {})",
                token.generation, runtime.generation
            )));
        }
        if runtime.worker_id != Some(token.worker_id) {
            return Err(fenced("runtime is assigned to another worker"));
        }
        if !runtime.status.accepts_worker_writes() {
            return Err(fenced(format!("runtime is {}", runtime.status)));
        }
        Ok(Authorized { runtime })
    }

    /// After a conflict from a write that followed a successful
    /// [`authorize`](Self::authorize): re-check the fence. If it no longer
    /// holds the writer is fenced; otherwise the conflict was an ordinary race.
    async fn reclassify(&self, token: &FencingToken, error: PortError) -> PortError {
        match &error {
            PortError::Conflict { .. } | PortError::NotFound { .. } => {
                match self.authorize(token).await {
                    Ok(_) => error,
                    Err(e) => e,
                }
            }
            _ => error,
        }
    }

    /// Require that a record names the token's session.
    fn same_session(
        token: &FencingToken,
        record_session: &SessionId,
        what: &str,
    ) -> PortResult<()> {
        if *record_session == token.session_id {
            Ok(())
        } else {
            Err(fenced(format!(
                "token authorises session {} but the {what} belongs to session {record_session}",
                token.session_id
            )))
        }
    }

    // ---- helpers ---------------------------------------------------------

    fn event_for(
        &self,
        token: &FencingToken,
        turn: Option<TurnId>,
        payload: EventPayload,
    ) -> PortResult<NewEvent> {
        let mut e = self
            .events
            .event(self.events.correlation(), token.session_id, payload)?
            .with_runtime(token.runtime_id, token.generation);
        if let Some(t) = turn {
            e = e.with_turn(t);
        }
        Ok(e)
    }

    async fn all_turns(&self, session: &SessionId) -> PortResult<Vec<Turn>> {
        let mut out = Vec::new();
        let mut page = PageRequest::first(MAX_PAGE_LIMIT);
        loop {
            let p = self.ports.turns.list_by_session(session, &page).await?;
            out.extend(p.items.into_iter().map(|v| v.value));
            match p.next_cursor {
                Some(c) => page = PageRequest::after(c, MAX_PAGE_LIMIT),
                None => return Ok(out),
            }
        }
    }

    fn status_event(
        &self,
        token: &FencingToken,
        session: &mut Session,
        to: SessionStatus,
        reason: Option<&str>,
    ) -> PortResult<Option<NewEvent>> {
        let from = session.status;
        if from == to {
            return Ok(None);
        }
        session
            .transition(to, self.events.now())
            .map_err(PortError::from)?;
        Ok(Some(self.event_for(
            token,
            None,
            EventPayload::SessionStatusChanged(SessionStatusChangedPayload {
                from,
                to,
                reason: reason.map(str::to_owned),
            }),
        )?))
    }

    /// Run `attempt` until it stops losing optimistic races.
    async fn retry<T, F, Fut>(&self, token: &FencingToken, mut attempt: F) -> PortResult<T>
    where
        F: FnMut() -> Fut,
        Fut: std::future::Future<Output = PortResult<T>>,
    {
        let max = self.config.max_conflict_retries.max(1);
        let mut n = 0;
        loop {
            n += 1;
            match attempt().await {
                Err(e) if e.is_race() && n < max => {
                    // Re-check the fence between attempts: a lost fence ends
                    // the loop with the typed error.
                    self.authorize(token).await?;
                    tokio::task::yield_now().await;
                }
                Err(e) => return Err(self.reclassify(token, e).await),
                Ok(v) => return Ok(v),
            }
        }
    }

    async fn finish_turn_once(
        &self,
        token: &FencingToken,
        turn_id: &TurnId,
        outcome: &TurnOutcome,
    ) -> PortResult<()> {
        self.authorize(token).await?;
        let turn = self.ports.turns.get(turn_id).await?;
        Self::same_session(token, &turn.value.session_id, "turn")?;
        if turn.value.status.is_terminal() {
            // Already finished (idempotent re-delivery, or cancelled durably
            // by the control plane before the worker noticed).
            return Ok(());
        }
        let session = self.ports.sessions.get(&token.session_id).await?;
        let now = self.events.now();
        let mut t = turn.value.clone();
        let mut s = session.value.clone();
        let mut events = Vec::new();

        let (turn_event, to) = match outcome {
            TurnOutcome::Completed {
                usage,
                cost_micro_usd,
            } => {
                t.complete(*usage, *cost_micro_usd, now)
                    .map_err(PortError::from)?;
                (
                    EventPayload::TurnCompleted(TurnCompletedPayload {
                        token_usage: *usage,
                        cost_micro_usd: *cost_micro_usd,
                    }),
                    SessionStatus::Completed,
                )
            }
            TurnOutcome::Failed(error) => {
                t.fail(error.clone(), now).map_err(PortError::from)?;
                (
                    EventPayload::TurnFailed(ErrorPayload {
                        error: error.clone(),
                    }),
                    SessionStatus::Failed,
                )
            }
            TurnOutcome::Interrupted => {
                t.interrupt(now).map_err(PortError::from)?;
                (
                    EventPayload::TurnInterrupted(ReasonPayload::default()),
                    SessionStatus::Interrupted,
                )
            }
            TurnOutcome::Cancelled => {
                t.cancel(now).map_err(PortError::from)?;
                (
                    EventPayload::TurnCancelled(ReasonPayload::default()),
                    SessionStatus::Interrupted,
                )
            }
        };
        s.end_turn(*turn_id, now);
        events.push(self.event_for(token, Some(*turn_id), turn_event)?);

        // The logical execution this turn triggered.
        let mut batch = WriteBatch::new();
        for e in self.ports.executions.list_active(&token.session_id).await? {
            if e.value.trigger_turn_id != Some(*turn_id) {
                continue;
            }
            let mut ex = e.value;
            let payload = match outcome {
                TurnOutcome::Completed { .. } if ex.status == ExecutionStatus::Running => {
                    ex.complete(now).map_err(PortError::from)?;
                    EventPayload::ExecutionCompleted(ExecutionRefPayload {
                        execution_id: ex.id,
                    })
                }
                TurnOutcome::Failed(error) if !ex.status.is_terminal() => {
                    ex.fail(error.clone(), now).map_err(PortError::from)?;
                    EventPayload::ExecutionFailed(ExecutionFailedPayload {
                        execution_id: ex.id,
                        error: error.clone(),
                    })
                }
                TurnOutcome::Cancelled if !ex.status.is_terminal() => {
                    let error = ErrorInfo::new("execution.cancelled", "the turn was cancelled");
                    ex.fail(error.clone(), now).map_err(PortError::from)?;
                    EventPayload::ExecutionFailed(ExecutionFailedPayload {
                        execution_id: ex.id,
                        error,
                    })
                }
                TurnOutcome::Interrupted if ex.status == ExecutionStatus::Running => {
                    ex.interrupt(now).map_err(PortError::from)?;
                    EventPayload::ExecutionInterrupted(ExecutionInterruptedPayload {
                        execution_id: ex.id,
                        reason: Some("turn_interrupted".to_owned()),
                    })
                }
                _ => continue,
            };
            events.push(
                self.event_for(token, Some(*turn_id), payload)?
                    .with_execution(ex.id),
            );
            batch = batch.execution(ex);
        }

        if s.status.is_active() {
            if let Some(ev) = self.status_event(token, &mut s, to, None)? {
                events.push(ev);
            }
            // More work is waiting: go straight back to Queued.
            if matches!(s.status, SessionStatus::Completed | SessionStatus::Failed) {
                let more = self
                    .all_turns(&token.session_id)
                    .await?
                    .iter()
                    .any(|o| o.id != *turn_id && o.status == TurnStatus::Queued);
                if more
                    && let Some(ev) = self.status_event(
                        token,
                        &mut s,
                        SessionStatus::Queued,
                        Some("next turn queued"),
                    )?
                {
                    events.push(ev);
                }
            }
        }
        batch = batch
            .session(s, Precondition::Revision(session.revision))
            .turn(t, Precondition::Revision(turn.revision))
            .append_events(token.session_id, events, AppendOptions::fenced(*token));
        self.ports.uow.commit(batch).await?;
        Ok(())
    }

    async fn request_approval_once(
        &self,
        token: &FencingToken,
        request: &NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        self.authorize(token).await?;
        let now = self.events.now();
        let approval = ApprovalRequest::new(request.clone(), now).map_err(PortError::from)?;
        let turn = self.ports.turns.get(&approval.turn_id).await?;
        Self::same_session(token, &turn.value.session_id, "turn")?;
        let session = self.ports.sessions.get(&token.session_id).await?;
        let mut s = session.value.clone();
        let mut events = vec![self.event_for(
            token,
            Some(approval.turn_id),
            EventPayload::PermissionRequested(PermissionRequestedPayload {
                approval_id: approval.id,
                tool_execution_id: approval.tool_execution_id,
                requesting_agent: approval.requesting_agent.clone(),
                action_description: approval.action_description.clone(),
                risk_level: approval.risk_level,
                requested_permissions: approval.requested_permissions.clone(),
                request_payload_summary: approval.request_payload_summary.clone(),
                rule: approval.rule.clone(),
                expires_at: approval.expires_at,
                approval: Some(Box::new(approval.clone())),
            }),
        )?];
        let mut batch = WriteBatch::new().approval(approval.clone(), None);
        if turn.value.status == TurnStatus::Running {
            let mut t = turn.value.clone();
            t.transition(TurnStatus::WaitingForApproval, now)
                .map_err(PortError::from)?;
            batch = batch.turn(t, Precondition::Revision(turn.revision));
        }
        if s.status == SessionStatus::Running
            && let Some(ev) = self.status_event(
                token,
                &mut s,
                SessionStatus::WaitingForApproval,
                Some("approval requested"),
            )?
        {
            events.push(ev);
        }
        let key = IdempotencyKey::new(format!("approval-requested:{}", approval.id))
            .map_err(|e| PortError::Constraint(e.to_string()))?;
        let mut options = AppendOptions::fenced(*token);
        options.idempotency_key = Some(key);
        batch = batch
            .session(s, Precondition::Revision(session.revision))
            .append_events(token.session_id, events, options);
        self.ports.uow.commit(batch).await?;
        Ok(approval)
    }
}

/// The stored `message` item with `delivered_at` taken from `incoming`, when
/// `incoming` marks a still-pending message delivered; `None` otherwise.
fn message_delivery(stored: &Item, incoming: &Item) -> Option<Item> {
    let (ItemPayload::Message(old), ItemPayload::Message(new)) =
        (&stored.payload, &incoming.payload)
    else {
        return None;
    };
    if old.delivered_at.is_some() || new.delivered_at.is_none() {
        return None;
    }
    let mut out = stored.clone();
    if let ItemPayload::Message(m) = &mut out.payload {
        m.delivered_at = new.delivered_at;
    }
    Some(out)
}

#[async_trait]
impl WorkerGateway for GatewayCore {
    async fn heartbeat(
        &self,
        token: &FencingToken,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<ExecutionLease> {
        let now = self.events.now();
        self.authorize(token).await?;
        let lease = match self
            .ports
            .leases
            .renew(token, now, self.config.lease_ttl)
            .await
        {
            Ok(l) => l,
            Err(e) => return Err(self.reclassify(token, e).await),
        };
        if let Err(e) = self
            .ports
            .runtimes
            .record_heartbeat(&token.runtime_id, token.generation, now)
            .await
        {
            return Err(self.reclassify(token, e).await);
        }
        if let Err(e) = self
            .ports
            .workers
            .heartbeat(&token.worker_id, now, usage, current_operation)
            .await
        {
            // An offline or unknown worker must re-register: it is fenced.
            return Err(match e {
                PortError::Conflict { .. } | PortError::NotFound { .. } => {
                    fenced("worker is offline or unknown; it must re-register")
                }
                other => other,
            });
        }
        self.telemetry.record(
            TelemetryRecord::new("runtime.heartbeat", TelemetryKind::Counter, 1.0, now)
                .label("component", "worker_gateway"),
        );
        Ok(lease)
    }

    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext> {
        self.authorize(token).await?;
        let session = token.session_id;
        let checkpoint = self.ports.checkpoints.latest_valid(&session).await?;
        let mut after: Option<Sequence> = checkpoint.as_ref().and_then(|c| c.last_event_sequence);
        let mut events: Vec<Event> = Vec::new();
        let filter = EventFilter::default();
        loop {
            let page = self
                .ports
                .events
                .read_range(&session, after, None, MAX_PAGE_LIMIT, &filter)
                .await?;
            let n = page.len();
            if let Some(last) = page.last() {
                after = Some(last.sequence);
            }
            events.extend(page);
            if n < usize::try_from(MAX_PAGE_LIMIT).unwrap_or(usize::MAX) {
                break;
            }
        }
        let head = self.ports.events.last_sequence(&session).await?;
        Ok(ResumeContext {
            checkpoint,
            events_after: events,
            head,
        })
    }

    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        // Attribution is checked for the whole batch before anything is
        // delivered or written.
        let mut durable = Vec::with_capacity(events.len());
        let mut ephemeral = Vec::new();
        for mut e in events {
            Self::same_session(token, &e.session_id, "event")?;
            match e.runtime_id {
                Some(r) if r != token.runtime_id => {
                    return Err(fenced(format!(
                        "event is attributed to runtime {r}, token is for {}",
                        token.runtime_id
                    )));
                }
                Some(_) => {}
                None => {
                    e.runtime_id = Some(token.runtime_id);
                    e.runtime_generation = Some(token.generation);
                }
            }
            if is_ephemeral(&e) {
                ephemeral.push(e);
            } else {
                durable.push(e);
            }
        }
        if durable.is_empty() {
            // Stream updates only: nothing is appended, no sequence number is
            // consumed, and the fence check may use the cached verdict.
            if ephemeral.is_empty() {
                self.authorize(token).await?;
                return Ok(Vec::new());
            }
            match self.authorize_stream(token, &ephemeral).await {
                Ok(()) => self.route_ephemeral(ephemeral),
                // A stale writer must learn it is fenced, here as anywhere.
                Err(e) if is_fenced(&e) => return Err(e),
                // The fence could not be checked (store outage). Live output
                // is best effort and must not fail the turn: drop it. The
                // next durable call reports the outage with its own error.
                Err(e) => {
                    tracing::debug!(
                        component = "worker_gateway",
                        error = %e,
                        dropped = ephemeral.len(),
                        "fence check unavailable; dropping stream updates"
                    );
                    self.router.count_unverified(ephemeral.len());
                    self.record_dropped(Dropped::Unverified, ephemeral.len());
                }
            }
            return Ok(Vec::new());
        }
        self.authorize(token).await?;
        if !ephemeral.is_empty() {
            // Producers emit a delta before the durable events that follow
            // it; keep that order for live watchers.
            self.route_ephemeral(ephemeral);
        }
        let mut options = options;
        options.fencing = Some(*token);
        match self
            .ports
            .events
            .append(&token.session_id, durable, options)
            .await
        {
            Ok(v) => {
                self.router
                    .note_head(token.session_id, v.last().map(|e| e.sequence));
                Ok(v)
            }
            Err(e) => Err(self.reclassify(token, e).await),
        }
    }

    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()> {
        self.authorize(token).await?;
        Self::same_session(token, &item.session_id, "item")?;
        // What the producer's stream looks like after this write (seeds and
        // resynchronises delta offsets; forgets a settled item).
        let stream_view = ItemView::of(&item);
        let stored = match self.ports.items.get(&item.id).await {
            Ok(s) => Some(s),
            Err(PortError::NotFound { .. }) => None,
            Err(e) => return Err(e),
        };
        let result = match stored {
            None => self.ports.items.append(item).await.map(|_| ()),
            Some(stored) => {
                Self::same_session(token, &stored.value.session_id, "stored item")?;
                if let Some(delivered) = message_delivery(&stored.value, &item) {
                    // The one change a settled item accepts: a `message`
                    // item is marked delivered (WP11). Only `delivered_at`
                    // is taken from the runtime's copy.
                    self.ports
                        .items
                        .update(delivered, stored.revision)
                        .await
                        .map(|_| ())
                } else if stored.value.status.is_settled()
                    || status_rank(item.status) < status_rank(stored.value.status)
                {
                    // Settled items are final and an older state never
                    // replaces a newer one: idempotent no-op.
                    Ok(())
                } else if item.status == ItemStatus::InProgress
                    && stored.value.status == ItemStatus::InProgress
                    && let Some(text) = item.payload.streaming_text()
                {
                    self.ports
                        .items
                        .update_streaming_snapshot(&item.id, text.snapshot())
                        .await
                        .map(|_| ())
                } else {
                    self.ports
                        .items
                        .update(item, stored.revision)
                        .await
                        .map(|_| ())
                }
            }
        };
        match result {
            Ok(()) => {
                self.router.note_item_view(stream_view);
                Ok(())
            }
            Err(e) => Err(self.reclassify(token, e).await),
        }
    }

    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()> {
        self.authorize(token).await?;
        Self::same_session(token, &invocation.session_id, "provider invocation")?;
        let result = match expected_status {
            None => {
                // A redelivered create (lost reply) is a no-op when the stored
                // record is the same attempt and is not behind the one sent.
                let id = invocation.id;
                match self
                    .ports
                    .provider_invocations
                    .create(invocation.clone())
                    .await
                {
                    Err(PortError::AlreadyExists { .. }) => {
                        match self.ports.provider_invocations.get(&id).await {
                            Ok(stored) if stored == invocation || stored.status.is_terminal() => {
                                Ok(())
                            }
                            _ => Err(PortError::already_exists("provider_invocation", id)),
                        }
                    }
                    other => other,
                }
            }
            Some(expected) => {
                self.ports
                    .provider_invocations
                    .update(invocation, expected)
                    .await
            }
        };
        match result {
            Ok(()) => Ok(()),
            Err(e) => Err(self.reclassify(token, e).await),
        }
    }

    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        self.authorize(token).await?;
        Self::same_session(token, &tool.session_id, "tool execution")?;
        let id = tool.id;
        let ended = tool.status.is_terminal();
        let result = match expected_status {
            None => match self.ports.tool_executions.create(tool).await {
                Err(PortError::AlreadyExists { .. }) => {
                    // Re-delivery of a create: fine unless the stored record
                    // is not terminal (then the caller raced itself).
                    let stored = self.ports.tool_executions.get(&id).await?;
                    if stored.status.is_terminal() {
                        Ok(())
                    } else {
                        Err(PortError::already_exists("tool_execution", id))
                    }
                }
                other => other,
            },
            Some(expected) => {
                let stored = self.ports.tool_executions.get(&id).await?;
                if stored.status.is_terminal() {
                    // Terminal records are authoritative and never replaced.
                    Ok(())
                } else {
                    self.ports.tool_executions.update(tool, expected).await
                }
            }
        };
        match result {
            Ok(()) => {
                if ended {
                    self.router
                        .forget(token.session_id, StreamKey::ToolExecution(id));
                }
                Ok(())
            }
            Err(e) => Err(self.reclassify(token, e).await),
        }
    }

    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()> {
        self.authorize(token).await?;
        Self::same_session(token, &process.session_id, "process")?;
        if process.runtime_id != token.runtime_id {
            return Err(fenced(format!(
                "process belongs to runtime {}, token is for {}",
                process.runtime_id, token.runtime_id
            )));
        }
        let ended = process.status.is_terminal().then_some(process.id);
        let result = match expected_status {
            None => self.ports.processes.create(process).await,
            Some(expected) => self.ports.processes.update(process, expected).await,
        };
        match result {
            Ok(()) => {
                if let Some(id) = ended {
                    self.router.forget(token.session_id, StreamKey::Process(id));
                }
                Ok(())
            }
            Err(e) => Err(self.reclassify(token, e).await),
        }
    }

    async fn save_checkpoint(
        &self,
        token: &FencingToken,
        mut checkpoint: Checkpoint,
    ) -> PortResult<()> {
        let auth = self.authorize(token).await?;
        Self::same_session(token, &checkpoint.session_id, "checkpoint")?;
        checkpoint.runtime_id = Some(token.runtime_id);
        checkpoint.generation = Some(token.generation);
        let payload = checkpoint.payload().map_err(PortError::from)?;
        let id = checkpoint.id;
        if let Err(e) = self.ports.checkpoints.put(checkpoint).await {
            return Err(self.reclassify(token, e).await);
        }
        // Point the runtime at its newest checkpoint (fenced by generation).
        let mut runtime = auth.runtime;
        runtime.set_checkpoint(id);
        let generation = runtime.generation;
        if let Err(e) = self.ports.runtimes.update(runtime, generation).await {
            return Err(self.reclassify(token, e).await);
        }
        let event = self.event_for(
            token,
            payload_turn(&payload),
            EventPayload::CheckpointCreated(CheckpointCreatedPayload {
                checkpoint_id: id,
                event_sequence: payload.event_sequence,
                content_hash: payload.content_hash.clone(),
                execution_id: payload.execution_id,
            }),
        )?;
        match self
            .ports
            .events
            .append(
                &token.session_id,
                vec![event],
                AppendOptions::fenced(*token),
            )
            .await
        {
            Ok(_) => Ok(()),
            Err(e) => Err(self.reclassify(token, e).await),
        }
    }

    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        Self::same_session(token, &request.session_id, "approval request")?;
        if request.runtime_id != token.runtime_id {
            return Err(fenced(format!(
                "approval is requested for runtime {}, token is for {}",
                request.runtime_id, token.runtime_id
            )));
        }
        self.retry(token, || self.request_approval_once(token, &request))
            .await
    }

    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest> {
        self.authorize(token).await?;
        let approval = self.ports.approvals.get(id).await?;
        Self::same_session(token, &approval.session_id, "approval")?;
        Ok(approval)
    }

    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()> {
        let result = self
            .retry(token, || self.finish_turn_once(token, turn, &outcome))
            .await;
        if result.is_ok() {
            // The turn is over: so is every stream it produced.
            self.router.forget_streams_of(token.session_id);
        }
        result
    }

    async fn release(&self, token: &FencingToken) -> PortResult<()> {
        let now = self.events.now();
        // Whatever the outcome, this token vouches for nothing any more.
        self.router.note_fenced(token);
        match self.ports.leases.release(token, now).await {
            Ok(()) => {
                self.router.forget_session(token.session_id);
                Ok(())
            }
            Err(PortError::Conflict {
                expected, actual, ..
            }) => Err(fenced(format!("{expected}; {actual}"))),
            Err(PortError::NotFound { .. }) => Err(fenced("no execution lease")),
            Err(other) => Err(other),
        }
    }

    async fn record_instruction_activations(
        &self,
        token: &FencingToken,
        activations: Vec<InstructionActivation>,
        events: Vec<NewEvent>,
    ) -> PortResult<Vec<Event>> {
        let Some(repo) = &self.activations else {
            return Err(PortError::Unsupported(
                "this gateway does not record instruction activations".to_owned(),
            ));
        };
        for a in &activations {
            Self::same_session(token, &a.session_id, "instruction activation")?;
        }
        // The fence is checked before the first row is written; the events
        // that follow are fenced again by `publish_events`.
        self.authorize(token).await?;
        for a in &activations {
            repo.record_activation(a).await?;
        }
        if events.is_empty() {
            return Ok(Vec::new());
        }
        self.publish_events(token, events, AppendOptions::fenced(*token))
            .await
    }
}

fn payload_turn(payload: &craft_domain::entities::CheckpointPayload) -> Option<TurnId> {
    payload.transcript_position.last_turn_id
}

/// Lifecycle rank of an item status: a write never moves an item backwards.
fn status_rank(status: ItemStatus) -> u8 {
    match status {
        ItemStatus::Created => 0,
        ItemStatus::InProgress => 1,
        ItemStatus::Completed
        | ItemStatus::Failed
        | ItemStatus::Cancelled
        | ItemStatus::Interrupted => 2,
        ItemStatus::Redacted => 3,
    }
}

/// Turn every non-fence conflict into a non-`Conflict` error.
///
/// Contract with the agent loop: a `PortError::Conflict` from **any** gateway
/// method means "fenced" (stop and go quiet). Ordinary races (stale
/// revision/status, failed state transition, head mismatch) therefore never
/// surface as `Conflict`; they become `Constraint` (re-read and decide again).
/// `AlreadyExists` (e.g. an item ordinal collision) is passed through.
fn demote(e: PortError) -> PortError {
    match e {
        PortError::Conflict { entity, .. } if entity == super::fenced::FENCED_ENTITY => e,
        PortError::Conflict {
            entity,
            expected,
            actual,
        } => PortError::Constraint(format!(
            "{entity} state conflict: expected {expected}, found {actual}"
        )),
        other => other,
    }
}

/// [`WorkerGateway`] over `Arc<dyn Port>` repositories. Works unchanged on the
/// in-memory store and (later) SQLite.
///
/// Error contract: `PortError::Conflict` means **fenced** and nothing else (see
/// [`is_fenced`](super::is_fenced)); transient store failures are
/// `Unavailable`; an ordinal collision is `AlreadyExists`.
#[derive(Clone)]
pub struct StoreGateway {
    core: GatewayCore,
}

impl fmt::Debug for StoreGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoreGateway")
            .field("config", &self.core.config)
            .finish_non_exhaustive()
    }
}

impl StoreGateway {
    /// New gateway.
    #[must_use]
    pub fn new(ports: Ports, events: EventFactory, config: GatewayConfig) -> Self {
        Self {
            core: GatewayCore::new(ports, events, config),
        }
    }

    /// Record heartbeat telemetry to `sink`.
    #[must_use]
    pub fn with_telemetry(mut self, sink: Arc<dyn TelemetrySink>) -> Self {
        self.core = self.core.with_telemetry(sink);
        self
    }

    /// Record on-demand instruction activations (migration 0022) in `repo`.
    /// Without it, `record_instruction_activations` answers `unsupported`.
    #[must_use]
    pub fn with_instruction_activations(
        mut self,
        repo: Arc<dyn InstructionActivationRepo>,
    ) -> Self {
        self.core = self.core.with_instruction_activations(repo);
        self
    }

    /// Deliver ephemeral stream events (`item.delta`, `tool.execution.output`,
    /// `process.output`, `agent.progress`) to `sink` instead of dropping them.
    ///
    /// A daemon passes its subscription hub here, which implements
    /// [`EphemeralSink`]. Without a sink the gateway still keeps those events
    /// out of the event store; it counts them in
    /// [`ephemeral_stats`](Self::ephemeral_stats) (`no_sink`).
    ///
    /// Call it while building the gateway: stream state tracked so far is
    /// discarded.
    #[must_use]
    pub fn with_ephemeral_sink(mut self, sink: Arc<dyn EphemeralSink>) -> Self {
        self.core = self.core.with_ephemeral_sink(sink);
        self
    }

    /// Tune the ephemeral path (fence cache lifetime, tracked streams).
    #[must_use]
    pub fn with_ephemeral_routing(mut self, routing: EphemeralRouting) -> Self {
        self.core = self.core.with_ephemeral_routing(routing);
        self
    }

    /// The configuration in force.
    #[must_use]
    pub fn config(&self) -> GatewayConfig {
        self.core.config()
    }

    /// Counters of the ephemeral path (routed and dropped stream events).
    #[must_use]
    pub fn ephemeral_stats(&self) -> EphemeralRouteStats {
        self.core.router.stats()
    }
}

#[async_trait]
impl WorkerGateway for StoreGateway {
    async fn heartbeat(
        &self,
        token: &FencingToken,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<ExecutionLease> {
        self.core
            .heartbeat(token, usage, current_operation)
            .await
            .map_err(demote)
    }

    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext> {
        self.core.load_resume_context(token).await.map_err(demote)
    }

    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        self.core
            .publish_events(token, events, options)
            .await
            .map_err(demote)
    }

    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()> {
        self.core.put_item(token, item).await.map_err(demote)
    }

    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()> {
        self.core
            .put_provider_invocation(token, invocation, expected_status)
            .await
            .map_err(demote)
    }

    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        self.core
            .put_tool_execution(token, tool, expected_status)
            .await
            .map_err(demote)
    }

    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()> {
        self.core
            .put_process(token, process, expected_status)
            .await
            .map_err(demote)
    }

    async fn save_checkpoint(
        &self,
        token: &FencingToken,
        checkpoint: Checkpoint,
    ) -> PortResult<()> {
        self.core
            .save_checkpoint(token, checkpoint)
            .await
            .map_err(demote)
    }

    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        self.core
            .request_approval(token, request)
            .await
            .map_err(demote)
    }

    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest> {
        self.core.get_approval(token, id).await.map_err(demote)
    }

    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()> {
        self.core
            .finish_turn(token, turn, outcome)
            .await
            .map_err(demote)
    }

    async fn release(&self, token: &FencingToken) -> PortResult<()> {
        self.core.release(token).await.map_err(demote)
    }

    async fn record_instruction_activations(
        &self,
        token: &FencingToken,
        activations: Vec<InstructionActivation>,
        events: Vec<NewEvent>,
    ) -> PortResult<Vec<Event>> {
        self.core
            .record_instruction_activations(token, activations, events)
            .await
            .map_err(demote)
    }
}
