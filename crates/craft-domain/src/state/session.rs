//! Session execution status.

use super::state_machine;

state_machine! {
    /// Execution status of a session.
    ///
    /// This is the *execution* state only. Two orthogonal concepts are
    /// deliberately **not** statuses:
    ///
    /// * **Archival** is the `archived_at` flag on the session. An archived
    ///   session keeps the execution status it had (it can only be archived
    ///   while not active).
    /// * **Background / foreground** is the session's
    ///   [`ExecutionMode`](crate::entities::ExecutionMode) combined with its
    ///   attachment state. A `Running` session may be attached or detached.
    ///
    /// `Completed` and `Failed` are *settled* rather than final: a follow-up
    /// turn moves the session back to `Queued`. Only `Cancelled` is terminal.
    pub enum SessionStatus ("session_status", initial = Created) {
        /// Session exists; no work submitted yet.
        Created = "created" => [Queued, Cancelled],
        /// Work is waiting for a runtime/worker.
        Queued = "queued" => [Running, Failed, Cancelled],
        /// A runtime is executing a turn.
        Running = "running" => [
            WaitingForApproval, WaitingForInput, Interrupted, Recovering,
            Completed, Failed, Cancelled
        ],
        /// Blocked on an approval decision (survives restarts).
        WaitingForApproval = "waiting_for_approval" => [
            Running, Interrupted, Recovering, Failed, Cancelled
        ],
        /// Blocked on user input.
        WaitingForInput = "waiting_for_input" => [
            Running, Interrupted, Recovering, Failed, Cancelled
        ],
        /// Execution was interrupted (user request or lost runtime).
        Interrupted = "interrupted" => [Queued, Recovering, Failed, Cancelled],
        /// A replacement runtime is being brought up.
        Recovering = "recovering" => [
            Queued, Running, WaitingForApproval, WaitingForInput,
            Interrupted, Failed, Cancelled
        ],
        /// The last turn finished successfully; a new turn may be queued.
        Completed = "completed" => [Queued],
        /// Execution failed; a retry or follow-up may be queued.
        Failed = "failed" => [Queued],
        /// Cancelled. Terminal.
        Cancelled = "cancelled" => []
    }
}

impl SessionStatus {
    /// Whether the session is consuming (or waiting to consume) execution
    /// resources. Active sessions cannot be archived.
    #[must_use]
    pub fn is_active(self) -> bool {
        matches!(
            self,
            Self::Queued
                | Self::Running
                | Self::WaitingForApproval
                | Self::WaitingForInput
                | Self::Recovering
        )
    }

    /// Whether the status is a stable resting place (no execution pending).
    #[must_use]
    pub fn is_settled(self) -> bool {
        !self.is_active()
    }
}

#[cfg(test)]
mod tests {
    use super::SessionStatus::{self, *};
    use crate::state::StateMachine;
    use crate::state::testing::*;
    use proptest::prelude::*;

    fn expected() -> Vec<(SessionStatus, SessionStatus)> {
        let mut v = vec![];
        for (from, tos) in [
            (Created, vec![Queued, Cancelled]),
            (Queued, vec![Running, Failed, Cancelled]),
            (
                Running,
                vec![
                    WaitingForApproval,
                    WaitingForInput,
                    Interrupted,
                    Recovering,
                    Completed,
                    Failed,
                    Cancelled,
                ],
            ),
            (
                WaitingForApproval,
                vec![Running, Interrupted, Recovering, Failed, Cancelled],
            ),
            (
                WaitingForInput,
                vec![Running, Interrupted, Recovering, Failed, Cancelled],
            ),
            (Interrupted, vec![Queued, Recovering, Failed, Cancelled]),
            (
                Recovering,
                vec![
                    Queued,
                    Running,
                    WaitingForApproval,
                    WaitingForInput,
                    Interrupted,
                    Failed,
                    Cancelled,
                ],
            ),
            (Completed, vec![Queued]),
            (Failed, vec![Queued]),
            (Cancelled, vec![]),
        ] {
            v.extend(tos.into_iter().map(|t| (from, t)));
        }
        v
    }

    #[test]
    fn full_matrix() {
        assert_matrix::<SessionStatus>(&expected());
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<SessionStatus>();
    }

    #[test]
    fn background_and_archived_are_not_statuses() {
        assert!("background".parse::<SessionStatus>().is_err());
        assert!("archived".parse::<SessionStatus>().is_err());
        assert!("idle".parse::<SessionStatus>().is_err());
    }

    #[test]
    fn only_cancelled_is_terminal() {
        let terminal: Vec<_> = SessionStatus::ALL
            .iter()
            .copied()
            .filter(|s| s.is_terminal())
            .collect();
        assert_eq!(terminal, vec![Cancelled]);
    }

    #[test]
    fn completed_is_never_reached_from_a_lost_runtime() {
        // A daemon restart must not silently convert an active session into a
        // completed one: recovery/interruption states have no edge to Completed.
        for s in [
            Recovering,
            Interrupted,
            Queued,
            WaitingForApproval,
            WaitingForInput,
        ] {
            assert!(!s.can_transition_to(Completed), "{s:?}");
        }
        assert!(Running.can_transition_to(Completed));
    }

    #[test]
    fn active_classification() {
        let active: Vec<_> = SessionStatus::ALL
            .iter()
            .copied()
            .filter(|s| s.is_active())
            .collect();
        assert_eq!(
            active,
            vec![
                Queued,
                Running,
                WaitingForApproval,
                WaitingForInput,
                Recovering
            ]
        );
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<SessionStatus>(&w);
        }
    }
}
