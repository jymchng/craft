//! [`EventStore`], [`OutboxStore`] and [`UnitOfWork`] for [`MemoryStore`].

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::RetentionPeriod;
use craft_domain::events::{Event, EventKind, NewEvent};
use craft_domain::ids::{EventId, SessionId, TurnId};
use craft_domain::sequence::Sequence;

use super::MemoryStore;
use super::state::{Rec, State};
use crate::ports::{
    AppendOptions, ArchiveReceipt, CommitReceipt, EventFilter, EventStore, OutboxEntry, OutboxId,
    OutboxStore, PortError, PortResult, Precondition, Revision, UnitOfWork, WriteBatch, WriteOp,
};

#[async_trait]
impl EventStore for MemoryStore {
    async fn append(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        let now = self.now();
        self.lock().append(session, events, &options, now)
    }

    async fn read_range(
        &self,
        session: &SessionId,
        after: Option<Sequence>,
        through: Option<Sequence>,
        limit: u32,
        filter: &EventFilter,
    ) -> PortResult<Vec<Event>> {
        let st = self.lock();
        st.check_cursor(session, after)?;
        Ok(read_filtered(&st, session, after, through, limit, filter))
    }

    async fn read_by_turn(
        &self,
        session: &SessionId,
        turn: TurnId,
        after: Option<Sequence>,
        limit: u32,
    ) -> PortResult<Vec<Event>> {
        let st = self.lock();
        st.check_cursor(session, after)?;
        let filter = EventFilter {
            turn_id: Some(turn),
            ..EventFilter::default()
        };
        Ok(read_filtered(&st, session, after, None, limit, &filter))
    }

    async fn read_by_type(
        &self,
        session: &SessionId,
        types: &[EventKind],
        after: Option<Sequence>,
        limit: u32,
    ) -> PortResult<Vec<Event>> {
        let st = self.lock();
        st.check_cursor(session, after)?;
        let filter = EventFilter {
            types: types.to_vec(),
            ..EventFilter::default()
        };
        Ok(read_filtered(&st, session, after, None, limit, &filter))
    }

    async fn get(&self, session: &SessionId, sequence: Sequence) -> PortResult<Option<Event>> {
        let st = self.lock();
        Ok(st
            .logs
            .get(session)
            .and_then(|l| l.index_of(sequence).map(|i| l.hot[i].clone())))
    }

    async fn get_by_id(&self, event_id: &EventId) -> PortResult<Option<Event>> {
        let st = self.lock();
        Ok(st.event_ids.get(event_id).and_then(|(sid, seq)| {
            let log = st.logs.get(sid)?;
            log.index_of(*seq).map(|i| log.hot[i].clone())
        }))
    }

    async fn last_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        Ok(self.lock().logs.get(session).and_then(|l| l.head))
    }

    async fn earliest_available_sequence(
        &self,
        session: &SessionId,
    ) -> PortResult<Option<Sequence>> {
        Ok(self
            .lock()
            .logs
            .get(session)
            .and_then(super::state::SessionLog::earliest))
    }

    async fn count(&self, session: &SessionId, filter: &EventFilter) -> PortResult<u64> {
        let st = self.lock();
        let n = st
            .logs
            .get(session)
            .map_or(0, |l| l.hot.iter().filter(|e| filter.matches(e)).count());
        Ok(u64::try_from(n).unwrap_or(u64::MAX))
    }

    async fn archive_range(
        &self,
        session: &SessionId,
        through: Sequence,
    ) -> PortResult<ArchiveReceipt> {
        let mut st = self.lock();
        archive_through(&mut st, session, through)
    }

    async fn sweep_retention(
        &self,
        session: &SessionId,
        period: RetentionPeriod,
        now: DateTime<Utc>,
    ) -> PortResult<ArchiveReceipt> {
        let mut st = self.lock();
        let through = st.logs.get(session).and_then(|l| {
            l.hot
                .iter()
                .take_while(|e| period.is_expired(e.recorded_at, now))
                .last()
                .map(|e| e.sequence)
        });
        match through {
            Some(t) => archive_through(&mut st, session, t),
            None => Ok(ArchiveReceipt {
                archived: 0,
                earliest_available: st
                    .logs
                    .get(session)
                    .and_then(super::state::SessionLog::earliest),
            }),
        }
    }
}

fn read_filtered(
    st: &State,
    session: &SessionId,
    after: Option<Sequence>,
    through: Option<Sequence>,
    limit: u32,
    filter: &EventFilter,
) -> Vec<Event> {
    let Some(log) = st.logs.get(session) else {
        return Vec::new();
    };
    let start = after.map_or(Sequence::FIRST, Sequence::next);
    let Some(first) = log.hot.first().map(|e| e.sequence) else {
        return Vec::new();
    };
    let from = start.max(first);
    let skip = usize::try_from(from.get() - first.get()).unwrap_or(usize::MAX);
    let limit = limit.clamp(1, crate::ports::MAX_PAGE_LIMIT) as usize;
    log.hot
        .iter()
        .skip(skip)
        .take_while(|e| through.is_none_or(|t| e.sequence <= t))
        .filter(|e| filter.matches(e))
        .take(limit)
        .cloned()
        .collect()
}

fn archive_through(
    st: &mut State,
    session: &SessionId,
    through: Sequence,
) -> PortResult<ArchiveReceipt> {
    let Some(log) = st.logs.get_mut(session) else {
        return Err(PortError::not_found("event_log", session));
    };
    let head = log
        .head
        .ok_or_else(|| PortError::not_found("event_log", session))?;
    if through > head {
        return Err(PortError::Constraint(format!(
            "cannot archive through {through}: head is {head}"
        )));
    }
    let n = log.hot.iter().take_while(|e| e.sequence <= through).count();
    let moved: Vec<Event> = log.hot.drain(..n).collect();
    let count = u64::try_from(moved.len()).unwrap_or(u64::MAX);
    if let Some(last) = moved.last() {
        log.archived_through = Some(
            log.archived_through
                .map_or(last.sequence, |a| a.max(last.sequence)),
        );
    }
    log.archived.extend(moved);
    Ok(ArchiveReceipt {
        archived: count,
        earliest_available: log.earliest(),
    })
}

#[async_trait]
impl OutboxStore for MemoryStore {
    async fn fetch_undelivered(&self, limit: u32) -> PortResult<Vec<OutboxEntry>> {
        let st = self.lock();
        let limit = limit.clamp(1, crate::ports::MAX_PAGE_LIMIT) as usize;
        Ok(st
            .outbox
            .iter()
            .take(limit)
            .map(|(id, row)| OutboxEntry {
                id: OutboxId(*id),
                event: row.event.clone(),
                attempts: row.attempts,
            })
            .collect())
    }

    async fn mark_delivered(&self, ids: &[OutboxId]) -> PortResult<u64> {
        let mut st = self.lock();
        let n = ids
            .iter()
            .filter(|id| st.outbox.remove(&id.0).is_some())
            .count();
        Ok(u64::try_from(n).unwrap_or(u64::MAX))
    }

    async fn record_attempt(&self, id: OutboxId) -> PortResult<()> {
        let mut st = self.lock();
        if let Some(row) = st.outbox.get_mut(&id.0) {
            row.attempts = row.attempts.saturating_add(1);
        }
        Ok(())
    }

    async fn pending_count(&self) -> PortResult<u64> {
        Ok(u64::try_from(self.lock().outbox.len()).unwrap_or(u64::MAX))
    }
}

#[async_trait]
impl UnitOfWork for MemoryStore {
    async fn commit(&self, batch: WriteBatch) -> PortResult<CommitReceipt> {
        let now = self.now();
        let mut guard = self.lock();
        // Apply to a clone; swap in only if every operation succeeds.
        let mut work = guard.clone();
        let mut receipt = CommitReceipt::default();
        for op in batch.into_ops() {
            work.apply_op(op, now, &mut receipt)?;
        }
        *guard = work;
        Ok(receipt)
    }
}

fn check_precondition(
    entity: &'static str,
    id: impl ToString,
    stored: Option<Revision>,
    precondition: Precondition,
) -> PortResult<()> {
    match (precondition, stored) {
        (Precondition::None, _) => Ok(()),
        (Precondition::MustNotExist, None) => Ok(()),
        (Precondition::MustNotExist, Some(_)) => Err(PortError::already_exists(entity, id)),
        (Precondition::Revision(_), None) => Err(PortError::not_found(entity, id)),
        (Precondition::Revision(want), Some(have)) if want == have => Ok(()),
        (Precondition::Revision(want), Some(have)) => Err(PortError::conflict(entity, want, have)),
    }
}

impl State {
    /// Apply one unit-of-work operation to this (cloned) state.
    fn apply_op(
        &mut self,
        op: WriteOp,
        now: DateTime<Utc>,
        receipt: &mut CommitReceipt,
    ) -> PortResult<()> {
        match op {
            WriteOp::Session {
                session,
                precondition,
            } => {
                let mut session = *session;
                let stored = self.sessions.get(&session.id).map(|r| r.revision);
                check_precondition("session", session.id, stored, precondition)?;
                session.last_event_sequence = self
                    .sessions
                    .get(&session.id)
                    .map(|r| r.value.last_event_sequence)
                    .unwrap_or_else(|| self.logs.get(&session.id).and_then(|l| l.head));
                let revision = stored.map_or(Revision::INITIAL, Revision::next);
                receipt.session_revisions.insert(session.id, revision);
                self.sessions.insert(
                    session.id,
                    Rec {
                        revision,
                        value: session,
                    },
                );
            }
            WriteOp::Turn { turn, precondition } => {
                let turn = *turn;
                self.session(&turn.session_id)?;
                let stored = self.turns.get(&turn.id).map(|r| r.revision);
                check_precondition("turn", turn.id, stored, precondition)?;
                if self.turns.values().any(|t| {
                    t.value.id != turn.id
                        && t.value.session_id == turn.session_id
                        && t.value.ordinal == turn.ordinal
                }) {
                    return Err(PortError::already_exists(
                        "turn",
                        format!("{} ordinal {}", turn.session_id, turn.ordinal),
                    ));
                }
                let revision = stored.map_or(Revision::INITIAL, Revision::next);
                receipt.turn_revisions.insert(turn.id, revision);
                self.turns.insert(
                    turn.id,
                    Rec {
                        revision,
                        value: turn,
                    },
                );
            }
            WriteOp::Item(item) => {
                self.put_item(*item)?;
            }
            WriteOp::ToolExecution(tool) => {
                let tool = *tool;
                if let Some(old) = self.tool_executions.get(&tool.id)
                    && old.status.is_terminal()
                    && old.status != tool.status
                {
                    return Err(PortError::conflict(
                        "tool_execution",
                        format!("non-terminal (was {})", old.status),
                        old.status,
                    ));
                }
                self.tool_executions.insert(tool.id, tool);
            }
            WriteOp::Execution(execution) => {
                let execution = *execution;
                let revision = self
                    .executions
                    .get(&execution.id)
                    .map_or(Revision::INITIAL, |r| r.revision.next());
                receipt.execution_revisions.insert(execution.id, revision);
                self.executions.insert(
                    execution.id,
                    Rec {
                        revision,
                        value: execution,
                    },
                );
            }
            WriteOp::ProviderInvocation(inv) => {
                let inv = *inv;
                self.provider_invocations.insert(inv.id, inv);
            }
            WriteOp::Approval {
                approval,
                expected_status,
            } => {
                let approval = *approval;
                let stored = self.approvals.get(&approval.id);
                if let (Some(want), Some(rec)) = (expected_status, stored)
                    && rec.value.status != want
                {
                    return Err(PortError::conflict(
                        "approval",
                        want.as_str(),
                        rec.value.status.as_str(),
                    ));
                }
                if let (Some(want), None) = (expected_status, stored) {
                    return Err(PortError::not_found(
                        "approval",
                        format!("{} ({want})", approval.id),
                    ));
                }
                let revision = stored.map_or(Revision::INITIAL, |r| r.revision.next());
                receipt.approval_revisions.insert(approval.id, revision);
                self.approvals.insert(
                    approval.id,
                    Rec {
                        revision,
                        value: approval,
                    },
                );
            }
            WriteOp::Runtime {
                runtime,
                expected_generation,
            } => {
                let runtime = *runtime;
                if let (Some(want), Some(stored)) =
                    (expected_generation, self.runtimes.get(&runtime.id))
                {
                    want.ensure_current(stored.generation)
                        .map_err(super::state::conflict_from)?;
                }
                self.runtimes.insert(runtime.id, runtime);
            }
            WriteOp::AppendEvents {
                session_id,
                events,
                options,
            } => {
                let appended = self.append(&session_id, events, &options, now)?;
                receipt.events.extend(appended);
            }
        }
        Ok(())
    }

    /// Insert or replace an item, keeping `(session, ordinal)` unique.
    pub(super) fn put_item(&mut self, item: craft_domain::entities::Item) -> PortResult<Revision> {
        if self.items.values().any(|i| {
            i.value.id != item.id
                && i.value.session_id == item.session_id
                && i.value.ordinal == item.ordinal
        }) {
            return Err(PortError::already_exists(
                "item",
                format!("{} ordinal {}", item.session_id, item.ordinal),
            ));
        }
        let revision = self
            .items
            .get(&item.id)
            .map_or(Revision::INITIAL, |r| r.revision.next());
        self.items.insert(
            item.id,
            Rec {
                revision,
                value: item,
            },
        );
        Ok(revision)
    }
}
