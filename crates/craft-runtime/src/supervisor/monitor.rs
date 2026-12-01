//! Liveness monitoring (PRD 01 §7.3): missed heartbeats, unhealthy or offline
//! workers, expired leases.
//!
//! All comparisons use the injected domain clock and the thresholds of
//! [`SupervisorConfig`](super::SupervisorConfig):
//!
//! | Condition | Boundary | Action |
//! |---|---|---|
//! | worker silent for `missed >= missed_heartbeat_threshold` intervals | `Worker::evaluate_health` | worker `Unhealthy`, later `Offline` |
//! | `Running` runtime silent for **more than** `interval * threshold` | strictly greater | `runtime.stalled`; a heartbeat un-stalls it |
//! | lease expired (`now >= expires_at`, exclusive) or replaced, or worker `Offline` | exclusive | fence + recover |

use std::sync::Arc;

use craft_application::ports::{AppendOptions, PortResult, WriteBatch};
use craft_domain::entities::ExecutionLease;
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::RuntimeStalledPayload;
use craft_domain::ids::{RuntimeId, SessionId, WorkerId};
use craft_domain::state::{RuntimeStatus, TurnStatus, WorkerStatus};

use super::inner::{ActiveRuntime, SupInner, lock};

/// What one monitoring pass found and did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MonitorReport {
    /// Workers that became `Unhealthy` in this pass.
    pub workers_unhealthy: Vec<WorkerId>,
    /// Workers that became `Offline` in this pass.
    pub workers_offline: Vec<WorkerId>,
    /// Runtimes marked `Stalled` in this pass.
    pub runtimes_stalled: Vec<RuntimeId>,
    /// Sessions whose runtime was fenced and sent to recovery.
    pub recovered: Vec<SessionId>,
}

enum Verdict {
    Healthy,
    Stalled,
    Lost(&'static str),
    Gone,
}

impl SupInner {
    /// One monitoring pass at the current clock time.
    pub(super) async fn monitor_once(self: &Arc<Self>) -> PortResult<MonitorReport> {
        let now = self.now();
        let mut report = MonitorReport::default();
        let thresholds = self.config.heartbeat_thresholds();

        // ---- worker health --------------------------------------------------
        let interval = chrono::Duration::from_std(self.config.heartbeat_interval)
            .unwrap_or_else(|_| chrono::Duration::seconds(10));
        for stale in self.ports.workers.list_stale(now - interval).await? {
            self.metrics.heartbeat_failure();
            let mut w = self.ports.workers.get(&stale.id).await?;
            if let Some(next) = w.evaluate_health(now, &thresholds) {
                self.ports.workers.update(w.clone()).await?;
                match next {
                    WorkerStatus::Unhealthy => report.workers_unhealthy.push(w.id),
                    WorkerStatus::Offline => report.workers_offline.push(w.id),
                    _ => {}
                }
            }
        }

        // ---- runtimes this supervisor handed out ----------------------------
        let mut snapshot: Vec<(SessionId, ActiveRuntime)> = lock(&self.state)
            .active
            .iter()
            .map(|(s, a)| (*s, a.clone()))
            .collect();
        snapshot.sort_by_key(|(s, _)| *s);
        let mut to_recover: Vec<(SessionId, ActiveRuntime, &'static str)> = Vec::new();
        for (session, ar) in snapshot {
            match self.judge(&session, &ar, now).await? {
                Verdict::Healthy => {}
                Verdict::Gone => {
                    self.take_active(&session).await;
                }
                Verdict::Stalled => {
                    if let Some(id) = self.mark_stalled(&ar).await? {
                        report.runtimes_stalled.push(id);
                    }
                }
                Verdict::Lost(reason) => to_recover.push((session, ar, reason)),
            }
        }
        for (session, ar, reason) in to_recover {
            if reason == "lease_expired" || reason == "worker_offline" {
                self.mark_worker_offline(&ar.worker).await;
            }
            tracing::warn!(
                component = "supervisor",
                session_id = %session,
                runtime_id = %ar.token.runtime_id,
                worker_id = %ar.worker,
                reason,
                "runtime lost; fencing and recovering"
            );
            self.fence_and_recover(session, reason, Some(ar.worker))
                .await?;
            report.recovered.push(session);
        }
        // Work re-offered by recovery (and queued work blocked earlier).
        self.dispatch().await;
        Ok(report)
    }

    async fn judge(
        &self,
        session: &SessionId,
        ar: &ActiveRuntime,
        now: chrono::DateTime<chrono::Utc>,
    ) -> PortResult<Verdict> {
        let rt = match self.ports.runtimes.get(&ar.token.runtime_id).await {
            Ok(rt) => rt,
            Err(craft_application::ports::PortError::NotFound { .. }) => return Ok(Verdict::Gone),
            Err(e) => return Err(e),
        };
        if rt.status.is_terminal() || rt.generation != ar.token.generation {
            return Ok(Verdict::Gone);
        }
        let lease: Option<ExecutionLease> = self.ports.leases.get(session).await?;
        match lease {
            None => {
                // The worker hands the lease back right before it reports the
                // end of a turn; the report is still in flight.
                let turn = self.ports.turns.get(&ar.turn_id).await?;
                let settling = turn.value.status.is_terminal()
                    || turn.value.status == TurnStatus::WaitingForApproval;
                if settling {
                    return Ok(Verdict::Healthy);
                }
                return Ok(Verdict::Lost("lease_missing"));
            }
            Some(l) if l.token != ar.token => return Ok(Verdict::Lost("lease_replaced")),
            Some(l) if l.is_expired(now) => return Ok(Verdict::Lost("lease_expired")),
            Some(_) => {}
        }
        if let Ok(w) = self.ports.workers.get(&ar.worker).await
            && w.status == WorkerStatus::Offline
        {
            return Ok(Verdict::Lost("worker_offline"));
        }
        if rt.is_heartbeat_overdue(now, self.config.stall_after()) {
            return Ok(Verdict::Stalled);
        }
        Ok(Verdict::Healthy)
    }

    async fn mark_stalled(&self, ar: &ActiveRuntime) -> PortResult<Option<RuntimeId>> {
        let rt = self.ports.runtimes.get(&ar.token.runtime_id).await?;
        if rt.status != RuntimeStatus::Running {
            return Ok(None);
        }
        let mut next = rt.clone();
        next.mark_stalled()
            .map_err(craft_application::ports::PortError::from)?;
        let event = self.runtime_event(
            &rt,
            EventPayload::RuntimeStalled(RuntimeStalledPayload {
                last_heartbeat_at: rt.heartbeat_at,
            }),
        )?;
        let batch = WriteBatch::new()
            .runtime(next, Some(rt.generation))
            .append_events(rt.session_id, vec![event], AppendOptions::default());
        match self.ports.uow.commit(batch).await {
            Ok(_) => {
                self.metrics.heartbeat_failure();
                Ok(Some(rt.id))
            }
            Err(e) if e.is_race() => Ok(None),
            Err(e) => Err(e),
        }
    }
}
