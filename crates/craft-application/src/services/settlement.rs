//! [`SettlementReactor`]: durable follow-ups of turns and sessions that end.
//!
//! Some consequences of a turn ending belong to the **control plane**, not to
//! the worker that ran it:
//!
//! | Event | Follow-up |
//! |---|---|
//! | a child's `turn.completed` / `turn.failed` / `turn.cancelled` | settle its delegation, notify (and maybe wake) the parent ([`OrchestrationService::report_child`]) |
//! | any session's turn ends | wake the parent for `await_in_turn` results the turn did not consume; cancel the children of a cancelled turn ([`OrchestrationService::parent_turn_ended`]) |
//! | `turn.completed` | start a follow-up turn for steering input that arrived too late ([`TurnService::follow_up_steers`]) |
//! | `session.status.changed` to `cancelled` | settle the child's delegation; cancel the session's own children (cascade) |
//! | a turn ends with nothing queued, or the session is cancelled | fire its `notify_when_idle` subscriptions ([`MessagingService::session_settled`]) |
//!
//! # Delivery guarantee
//!
//! The reactor is fed by the [`OutboxRelay`](super::relay::OutboxRelay)
//! through [`ReactingSink`]: the hub gets the batch first (live clients are
//! never delayed by a follow-up), then the reactor. A batch is marked
//! delivered only after both accepted it, so a daemon crash in between makes
//! the relay deliver the batch again after the restart. Every follow-up is
//! idempotent (delegation compare-and-set, event and turn idempotency keys),
//! which turns at-least-once delivery into an exactly-once effect.
//!
//! A follow-up that fails *transiently* (store unavailable, lost race) fails
//! the batch so the relay retries it. A *permanent* failure (for example a
//! delegation in an unexpected state) is logged and skipped: blocking the
//! outbox would stop every live client, and
//! [`OrchestrationService::reconcile_active_delegations`] (run at startup)
//! settles whatever is still active.

use std::sync::Arc;

use async_trait::async_trait;
use craft_domain::events::{Event, EventPayload};
use craft_domain::state::{SessionStatus, TurnStatus};

use super::error::{ErrorKind, ServiceError, ServiceResult};
use super::hub::SubscriptionHub;
use super::messaging::MessagingService;
use super::orchestration::OrchestrationService;
use super::relay::{RelaySink, RelaySinkError};
use super::turn::TurnService;
use crate::ports::EphemeralSink;

/// Applies the follow-ups of terminal turn / session events (module docs).
#[derive(Debug, Clone)]
pub struct SettlementReactor {
    orchestration: OrchestrationService,
    turns: TurnService,
    messaging: Option<MessagingService>,
}

/// One follow-up derived from an event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    TurnEnded {
        session: craft_domain::ids::SessionId,
        turn: craft_domain::ids::TurnId,
        status: TurnStatus,
    },
    SessionCancelled(craft_domain::ids::SessionId),
}

impl SettlementReactor {
    /// A reactor over the given services.
    #[must_use]
    pub fn new(orchestration: OrchestrationService, turns: TurnService) -> Self {
        Self {
            orchestration,
            turns,
            messaging: None,
        }
    }

    /// Also fire idle notices (`notify_when_idle`) when sessions settle.
    #[must_use]
    pub fn with_messaging(mut self, messaging: MessagingService) -> Self {
        self.messaging = Some(messaging);
        self
    }

    /// Apply the follow-ups of `events` (commit order). Transient failures
    /// are returned (retry the batch); permanent ones are logged.
    pub async fn react(&self, events: &[Event]) -> ServiceResult<()> {
        for event in events {
            let Some(trigger) = trigger_of(event) else {
                continue;
            };
            if let Err(e) = self.apply(trigger).await {
                if is_transient(&e) {
                    return Err(e);
                }
                tracing::warn!(
                    component = "application",
                    operation = "settlement.react",
                    session_id = %event.session_id(),
                    sequence = event.sequence.get(),
                    error = %e,
                    "a settlement follow-up failed permanently; skipped"
                );
            }
        }
        Ok(())
    }

    async fn apply(&self, trigger: Trigger) -> ServiceResult<()> {
        match trigger {
            Trigger::TurnEnded {
                session,
                turn,
                status,
            } => {
                self.orchestration.report_child(&session).await?;
                self.orchestration
                    .parent_turn_ended(&session, &turn, status)
                    .await?;
                if status == TurnStatus::Completed {
                    self.turns.follow_up_steers(&turn).await?;
                }
                if status != TurnStatus::Interrupted
                    && let Some(m) = &self.messaging
                {
                    m.session_settled(&session).await?;
                }
            }
            Trigger::SessionCancelled(session) => {
                self.orchestration.report_child(&session).await?;
                self.orchestration
                    .parent_session_cancelled(&session)
                    .await?;
                if let Some(m) = &self.messaging {
                    m.session_settled(&session).await?;
                }
            }
        }
        Ok(())
    }
}

fn trigger_of(event: &Event) -> Option<Trigger> {
    let status = match event.payload() {
        EventPayload::TurnCompleted(_) => TurnStatus::Completed,
        EventPayload::TurnFailed(_) => TurnStatus::Failed,
        EventPayload::TurnCancelled(_) => TurnStatus::Cancelled,
        EventPayload::TurnInterrupted(_) => TurnStatus::Interrupted,
        EventPayload::SessionStatusChanged(p) if p.to == SessionStatus::Cancelled => {
            return Some(Trigger::SessionCancelled(event.session_id()));
        }
        _ => return None,
    };
    Some(Trigger::TurnEnded {
        session: event.session_id(),
        turn: event.envelope.turn_id?,
        status,
    })
}

fn is_transient(e: &ServiceError) -> bool {
    e.is_race() || matches!(e.kind(), ErrorKind::Unavailable | ErrorKind::RateLimited)
}

/// The relay sink of a daemon: the hub first, then the reactor.
pub struct ReactingSink {
    hub: Arc<SubscriptionHub>,
    reactor: SettlementReactor,
}

impl std::fmt::Debug for ReactingSink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReactingSink").finish_non_exhaustive()
    }
}

impl ReactingSink {
    /// Deliver to `hub`, then apply `reactor`.
    #[must_use]
    pub fn new(hub: Arc<SubscriptionHub>, reactor: SettlementReactor) -> Self {
        Self { hub, reactor }
    }
}

impl ReactingSink {
    /// Offer `agent.progress` for the children's tool calls in `events` to
    /// the parents' live watchers (best effort; see
    /// [`OrchestrationService::progress_for`]).
    async fn progress(&self, events: &[Event]) {
        for event in events {
            match self.reactor.orchestration.progress_for(event).await {
                Ok(Some(update)) => {
                    if let Err(e) = self.hub.offer(update) {
                        tracing::debug!(component = "application", error = ?e, "agent.progress refused");
                    }
                }
                Ok(None) => {}
                Err(e) => tracing::debug!(
                    component = "application",
                    error = %e,
                    "agent.progress skipped"
                ),
            }
        }
    }
}

#[async_trait]
impl RelaySink for ReactingSink {
    async fn deliver(&self, events: &[Event]) -> Result<(), RelaySinkError> {
        self.hub.deliver(events).await?;
        self.progress(events).await;
        self.reactor
            .react(events)
            .await
            .map_err(|e| RelaySinkError(format!("settlement follow-up: {e}")))
    }
}
