//! Tool execution status (PRD §13.2).

use super::state_machine;

state_machine! {
    /// Status of a [`ToolExecution`](crate::entities::ToolExecution).
    ///
    /// Mirrors the tool lifecycle: requested, input validated and permissions
    /// evaluated, optionally awaiting approval, running, then a terminal
    /// outcome. A `Completed` execution is never executed again, even if its
    /// result was not delivered to the client.
    pub enum ToolExecutionStatus ("tool_execution_status", initial = Requested) {
        /// The agent requested the tool; validation and permission checks pending.
        Requested = "requested" => [AwaitingApproval, Running, Denied, Failed, Cancelled],
        /// Waiting for a human decision.
        AwaitingApproval = "awaiting_approval" => [Running, Denied, Failed, Cancelled],
        /// Executing.
        Running = "running" => [Completed, Failed, Cancelled],
        /// Finished successfully. Terminal.
        Completed = "completed" => [],
        /// Failed. Terminal.
        Failed = "failed" => [],
        /// Permission denied (policy or rejected approval). Terminal.
        Denied = "denied" => [],
        /// Cancelled. Terminal.
        Cancelled = "cancelled" => []
    }
}

#[cfg(test)]
mod tests {
    use super::ToolExecutionStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        let mut v = vec![];
        for (from, tos) in [
            (
                Requested,
                vec![AwaitingApproval, Running, Denied, Failed, Cancelled],
            ),
            (AwaitingApproval, vec![Running, Denied, Failed, Cancelled]),
            (Running, vec![Completed, Failed, Cancelled]),
            (Completed, vec![]),
            (Failed, vec![]),
            (Denied, vec![]),
            (Cancelled, vec![]),
        ] {
            v.extend(tos.into_iter().map(|t| (from, t)));
        }
        assert_matrix::<ToolExecutionStatus>(&v);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ToolExecutionStatus>();
    }

    #[test]
    fn denied_tools_never_run() {
        assert!(Denied.transition(Running).is_err());
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<ToolExecutionStatus>(&w);
        }
    }
}
