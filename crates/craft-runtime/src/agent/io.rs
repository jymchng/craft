//! [`TurnIo`]: the loop's only way to change durable state.
//!
//! Everything goes through the fenced [`WorkerGateway`]. The first
//! `PortError::Conflict` (a stale fencing token, ADR 0004) latches the `fenced`
//! flag: from then on **no call reaches the gateway any more**, so a
//! superseded worker goes quiet instead of racing its successor.

use std::sync::Arc;

use craft_application::ports::{AppendOptions, Clock, IdGenerator, PortError, WorkerGateway};
use craft_domain::entities::{Checkpoint, FencingToken, Item, ItemPayload, ProviderInvocation};
use craft_domain::events::payloads::EmptyPayload;
use craft_domain::events::{Event, EventKind, EventPayload, NewEvent};
use craft_domain::ids::{CausationId, CorrelationId, ExecutionId, SessionId, TurnId};
use craft_domain::sequence::{Ordinal, Sequence};
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use craft_domain::trace::{SpanId, TraceId};

use super::stop::{Flow, Stop};

/// Maximum times an item insert retries after an ordinal collision.
const MAX_ORDINAL_RETRIES: u32 = 16;

pub(crate) struct TurnIo {
    gateway: Arc<dyn WorkerGateway>,
    pub(crate) token: FencingToken,
    ids: Arc<dyn IdGenerator>,
    clock: Arc<dyn Clock>,
    pub(crate) session_id: SessionId,
    pub(crate) turn_id: TurnId,
    pub(crate) execution_id: ExecutionId,
    pub(crate) correlation_id: CorrelationId,
    pub(crate) causation_id: CausationId,
    pub(crate) trace_id: TraceId,
    pub(crate) span_id: SpanId,
    fenced: bool,
    pub(crate) last_sequence: Option<Sequence>,
    pub(crate) next_ordinal: Ordinal,
}

impl std::fmt::Debug for TurnIo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TurnIo")
            .field("session_id", &self.session_id)
            .field("turn_id", &self.turn_id)
            .field("fenced", &self.fenced)
            .finish_non_exhaustive()
    }
}

impl TurnIo {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        gateway: Arc<dyn WorkerGateway>,
        token: FencingToken,
        ids: Arc<dyn IdGenerator>,
        clock: Arc<dyn Clock>,
        turn_id: TurnId,
        execution_id: ExecutionId,
        last_sequence: Option<Sequence>,
        next_ordinal: Ordinal,
    ) -> Self {
        Self {
            gateway,
            session_id: token.session_id,
            token,
            correlation_id: ids.correlation_id(),
            causation_id: ids.causation_id(),
            trace_id: ids.trace_id(),
            span_id: ids.span_id(),
            ids,
            clock,
            turn_id,
            execution_id,
            fenced: false,
            last_sequence,
            next_ordinal,
        }
    }

    pub(crate) fn now(&self) -> chrono::DateTime<chrono::Utc> {
        self.clock.now()
    }

    /// Fails with [`Stop::Fenced`] once fenced.
    pub(crate) fn guard(&self) -> Flow<()> {
        if self.fenced {
            Err(Stop::Fenced)
        } else {
            Ok(())
        }
    }

    /// Map a port result, latching the fence on a conflict.
    pub(crate) fn check<T>(&mut self, result: Result<T, PortError>, what: &str) -> Flow<T> {
        result.map_err(|e| {
            let stop = Stop::from_port(&e, what);
            if stop == Stop::Fenced {
                self.fenced = true;
                tracing::warn!(what, "gateway rejected a write: this worker is fenced");
            }
            stop
        })
    }

    /// Build a fully stamped event for this turn.
    pub(crate) fn event(&self, payload: EventPayload) -> Flow<NewEvent> {
        let ev = NewEvent::new(
            self.session_id,
            payload,
            self.correlation_id,
            self.causation_id,
            self.now(),
        )
        .map_err(|e| Stop::failed("internal_error", format!("invalid event: {e}"), false))?
        .with_turn(self.turn_id)
        .with_runtime(self.token.runtime_id, self.token.generation)
        .with_execution(self.execution_id)
        .with_trace(self.trace_id, self.span_id);
        Ok(self.ids.stamp(ev))
    }

    /// An event of a type outside the domain catalog (carried through the
    /// store unchanged, as unknown event types are by design).
    pub(crate) fn custom_event(&self, name: &str, body: serde_json::Value) -> Flow<NewEvent> {
        let mut ev = self.event(EventPayload::TurnStarted(EmptyPayload {}))?;
        ev.event_type = EventKind::Unknown(name.to_owned());
        ev.payload = EventPayload::Unknown(body);
        Ok(ev)
    }

    /// Publish events built from typed payloads, in order.
    pub(crate) async fn publish(&mut self, payloads: Vec<EventPayload>) -> Flow<Vec<Event>> {
        let mut events = Vec::with_capacity(payloads.len());
        for p in payloads {
            events.push(self.event(p)?);
        }
        self.publish_events(events).await
    }

    /// Publish prebuilt events (used for event types outside the catalog).
    pub(crate) async fn publish_events(&mut self, events: Vec<NewEvent>) -> Flow<Vec<Event>> {
        self.guard()?;
        if events.is_empty() {
            return Ok(Vec::new());
        }
        let token = self.token;
        let r = self
            .gateway
            .publish_events(&token, events, AppendOptions::fenced(token))
            .await;
        let persisted = self.check(r, "publish events")?;
        if let Some(last) = persisted.iter().map(|e| e.sequence).max() {
            self.last_sequence = Some(self.last_sequence.map_or(last, |s| s.max(last)));
        }
        Ok(persisted)
    }

    /// Record on-demand instruction activations and their
    /// `instructions.loaded` events through the fenced gateway.
    pub(crate) async fn record_instruction_activations(
        &mut self,
        activations: Vec<craft_application::ports::InstructionActivation>,
        events: Vec<NewEvent>,
    ) -> Flow<()> {
        self.guard()?;
        let token = self.token;
        let r = self
            .gateway
            .record_instruction_activations(&token, activations, events)
            .await;
        let persisted = self.check(r, "record instruction activations")?;
        if let Some(last) = persisted.iter().map(|e| e.sequence).max() {
            self.last_sequence = Some(self.last_sequence.map_or(last, |s| s.max(last)));
        }
        Ok(())
    }

    /// Insert a new item. The caller built it with `self.next_ordinal`; a
    /// collision with a concurrent appender bumps the ordinal and retries.
    pub(crate) async fn insert_item(&mut self, mut item: Item) -> Flow<Item> {
        self.guard()?;
        let token = self.token;
        for _ in 0..MAX_ORDINAL_RETRIES {
            match self.gateway.put_item(&token, item.clone()).await {
                Ok(()) => {
                    self.next_ordinal = item.ordinal.next();
                    return Ok(item);
                }
                Err(PortError::AlreadyExists { .. }) => {
                    item.ordinal = item.ordinal.next();
                }
                Err(e) => return self.check(Err(e), "persist item"),
            }
        }
        Err(Stop::failed(
            "persistence_error",
            "could not allocate a transcript ordinal",
            true,
        ))
    }

    /// Replace an existing item (streaming snapshot, completion, interruption).
    pub(crate) async fn update_item(&mut self, item: &Item) -> Flow<()> {
        self.guard()?;
        let token = self.token;
        let r = self.gateway.put_item(&token, item.clone()).await;
        self.check(r, "update item")
    }

    /// Create a new item of `payload` in `status`, settled immediately when the
    /// status is settled.
    pub(crate) async fn insert_payload(
        &mut self,
        payload: ItemPayload,
        status: ItemStatus,
    ) -> Flow<Item> {
        let now = self.now();
        let mut item = Item::new(
            self.session_id,
            self.turn_id,
            self.next_ordinal,
            payload,
            now,
        )
        .with_execution(self.execution_id);
        item.status = status;
        if status.is_settled() {
            item.completed_at = Some(now);
        }
        self.insert_item(item).await
    }

    pub(crate) async fn put_invocation(
        &mut self,
        invocation: &ProviderInvocation,
        expected: Option<ProviderInvocationStatus>,
    ) -> Flow<()> {
        self.guard()?;
        let token = self.token;
        let r = self
            .gateway
            .put_provider_invocation(&token, invocation.clone(), expected)
            .await;
        self.check(r, "persist provider invocation")
    }

    pub(crate) async fn save_checkpoint(&mut self, checkpoint: Checkpoint) -> Flow<()> {
        self.guard()?;
        let token = self.token;
        let r = self.gateway.save_checkpoint(&token, checkpoint).await;
        self.check(r, "save checkpoint")
    }
}
