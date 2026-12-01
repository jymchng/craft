//! [`EventService`]: authorized reads of the durable event log, snapshots and
//! subscriptions.
//!
//! Writers do **not** go through this service: every state change commits its
//! events in the same [`UnitOfWork`](crate::ports::UnitOfWork) batch as the
//! state, and the [`OutboxRelay`](super::relay::OutboxRelay) fans them out.
//! This service is the read side shared by every client:
//!
//! * [`read_range`](EventService::read_range): paged, filtered history with
//!   typed cursor errors (`cursor_invalid`, `cursor_expired`);
//! * [`snapshot`](EventService::snapshot): derived state at a consistent
//!   event position (what to fetch after `cursor_expired`);
//! * [`subscribe`](EventService::subscribe): replay-then-live (see
//!   [`hub`](super::hub)).

use std::sync::Arc;

use craft_domain::authz::Operation;
use craft_domain::events::{Event, resolve_cursor};
use craft_domain::ids::SessionId;
use craft_domain::sequence::Sequence;

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::hub::{SubscribeRequest, Subscription, SubscriptionHub};
use super::principal::Principal;
use super::snapshot::{SessionSnapshotView, build_snapshot};
use crate::ports::{EventFilter, MAX_PAGE_LIMIT};

/// One page of history.
#[derive(Debug, Clone, PartialEq)]
pub struct EventPage {
    /// Events in sequence order, all with `sequence <= head`.
    pub events: Vec<Event>,
    /// Pass as `after` to read the next page (equals `head` when exhausted).
    pub next_after: Option<Sequence>,
    /// Committed head when the page was read.
    pub head: Option<Sequence>,
    /// Whether more events exist beyond this page.
    pub has_more: bool,
}

/// Event read side.
#[derive(Debug, Clone)]
pub struct EventService {
    ctx: Arc<ServiceContext>,
    hub: Arc<SubscriptionHub>,
}

impl EventService {
    /// New service sharing `hub` with the relay.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>, hub: Arc<SubscriptionHub>) -> Self {
        Self { ctx, hub }
    }

    /// The hub live events are published into.
    #[must_use]
    pub fn hub(&self) -> &Arc<SubscriptionHub> {
        &self.hub
    }

    /// Committed head of `session`.
    pub async fn head(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<Option<Sequence>> {
        self.ctx
            .authorize_session(principal, session, Operation::Get)
            .await?;
        Ok(self.ctx.ports.events.last_sequence(session).await?)
    }

    /// Read up to `limit` events after `after` (exclusive), through the head
    /// observed at the start of the call.
    ///
    /// An `after` beyond the head is `cursor_invalid`; one below the retained
    /// history is `cursor_expired` (fetch a [`snapshot`](Self::snapshot) and
    /// resume from it). Events of types the caller filtered out are skipped,
    /// but the returned `next_after` still advances past them.
    pub async fn read_range(
        &self,
        principal: &Principal,
        session: &SessionId,
        after: Option<Sequence>,
        limit: u32,
        filter: &EventFilter,
    ) -> ServiceResult<EventPage> {
        let cmd = self.ctx.command(principal, "event.read_range");
        self.ctx
            .traced(&cmd, Some(*session), async {
                self.ctx
                    .authorize_session(principal, session, Operation::Get)
                    .await?;
                let head = self.ctx.ports.events.last_sequence(session).await?;
                let earliest = self
                    .ctx
                    .ports
                    .events
                    .earliest_available_sequence(session)
                    .await?;
                let resolution = resolve_cursor(after, earliest, head);
                if let Some(err) = ServiceError::from_cursor_resolution(after, resolution, head) {
                    return Err(err);
                }
                let limit = limit.clamp(1, MAX_PAGE_LIMIT);
                let Some(through) = head.filter(|h| after.is_none_or(|a| a < *h)) else {
                    return Ok(EventPage {
                        events: Vec::new(),
                        next_after: after,
                        head,
                        has_more: false,
                    });
                };
                let events = self
                    .ctx
                    .ports
                    .events
                    .read_range(session, after, Some(through), limit, filter)
                    .await?;
                let full = events.len() >= limit as usize;
                let (next_after, has_more) = match (full, events.last()) {
                    (true, Some(last)) => (Some(last.sequence), last.sequence < through),
                    _ => (Some(through), false),
                };
                Ok(EventPage {
                    events,
                    next_after,
                    head,
                    has_more,
                })
            })
            .await
    }

    /// Derived state at a consistent event position.
    pub async fn snapshot(
        &self,
        principal: &Principal,
        session: &SessionId,
    ) -> ServiceResult<SessionSnapshotView> {
        let cmd = self.ctx.command(principal, "event.snapshot");
        self.ctx
            .traced(&cmd, Some(*session), async {
                self.ctx
                    .authorize_session(principal, session, Operation::Get)
                    .await?;
                build_snapshot(&self.ctx, session).await
            })
            .await
    }

    /// Replay-then-live subscription (delegates to the hub).
    pub async fn subscribe(
        &self,
        principal: &Principal,
        req: SubscribeRequest,
    ) -> ServiceResult<Subscription> {
        self.hub.subscribe(principal, req).await
    }
}
