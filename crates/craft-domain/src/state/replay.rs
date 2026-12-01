//! Replay status (PRD 04 §11).

use super::state_machine;

state_machine! {
    /// Status of a [`ReplayManifest`](crate::entities::ReplayManifest).
    ///
    /// Divergence (`replay.diverged`) is an *observation* made while running,
    /// not a status: a replay that diverges still `Completed`. Cancellation is
    /// recorded as `Failed` with error code `replay.cancelled`.
    pub enum ReplayStatus ("replay_status", initial = Created) {
        /// Manifest persisted; nothing executed.
        Created = "created" => [Running, Failed],
        /// Replay in progress.
        Running = "running" => [Completed, Failed],
        /// Finished (possibly with divergences). Terminal.
        Completed = "completed" => [],
        /// Failed or cancelled. Terminal.
        Failed = "failed" => []
    }
}

#[cfg(test)]
mod tests {
    use super::ReplayStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        assert_matrix::<ReplayStatus>(&[
            (Created, Running),
            (Created, Failed),
            (Running, Completed),
            (Running, Failed),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ReplayStatus>();
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<ReplayStatus>(&w);
        }
    }
}
