//! Item status (the transcript *message lifecycle* of PRD 04 §5.3).
//!
//! In this domain a transcript message **is** an [`Item`](crate::entities::Item)
//! (ADR 0010). The PRD 04 lifecycle states map onto this machine one-to-one:
//!
//! | PRD 04 message state | `ItemStatus` | wire name |
//! |---|---|---|
//! | Created | `Created` | `created` |
//! | Streaming | `InProgress` | `in_progress` |
//! | Finalized | `Completed` | `completed` |
//! | Interrupted | `Interrupted` | `interrupted` |
//! | Failed | `Failed` | `failed` |
//! | Redacted | `Redacted` | `redacted` |
//!
//! `Cancelled` predates PRD 04 and is kept (an explicit user/system
//! cancellation, as opposed to an unplanned `Interrupted`).

use super::state_machine;

state_machine! {
    /// Status of a conversation [`Item`](crate::entities::Item).
    ///
    /// Atomic items (e.g. a user message) may go straight from `Created` to
    /// `Completed`. Streaming items pass through `InProgress`; further
    /// *content* updates while `InProgress` are not state transitions (they
    /// are `item.updated` / `item.delta` events).
    ///
    /// `Redacted` is reachable only from a *settled* state (`Completed`,
    /// `Failed`, `Cancelled`, `Interrupted`) and only through
    /// [`Item::redact`](crate::entities::Item::redact), which requires an
    /// explicit, append-only [`RedactionRecord`](crate::entities::RedactionRecord).
    /// Redaction never edits history: the original events remain in the log
    /// (or are erased by the retention workflow, which is itself recorded).
    pub enum ItemStatus ("item_status", initial = Created) {
        /// Item exists.
        Created = "created" => [InProgress, Completed, Failed, Cancelled, Interrupted],
        /// Content is being produced (streaming / executing).
        InProgress = "in_progress" => [Completed, Failed, Cancelled, Interrupted],
        /// Finalized; content is authoritative and immutable.
        Completed = "completed" => [Redacted],
        /// Failed; partial content (if any) is kept un-finalized.
        Failed = "failed" => [Redacted],
        /// Cancelled; partial content (if any) is kept un-finalized.
        Cancelled = "cancelled" => [Redacted],
        /// Stopped by an interruption (client stop, runtime loss, restart)
        /// before it could be finalized; partial content is preserved.
        Interrupted = "interrupted" => [Redacted],
        /// Content withdrawn through an explicit redaction record. Terminal.
        Redacted = "redacted" => []
    }
}

impl ItemStatus {
    /// Whether the item has left `Created`/`InProgress`: its content will not
    /// change any more (apart from redaction).
    #[must_use]
    pub const fn is_settled(self) -> bool {
        !matches!(self, Self::Created | Self::InProgress)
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
            (Created, Interrupted),
            (InProgress, Completed),
            (InProgress, Failed),
            (InProgress, Cancelled),
            (InProgress, Interrupted),
            (Completed, Redacted),
            (Failed, Redacted),
            (Cancelled, Redacted),
            (Interrupted, Redacted),
        ]);
    }

    #[test]
    fn well_formed() {
        assert_well_formed::<ItemStatus>();
    }

    #[test]
    fn settled_set() {
        assert!(!Created.is_settled());
        assert!(!InProgress.is_settled());
        for s in [Completed, Failed, Cancelled, Interrupted, Redacted] {
            assert!(s.is_settled());
        }
    }

    #[test]
    fn redaction_is_never_reachable_from_live_states() {
        assert!(Created.transition(Redacted).is_err());
        assert!(InProgress.transition(Redacted).is_err());
        assert!(Redacted.is_terminal());
    }

    proptest! {
        #[test]
        fn random_walks_stay_valid(w in walk_strategy()) {
            run_walk::<ItemStatus>(&w);
        }
    }
}
