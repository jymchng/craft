//! Runtimes, workers, execution leases, clients and attachments.
//!
//! Every read-modify-write here (`bump_generation`, `reserve_slot`, `acknowledge`, ...) runs
//! inside one `BEGIN IMMEDIATE` transaction on the single writer connection, so the
//! compare-and-set semantics of the ports hold without retries: of N concurrent callers exactly
//! the first one sees the expected state.

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use craft_application::ports::{
    AttachmentRepo, ClientRepo, LeaseRepo, Page, PageRequest, PortError, PortResult, RuntimeRepo,
    SortDirection, WorkerRepo,
};
use craft_domain::entities::{
    Attachment, Client, ExecutionLease, FencingToken, ResourceUsage, Runtime, Worker,
};
use craft_domain::ids::{AttachmentId, ClientId, RuntimeId, SessionId, UserId, WorkerId};
use craft_domain::sequence::{Generation, Sequence};
use craft_domain::state::WorkerStatus;
use sqlx::{Row, SqliteConnection};

use crate::codec::{DbId, Val, from_ts, ts};
use crate::error::{corrupt, db};
use crate::events::stream_state;
use crate::store::SqliteStore;
use crate::stored::{
    KeyKind, Keyset, exists, insert, keyset_page, load, load_opt, overwrite, query_values,
    upsert,
};

// ---------------------------------------------------------------------------------------------
// Leases (the fencing authority)
// ---------------------------------------------------------------------------------------------

pub(crate) async fn load_lease(
    c: &mut SqliteConnection,
    session: SessionId,
) -> PortResult<Option<ExecutionLease>> {
    let row = sqlx::query(
        "SELECT runtime_id, generation, worker_id, issued_at, expires_at FROM leases \
         WHERE session_id = ?",
    )
    .bind(session.to_db())
    .fetch_optional(&mut *c)
    .await
    .map_err(db)?;
    row.map(|r| {
        let generation = u64::try_from(r.try_get::<i64, _>("generation").map_err(db)?)
            .ok()
            .and_then(|g| Generation::new(g).ok())
            .ok_or_else(|| corrupt("lease generation"))?;
        Ok(ExecutionLease {
            token: FencingToken {
                session_id: session,
                runtime_id: RuntimeId::from_db(
                    &r.try_get::<Vec<u8>, _>("runtime_id").map_err(db)?,
                )?,
                generation,
                worker_id: WorkerId::from_db(&r.try_get::<Vec<u8>, _>("worker_id").map_err(db)?)?,
            },
            issued_at: from_ts(r.try_get("issued_at").map_err(db)?),
            expires_at: from_ts(r.try_get("expires_at").map_err(db)?),
        })
    })
    .transpose()
}

async fn store_lease(c: &mut SqliteConnection, lease: &ExecutionLease) -> PortResult<()> {
    sqlx::query(
        "INSERT INTO leases (session_id, runtime_id, generation, worker_id, issued_at, expires_at) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
         ON CONFLICT (session_id) DO UPDATE SET runtime_id = ?2, generation = ?3, worker_id = ?4, \
         issued_at = ?5, expires_at = ?6",
    )
    .bind(lease.token.session_id.to_db())
    .bind(lease.token.runtime_id.to_db())
    .bind(i64::try_from(lease.token.generation.get()).unwrap_or(i64::MAX))
    .bind(lease.token.worker_id.to_db())
    .bind(ts(lease.issued_at)?)
    .bind(ts(lease.expires_at)?)
    .execute(&mut *c)
    .await
    .map_err(db)?;
    Ok(())
}

async fn runtime_generation(
    c: &mut SqliteConnection,
    id: RuntimeId,
) -> PortResult<Option<Generation>> {
    let g: Option<i64> = sqlx::query_scalar("SELECT generation FROM runtimes WHERE id = ?")
        .bind(id.to_db())
        .fetch_optional(&mut *c)
        .await
        .map_err(db)?;
    g.map(|g| {
        u64::try_from(g)
            .ok()
            .and_then(|g| Generation::new(g).ok())
            .ok_or_else(|| corrupt("runtime generation"))
    })
    .transpose()
}

/// Validate a fencing token against the stored lease and the runtime's current generation.
/// Used inside the write transaction of every fenced operation.
pub(crate) async fn validate_fencing(
    c: &mut SqliteConnection,
    token: &FencingToken,
    now: DateTime<Utc>,
) -> PortResult<ExecutionLease> {
    let Some(lease) = load_lease(c, token.session_id).await? else {
        return Err(PortError::conflict(
            "execution_lease",
            format!("a live lease for {}", token.session_id),
            "no lease",
        ));
    };
    lease.validate(token, now).map_err(PortError::from)?;
    if let Some(current) = runtime_generation(c, token.runtime_id).await? {
        token
            .generation
            .ensure_current(current)
            .map_err(PortError::from)?;
    }
    Ok(lease)
}

#[async_trait]
impl LeaseRepo for SqliteStore {
    async fn issue(&self, lease: ExecutionLease, now: DateTime<Utc>) -> PortResult<()> {
        let mut tx = self.begin_write().await?;
        let r = async {
            if let Some(current) = runtime_generation(&mut tx, lease.token.runtime_id).await? {
                lease
                    .token
                    .generation
                    .ensure_current(current)
                    .map_err(PortError::from)?;
            }
            if let Some(existing) = load_lease(&mut tx, lease.token.session_id).await? {
                let allowed = existing.is_expired(now)
                    || existing.token == lease.token
                    || lease.supersedes(&existing);
                if !allowed {
                    return Err(PortError::conflict(
                        "execution_lease",
                        "no live lease of another holder",
                        format!(
                            "live lease of worker {} generation {} until {}",
                            existing.token.worker_id,
                            existing.token.generation,
                            existing.expires_at
                        ),
                    ));
                }
            }
            store_lease(&mut tx, &lease).await
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, session: &SessionId) -> PortResult<Option<ExecutionLease>> {
        let mut c = self.read_conn().await?;
        load_lease(&mut c, *session).await
    }

    async fn validate(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
    ) -> PortResult<ExecutionLease> {
        let mut tx = self.read_tx().await?;
        validate_fencing(&mut tx, token, now).await
    }

    async fn renew(
        &self,
        token: &FencingToken,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> PortResult<ExecutionLease> {
        let token = *token;
        let mut tx = self.begin_write().await?;
        let r = async {
            let mut lease = validate_fencing(&mut tx, &token, now).await?;
            lease.renew(&token, now, ttl).map_err(PortError::from)?;
            store_lease(&mut tx, &lease).await?;
            Ok(lease)
        }
        .await;
        tx.finish(r).await
    }

    async fn release(&self, token: &FencingToken, now: DateTime<Utc>) -> PortResult<()> {
        let token = *token;
        let mut tx = self.begin_write().await?;
        let r = async {
            validate_fencing(&mut tx, &token, now).await?;
            sqlx::query("DELETE FROM leases WHERE session_id = ?")
                .bind(token.session_id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn list_expired(&self, now: DateTime<Utc>) -> PortResult<Vec<ExecutionLease>> {
        let mut c = self.read_conn().await?;
        let rows = sqlx::query(
            "SELECT session_id FROM leases WHERE expires_at <= ? ORDER BY expires_at, session_id",
        )
        .bind(ts(now)?)
        .fetch_all(&mut *c)
        .await
        .map_err(db)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let sid = SessionId::from_db(&row.try_get::<Vec<u8>, _>("session_id").map_err(db)?)?;
            if let Some(l) = load_lease(&mut c, sid).await? {
                out.push(l);
            }
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------------
// Runtimes
// ---------------------------------------------------------------------------------------------

#[async_trait]
impl RuntimeRepo for SqliteStore {
    async fn create(&self, runtime: Runtime) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            if exists::<Runtime>(&mut tx, runtime.id).await? {
                return Err(PortError::already_exists("runtime", runtime.id));
            }
            if let Some(live) = live_runtime(&mut tx, runtime.session_id).await? {
                return Err(PortError::conflict(
                    "runtime",
                    "no live runtime for the session",
                    format!("runtime {} is {}", live.id, live.status),
                ));
            }
            insert(&mut tx, env, &runtime).await?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &RuntimeId) -> PortResult<Runtime> {
        let mut c = self.read_conn().await?;
        Ok(load::<Runtime>(&mut c, *id).await?.value)
    }

    async fn current_for_session(&self, session: &SessionId) -> PortResult<Option<Runtime>> {
        let mut c = self.read_conn().await?;
        live_runtime(&mut c, *session).await
    }

    async fn update(&self, runtime: Runtime, expected_generation: Generation) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Runtime>(&mut tx, runtime.id).await?;
            expected_generation
                .ensure_current(stored.value.generation)
                .map_err(PortError::from)?;
            if runtime.generation != stored.value.generation {
                return Err(PortError::Constraint(
                    "update must not change the generation; use bump_generation".to_owned(),
                ));
            }
            overwrite(&mut tx, env, &runtime, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn bump_generation(
        &self,
        id: &RuntimeId,
        expected: Generation,
        new_worker: WorkerId,
    ) -> PortResult<Runtime> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Runtime>(&mut tx, id).await?;
            expected
                .ensure_current(stored.value.generation)
                .map_err(PortError::from)?;
            let mut next = stored.value;
            next.restart(new_worker).map_err(PortError::from)?;
            overwrite(&mut tx, env, &next, stored.revision.next()).await?;
            Ok(next)
        }
        .await;
        tx.finish(r).await
    }

    async fn record_heartbeat(
        &self,
        id: &RuntimeId,
        generation: Generation,
        now: DateTime<Utc>,
    ) -> PortResult<()> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Runtime>(&mut tx, id).await?;
            let mut next = stored.value;
            next.heartbeat(generation, now).map_err(PortError::from)?;
            overwrite(&mut tx, env, &next, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn list_stalled(&self, deadline: DateTime<Utc>) -> PortResult<Vec<Runtime>> {
        let mut c = self.read_conn().await?;
        query_values::<Runtime>(
            &mut c,
            "SELECT revision, doc FROM runtimes WHERE status = 'running' AND liveness_at < ? \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Int(ts(deadline)?)],
        )
        .await
    }
}

async fn live_runtime(c: &mut SqliteConnection, session: SessionId) -> PortResult<Option<Runtime>> {
    let mut rows = query_values::<Runtime>(
        c,
        "SELECT revision, doc FROM runtimes WHERE session_id = ? \
         AND status NOT IN ('terminated', 'failed') LIMIT 1"
            .to_owned(),
        &[Val::Blob(session.to_db())],
    )
    .await?;
    Ok(rows.pop())
}

// ---------------------------------------------------------------------------------------------
// Workers
// ---------------------------------------------------------------------------------------------

#[async_trait]
impl WorkerRepo for SqliteStore {
    async fn register(&self, worker: Worker) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            if let Some(existing) = load_opt::<Worker>(&mut tx, worker.id).await? {
                if existing.value.status != WorkerStatus::Offline {
                    return Err(PortError::conflict(
                        "worker",
                        "offline (to re-register)",
                        existing.value.status,
                    ));
                }
                overwrite(&mut tx, env, &worker, existing.revision.next()).await
            } else {
                insert(&mut tx, env, &worker).await.map(|_| ())
            }
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &WorkerId) -> PortResult<Worker> {
        let mut c = self.read_conn().await?;
        Ok(load::<Worker>(&mut c, *id).await?.value)
    }

    async fn heartbeat(
        &self,
        id: &WorkerId,
        now: DateTime<Utc>,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<Worker> {
        self.modify_worker(*id, move |w| {
            w.heartbeat(now, usage, current_operation)
                .map_err(PortError::from)
        })
        .await
    }

    async fn update(&self, worker: Worker) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Worker>(&mut tx, worker.id).await?;
            overwrite(&mut tx, env, &worker, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn reserve_slot(&self, id: &WorkerId) -> PortResult<Worker> {
        self.modify_worker(*id, |w| w.reserve_slot().map_err(PortError::from))
            .await
    }

    async fn release_slot(&self, id: &WorkerId) -> PortResult<Worker> {
        self.modify_worker(*id, |w| {
            w.release_slot();
            Ok(())
        })
        .await
    }

    async fn list(
        &self,
        status: Option<WorkerStatus>,
        page: &PageRequest,
    ) -> PortResult<Page<Worker>> {
        let (filter, binds) = match status {
            Some(s) => (
                "status = ?".to_owned(),
                vec![Val::Text(s.as_str().to_owned())],
            ),
            None => ("1 = 1".to_owned(), Vec::new()),
        };
        let mut c = self.read_conn().await?;
        let p = keyset_page::<Worker>(
            &mut c,
            Keyset {
                table: "workers",
                key: "registered_at",
                kind: KeyKind::Int,
                filter,
                binds,
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }

    async fn list_stale(&self, deadline: DateTime<Utc>) -> PortResult<Vec<Worker>> {
        let mut c = self.read_conn().await?;
        query_values::<Worker>(
            &mut c,
            "SELECT revision, doc FROM workers WHERE status <> 'offline' AND liveness_at < ? \
             ORDER BY registered_at, id"
                .to_owned(),
            &[Val::Int(ts(deadline)?)],
        )
        .await
    }
}

impl SqliteStore {
    /// Load a worker, apply `f` to a copy, store it on success.
    async fn modify_worker(
        &self,
        id: WorkerId,
        f: impl FnOnce(&mut Worker) -> PortResult<()> + Send,
    ) -> PortResult<Worker> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Worker>(&mut tx, id).await?;
            let mut next = stored.value;
            f(&mut next)?;
            overwrite(&mut tx, env, &next, stored.revision.next()).await?;
            Ok(next)
        }
        .await;
        tx.finish(r).await
    }
}

// ---------------------------------------------------------------------------------------------
// Clients and attachments
// ---------------------------------------------------------------------------------------------

#[async_trait]
impl ClientRepo for SqliteStore {
    async fn put(&self, client: Client) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = upsert(&mut tx, env, &client).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &ClientId) -> PortResult<Client> {
        let mut c = self.read_conn().await?;
        Ok(load::<Client>(&mut c, *id).await?.value)
    }

    async fn touch(&self, id: &ClientId, now: DateTime<Utc>) -> PortResult<()> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Client>(&mut tx, id).await?;
            let mut next = stored.value;
            next.touch(now);
            overwrite(&mut tx, env, &next, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn remove(&self, id: &ClientId) -> PortResult<()> {
        let id = *id;
        let mut tx = self.begin_write().await?;
        let r = async {
            sqlx::query("DELETE FROM clients WHERE id = ?")
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_user(&self, user: &UserId) -> PortResult<Vec<Client>> {
        let mut c = self.read_conn().await?;
        query_values::<Client>(
            &mut c,
            "SELECT revision, doc FROM clients WHERE user_id = ? ORDER BY connected_at, id"
                .to_owned(),
            &[Val::Blob(user.to_db())],
        )
        .await
    }
}

#[async_trait]
impl AttachmentRepo for SqliteStore {
    async fn create(&self, attachment: Attachment) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            if exists::<Attachment>(&mut tx, attachment.id).await? {
                return Err(PortError::already_exists("attachment", attachment.id));
            }
            if let Some(live) =
                find_connected(&mut tx, attachment.session_id, attachment.client_id).await?
            {
                return Err(PortError::already_exists("attachment", live.id));
            }
            insert(&mut tx, env, &attachment).await.map(|_| ())
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &AttachmentId) -> PortResult<Attachment> {
        let mut c = self.read_conn().await?;
        Ok(load::<Attachment>(&mut c, *id).await?.value)
    }

    async fn find_connected(
        &self,
        session: &SessionId,
        client: &ClientId,
    ) -> PortResult<Option<Attachment>> {
        let mut c = self.read_conn().await?;
        find_connected(&mut c, *session, *client).await
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        connected_only: bool,
    ) -> PortResult<Vec<Attachment>> {
        let extra = if connected_only {
            " AND detached_at IS NULL"
        } else {
            ""
        };
        let mut c = self.read_conn().await?;
        query_values::<Attachment>(
            &mut c,
            format!(
                "SELECT revision, doc FROM attachments WHERE session_id = ?{extra} \
                 ORDER BY connected_at, id"
            ),
            &[Val::Blob(session.to_db())],
        )
        .await
    }

    async fn acknowledge(
        &self,
        id: &AttachmentId,
        seq: Sequence,
        now: DateTime<Utc>,
    ) -> PortResult<(Attachment, bool)> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Attachment>(&mut tx, id).await?;
            let head = stream_state(&mut tx, stored.value.session_id)
                .await?
                .and_then(|(h, _)| Sequence::new(h).ok());
            let mut next = stored.value;
            let advanced = next.acknowledge(seq, head, now).map_err(PortError::from)?;
            overwrite(&mut tx, env, &next, stored.revision.next()).await?;
            Ok((next, advanced))
        }
        .await;
        tx.finish(r).await
    }

    async fn detach(&self, id: &AttachmentId, now: DateTime<Utc>) -> PortResult<bool> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<Attachment>(&mut tx, id).await?;
            let mut next = stored.value;
            let was_connected = next.detach(now);
            if was_connected {
                overwrite(&mut tx, env, &next, stored.revision.next()).await?;
            }
            Ok(was_connected)
        }
        .await;
        tx.finish(r).await
    }
}

async fn find_connected(
    c: &mut SqliteConnection,
    session: SessionId,
    client: ClientId,
) -> PortResult<Option<Attachment>> {
    let mut rows = query_values::<Attachment>(
        c,
        "SELECT revision, doc FROM attachments WHERE session_id = ? AND client_id = ? \
         AND detached_at IS NULL"
            .to_owned(),
        &[Val::Blob(session.to_db()), Val::Blob(client.to_db())],
    )
    .await?;
    Ok(rows.pop())
}
