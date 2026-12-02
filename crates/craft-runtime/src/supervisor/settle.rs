//! Handling of what workers report: a turn ended.
//!
//! The worker already persisted whatever it was allowed to (see
//! [`Settlement`]); the supervisor's job is the runtime-level follow-up:
//! finalize the runtime record, return the worker's slot, decide on retries,
//! park or resume, and start the next queued work.

use std::sync::Arc;

use craft_application::ports::{AppendOptions, WriteBatch};
use craft_application::ports::{PortError, PortResult, TurnOutcome, WorkerGateway};
use craft_domain::entities::{ErrorInfo, OperationKind, RecoveryClass, classify_incomplete};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::RuntimeRecoveringPayload;
use craft_domain::ids::SessionId;
use craft_domain::state::{ApprovalStatus, ToolExecutionStatus};

use super::inner::{ActiveRuntime, Finalize, SupInner, lock};
use crate::worker::{HostEvent, REQUIRES_INTERVENTION_CODE, Settlement};

/// Runtime metadata key counting how often the turn was started.
pub(super) const ATTEMPTS_KEY: &str = "craft.turn_attempts";

impl SupInner {
    /// Apply one worker report.
    pub(super) async fn handle_host_event(self: &Arc<Self>, event: HostEvent) {
        let HostEvent::TurnEnded(report) = event;
        let session = report.token.session_id;
        let current = lock(&self.state)
            .active
            .get(&session)
            .filter(|a| a.token == report.token)
            .cloned();
        let Some(active) = current else {
            // A report from a runtime we no longer track (already recovered,
            // replaced or shut down): nothing to do, the durable state is
            // authoritative.
            tracing::debug!(
                component = "supervisor",
                session_id = %session,
                settlement = ?report.settlement,
                "ignoring a report from an untracked runtime"
            );
            self.bump();
            return;
        };
        if let Err(e) = self
            .apply_settlement(session, active, report.settlement)
            .await
        {
            tracing::warn!(
                component = "supervisor",
                session_id = %session,
                error = %e,
                "applying a turn settlement failed; the monitor will recover the runtime"
            );
        }
        self.dispatch().await;
        self.bump();
    }

    async fn apply_settlement(
        self: &Arc<Self>,
        session: SessionId,
        active: ActiveRuntime,
        settlement: Settlement,
    ) -> PortResult<()> {
        let runtime = active.token.runtime_id;
        match settlement {
            Settlement::Completed
            | Settlement::Failed(_)
            | Settlement::Interrupted
            | Settlement::Cancelled => {
                self.take_active(&session).await;
                self.finalize_runtime(&runtime, &Finalize::Terminated("turn ended".to_owned()))
                    .await?;
            }
            Settlement::Panicked(error) => {
                self.take_active(&session).await;
                self.metrics.worker_restart("panic");
                self.finalize_runtime(&runtime, &Finalize::Failed { error, emit: false })
                    .await?;
            }
            Settlement::NeedsIntervention(reason) => {
                self.take_active(&session).await;
                self.metrics.recovery("requires_intervention");
                self.finalize_runtime(
                    &runtime,
                    &Finalize::Failed {
                        error: ErrorInfo::new(REQUIRES_INTERVENTION_CODE, reason),
                        emit: false,
                    },
                )
                .await?;
            }
            Settlement::AwaitingApproval(approval_id) => {
                self.take_active(&session).await;
                self.finalize_runtime(
                    &runtime,
                    &Finalize::Terminated("parked on a pending approval".to_owned()),
                )
                .await?;
                // Lost wake-up: the approval may have been decided while the
                // worker was still winding down.
                let approval = self.ports.approvals.get(&approval_id).await?;
                if approval.status != ApprovalStatus::Pending {
                    lock(&self.state).resumes.insert(session);
                }
            }
            Settlement::RetryRequested(error) => {
                self.handle_retry(session, active, error).await?;
            }
            Settlement::LeaseLost => {
                self.fence_and_recover(session, "lease_lost", Some(active.worker))
                    .await?;
            }
            Settlement::PersistFailed(message) => {
                tracing::warn!(
                    component = "supervisor",
                    session_id = %session,
                    error = %message,
                    "worker could not persist a turn end; recovering the runtime"
                );
                self.fence_and_recover(session, "persist_failed", Some(active.worker))
                    .await?;
            }
            Settlement::ShutdownInterrupted => {
                self.mark_runtime_for_recovery(session, &active, "worker_shutdown")
                    .await?;
                if !lock(&self.state).stopped {
                    lock(&self.state).resumes.insert(session);
                }
            }
            Settlement::Abandoned => {
                // We told the worker to stop; the fence path owns the rest.
            }
        }
        Ok(())
    }

    /// A retryable turn failure: reschedule up to the attempt budget, else
    /// finalize the turn as failed.
    async fn handle_retry(
        self: &Arc<Self>,
        session: SessionId,
        active: ActiveRuntime,
        error: ErrorInfo,
    ) -> PortResult<()> {
        let token = active.token;
        let rt = self.ports.runtimes.get(&token.runtime_id).await?;
        let attempts = rt
            .metadata
            .get(ATTEMPTS_KEY)
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1);
        if self.has_unresolved_side_effects(&session).await? {
            // Never blindly repeat: let recovery classify and interrupt.
            return self
                .fence_and_recover(
                    session,
                    "retry_blocked_by_side_effects",
                    Some(active.worker),
                )
                .await;
        }
        if attempts < u64::from(self.config.max_turn_attempts) {
            let mut next = rt.clone();
            next.metadata
                .insert(ATTEMPTS_KEY.to_owned(), serde_json::json!(attempts + 1));
            next.begin_recovery().map_err(PortError::from)?;
            let event = self.runtime_event(
                &rt,
                EventPayload::RuntimeRecovering(RuntimeRecoveringPayload {
                    reason: format!("retryable_failure:{}", error.code),
                }),
            )?;
            let batch = WriteBatch::new()
                .runtime(next, Some(rt.generation))
                .append_events(session, vec![event], AppendOptions::default());
            self.ports.uow.commit(batch).await?;
            let _ = self.ports.leases.release(&token, self.now()).await;
            self.take_active(&session).await;
            self.metrics.recovery("retry");
            if self.config.retry_delay.is_zero() {
                lock(&self.state).resumes.insert(session);
            } else {
                self.spawn_delayed(self.config.retry_delay, session);
            }
        } else {
            // Budget exhausted: the supervisor finalizes the turn under the
            // token it issued (the lease is still held).
            self.gateway
                .finish_turn(&token, &active.turn_id, TurnOutcome::Failed(error.clone()))
                .await?;
            let _ = self.ports.leases.release(&token, self.now()).await;
            self.take_active(&session).await;
            self.finalize_runtime(
                &token.runtime_id,
                &Finalize::Failed {
                    error: ErrorInfo::new(error.code.clone(), "retry budget exhausted"),
                    emit: true,
                },
            )
            .await?;
        }
        Ok(())
    }

    /// Whether a side-effecting operation of `session` has no recorded
    /// outcome (PRD 04 §10.5: such work is never retried automatically).
    pub(super) async fn has_unresolved_side_effects(
        &self,
        session: &SessionId,
    ) -> PortResult<bool> {
        for t in self.ports.tool_executions.list_incomplete(session).await? {
            if t.status != ToolExecutionStatus::Running {
                continue;
            }
            let class = classify_incomplete(
                OperationKind::ToolExecution,
                t.side_effect_class,
                t.has_recorded_result(),
            );
            if matches!(
                class,
                RecoveryClass::RequiresIntervention | RecoveryClass::CannotResume
            ) {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
