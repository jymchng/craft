//! Managed process status (PRD §7.6).

use super::state_machine;

state_machine! {
    /// Status of a managed [`ProcessRecord`](crate::entities::ProcessRecord).
    ///
    /// `Lost` models the honest outcome of a daemon/host restart: the
    /// platform cannot assume an OS process survived, so a reconciler marks it
    /// `Lost` until it positively learns the real outcome (`Exited` or
    /// `Terminated`). A restart of a process is a *new* record.
    pub enum ProcessStatus ("process_status", initial = Starting) {
        /// Spawn requested.
        Starting = "starting" => [Running, Failed],
        /// Process is alive.
        Running = "running" => [Stopping, Exited, Terminated, Failed, Lost],
        /// Stop/kill signal sent; awaiting exit.
        Stopping = "stopping" => [Exited, Terminated, Failed, Lost],
        /// Exited on its own (see exit code). Terminal.
        Exited = "exited" => [],
        /// Killed by signal/stop request. Terminal.
        Terminated = "terminated" => [],
        /// Could not be started or supervised. Terminal.
        Failed = "failed" => [],
        /// Supervisor lost track of the process (e.g. after restart).
        Lost = "lost" => [Exited, Terminated]
    }
}

impl ProcessStatus {
    /// Whether the process may still be consuming OS resources.
    #[must_use]
    pub fn is_live(self) -> bool {
        matches!(
            self,
            Self::Starting | Self::Running | Self::Stopping | Self::Lost
        )
    }
}

#[cfg(test)]
mod tests {
    use super::ProcessStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        let mut v = vec![];
        for (from, tos) in [
            (Starting, vec![Running, Failed]),
            (Running, vec![Stopping, Exited, Terminated, Failed, Lost]),
            (Stopping, vec![Exited, Terminated, Failed, Lost]),
            (Exited, vec![]),
            (Terminated, vec![]),
            (Failed, vec![]),
            (Lost, vec![Exited, Terminated]),
        ] {
            v.extend(tos.into_iter().map(|t| (from, t)));
        }
        assert_matrix::<ProcessStatus>(&v);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ProcessStatus>();
    }

    #[test]
    fn liveness() {
        assert!(Lost.is_live());
        assert!(!Exited.is_live());
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<ProcessStatus>(&w);
        }
    }
}
