//! Per-turn and per-session write caps for **model** writes (the poisoning
//! bound of `docs/architecture/memory.md` §10).
//!
//! A write *reserves* a slot before it reaches the repository and the
//! [`Reservation`] gives the slot back when it is dropped without
//! [`commit`](Reservation::commit), so a failed or cancelled write never
//! counts. The counters are process-local: they bound what one runtime can do
//! in one daemon life, and a restart starts them again at zero (the durable
//! record of every write is the change feed). At most [`MAX_TRACKED`] turns
//! and sessions are tracked; the oldest are forgotten first.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::sync::{Arc, Mutex, PoisonError};

use craft_domain::entities::{MemoryActor, MemoryOrigin};
use craft_domain::ids::{SessionId, TurnId};
use craft_memory::MemoryLimits;

use crate::ports::MemoryServiceError;

/// Most turns and sessions tracked at once.
pub(crate) const MAX_TRACKED: usize = 4096;

#[derive(Debug)]
struct Counter<K> {
    counts: HashMap<K, u32>,
    order: VecDeque<K>,
}

impl<K> Default for Counter<K> {
    fn default() -> Self {
        Self {
            counts: HashMap::new(),
            order: VecDeque::new(),
        }
    }
}

impl<K: Copy + Eq + Hash> Counter<K> {
    fn get(&self, k: &K) -> u32 {
        self.counts.get(k).copied().unwrap_or(0)
    }

    fn add(&mut self, k: K) {
        if !self.counts.contains_key(&k) {
            if self.order.len() >= MAX_TRACKED
                && let Some(old) = self.order.pop_front()
            {
                self.counts.remove(&old);
            }
            self.order.push_back(k);
        }
        *self.counts.entry(k).or_insert(0) += 1;
    }

    fn sub(&mut self, k: &K) {
        if let Some(c) = self.counts.get_mut(k) {
            *c = c.saturating_sub(1);
        }
    }
}

#[derive(Debug, Default)]
struct RateState {
    sessions: Counter<SessionId>,
    turns: Counter<TurnId>,
}

/// The write counters of one service instance.
#[derive(Debug, Default)]
pub(crate) struct WriteRates {
    state: Mutex<RateState>,
}

impl WriteRates {
    /// Reserve one write for `origin`. Only model writes are counted; user
    /// and import writes get an empty reservation.
    pub(crate) fn reserve(
        self: &Arc<Self>,
        origin: &MemoryOrigin,
        limits: &MemoryLimits,
    ) -> Result<Reservation, MemoryServiceError> {
        if origin.actor != MemoryActor::Model {
            return Ok(Reservation::none());
        }
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(turn) = origin.turn_id
            && s.turns.get(&turn) >= limits.max_writes_per_turn
        {
            return Err(MemoryServiceError::LimitExceeded {
                what: "memory writes per turn".to_owned(),
                limit: u64::from(limits.max_writes_per_turn),
            });
        }
        if let Some(session) = origin.session_id
            && s.sessions.get(&session) >= limits.max_writes_per_session
        {
            return Err(MemoryServiceError::LimitExceeded {
                what: "memory writes per session".to_owned(),
                limit: u64::from(limits.max_writes_per_session),
            });
        }
        if let Some(turn) = origin.turn_id {
            s.turns.add(turn);
        }
        if let Some(session) = origin.session_id {
            s.sessions.add(session);
        }
        Ok(Reservation {
            rates: Some(Arc::clone(self)),
            session: origin.session_id,
            turn: origin.turn_id,
            committed: false,
        })
    }

    fn release(&self, session: Option<SessionId>, turn: Option<TurnId>) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(t) = turn {
            s.turns.sub(&t);
        }
        if let Some(sid) = session {
            s.sessions.sub(&sid);
        }
    }
}

/// One reserved write; released on drop unless committed.
#[derive(Debug)]
#[must_use = "a reservation is released when dropped; commit it after the write succeeded"]
pub(crate) struct Reservation {
    rates: Option<Arc<WriteRates>>,
    session: Option<SessionId>,
    turn: Option<TurnId>,
    committed: bool,
}

impl Reservation {
    const fn none() -> Self {
        Self {
            rates: None,
            session: None,
            turn: None,
            committed: true,
        }
    }

    /// The write succeeded: keep the slot.
    pub(crate) fn commit(mut self) {
        self.committed = true;
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        if !self.committed
            && let Some(rates) = &self.rates
        {
            rates.release(self.session, self.turn);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn model(session: SessionId, turn: TurnId) -> MemoryOrigin {
        let mut o = MemoryOrigin::new(MemoryActor::Model).in_session(session);
        o.turn_id = Some(turn);
        o
    }

    #[test]
    fn per_turn_and_per_session_caps() {
        let rates = Arc::new(WriteRates::default());
        let limits = MemoryLimits {
            max_writes_per_turn: 2,
            max_writes_per_session: 3,
            ..MemoryLimits::DEFAULT
        };
        let s = SessionId::new();
        let (t1, t2) = (TurnId::new(), TurnId::new());
        rates.reserve(&model(s, t1), &limits).unwrap().commit();
        rates.reserve(&model(s, t1), &limits).unwrap().commit();
        let e = rates.reserve(&model(s, t1), &limits).unwrap_err();
        assert!(matches!(
            e,
            MemoryServiceError::LimitExceeded { limit: 2, .. }
        ));
        rates.reserve(&model(s, t2), &limits).unwrap().commit();
        let e = rates.reserve(&model(s, t2), &limits).unwrap_err();
        assert!(matches!(
            e,
            MemoryServiceError::LimitExceeded { limit: 3, .. }
        ));
        // User writes are never counted.
        let user = MemoryOrigin::new(MemoryActor::User).in_session(s);
        rates.reserve(&user, &limits).unwrap().commit();
    }

    #[test]
    fn dropped_reservations_are_released() {
        let rates = Arc::new(WriteRates::default());
        let limits = MemoryLimits {
            max_writes_per_turn: 1,
            ..MemoryLimits::DEFAULT
        };
        let origin = model(SessionId::new(), TurnId::new());
        drop(rates.reserve(&origin, &limits).unwrap());
        rates.reserve(&origin, &limits).unwrap().commit();
        assert!(rates.reserve(&origin, &limits).is_err());
    }

    #[test]
    fn tracking_is_bounded() {
        let mut c: Counter<u32> = Counter::default();
        for i in 0..(MAX_TRACKED as u32 + 10) {
            c.add(i);
        }
        assert_eq!(c.counts.len(), MAX_TRACKED);
        assert_eq!(c.get(&0), 0);
        assert_eq!(c.get(&(MAX_TRACKED as u32 + 9)), 1);
    }
}
