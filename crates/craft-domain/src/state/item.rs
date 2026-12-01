//! Item status.

use super::state_machine;

state_machine! {
    /// Status of a conversation [`Item`](crate::entities::Item).
    ///
    /// Atomic items (e.g. a user message) may go straight from `Created` to
    /// `Completed`. Streaming items pass through `InProgress`; further
    /// *content* updates while `InProgress` are not state transitions (they
    /// are `item.updated` / `item.delta` events).
    pub enum ItemStatus ("item_status", initial = Created) {
        /// Item exists.
        Created = "created" => [InProgress, Completed, Failed, Cancelled],
        /// Content is being produced (streaming / executing).
        InProgress = "in_progress" => [Completed, Failed, Cancelled],
        /// Finalized. Terminal.
        Completed = "completed" => [],
        /// Failed. Terminal.
        Failed = "failed" => [],
        /// Cancelled. Terminal.
        Cancelled = "cancelled" => []
    }
}

#[cfg(test)]
mod tests {
    use super::ItemStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        assert_matrix::<ItemStatus>(&[
            (Created, InProgress),
            (Created, Completed),
            (Created, Failed),
            (Created, Cancelled),
            (InProgress, Completed),
            (InProgress, Failed),
            (InProgress, Cancelled),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ItemStatus>();
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<ItemStatus>(&w);
        }
    }
}
