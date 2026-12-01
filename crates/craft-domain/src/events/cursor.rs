//! Event cursors, gap detection and replay resolution (PRD §8.4-8.5).
//!
//! Delivery is at-least-once with de-duplication by sequence. A client
//! remembers the last sequence it processed (its cursor). On (re)connect it
//! presents the cursor; the server resolves it with [`resolve_cursor`] into
//! replay, up-to-date, snapshot-required or invalid.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::errors::ValidationError;
use crate::ids::SessionId;
use crate::sequence::Sequence;

/// "Events up to and including `sequence` of `session_id` have been seen."
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct EventCursor {
    /// Session the cursor belongs to. Cursors are never valid across sessions.
    pub session_id: SessionId,
    /// Last sequence seen.
    pub sequence: Sequence,
}

impl fmt::Display for EventCursor {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}", self.session_id, self.sequence)
    }
}

impl FromStr for EventCursor {
    type Err = ValidationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let bad = |m: &str| ValidationError::new("cursor", m.to_owned());
        let (sid, seq) = s
            .split_once('@')
            .ok_or_else(|| bad("expected `<session_id>@<sequence>`"))?;
        let session_id = sid.parse().map_err(|_| bad("invalid session id"))?;
        let n: u64 = seq.parse().map_err(|_| bad("invalid sequence"))?;
        let sequence = Sequence::new(n)?;
        Ok(Self {
            session_id,
            sequence,
        })
    }
}

/// A discontinuity detected by a consumer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gap {
    /// Events `from..=to` were skipped. The consumer must request replay
    /// starting at `from`, or fetch a fresh snapshot.
    Missing {
        /// First missing sequence.
        from: Sequence,
        /// Last missing sequence.
        to: Sequence,
    },
    /// The event was already processed (duplicate/redelivery) or is older
    /// than the cursor. Idempotent consumers drop it.
    AlreadySeen {
        /// Sequence the consumer expected next.
        expected: Sequence,
        /// Sequence that arrived.
        received: Sequence,
    },
}

/// Compare the next received sequence with the last one processed.
///
/// Returns `None` when `next` is exactly `last_seen + 1` (or `1` when nothing
/// has been seen), i.e. there is no gap and the event should be processed.
#[must_use]
pub fn detect_gap(last_seen: Option<Sequence>, next: Sequence) -> Option<Gap> {
    let expected = last_seen.map_or(Sequence::FIRST, Sequence::next);
    match next.cmp(&expected) {
        std::cmp::Ordering::Equal => None,
        std::cmp::Ordering::Greater => Some(Gap::Missing {
            from: expected,
            // `next > expected >= 1`, so `next.get() - 1 >= 1`.
            to: Sequence::new(next.get().saturating_sub(1)).unwrap_or(expected),
        }),
        std::cmp::Ordering::Less => Some(Gap::AlreadySeen {
            expected,
            received: next,
        }),
    }
}

/// What a server should do for a client presenting a cursor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CursorResolution {
    /// Send events starting at `from` (inclusive), then switch to live.
    Replay {
        /// First sequence to send.
        from: Sequence,
    },
    /// The client has everything; go straight to live delivery.
    UpToDate,
    /// The events the client needs have been compacted/expired. The client
    /// must load a fresh snapshot and continue from its `last_event_sequence`.
    SnapshotRequired {
        /// Earliest sequence still available.
        earliest_available: Sequence,
    },
    /// The cursor is ahead of the session's head: it is from another
    /// timeline (e.g. restored database) or forged. Reject; the client must
    /// resync from a snapshot.
    Invalid {
        /// The session's current head.
        head: Option<Sequence>,
    },
}

/// Resolve a client's cursor against the store.
///
/// * `after` -- the cursor's last-seen sequence (`None` = client has nothing).
/// * `earliest_available` -- first sequence still retained (`None` if the
///   session has no events).
/// * `head` -- last sequence appended (`None` if no events).
///
/// Cursors referring to a different session must be rejected by the caller
/// before this point.
#[must_use]
pub fn resolve_cursor(
    after: Option<Sequence>,
    earliest_available: Option<Sequence>,
    head: Option<Sequence>,
) -> CursorResolution {
    let Some(head) = head else {
        // No events exist at all.
        return match after {
            None => CursorResolution::UpToDate,
            Some(_) => CursorResolution::Invalid { head: None },
        };
    };
    let needed = after.map_or(Sequence::FIRST, Sequence::next);
    if let Some(a) = after {
        if a > head {
            return CursorResolution::Invalid { head: Some(head) };
        }
        if a == head {
            return CursorResolution::UpToDate;
        }
    }
    let earliest = earliest_available.unwrap_or(Sequence::FIRST);
    if needed < earliest {
        CursorResolution::SnapshotRequired {
            earliest_available: earliest,
        }
    } else {
        CursorResolution::Replay { from: needed }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    fn s(n: u64) -> Sequence {
        Sequence::new(n).unwrap()
    }

    #[test]
    fn gap_detection_basic() {
        assert_eq!(detect_gap(None, s(1)), None);
        assert_eq!(detect_gap(Some(s(5)), s(6)), None);
        assert_eq!(
            detect_gap(None, s(3)),
            Some(Gap::Missing {
                from: s(1),
                to: s(2)
            })
        );
        assert_eq!(
            detect_gap(Some(s(5)), s(9)),
            Some(Gap::Missing {
                from: s(6),
                to: s(8)
            })
        );
        assert_eq!(
            detect_gap(Some(s(5)), s(5)),
            Some(Gap::AlreadySeen {
                expected: s(6),
                received: s(5)
            })
        );
        assert_eq!(
            detect_gap(Some(s(5)), s(2)),
            Some(Gap::AlreadySeen {
                expected: s(6),
                received: s(2)
            })
        );
    }

    #[test]
    fn cursor_string_roundtrip() {
        let c = EventCursor {
            session_id: SessionId::new(),
            sequence: s(104),
        };
        let text = c.to_string();
        assert!(text.starts_with("ses_") && text.ends_with("@104"));
        assert_eq!(text.parse::<EventCursor>().unwrap(), c);
        for bad in [
            "",
            "x",
            "ses_x@1",
            "@1",
            &format!("{}@0", c.session_id),
            &format!("{}@-1", c.session_id),
        ] {
            assert!(bad.parse::<EventCursor>().is_err(), "{bad}");
        }
    }

    #[test]
    fn resolve_fresh_client() {
        assert_eq!(
            resolve_cursor(None, Some(s(1)), Some(s(10))),
            CursorResolution::Replay { from: s(1) }
        );
        assert_eq!(resolve_cursor(None, None, None), CursorResolution::UpToDate);
    }

    #[test]
    fn resolve_reconnecting_client() {
        assert_eq!(
            resolve_cursor(Some(s(4)), Some(s(1)), Some(s(10))),
            CursorResolution::Replay { from: s(5) }
        );
        assert_eq!(
            resolve_cursor(Some(s(10)), Some(s(1)), Some(s(10))),
            CursorResolution::UpToDate
        );
    }

    #[test]
    fn resolve_expired_cursor_requires_snapshot() {
        // Events 1..=49 were compacted away.
        assert_eq!(
            resolve_cursor(Some(s(10)), Some(s(50)), Some(s(100))),
            CursorResolution::SnapshotRequired {
                earliest_available: s(50)
            }
        );
        assert_eq!(
            resolve_cursor(None, Some(s(50)), Some(s(100))),
            CursorResolution::SnapshotRequired {
                earliest_available: s(50)
            }
        );
        // Exactly at the retention boundary replay still works.
        assert_eq!(
            resolve_cursor(Some(s(49)), Some(s(50)), Some(s(100))),
            CursorResolution::Replay { from: s(50) }
        );
    }

    #[test]
    fn resolve_future_cursor_is_invalid() {
        assert_eq!(
            resolve_cursor(Some(s(11)), Some(s(1)), Some(s(10))),
            CursorResolution::Invalid { head: Some(s(10)) }
        );
        assert_eq!(
            resolve_cursor(Some(s(1)), None, None),
            CursorResolution::Invalid { head: None }
        );
    }

    proptest! {
        #[test]
        fn consuming_in_order_never_reports_gaps(n in 1u64..500) {
            let mut last = None;
            for i in 1..=n {
                prop_assert_eq!(detect_gap(last, s(i)), None);
                last = Some(s(i));
            }
        }

        #[test]
        fn gap_range_is_exact(last in 1u64..1000, skip in 2u64..50) {
            let next = s(last + skip);
            match detect_gap(Some(s(last)), next) {
                Some(Gap::Missing { from, to }) => {
                    prop_assert_eq!(from.get(), last + 1);
                    prop_assert_eq!(to.get(), last + skip - 1);
                    prop_assert_eq!(to.get() - from.get() + 1, skip - 1);
                }
                other => prop_assert!(false, "unexpected {other:?}"),
            }
        }

        #[test]
        fn resolution_never_replays_beyond_head(
            after in proptest::option::of(1u64..200),
            earliest in 1u64..100,
            head in 1u64..200,
        ) {
            let r = resolve_cursor(after.map(s), Some(s(earliest.min(head))), Some(s(head)));
            if let CursorResolution::Replay { from } = r {
                prop_assert!(from.get() <= head);
                prop_assert!(from.get() >= earliest.min(head));
            }
        }
    }
}
