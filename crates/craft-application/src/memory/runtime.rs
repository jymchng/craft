//! Runtime, worker, lease, client and attachment repositories for
//! [`MemoryStore`].

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use craft_domain::entities::{
    Attachment, Client, ExecutionLease, FencingToken, ResourceUsage, Runtime, Worker,
};
use craft_domain::ids::{AttachmentId, ClientId, RuntimeId, SessionId, UserId, WorkerId};
use craft_domain::sequence::{Generation, Sequence};
use craft_domain::state::{RuntimeStatus, WorkerStatus};

use super::state::conflict_from;
use super::{MemoryStore, paginate, time_key};
use crate::ports::{
    AttachmentRepo, ClientRepo, LeaseRepo, Page, PageRequest, PortError, PortResult, RuntimeRepo,
    SortDirection, WorkerRepo,
};

#[async_trait]
impl RuntimeRepo for MemoryStore {
    async fn create(&self, runtime: Runtime) -> PortResult<()> {
        let mut st = self.lock();
        if st.runtimes.contains_key(&runtime.id) {
            return Err(PortError::already_exists("runtime", runtime.id));
        }
        if let Some(live) = st
            .runtimes
            .values()
            .find(|r| r.session_id == runtime.session_id && !r.status.is_terminal())
        {
            return Err(PortError::conflict(
                "runtime",
                "no live runtime for the session",
                format!("runtime {} is {}", live.id, live.status),
            ));
        }
        st.runtimes.insert(runtime.id, runtime);
        Ok(())
    }

    async fn get(&self, id: &RuntimeId) -> PortResult<Runtime> {
        self.lock()
            .runtimes
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("runtime", id))
    }

    async fn current_for_session(&self, session: &SessionId) -> PortResult<Option<Runtime>> {
        Ok(self
            .lock()
            .runtimes
            .values()
            .find(|r| r.session_id == *session && !r.status.is_terminal())
            .cloned())
    }

    async fn update(&self, runtime: Runtime, expected_generation: Generation) -> PortResult<()> {
        let mut st = self.lock();
        let stored = st
            .runtimes
            .get(&runtime.id)
            .ok_or_else(|| PortError::not_found("runtime", runtime.id))?;
        expected_generation
            .ensure_current(stored.generation)
            .map_err(conflict_from)?;
        if runtime.generation != stored.generation {
            return Err(PortError::Constraint(
                "update must not change the generation; use bump_generation".to_owned(),
            ));
        }
        st.runtimes.insert(runtime.id, runtime);
        Ok(())
    }

    async fn bump_generation(
        &self,
        id: &RuntimeId,
        expected: Generation,
        new_worker: WorkerId,
    ) -> PortResult<Runtime> {
        let mut st = self.lock();
        let stored = st
            .runtimes
            .get(id)
            .ok_or_else(|| PortError::not_found("runtime", id))?;
        expected
            .ensure_current(stored.generation)
            .map_err(conflict_from)?;
        let mut next = stored.clone();
        next.restart(new_worker).map_err(PortError::from)?;
        st.runtimes.insert(*id, next.clone());
        Ok(next)
    }

    async fn record_heartbeat(
        &self,
        id: &RuntimeId,
        generation: Generation,
        now: DateTime<Utc>,
    ) -> PortResult<()> {
        let mut st = self.lock();
        let rt = st
            .runtimes
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("runtime", id))?;
        rt.heartbeat(generation, now).map_err(PortError::from)
    }

    async fn list_stalled(&self, deadline: DateTime<Utc>) -> PortResult<Vec<Runtime>> {
        let st = self.lock();
        let mut out: Vec<Runtime> = st
            .runtimes
            .values()
            .filter(|r| r.status == RuntimeStatus::Running)
            .filter(|r| r.heartbeat_at.or(r.started_at).unwrap_or(r.created_at) < deadline)
            .cloned()
            .collect();
        out.sort_by_key(|r| (r.created_at, r.id));
        Ok(out)
    }
}

#[async_trait]
impl WorkerRepo for MemoryStore {
    async fn register(&self, worker: Worker) -> PortResult<()> {
        let mut st = self.lock();
        if let Some(existing) = st.workers.get(&worker.id)
            && existing.status != WorkerStatus::Offline
        {
            return Err(PortError::conflict(
                "worker",
                "offline (to re-register)",
                existing.status,
            ));
        }
        st.workers.insert(worker.id, worker);
        Ok(())
    }

    async fn get(&self, id: &WorkerId) -> PortResult<Worker> {
        self.lock()
            .workers
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("worker", id))
    }

    async fn heartbeat(
        &self,
        id: &WorkerId,
        now: DateTime<Utc>,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<Worker> {
        let mut st = self.lock();
        let w = st
            .workers
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("worker", id))?;
        let mut next = w.clone();
        next.heartbeat(now, usage, current_operation)
            .map_err(PortError::from)?;
        *w = next.clone();
        Ok(next)
    }

    async fn update(&self, worker: Worker) -> PortResult<()> {
        let mut st = self.lock();
        if !st.workers.contains_key(&worker.id) {
            return Err(PortError::not_found("worker", worker.id));
        }
        st.workers.insert(worker.id, worker);
        Ok(())
    }

    async fn reserve_slot(&self, id: &WorkerId) -> PortResult<Worker> {
        let mut st = self.lock();
        let w = st
            .workers
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("worker", id))?;
        let mut next = w.clone();
        next.reserve_slot().map_err(PortError::from)?;
        *w = next.clone();
        Ok(next)
    }

    async fn release_slot(&self, id: &WorkerId) -> PortResult<Worker> {
        let mut st = self.lock();
        let w = st
            .workers
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("worker", id))?;
        w.release_slot();
        Ok(w.clone())
    }

    async fn list(
        &self,
        status: Option<WorkerStatus>,
        page: &PageRequest,
    ) -> PortResult<Page<Worker>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .workers
            .values()
            .filter(|w| status.is_none_or(|s| w.status == s))
            .map(|w| (time_key(w.registered_at), w.id.to_string(), w.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn list_stale(&self, deadline: DateTime<Utc>) -> PortResult<Vec<Worker>> {
        let st = self.lock();
        let mut out: Vec<Worker> = st
            .workers
            .values()
            .filter(|w| w.status != WorkerStatus::Offline)
            .filter(|w| w.health.last_heartbeat_at.unwrap_or(w.registered_at) < deadline)
            .cloned()
            .collect();
        out.sort_by_key(|w| (w.registered_at, w.id));
        Ok(out)
    }
}

#[async_trait]
impl LeaseRepo for MemoryStore {
    async fn issue(&self, lease: ExecutionLease, now: DateTime<Utc>) -> PortResult<()> {
        let mut st = self.lock();
        let session = lease.token.session_id;
        if let Some(runtime) = st.runtimes.get(&lease.token.runtime_id) {
            lease
                .token
                .generation
                .ensure_current(runtime.generation)
                .map_err(conflict_from)?;
        }
        if let Some(existing) = st.leases.get(&session) {
            let allowed = existing.is_expired(now)
                || existing.token == lease.token
                || lease.supersedes(existing);
            if !allowed {
                return Err(PortError::conflict(
                    "execution_lease",
                    "no live lease of another holder",
                    format!(
                        "live lease of worker {} generation {} until {}",
                        existing.token.worker_id, existing.token.generation, existing.expires_at
                    ),
                ));
            }
        }
        st.leases.insert(session, lease);
        Ok(())
    }

    async fn get(&self, session: &SessionId) -> PortResult<Option<ExecutionLease>> {
        Ok(self.lock().leases.get(session).copied())
    }

    async fn validate(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<ExecutionLease> {
        self.lock().validate_fencing(token, now)
    }

    async fn renew(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> PortResult<ExecutionLease> {
        let mut st = self.lock();
        st.validate_fencing(token, now)?;
        let lease = st
            .leases
            .get_mut(&token.session_id)
            .ok_or_else(|| PortError::not_found("execution_lease", token.session_id))?;
        let mut renewed = *lease;
        renewed.renew(token, now, ttl).map_err(PortError::from)?;
        *lease = renewed;
        Ok(renewed)
    }

    async fn release(&self, token: &FencingToken, now: DateTime<Utc>) -> PortResult<()> {
        let mut st = self.lock();
        st.validate_fencing(token, now)?;
        st.leases.remove(&token.session_id);
        Ok(())
    }

    async fn list_expired(&self, now: DateTime<Utc>) -> PortResult<Vec<ExecutionLease>> {
        let st = self.lock();
        let mut out: Vec<ExecutionLease> = st
            .leases
            .values()
            .filter(|l| l.is_expired(now))
            .copied()
            .collect();
        out.sort_by_key(|l| (l.expires_at, l.token.session_id));
        Ok(out)
    }
}

#[async_trait]
impl ClientRepo for MemoryStore {
    async fn put(&self, client: Client) -> PortResult<()> {
        self.lock().clients.insert(client.id, client);
        Ok(())
    }

    async fn get(&self, id: &ClientId) -> PortResult<Client> {
        self.lock()
            .clients
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("client", id))
    }

    async fn touch(&self, id: &ClientId, now: DateTime<Utc>) -> PortResult<()> {
        let mut st = self.lock();
        st.clients
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("client", id))?
            .touch(now);
        Ok(())
    }

    async fn remove(&self, id: &ClientId) -> PortResult<()> {
        self.lock().clients.remove(id);
        Ok(())
    }

    async fn list_by_user(&self, user: &UserId) -> PortResult<Vec<Client>> {
        let st = self.lock();
        let mut out: Vec<Client> = st
            .clients
            .values()
            .filter(|c| c.user_id == *user)
            .cloned()
            .collect();
        out.sort_by_key(|c| (c.connected_at, c.id));
        Ok(out)
    }
}

#[async_trait]
impl AttachmentRepo for MemoryStore {
    async fn create(&self, attachment: Attachment) -> PortResult<()> {
        let mut st = self.lock();
        if st.attachments.contains_key(&attachment.id) {
            return Err(PortError::already_exists("attachment", attachment.id));
        }
        if let Some(live) = st.attachments.values().find(|a| {
            a.session_id == attachment.session_id
                && a.client_id == attachment.client_id
                && a.is_connected()
        }) {
            return Err(PortError::already_exists("attachment", live.id));
        }
        st.attachments.insert(attachment.id, attachment);
        Ok(())
    }

    async fn get(&self, id: &AttachmentId) -> PortResult<Attachment> {
        self.lock()
            .attachments
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("attachment", id))
    }

    async fn find_connected(
        &self,
        session: &SessionId,
        client: &ClientId,
    ) -> PortResult<Option<Attachment>> {
        Ok(self
            .lock()
            .attachments
            .values()
            .find(|a| a.session_id == *session && a.client_id == *client && a.is_connected())
            .cloned())
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        connected_only: bool,
    ) -> PortResult<Vec<Attachment>> {
        let st = self.lock();
        let mut out: Vec<Attachment> = st
            .attachments
            .values()
            .filter(|a| a.session_id == *session && (!connected_only || a.is_connected()))
            .cloned()
            .collect();
        out.sort_by_key(|a| (a.connected_at, a.id));
        Ok(out)
    }

    async fn acknowledge(
        &self,
        id: &AttachmentId,
        seq: Sequence,
        now: DateTime<Utc>,
    ) -> PortResult<(Attachment, bool)> {
        let mut st = self.lock();
        let session = st
            .attachments
            .get(id)
            .ok_or_else(|| PortError::not_found("attachment", id))?
            .session_id;
        let head = st.logs.get(&session).and_then(|l| l.head);
        let att = st
            .attachments
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("attachment", id))?;
        let mut next = att.clone();
        let advanced = next.acknowledge(seq, head, now).map_err(PortError::from)?;
        *att = next.clone();
        Ok((next, advanced))
    }

    async fn detach(&self, id: &AttachmentId, now: DateTime<Utc>) -> PortResult<bool> {
        let mut st = self.lock();
        let att = st
            .attachments
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("attachment", id))?;
        Ok(att.detach(now))
    }
}
