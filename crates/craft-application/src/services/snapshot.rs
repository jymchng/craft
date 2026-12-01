//! Consistent session snapshots (PRD 01 §8.6).
//!
//! A snapshot is derived state plus the event position it is valid at: a
//! client that applies it and subscribes `after` [`SessionSnapshotView::resume_after`]
//! misses nothing and applies nothing twice. It never replaces the log.
//!
//! Consistency without a read transaction: the builder reads the head `H1`,
//! gathers the records, then re-reads the session record and the head `H2`.
//! Only when `H1 == H2 == session.last_event_sequence` does it return;
//! otherwise it retries (bounded) because an event committed in between could
//! make the records newer than the stamped position.

use craft_domain::entities::{Item, SESSION_SNAPSHOT_SCHEMA_VERSION, SessionSnapshot, Turn};
use craft_domain::ids::SessionId;
use craft_domain::sequence::Sequence;

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use crate::ports::{PageRequest, TranscriptAnchor, TranscriptFilter};

/// Most recent items included in a snapshot.
pub const SNAPSHOT_ITEM_WINDOW: u32 = 200;
/// Most recent turns included in a snapshot.
pub const SNAPSHOT_TURN_WINDOW: usize = 100;
/// Attempts to obtain a stable watermark.
const MAX_ATTEMPTS: u32 = 5;

/// A snapshot and how to resume from it.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionSnapshotView {
    /// The derived state, valid at `snapshot.last_event_sequence`.
    pub snapshot: SessionSnapshot,
    /// Subscribe `after` this sequence to continue (`None`: from the start).
    pub resume_after: Option<Sequence>,
    /// Oldest sequence still readable from the store.
    pub earliest_available: Option<Sequence>,
}

/// Build a snapshot of `session` at a stable high-watermark.
pub async fn build_snapshot(
    ctx: &ServiceContext,
    session: &SessionId,
) -> ServiceResult<SessionSnapshotView> {
    for _ in 0..MAX_ATTEMPTS {
        let h1 = ctx.ports.events.last_sequence(session).await?;
        let session_rec = ctx.ports.sessions.get(session).await?.value;

        let turns = recent_turns(ctx, session).await?;
        let items = recent_items(ctx, session).await?;
        let runtime = ctx.ports.runtimes.current_for_session(session).await?;
        let pending_approvals = ctx.ports.approvals.list_pending(session).await?;
        let active_agents = ctx.ports.delegations.list_active_by_parent(session).await?;
        let active_processes = ctx.ports.processes.list_active(session).await?;

        let h2 = ctx.ports.events.last_sequence(session).await?;
        let after = ctx.ports.sessions.get(session).await?.value;
        if h1 != h2 || after.last_event_sequence != h2 || session_rec.last_event_sequence != h2 {
            tokio::task::yield_now().await;
            continue;
        }
        let snapshot = SessionSnapshot {
            schema_version: SESSION_SNAPSHOT_SCHEMA_VERSION,
            last_event_sequence: after.last_event_sequence,
            session: after,
            turns,
            items,
            runtime,
            pending_approvals,
            active_agents,
            active_processes,
            taken_at: ctx.now(),
        };
        snapshot.validate().map_err(ServiceError::internal)?;
        let earliest_available = ctx
            .ports
            .events
            .earliest_available_sequence(session)
            .await?;
        return Ok(SessionSnapshotView {
            resume_after: snapshot.last_event_sequence,
            snapshot,
            earliest_available,
        });
    }
    Err(
        ServiceError::conflict("could not take a snapshot at a stable event position")
            .marked_race(),
    )
}

async fn recent_turns(ctx: &ServiceContext, session: &SessionId) -> ServiceResult<Vec<Turn>> {
    let mut all: Vec<Turn> = Vec::new();
    let mut page = PageRequest::first(crate::ports::MAX_PAGE_LIMIT);
    loop {
        let p = ctx.ports.turns.list_by_session(session, &page).await?;
        all.extend(p.items.into_iter().map(|t| t.value));
        match p.next_cursor {
            Some(c) => page = PageRequest::after(c, crate::ports::MAX_PAGE_LIMIT),
            None => break,
        }
    }
    if all.len() > SNAPSHOT_TURN_WINDOW {
        all.drain(..all.len() - SNAPSHOT_TURN_WINDOW);
    }
    Ok(all)
}

async fn recent_items(ctx: &ServiceContext, session: &SessionId) -> ServiceResult<Vec<Item>> {
    let page = ctx
        .ports
        .transcript
        .page(
            session,
            TranscriptAnchor::Latest,
            SNAPSHOT_ITEM_WINDOW,
            &TranscriptFilter::default(),
        )
        .await?;
    Ok(page.items)
}
