//! [`RemoteWorkerEndpoint`]: the supervisor's view of a worker in another
//! process. It implements the same transport-agnostic [`WorkerEndpoint`] as
//! the in-process [`WorkerHost`](crate::worker::WorkerHost), over the worker
//! channel.
//!
//! # What the endpoint tracks
//!
//! The sessions it handed to the worker and has not seen settle. That set is
//! the authority for the channel's read authorization (a worker may read only
//! sessions it runs) and the input of [`declare_dead`](RemoteWorkerEndpoint::declare_dead):
//! when the worker process is known to be gone, every tracked turn is reported
//! as `PersistFailed`, which makes the supervisor fence (release the lease,
//! bump the generation on resume) and recover it: classification decides
//! between "resume on another worker" and "needs intervention"; nothing is
//! re-run blindly. A worker that is merely silent (hung, stopped) is handled by
//! the ordinary lease expiry in the supervisor's monitor.
//!
//! # Ownership
//!
//! | Task | Owner | Stops when |
//! |---|---|---|
//! | one task per in-flight `assign` answer | the endpoint's `JoinSet` | answer, channel closed; aborted on drop / `declare_dead` |

use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use craft_domain::entities::FencingToken;
use craft_domain::ids::{SessionId, TurnId, WorkerId, WorkspaceId};
use tokio::sync::mpsc;
use tokio::task::JoinSet;

use super::peer::RpcPeer;
use super::wire::{
    AssignAnswer, DaemonNotice, DaemonRequest, WireShutdownReport, WireStopResult, from_value,
    to_value,
};
use crate::seam::{SteerMessage, TurnAssignment};
use crate::worker::{
    AssignError, CancelMode, DeliverError, HostEvent, HostShutdownReport, Settlement, StopResult,
    TurnReport, WorkerEndpoint,
};

/// Settlement message used when the worker process is gone.
pub const WORKER_LOST_MESSAGE: &str = "worker process lost";

/// Tunables of a [`RemoteWorkerEndpoint`].
#[derive(Debug, Clone)]
pub struct EndpointConfig {
    /// Upper bound of a `stop_turn` round trip (cancel grace plus margin).
    pub stop_timeout: Duration,
    /// Upper bound of an `assign` round trip.
    pub assign_timeout: Duration,
    /// Margin added to the shutdown deadline for the round trip.
    pub shutdown_margin: Duration,
}

impl Default for EndpointConfig {
    fn default() -> Self {
        Self {
            stop_timeout: Duration::from_secs(12),
            assign_timeout: Duration::from_secs(10),
            shutdown_margin: Duration::from_secs(3),
        }
    }
}

#[derive(Debug, Clone)]
struct Tracked {
    token: FencingToken,
    turn_id: TurnId,
    workspace_id: WorkspaceId,
    workspace_root: std::path::PathBuf,
}

#[derive(Default)]
struct State {
    peer: Option<Arc<RpcPeer>>,
    running: BTreeMap<SessionId, Tracked>,
    dead: bool,
    stopping: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Inner {
    worker_id: WorkerId,
    capacity: usize,
    state: Mutex<State>,
    reports: mpsc::Sender<HostEvent>,
    answers: Mutex<JoinSet<()>>,
    config: EndpointConfig,
}

/// A worker in another process. Cheap to clone. See the module
/// documentation.
#[derive(Clone)]
pub struct RemoteWorkerEndpoint {
    inner: Arc<Inner>,
}

impl fmt::Debug for RemoteWorkerEndpoint {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = lock(&self.inner.state);
        f.debug_struct("RemoteWorkerEndpoint")
            .field("worker_id", &self.inner.worker_id)
            .field("running", &st.running.len())
            .field(
                "connected",
                &st.peer.as_ref().is_some_and(|p| !p.is_closed()),
            )
            .field("dead", &st.dead)
            .finish_non_exhaustive()
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        lock(&self.answers).abort_all();
    }
}

impl RemoteWorkerEndpoint {
    /// An endpoint for `worker_id` reporting to `reports` (the supervisor's
    /// host-event channel).
    #[must_use]
    pub fn new(
        worker_id: WorkerId,
        capacity: u32,
        reports: mpsc::Sender<HostEvent>,
        config: EndpointConfig,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                worker_id,
                capacity: usize::try_from(capacity.max(1)).unwrap_or(usize::MAX),
                state: Mutex::new(State::default()),
                reports,
                answers: Mutex::new(JoinSet::new()),
                config,
            }),
        }
    }

    /// Attach (or replace, after a reconnect) the channel.
    pub fn attach(&self, peer: Arc<RpcPeer>) {
        self.inner.attach(peer);
    }

    /// Whether the worker currently runs (or was handed) a turn of `session`.
    #[must_use]
    pub fn runs_session(&self, session: &SessionId) -> bool {
        self.inner.runs_session(session)
    }

    /// Whether `workspace` belongs to a turn the worker runs.
    #[must_use]
    pub fn runs_workspace(&self, workspace: &WorkspaceId) -> bool {
        self.inner.runs_workspace(workspace)
    }

    /// The running turn of `session` on this worker: its turn and the
    /// workspace root it was assigned.
    #[must_use]
    pub fn assigned_turn(&self, session: &SessionId) -> Option<(TurnId, std::path::PathBuf)> {
        lock(&self.inner.state)
            .running
            .get(session)
            .map(|t| (t.turn_id, t.workspace_root.clone()))
    }

    /// Whether the endpoint was declared dead.
    #[must_use]
    pub fn is_dead(&self) -> bool {
        lock(&self.inner.state).dead
    }

    /// Whether the control plane asked this worker to shut down (its exit
    /// is then expected, not a crash).
    #[must_use]
    pub fn is_stopping(&self) -> bool {
        lock(&self.inner.state).stopping
    }

    /// Forward a report from the worker to the supervisor and stop tracking
    /// the turn. Waits for room in the supervisor's bounded channel.
    pub async fn forward_report(&self, report: TurnReport) {
        self.inner.forward_report(report).await;
    }

    /// The worker process is gone (exited, or unreachable past the reconnect
    /// window). Every tracked turn is reported as `PersistFailed` so the
    /// supervisor fences and recovers it. Idempotent.
    pub async fn declare_dead(&self) {
        self.inner.declare_dead().await;
    }
}

impl Inner {
    fn attach(&self, peer: Arc<RpcPeer>) {
        let mut st = lock(&self.state);
        if !st.dead {
            st.peer = Some(peer);
        }
    }

    fn peer(&self) -> Option<Arc<RpcPeer>> {
        let st = lock(&self.state);
        if st.dead {
            return None;
        }
        st.peer.as_ref().filter(|p| !p.is_closed()).cloned()
    }

    fn runs_session(&self, session: &SessionId) -> bool {
        lock(&self.state).running.contains_key(session)
    }

    fn runs_workspace(&self, workspace: &WorkspaceId) -> bool {
        lock(&self.state)
            .running
            .values()
            .any(|t| t.workspace_id == *workspace)
    }

    async fn forward_report(&self, report: TurnReport) {
        {
            let mut st = lock(&self.state);
            let session = report.token.session_id;
            if st
                .running
                .get(&session)
                .is_some_and(|t| t.token == report.token)
            {
                st.running.remove(&session);
            }
        }
        if self
            .reports
            .send(HostEvent::TurnEnded(report))
            .await
            .is_err()
        {
            tracing::debug!(component = "remote_worker", "no supervisor is listening");
        }
    }

    async fn declare_dead(&self) {
        let (lost, peer) = {
            let mut st = lock(&self.state);
            if st.dead {
                return;
            }
            st.dead = true;
            (std::mem::take(&mut st.running), st.peer.take())
        };
        lock(&self.answers).abort_all();
        if let Some(p) = peer {
            let _ = p.close(Duration::from_millis(200)).await;
        }
        for (_, t) in lost {
            tracing::warn!(
                component = "remote_worker",
                worker_id = %self.worker_id,
                session_id = %t.token.session_id,
                "worker lost with a turn in flight; handing it to recovery"
            );
            let report = TurnReport {
                worker_id: self.worker_id,
                token: t.token,
                turn_id: t.turn_id,
                settlement: Settlement::PersistFailed(WORKER_LOST_MESSAGE.to_owned()),
            };
            if self
                .reports
                .send(HostEvent::TurnEnded(report))
                .await
                .is_err()
            {
                break;
            }
        }
    }

    fn reject_later(self: &Arc<Self>, peer: Arc<RpcPeer>, assignment: TurnAssignment) {
        let this = Arc::clone(self);
        let timeout = self.config.assign_timeout;
        let body = match to_value(&DaemonRequest::Assign {
            assignment: assignment.clone().into(),
        }) {
            Ok(b) => b,
            Err(e) => {
                tracing::error!(component = "remote_worker", error = %e, "cannot encode an assignment");
                return;
            }
        };
        lock(&self.answers).spawn(async move {
            let answer = peer
                .call_with_timeout(body, timeout)
                .await
                .and_then(from_value::<AssignAnswer>);
            let reason = match answer {
                Ok(AssignAnswer::Accepted) => return,
                Ok(other) => format!("worker refused the assignment: {other:?}"),
                Err(e) => format!("assignment not confirmed: {e}"),
            };
            tracing::warn!(
                component = "remote_worker",
                worker_id = %this.worker_id,
                session_id = %assignment.token.session_id,
                reason = %reason,
                "assignment failed after hand-over; recovering the runtime"
            );
            this.forward_report(TurnReport {
                worker_id: this.worker_id,
                token: assignment.token,
                turn_id: assignment.turn_id,
                settlement: Settlement::PersistFailed(reason),
            })
            .await;
        });
        // Reap finished answer tasks.
        let mut set = lock(&self.answers);
        while set.try_join_next().is_some() {}
    }
}

#[async_trait]
impl WorkerEndpoint for RemoteWorkerEndpoint {
    fn worker_id(&self) -> WorkerId {
        self.inner.worker_id
    }

    fn assign(&self, assignment: TurnAssignment) -> Result<(), AssignError> {
        let ep = &self.inner;
        let Some(peer) = ep.peer() else {
            return Err(AssignError::Closed(Box::new(assignment)));
        };
        {
            let mut st = lock(&ep.state);
            if st.stopping {
                return Err(AssignError::Closed(Box::new(assignment)));
            }
            let session = assignment.token.session_id;
            if st.running.contains_key(&session) {
                return Err(AssignError::Duplicate(Box::new(assignment)));
            }
            if st.running.len() >= ep.capacity {
                return Err(AssignError::Full(Box::new(assignment)));
            }
            st.running.insert(
                session,
                Tracked {
                    token: assignment.token,
                    turn_id: assignment.turn_id,
                    workspace_id: assignment.workspace.workspace_id,
                    workspace_root: assignment.workspace.root.clone(),
                },
            );
        }
        ep.reject_later(peer, assignment);
        Ok(())
    }

    async fn stop_turn(&self, session: &SessionId, mode: CancelMode) -> StopResult {
        let ep = &self.inner;
        if !ep.runs_session(session) {
            return StopResult::NotRunning;
        }
        if mode == CancelMode::Abandon {
            // The control plane no longer considers the turn ours, whether or
            // not the worker answers: its reads are refused from now on.
            lock(&ep.state).running.remove(session);
        }
        let Some(peer) = ep.peer() else {
            // Unreachable: it cannot write anything (no channel); a reconnect
            // would find its lease revoked by whoever asked us to stop.
            return StopResult::NotRunning;
        };
        let body = match to_value(&DaemonRequest::Stop {
            session_id: *session,
            mode: mode.into(),
        }) {
            Ok(b) => b,
            Err(_) => return StopResult::Forced,
        };
        let result = peer
            .call_with_timeout(body, ep.config.stop_timeout)
            .await
            .and_then(from_value::<WireStopResult>);
        match result {
            Ok(r) => r.into(),
            Err(e) => {
                tracing::warn!(
                    component = "remote_worker",
                    worker_id = %ep.worker_id,
                    session_id = %session,
                    error = %e,
                    "stop request not confirmed"
                );
                StopResult::Forced
            }
        }
    }

    fn deliver(&self, session: &SessionId, message: SteerMessage) -> Result<(), DeliverError> {
        let ep = &self.inner;
        if !ep.runs_session(session) {
            return Err(DeliverError::NotRunning);
        }
        let Some(peer) = ep.peer() else {
            return Err(DeliverError::Closed);
        };
        // A hint only: the message is already durable (steering item or
        // approval row), so a dropped notice is recovered by the runner.
        let Ok(body) = to_value(&DaemonNotice::Deliver {
            session_id: *session,
            message: message.into(),
        }) else {
            return Err(DeliverError::Closed);
        };
        if peer.notify(body) {
            Ok(())
        } else {
            Err(DeliverError::Full)
        }
    }

    fn running_sessions(&self) -> Vec<SessionId> {
        lock(&self.inner.state).running.keys().copied().collect()
    }

    async fn shutdown(&self, deadline: Duration) -> HostShutdownReport {
        let ep = &self.inner;
        let turns_at_start = {
            let mut st = lock(&ep.state);
            st.stopping = true;
            st.running.len()
        };
        let Some(peer) = ep.peer() else {
            return HostShutdownReport {
                turns_at_start,
                ..HostShutdownReport::default()
            };
        };
        let deadline_ms = u64::try_from(deadline.as_millis()).unwrap_or(u64::MAX);
        let Ok(body) = to_value(&DaemonRequest::Shutdown { deadline_ms }) else {
            return HostShutdownReport::default();
        };
        let answer = peer
            .call_with_timeout(body, deadline + ep.config.shutdown_margin)
            .await
            .and_then(from_value::<WireShutdownReport>);
        // The worker exits once the channel closes: close it now that its
        // reports were delivered (or the answer is overdue).
        let _ = peer.close(Duration::from_millis(500)).await;
        match answer {
            Ok(r) => r.into(),
            Err(e) => {
                tracing::warn!(
                    component = "remote_worker",
                    worker_id = %ep.worker_id,
                    error = %e,
                    "worker did not confirm its shutdown"
                );
                HostShutdownReport {
                    turns_at_start,
                    aborted: turns_at_start,
                    ..HostShutdownReport::default()
                }
            }
        }
    }
}
