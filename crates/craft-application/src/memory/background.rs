//! [`MemoryBackgroundStore`]: the in-memory [`BackgroundStore`].
//!
//! Kept apart from [`MemoryStore`](super::MemoryStore): background records are
//! not part of a `WriteBatch`, so they need no shared critical section with the
//! other repositories. One `std::sync::Mutex`, never held across an `.await`.

use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::ids::{ProcessId, SessionId, ToolExecutionId, TurnId};

use crate::ports::{
    BackgroundNotice, BackgroundStore, BackgroundTask, BackgroundTaskStatus, NoticeState,
    PortError, PortResult,
};

#[derive(Debug, Default)]
struct Inner {
    /// Insertion order is creation order.
    tasks: Vec<BackgroundTask>,
    notices: BTreeMap<String, BackgroundNotice>,
}

/// In-memory [`BackgroundStore`] for tests.
#[derive(Debug, Default)]
pub struct MemoryBackgroundStore {
    inner: Mutex<Inner>,
}

impl MemoryBackgroundStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

fn ordered(mut notices: Vec<BackgroundNotice>) -> Vec<BackgroundNotice> {
    notices.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
    notices
}

/// Oldest first; equal timestamps keep insertion order (a stable sort).
fn by_creation(mut tasks: Vec<BackgroundTask>) -> Vec<BackgroundTask> {
    tasks.sort_by_key(|t| t.created_at);
    tasks
}

fn open(n: &BackgroundNotice) -> bool {
    matches!(n.state, NoticeState::Pending | NoticeState::Claimed)
}

/// The compare-and-set of `update_task` on locked state.
fn cas_task(
    st: &mut Inner,
    task: BackgroundTask,
    expected: BackgroundTaskStatus,
) -> PortResult<()> {
    let Some(slot) = st
        .tasks
        .iter_mut()
        .find(|t| t.process_id == task.process_id)
    else {
        return Err(PortError::NotFound {
            entity: "background_task",
            id: task.process_id.to_string(),
        });
    };
    // A terminal record never changes again (an identical rewrite is a
    // no-op, so retried writes converge).
    let frozen = !slot.status.is_live() && *slot != task;
    if slot.status != expected || frozen {
        return Err(PortError::Conflict {
            entity: "background_task",
            expected: expected.as_str().to_owned(),
            actual: slot.status.as_str().to_owned(),
        });
    }
    if slot.session_id != task.session_id {
        return Err(PortError::Constraint(
            "a background task cannot change its session".to_owned(),
        ));
    }
    *slot = task;
    Ok(())
}

/// Insert a notice unless one with its id exists; whether it was inserted.
fn insert_notice(st: &mut Inner, notice: BackgroundNotice) -> bool {
    if st.notices.contains_key(&notice.id) {
        return false;
    }
    st.notices.insert(notice.id.clone(), notice);
    true
}

#[async_trait]
impl BackgroundStore for MemoryBackgroundStore {
    async fn create_task(&self, task: BackgroundTask) -> PortResult<()> {
        let mut st = self.lock();
        if st.tasks.iter().any(|t| {
            t.process_id == task.process_id
                || (task.tool_execution_id.is_some()
                    && t.tool_execution_id == task.tool_execution_id)
        }) {
            return Err(PortError::AlreadyExists {
                entity: "background_task",
                id: task.process_id.to_string(),
            });
        }
        st.tasks.push(task);
        Ok(())
    }

    async fn get_task(&self, process: &ProcessId) -> PortResult<BackgroundTask> {
        self.lock()
            .tasks
            .iter()
            .find(|t| t.process_id == *process)
            .cloned()
            .ok_or_else(|| PortError::NotFound {
                entity: "background_task",
                id: process.to_string(),
            })
    }

    async fn find_by_tool_execution(
        &self,
        tool_execution: &ToolExecutionId,
    ) -> PortResult<Option<BackgroundTask>> {
        Ok(self
            .lock()
            .tasks
            .iter()
            .find(|t| t.tool_execution_id == Some(*tool_execution))
            .cloned())
    }

    async fn update_task(
        &self,
        task: BackgroundTask,
        expected: BackgroundTaskStatus,
    ) -> PortResult<()> {
        cas_task(&mut self.lock(), task, expected)
    }

    async fn settle_task(
        &self,
        task: BackgroundTask,
        expected: BackgroundTaskStatus,
        notice: Option<BackgroundNotice>,
    ) -> PortResult<bool> {
        if notice.as_ref().is_some_and(|n| n.id.is_empty()) {
            return Err(PortError::Constraint(
                "a notice id must not be empty".to_owned(),
            ));
        }
        // One critical section: both changes or neither.
        let mut st = self.lock();
        cas_task(&mut st, task, expected)?;
        Ok(notice.is_some_and(|n| insert_notice(&mut st, n)))
    }

    async fn list_tasks(&self, session: &SessionId) -> PortResult<Vec<BackgroundTask>> {
        Ok(by_creation(
            self.lock()
                .tasks
                .iter()
                .filter(|t| t.session_id == *session)
                .cloned()
                .collect(),
        ))
    }

    async fn list_running(&self) -> PortResult<Vec<BackgroundTask>> {
        Ok(by_creation(
            self.lock()
                .tasks
                .iter()
                .filter(|t| t.status.is_live())
                .cloned()
                .collect(),
        ))
    }

    async fn count_running(&self, session: Option<&SessionId>) -> PortResult<u64> {
        Ok(self
            .lock()
            .tasks
            .iter()
            .filter(|t| t.status.is_live() && session.is_none_or(|s| t.session_id == *s))
            .count() as u64)
    }

    async fn add_notice(&self, notice: BackgroundNotice) -> PortResult<bool> {
        if notice.id.is_empty() {
            return Err(PortError::Constraint(
                "a notice id must not be empty".to_owned(),
            ));
        }
        Ok(insert_notice(&mut self.lock(), notice))
    }

    async fn sessions_with_pending_notices(&self, limit: u32) -> PortResult<Vec<SessionId>> {
        let st = self.lock();
        let pending = ordered(st.notices.values().filter(|n| open(n)).cloned().collect());
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for n in pending {
            if out.len() >= limit as usize {
                break;
            }
            if seen.insert(n.session_id) {
                out.push(n.session_id);
            }
        }
        Ok(out)
    }

    async fn pending_notices(&self, session: &SessionId) -> PortResult<Vec<BackgroundNotice>> {
        let st = self.lock();
        Ok(ordered(
            st.notices
                .values()
                .filter(|n| n.session_id == *session && open(n))
                .cloned()
                .collect(),
        ))
    }

    async fn claim_notices(
        &self,
        session: &SessionId,
        ids: &[String],
        batch: &str,
    ) -> PortResult<u64> {
        let mut st = self.lock();
        let mut claimed = 0;
        for id in ids {
            if let Some(n) = st.notices.get_mut(id)
                && n.session_id == *session
                && n.state == NoticeState::Pending
            {
                n.state = NoticeState::Claimed;
                n.batch_id = Some(batch.to_owned());
                claimed += 1;
            }
        }
        Ok(claimed)
    }

    async fn mark_delivered(
        &self,
        batch: &str,
        turn: &TurnId,
        at: DateTime<Utc>,
    ) -> PortResult<u64> {
        let mut st = self.lock();
        let mut n_done = 0;
        for n in st.notices.values_mut() {
            if n.state == NoticeState::Claimed && n.batch_id.as_deref() == Some(batch) {
                n.state = NoticeState::Delivered;
                n.delivered_turn_id = Some(*turn);
                n.delivered_at = Some(at);
                n_done += 1;
            }
        }
        Ok(n_done)
    }

    async fn drop_notices(&self, session: &SessionId, at: DateTime<Utc>) -> PortResult<u64> {
        let mut st = self.lock();
        let mut dropped = 0;
        for n in st.notices.values_mut() {
            if n.session_id == *session && open(n) {
                n.state = NoticeState::Dropped;
                n.delivered_at = Some(at);
                dropped += 1;
            }
        }
        Ok(dropped)
    }

    async fn count_wakes_since(
        &self,
        session: &SessionId,
        since: DateTime<Utc>,
    ) -> PortResult<u64> {
        let st = self.lock();
        let batches: HashSet<&str> = st
            .notices
            .values()
            .filter(|n| {
                n.session_id == *session
                    && n.state == NoticeState::Delivered
                    && n.delivered_at.is_some_and(|at| at >= since)
            })
            .filter_map(|n| n.batch_id.as_deref())
            .collect();
        Ok(batches.len() as u64)
    }
}
