//! Agent delegation status (PRD §14.2).

use super::state_machine;

state_machine! {
    /// Status of an [`AgentDelegation`](crate::entities::AgentDelegation).
    ///
    /// `Failed -> Pending` models "retry failed delegations" (PRD §14.4); the
    /// delegation's attempt counter is incremented by the entity.
    pub enum DelegationStatus ("delegation_status", initial = Pending) {
        /// Created; child session not yet working on it.
        Pending = "pending" => [Running, Failed, Cancelled],
        /// The child session is executing the task.
        Running = "running" => [Completed, Failed, Cancelled, TimedOut],
        /// Result collected. Terminal.
        Completed = "completed" => [],
        /// Child failed or could not start; may be retried.
        Failed = "failed" => [Pending],
        /// Cancelled by the parent or by policy. Terminal.
        Cancelled = "cancelled" => [],
        /// The attempt ran past its wall-clock limit; the child was
        /// cancelled. Terminal.
        TimedOut = "timed_out" => []
    }
}

#[cfg(test)]
mod tests {
    use super::DelegationStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        assert_matrix::<DelegationStatus>(&[
            (Pending, Running),
            (Pending, Failed),
            (Pending, Cancelled),
            (Running, Completed),
            (Running, Failed),
            (Running, Cancelled),
            (Running, TimedOut),
            (Failed, Pending),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<DelegationStatus>();
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<DelegationStatus>(&w);
        }
    }
}
