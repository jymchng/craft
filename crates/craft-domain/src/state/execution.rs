//! Execution status (PRD 04 §3.3).

use super::state_machine;

state_machine! {
    /// Status of an [`Execution`](crate::entities::Execution): one logical
    /// attempt at doing work in a session.
    ///
    /// A failed execution stays `Failed` and inspectable forever; a retry is a
    /// **new** execution (kind `Retry`) that points at it through
    /// `parent_execution_id`. `Interrupted` is the only non-terminal pause
    /// state: recovery moves it back to `Running` (event `execution.recovered`)
    /// or gives up (`Failed`).
    pub enum ExecutionStatus ("execution_status", initial = Created) {
        /// Registered, not yet running.
        Created = "created" => [Running, Failed],
        /// Work in progress.
        Running = "running" => [Completed, Failed, Interrupted],
        /// Paused by a runtime loss, restart or user interrupt.
        Interrupted = "interrupted" => [Running, Failed],
        /// Finished successfully. Terminal.
        Completed = "completed" => [],
        /// Failed (including recovery giving up or explicit cancellation,
        /// distinguished by the error code). Terminal.
        Failed = "failed" => []
    }
}

#[cfg(test)]
mod tests {
    use super::ExecutionStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        assert_matrix::<ExecutionStatus>(&[
            (Created, Running),
            (Created, Failed),
            (Running, Completed),
            (Running, Failed),
            (Running, Interrupted),
            (Interrupted, Running),
            (Interrupted, Failed),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ExecutionStatus>();
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<ExecutionStatus>(&w);
        }
    }
}
