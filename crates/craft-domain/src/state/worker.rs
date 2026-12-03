//! Worker status (PRD §7.2).

use super::state_machine;

state_machine! {
    /// Status of a [`Worker`](crate::entities::Worker).
    ///
    /// Load ("busy") is derived from capacity, not a status. `Unhealthy`
    /// workers receive no new assignments; `Draining` workers finish what they
    /// have and then go `Offline`.
    pub enum WorkerStatus ("worker_status", initial = Registering) {
        /// Registered, not yet confirmed ready.
        Registering = "registering" => [Ready, Offline],
        /// Healthy; accepts assignments while capacity remains.
        Ready = "ready" => [Draining, Unhealthy, Offline],
        /// Heartbeats missed or health checks failing.
        Unhealthy = "unhealthy" => [Ready, Draining, Offline],
        /// No new assignments; finishing current work.
        Draining = "draining" => [Offline],
        /// Gone. May re-register.
        Offline = "offline" => [Registering]
    }
}

impl WorkerStatus {
    /// Whether the worker may receive new assignments.
    #[must_use]
    pub fn accepts_assignments(self) -> bool {
        self == Self::Ready
    }
}

#[cfg(test)]
mod tests {
    use super::WorkerStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        assert_matrix::<WorkerStatus>(&[
            (Registering, Ready),
            (Registering, Offline),
            (Ready, Draining),
            (Ready, Unhealthy),
            (Ready, Offline),
            (Unhealthy, Ready),
            (Unhealthy, Draining),
            (Unhealthy, Offline),
            (Draining, Offline),
            (Offline, Registering),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<WorkerStatus>();
    }

    #[test]
    fn only_ready_accepts_assignments() {
        assert!(Ready.accepts_assignments());
        assert!(!Unhealthy.accepts_assignments());
        assert!(!Draining.accepts_assignments());
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<WorkerStatus>(&w);
        }
    }
}
