//! Turn status (PRD §5.6).

use super::state_machine;

state_machine! {
    /// Status of a single [`Turn`](crate::entities::Turn).
    ///
    /// `Completed`, `Failed` and `Cancelled` are terminal. `Interrupted` is
    /// not: an interrupted turn may be re-queued (e.g. after runtime
    /// recovery) or finally failed/cancelled.
    pub enum TurnStatus ("turn_status", initial = Pending) {
        /// Created, not yet scheduled.
        Pending = "pending" => [Queued, Failed, Cancelled],
        /// Waiting for a runtime.
        Queued = "queued" => [Running, Failed, Cancelled],
        /// Executing.
        Running = "running" => [
            WaitingForApproval, WaitingForInput, Completed, Interrupted, Failed, Cancelled
        ],
        /// Blocked on an approval.
        WaitingForApproval = "waiting_for_approval" => [Running, Interrupted, Failed, Cancelled],
        /// Blocked on user input.
        WaitingForInput = "waiting_for_input" => [Running, Interrupted, Failed, Cancelled],
        /// Finished successfully. Terminal.
        Completed = "completed" => [],
        /// Stopped before completion; may be re-queued.
        Interrupted = "interrupted" => [Queued, Failed, Cancelled],
        /// Failed. Terminal.
        Failed = "failed" => [],
        /// Cancelled. Terminal.
        Cancelled = "cancelled" => []
    }
}

impl TurnStatus {
    /// Whether the turn currently occupies the session's single execution slot.
    #[must_use]
    pub fn is_executing(self) -> bool {
        matches!(
            self,
            Self::Running | Self::WaitingForApproval | Self::WaitingForInput
        )
    }
}

#[cfg(test)]
mod tests {
    use super::TurnStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        let mut v = vec![];
        for (from, tos) in [
            (Pending, vec![Queued, Failed, Cancelled]),
            (Queued, vec![Running, Failed, Cancelled]),
            (
                Running,
                vec![
                    WaitingForApproval,
                    WaitingForInput,
                    Completed,
                    Interrupted,
                    Failed,
                    Cancelled,
                ],
            ),
            (
                WaitingForApproval,
                vec![Running, Interrupted, Failed, Cancelled],
            ),
            (
                WaitingForInput,
                vec![Running, Interrupted, Failed, Cancelled],
            ),
            (Completed, vec![]),
            (Interrupted, vec![Queued, Failed, Cancelled]),
            (Failed, vec![]),
            (Cancelled, vec![]),
        ] {
            v.extend(tos.into_iter().map(|t| (from, t)));
        }
        assert_matrix::<TurnStatus>(&v);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<TurnStatus>();
    }

    #[test]
    fn executing_set() {
        assert!(Running.is_executing());
        assert!(WaitingForApproval.is_executing());
        assert!(!Queued.is_executing());
        assert!(!Completed.is_executing());
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<TurnStatus>(&w);
        }
    }
}
