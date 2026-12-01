//! Approval request status (PRD §16).

use super::state_machine;

state_machine! {
    /// Status of an [`ApprovalRequest`](crate::entities::ApprovalRequest).
    ///
    /// Only `Pending` has outgoing edges, and **no edge leads from `Expired`
    /// (or any other resolved state) to `Approved`**: an expired approval can
    /// never silently become approved. A late approver must create a new
    /// request.
    pub enum ApprovalStatus ("approval_status", initial = Pending) {
        /// Awaiting a decision. Survives client disconnects and restarts.
        Pending = "pending" => [Approved, Rejected, Expired, Cancelled],
        /// Approved. Terminal.
        Approved = "approved" => [],
        /// Rejected. Terminal.
        Rejected = "rejected" => [],
        /// Deadline passed without a decision. Terminal.
        Expired = "expired" => [],
        /// Withdrawn (e.g. the turn was cancelled). Terminal.
        Cancelled = "cancelled" => []
    }
}

impl ApprovalStatus {
    /// Whether a decision has been reached or the request is otherwise closed.
    #[must_use]
    pub fn is_resolved(self) -> bool {
        self != Self::Pending
    }
}

#[cfg(test)]
mod tests {
    use super::ApprovalStatus::{self, *};
    use crate::state::testing::*;
    use proptest::prelude::*;

    #[test]
    fn full_matrix() {
        assert_matrix::<ApprovalStatus>(&[
            (Pending, Approved),
            (Pending, Rejected),
            (Pending, Expired),
            (Pending, Cancelled),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ApprovalStatus>();
    }

    #[test]
    fn expired_never_becomes_approved() {
        assert!(Expired.transition(Approved).is_err());
        assert!(Expired.is_terminal());
        for s in [Approved, Rejected, Expired, Cancelled] {
            assert!(s.is_resolved());
            assert!(s.transition(Approved).is_err());
        }
    }

    proptest! {
        #[test]
        fn expired_is_absorbing(w in walk_strategy()) {
            run_walk::<ApprovalStatus>(&w);
            let mut cur = Expired;
            for c in w {
                let target = <ApprovalStatus as crate::state::StateMachine>::ALL[c % 5];
                if let Ok(n) = cur.transition(target) { cur = n; }
                prop_assert_eq!(cur, Expired);
            }
        }
    }
}
