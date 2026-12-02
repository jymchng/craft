//! Delegation timeouts (`timed_out`), enforced by the control plane.
//!
//! A delegation attempt may carry a wall-clock limit
//! ([`AgentDelegation::timeout_secs`](craft_domain::entities::AgentDelegation)):
//! from the `delegate` tool's `timeout_secs`, the child's
//! `budget.max_duration_secs`, or `[agent.delegation] default_timeout_seconds`,
//! capped by `max_timeout_seconds`. The deadline is fixed when the attempt
//! starts running and stored on the delegation, so it survives restarts.
//!
//! The [`DelegationSweeper`] (owned by the daemon, like the approval
//! sweeper) runs [`OrchestrationService::time_out_overdue`] periodically.
//! For every overdue active delegation it
//!
//! 1. cancels the child session and asks its runtime to stop (the child's
//!    own children follow through the usual cascade);
//! 2. settles the delegation: because the attempt is overdue, the derived
//!    outcome of the cancelled child is `timed_out` (not `cancelled`), so the
//!    parent gets `agent.failed` with code `delegation.timed_out` and, for
//!    `wake_parent` / unconsumed `await_in_turn` deliveries, a wake turn whose
//!    `agent_result` has status `timed_out`. A waiting `delegate` call gets
//!    the same outcome.
//!
//! Both steps are idempotent; a crash between them is settled by the next
//! trigger (the child's cancellation event reaches the settlement reactor,
//! which derives the same `timed_out` outcome) or by the next sweep.

use std::sync::Arc;
use std::time::Duration;

use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::OrchestrationService;
use crate::services::context::ServiceContext;
use crate::services::error::ServiceResult;

/// Most delegations examined by one sweep.
const SWEEP_BATCH: u32 = 500;

impl OrchestrationService {
    /// Time out every overdue active delegation (see the module docs).
    /// Returns how many were timed out. System operation; idempotent.
    pub async fn time_out_overdue(&self) -> ServiceResult<u32> {
        let cmd = self.ctx.system_command("orchestration.time_out");
        let now = self.ctx.now();
        let mut n = 0;
        for d in self.ctx.ports.delegations.list_active(SWEEP_BATCH).await? {
            if !d.is_overdue(now) {
                continue;
            }
            let reason = "the delegation ran past its time limit";
            self.cancel_child_session(&cmd, &d.child_session_id, Some(reason))
                .await?;
            if let Err(e) = self
                .ctx
                .collab
                .runtime_control
                .cancel_work(&d.child_session_id, Some(reason))
                .await
            {
                tracing::warn!(
                    component = "application",
                    operation = cmd.operation,
                    session_id = %d.child_session_id,
                    error = %e,
                    "runtime cancel command failed; the child is already cancelled durably"
                );
            }
            let id = d.id;
            match self.settle_if_final(&cmd, d).await {
                Ok(true) => n += 1,
                Ok(false) => {}
                Err(e) => tracing::warn!(
                    component = "application",
                    operation = cmd.operation,
                    delegation_id = %id,
                    error = %e,
                    "could not settle a timed-out delegation; the next sweep retries"
                ),
            }
        }
        Ok(n)
    }
}

/// Periodic driver of [`OrchestrationService::time_out_overdue`]. Owns no
/// task by itself; see [`start`](Self::start).
#[derive(Debug, Clone)]
pub struct DelegationSweeper {
    orchestration: OrchestrationService,
}

impl DelegationSweeper {
    /// A sweeper over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self {
            orchestration: OrchestrationService::new(ctx),
        }
    }

    /// One pass.
    ///
    /// # Errors
    ///
    /// The delegation store failed.
    pub async fn run_once(&self) -> ServiceResult<u32> {
        self.orchestration.time_out_overdue().await
    }

    /// Start the periodic task (every `interval`), owned by the returned
    /// handle; [`DelegationSweeperHandle::shutdown`] stops it within a
    /// deadline.
    #[must_use]
    pub fn start(ctx: Arc<ServiceContext>, interval: Duration) -> DelegationSweeperHandle {
        let cancel = CancellationToken::new();
        let mut tasks = JoinSet::new();
        let sweeper = Self::new(ctx);
        let token = cancel.clone();
        tasks.spawn(async move {
            loop {
                tokio::select! {
                    () = token.cancelled() => break,
                    () = tokio::time::sleep(interval) => {
                        if let Err(e) = sweeper.run_once().await {
                            tracing::warn!(
                                component = "application",
                                operation = "orchestration.time_out",
                                error = %e,
                                "delegation timeout sweep failed"
                            );
                        }
                    }
                }
            }
        });
        DelegationSweeperHandle { cancel, tasks }
    }
}

/// Owner of the sweeper task. Dropping it cancels and aborts the task.
#[derive(Debug)]
pub struct DelegationSweeperHandle {
    cancel: CancellationToken,
    tasks: JoinSet<()>,
}

impl DelegationSweeperHandle {
    /// Signal shutdown and wait up to `deadline`. `true` for a graceful stop.
    pub async fn shutdown(mut self, deadline: Duration) -> bool {
        self.cancel.cancel();
        let drained = tokio::time::timeout(deadline, async {
            while self.tasks.join_next().await.is_some() {}
        })
        .await
        .is_ok();
        if !drained {
            self.tasks.abort_all();
            while self.tasks.join_next().await.is_some() {}
        }
        drained
    }
}

impl Drop for DelegationSweeperHandle {
    fn drop(&mut self) {
        self.cancel.cancel();
        self.tasks.abort_all();
    }
}
