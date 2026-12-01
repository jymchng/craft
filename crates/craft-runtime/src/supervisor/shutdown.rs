//! Graceful shutdown (CLAUDE.md §8.2, runtime-lifecycle §6).
//!
//! Order, all bounded by one deadline:
//!
//! 1. stop accepting (`enqueue` answers `Unavailable`), stop assigning;
//! 2. signal every worker (they cancel their turns, wait, terminate stragglers);
//! 3. apply every worker report (flush), so state is persisted;
//! 4. mark every runtime still tracked for recovery (the session stays
//!    resumable; nothing is completed or failed by a restart);
//! 5. apply the process policy (`ProcessManager::shutdown`);
//! 6. cancel and join every task the supervisor owns.

use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_execution::ShutdownReport as ProcessShutdownReport;
use tokio::task::JoinHandle;

use super::inner::{ActiveRuntime, FlushRequest, SupInner, lock};
use crate::worker::HostShutdownReport;

/// What a supervisor shutdown did.
#[derive(Debug, Clone, Default)]
pub struct ShutdownReport {
    /// Workers asked to stop.
    pub workers_signalled: usize,
    /// Turns that were running when shutdown began.
    pub turns_at_start: usize,
    /// Turns the workers had to terminate forcibly.
    pub turns_aborted: usize,
    /// Runtimes persisted as `Recovering` so the session resumes after restart.
    pub runtimes_marked_for_recovery: usize,
    /// Queued turns left durably `Queued` (re-offered by the next start).
    pub queued_left: usize,
    /// What the process manager did, when one is configured.
    pub processes: Option<ProcessShutdownReport>,
    /// Owned tasks that did not stop (must be `0`).
    pub leaked_tasks: usize,
    /// The deadline expired before the graceful sequence finished.
    pub timed_out: bool,
}

pub(super) struct Tasks {
    pub consumer: JoinHandle<()>,
    pub monitor: Option<JoinHandle<()>>,
}

impl SupInner {
    pub(super) async fn flush(&self, wait: Duration) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        if self.flush_tx.send(FlushRequest(tx)).await.is_ok() {
            let _ = tokio::time::timeout(wait, rx).await;
        }
    }

    pub(super) async fn shutdown_sequence(
        self: &Arc<Self>,
        deadline: Duration,
        report: &mut ShutdownReport,
    ) {
        let started = Instant::now();
        let remaining = |started: Instant| deadline.saturating_sub(started.elapsed());

        // 1. stop accepting and assigning.
        let (endpoints, queued, active_at_start) = {
            let mut st = lock(&self.state);
            st.stopped = true;
            (
                st.endpoints.values().cloned().collect::<Vec<_>>(),
                st.queue.len(),
                st.active.len(),
            )
        };
        report.queued_left = queued;
        report.turns_at_start = active_at_start;

        // 2. signal workers; each bounds its own wait.
        let worker_deadline = self.config.worker_shutdown_timeout.min(remaining(started));
        report.workers_signalled = endpoints.len();
        let reports: Vec<HostShutdownReport> =
            futures::future::join_all(endpoints.iter().map(|ep| ep.shutdown(worker_deadline)))
                .await;
        for r in &reports {
            report.turns_aborted += r.aborted;
            report.leaked_tasks += r.leaked_tasks;
        }

        // 3. apply what the workers reported.
        self.flush(remaining(started).min(Duration::from_secs(5)))
            .await;

        // 4. anything still tracked never reported: persist it for recovery.
        let stragglers: Vec<(craft_domain::ids::SessionId, ActiveRuntime)> = lock(&self.state)
            .active
            .iter()
            .map(|(s, a)| (*s, a.clone()))
            .collect();
        for (session, ar) in stragglers {
            if let Err(e) = self
                .mark_runtime_for_recovery(session, &ar, "shutdown")
                .await
            {
                tracing::warn!(
                    component = "supervisor",
                    session_id = %session,
                    error = %e,
                    "could not mark a runtime for recovery at shutdown"
                );
            }
        }

        // 5. managed processes, per policy.
        if let Some(manager) = &self.process_manager {
            report.processes = Some(manager.shutdown(remaining(started)).await);
        }
    }

    /// Force the owned tasks down after the graceful sequence (or its
    /// deadline). Returns the number that did not stop.
    pub(super) async fn stop_tasks(self: &Arc<Self>, tasks: Tasks) -> usize {
        self.root.cancel();
        let mut leaked = 0;
        let join = |h: JoinHandle<()>| async move {
            let abort = h.abort_handle();
            match tokio::time::timeout(Duration::from_secs(2), h).await {
                Ok(_) => 0,
                Err(_) => {
                    abort.abort();
                    1
                }
            }
        };
        leaked += join(tasks.consumer).await;
        if let Some(m) = tasks.monitor {
            leaked += join(m).await;
        }
        let mut delayed = std::mem::take(&mut *lock(&self.delayed));
        delayed.abort_all();
        while delayed.join_next().await.is_some() {}
        leaked
    }
}
