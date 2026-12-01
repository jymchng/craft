//! Runtime status and recovery state.

use super::state_machine;

state_machine! {
    /// Status of a [`Runtime`](crate::entities::Runtime).
    ///
    /// A runtime is *replaced*, not resurrected: when recovery succeeds the
    /// runtime goes `Recovering -> Starting` and its
    /// [`Generation`](crate::Generation) is incremented, which fences out any
    /// stale worker still holding the previous generation.
    pub enum RuntimeStatus ("runtime_status", initial = Created) {
        /// Record exists; no worker assigned/started yet.
        Created = "created" => [Starting, Terminated, Failed],
        /// Worker is bringing the runtime up.
        Starting = "starting" => [Running, Terminating, Failed],
        /// Healthy and heartbeating.
        Running = "running" => [Stalled, Recovering, Terminating, Terminated, Failed],
        /// Heartbeats missed; ownership uncertain.
        Stalled = "stalled" => [Running, Recovering, Terminating, Terminated, Failed],
        /// Supervisor is replacing the worker/runtime.
        Recovering = "recovering" => [Starting, Terminated, Failed],
        /// Shutdown requested, awaiting confirmation.
        Terminating = "terminating" => [Terminated, Failed],
        /// Stopped cleanly. Terminal.
        Terminated = "terminated" => [],
        /// Stopped abnormally and not recoverable. Terminal.
        Failed = "failed" => []
    }
}

state_machine! {
    /// Recovery progress of a runtime.
    ///
    /// Recoverable *logical* state (events, checkpoints, pending approvals) is
    /// distinguished from non-recoverable OS state: `Unrecoverable` means the
    /// runtime's work cannot be reconstructed and the session must be
    /// failed/interrupted explicitly.
    pub enum RecoveryState ("recovery_state", initial = NotRequired) {
        /// No recovery has been needed.
        NotRequired = "not_required" => [Pending],
        /// Recovery has been scheduled.
        Pending = "pending" => [InProgress, Unrecoverable],
        /// A replacement is being established.
        InProgress = "in_progress" => [Recovered, Pending, Unrecoverable],
        /// Recovery succeeded; may need recovery again later.
        Recovered = "recovered" => [Pending],
        /// Recovery is impossible. Terminal.
        Unrecoverable = "unrecoverable" => []
    }
}

impl RuntimeStatus {
    /// Whether a worker may still legitimately publish events for this runtime.
    #[must_use]
    pub fn accepts_worker_writes(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running | Self::Stalled | Self::Terminating
        )
    }
}

#[cfg(test)]
mod tests {
    use super::RuntimeStatus::{self, *};
    use super::{RecoveryState, RecoveryState as R};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn runtime_full_matrix() {
        let mut v = vec![];
        for (from, tos) in [
            (Created, vec![Starting, Terminated, Failed]),
            (Starting, vec![Running, Terminating, Failed]),
            (
                Running,
                vec![Stalled, Recovering, Terminating, Terminated, Failed],
            ),
            (
                Stalled,
                vec![Running, Recovering, Terminating, Terminated, Failed],
            ),
            (Recovering, vec![Starting, Terminated, Failed]),
            (Terminating, vec![Terminated, Failed]),
            (Terminated, vec![]),
            (Failed, vec![]),
        ] {
            v.extend(tos.into_iter().map(|t| (from, t)));
        }
        assert_matrix::<RuntimeStatus>(&v);
    }

    #[test]
    fn recovery_full_matrix() {
        assert_matrix::<RecoveryState>(&[
            (R::NotRequired, R::Pending),
            (R::Pending, R::InProgress),
            (R::Pending, R::Unrecoverable),
            (R::InProgress, R::Recovered),
            (R::InProgress, R::Pending),
            (R::InProgress, R::Unrecoverable),
            (R::Recovered, R::Pending),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<RuntimeStatus>();
        assert_well_formed::<RecoveryState>();
    }

    #[test]
    fn terminated_runtimes_reject_worker_writes() {
        assert!(Running.accepts_worker_writes());
        assert!(!Terminated.accepts_worker_writes());
        assert!(!Failed.accepts_worker_writes());
        assert!(!Recovering.accepts_worker_writes());
        assert!(!Created.accepts_worker_writes());
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<RuntimeStatus>(&w);
            run_walk::<RecoveryState>(&w);
        }
    }
}
