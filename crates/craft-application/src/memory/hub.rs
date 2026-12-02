//! In-memory [`HubStateStore`].

use std::collections::{BTreeMap, HashMap};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::ApprovalRequest;
use craft_domain::ids::{ApprovalId, SessionId, UserId};
use craft_domain::sequence::Sequence;
use craft_domain::state::ApprovalStatus;

use super::MemoryStore;
use crate::ports::{
    FeedBounds, FeedEntry, HubStateStore, NewFeedEntry, PortError, PortResult, SeenMarker,
    SessionHubState, StoredPreferences,
};

#[derive(Debug, Default)]
pub(super) struct HubMem {
    states: HashMap<SessionId, SessionHubState>,
    feed: BTreeMap<u64, FeedEntry>,
    head: u64,
    seen: HashMap<(UserId, SessionId), SeenMarker>,
    prefs: HashMap<UserId, StoredPreferences>,
}

impl HubMem {
    fn push(&mut self, entries: Vec<NewFeedEntry>) -> Vec<FeedEntry> {
        entries
            .into_iter()
            .map(|entry| {
                self.head += 1;
                let e = FeedEntry {
                    feed_sequence: self.head,
                    entry,
                };
                self.feed.insert(self.head, e.clone());
                e
            })
            .collect()
    }
}

impl MemoryStore {
    fn lock_hub(&self) -> std::sync::MutexGuard<'_, HubMem> {
        self.shared
            .hub
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[async_trait]
impl HubStateStore for MemoryStore {
    async fn session_state(&self, session: &SessionId) -> PortResult<Option<SessionHubState>> {
        Ok(self.lock_hub().states.get(session).cloned())
    }

    async fn session_states(
        &self,
        sessions: &[SessionId],
    ) -> PortResult<Vec<(SessionId, SessionHubState)>> {
        let hub = self.lock_hub();
        Ok(sessions
            .iter()
            .filter_map(|s| hub.states.get(s).map(|st| (*s, st.clone())))
            .collect())
    }

    async fn project(
        &self,
        session: &SessionId,
        through: Sequence,
        state: SessionHubState,
        entries: Vec<NewFeedEntry>,
    ) -> PortResult<Vec<FeedEntry>> {
        if state.projected_sequence != Some(through) {
            return Err(PortError::Constraint(
                "projected_sequence must equal `through`".to_owned(),
            ));
        }
        let mut hub = self.lock_hub();
        let current = hub.states.get(session).and_then(|s| s.projected_sequence);
        if current.is_some_and(|c| c >= through) {
            return Ok(Vec::new());
        }
        hub.states.insert(*session, state);
        Ok(hub.push(entries))
    }

    async fn append_feed(&self, entries: Vec<NewFeedEntry>) -> PortResult<Vec<FeedEntry>> {
        Ok(self.lock_hub().push(entries))
    }

    async fn read_feed(
        &self,
        after: Option<u64>,
        through: Option<u64>,
        limit: u32,
    ) -> PortResult<Vec<FeedEntry>> {
        let hub = self.lock_hub();
        let lo = after.map_or(0, |a| a.saturating_add(1));
        let hi = through.unwrap_or(u64::MAX);
        if lo > hi {
            return Ok(Vec::new());
        }
        Ok(hub
            .feed
            .range(lo..=hi)
            .take(limit as usize)
            .map(|(_, e)| e.clone())
            .collect())
    }

    async fn feed_bounds(&self) -> PortResult<FeedBounds> {
        let hub = self.lock_hub();
        Ok(FeedBounds {
            earliest: hub.feed.keys().next().copied(),
            head: (hub.head > 0).then_some(hub.head),
        })
    }

    async fn prune_feed(&self, through: u64) -> PortResult<u64> {
        let mut hub = self.lock_hub();
        let keep = hub.feed.split_off(&through.saturating_add(1));
        let removed = hub.feed.len() as u64;
        hub.feed = keep;
        Ok(removed)
    }

    async fn mark_seen(
        &self,
        user: &UserId,
        session: &SessionId,
        sequence: Sequence,
        at: DateTime<Utc>,
    ) -> PortResult<SeenMarker> {
        let mut hub = self.lock_hub();
        let marker = hub
            .seen
            .entry((*user, *session))
            .or_insert(SeenMarker {
                session_id: *session,
                sequence,
                at,
            });
        if sequence > marker.sequence {
            marker.sequence = sequence;
            marker.at = at;
        }
        Ok(*marker)
    }

    async fn seen_markers(
        &self,
        user: &UserId,
        sessions: &[SessionId],
    ) -> PortResult<Vec<SeenMarker>> {
        let hub = self.lock_hub();
        Ok(sessions
            .iter()
            .filter_map(|s| hub.seen.get(&(*user, *s)).copied())
            .collect())
    }

    async fn preferences(&self, user: &UserId) -> PortResult<Option<StoredPreferences>> {
        Ok(self.lock_hub().prefs.get(user).cloned())
    }

    async fn put_preferences(
        &self,
        user: &UserId,
        doc: String,
        expected: Option<u64>,
        at: DateTime<Utc>,
    ) -> PortResult<StoredPreferences> {
        let mut hub = self.lock_hub();
        let current = hub.prefs.get(user).map_or(0, |p| p.revision);
        if let Some(want) = expected
            && want != current
        {
            return Err(PortError::conflict("hub_preferences", want, current));
        }
        let stored = StoredPreferences {
            doc,
            revision: current + 1,
            updated_at: at,
        };
        hub.prefs.insert(*user, stored.clone());
        Ok(stored)
    }

    async fn list_approvals(
        &self,
        statuses: &[ApprovalStatus],
        after: Option<(DateTime<Utc>, ApprovalId)>,
        limit: u32,
    ) -> PortResult<Vec<ApprovalRequest>> {
        let st = self.lock();
        let mut out: Vec<ApprovalRequest> = st
            .approvals
            .values()
            .map(|r| &r.value)
            .filter(|a| statuses.is_empty() || statuses.contains(&a.status))
            .filter(|a| after.is_none_or(|k| (a.created_at, a.id) > k))
            .cloned()
            .collect();
        out.sort_by_key(|a| (a.created_at, a.id));
        out.truncate(limit as usize);
        Ok(out)
    }
}
