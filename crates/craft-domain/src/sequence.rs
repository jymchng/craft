//! Per-session event sequence numbers, runtime generations and ordinals.
//!
//! * [`Sequence`] -- 1-based, strictly monotonic per session, gapless. Assigned
//!   by the event store at append time, never by producers.
//! * [`Generation`] -- 1-based runtime generation. Incremented every time a
//!   runtime is replaced; used for fencing stale workers.
//! * [`Ordinal`] -- 1-based position of a turn or item within its parent.

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::errors::{ConflictError, ValidationError};

macro_rules! define_counter {
    ($(#[$meta:meta])* $name:ident, $label:literal) => {
        $(#[$meta])*
        #[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "u64", into = "u64")]
        pub struct $name(u64);

        impl $name {
            /// The first valid value (1).
            pub const FIRST: Self = Self(1);

            /// Construct from a raw value; zero is rejected.
            pub fn new(value: u64) -> Result<Self, ValidationError> {
                if value == 0 {
                    Err(ValidationError::new($label, "must be >= 1"))
                } else {
                    Ok(Self(value))
                }
            }

            /// Raw numeric value.
            #[must_use]
            pub const fn get(self) -> u64 {
                self.0
            }

            /// The following value, or `None` on overflow.
            #[must_use]
            pub const fn checked_next(self) -> Option<Self> {
                match self.0.checked_add(1) {
                    Some(n) => Some(Self(n)),
                    None => None,
                }
            }

            /// The following value, saturating at `u64::MAX`.
            #[must_use]
            pub const fn next(self) -> Self {
                Self(self.0.saturating_add(1))
            }

            /// Whether `other` is the immediate successor of `self`.
            #[must_use]
            pub const fn is_followed_by(self, other: Self) -> bool {
                matches!(self.0.checked_add(1), Some(n) if n == other.0)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0)
            }
        }

        impl fmt::Debug for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}({})", stringify!($name), self.0)
            }
        }

        impl TryFrom<u64> for $name {
            type Error = ValidationError;

            fn try_from(value: u64) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for u64 {
            fn from(v: $name) -> u64 {
                v.0
            }
        }
    };
}

define_counter!(
    /// Per-session, 1-based, strictly monotonic event sequence number.
    Sequence,
    "sequence"
);
define_counter!(
    /// Runtime generation, incremented whenever a runtime is replaced.
    Generation,
    "generation"
);
define_counter!(
    /// 1-based position of a turn or item inside its parent.
    Ordinal,
    "ordinal"
);

impl Generation {
    /// Generation of a freshly created runtime.
    pub const INITIAL: Self = Self::FIRST;

    /// Reject a write made under an older generation than `current`.
    ///
    /// Writers holding a newer generation than the store knows about are also
    /// rejected: the store is the authority and must have seen the bump first.
    pub fn ensure_current(self, current: Generation) -> Result<(), ConflictError> {
        if self == current {
            Ok(())
        } else {
            Err(ConflictError::StaleGeneration {
                presented: self,
                current,
            })
        }
    }
}

/// Tracks the highest sequence seen/assigned for one session and enforces
/// gapless monotonic progression.
///
/// The event store uses [`allocate`](Self::allocate) when appending; consumers
/// (clients, replicas) use [`observe`](Self::observe) to detect gaps and
/// duplicates.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SequenceCounter {
    last: Option<Sequence>,
}

impl SequenceCounter {
    /// A counter that has not yet seen any event.
    #[must_use]
    pub const fn new() -> Self {
        Self { last: None }
    }

    /// Resume from a known last sequence.
    #[must_use]
    pub const fn resume_from(last: Option<Sequence>) -> Self {
        Self { last }
    }

    /// Highest sequence seen/assigned so far.
    #[must_use]
    pub const fn last(&self) -> Option<Sequence> {
        self.last
    }

    /// The sequence the next event must carry.
    #[must_use]
    pub fn expected_next(&self) -> Sequence {
        match self.last {
            None => Sequence::FIRST,
            Some(s) => s.next(),
        }
    }

    /// Assign and record the next sequence number.
    pub fn allocate(&mut self) -> Sequence {
        let next = self.expected_next();
        self.last = Some(next);
        next
    }

    /// Record an observed sequence, which must be exactly the expected next one.
    pub fn observe(&mut self, seq: Sequence) -> Result<(), ConflictError> {
        let expected = self.expected_next();
        if seq == expected {
            self.last = Some(seq);
            Ok(())
        } else {
            Err(ConflictError::SequenceMismatch {
                expected,
                actual: seq,
            })
        }
    }
}

/// Whether `seqs` is strictly increasing by exactly one at every step.
#[must_use]
pub fn is_contiguous(seqs: &[Sequence]) -> bool {
    seqs.windows(2).all(|w| w[0].is_followed_by(w[1]))
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn zero_is_rejected() {
        assert!(Sequence::new(0).is_err());
        assert!(serde_json::from_str::<Sequence>("0").is_err());
        assert_eq!(Sequence::new(1).unwrap(), Sequence::FIRST);
        assert!(Generation::new(0).is_err());
        assert!(Ordinal::new(0).is_err());
    }

    #[test]
    fn serde_is_plain_number() {
        let s = Sequence::new(104).unwrap();
        assert_eq!(serde_json::to_string(&s).unwrap(), "104");
        assert_eq!(serde_json::from_str::<Sequence>("104").unwrap(), s);
    }

    #[test]
    fn counter_allocates_from_one() {
        let mut c = SequenceCounter::new();
        assert_eq!(c.allocate().get(), 1);
        assert_eq!(c.allocate().get(), 2);
        assert_eq!(c.last().map(Sequence::get), Some(2));
    }

    #[test]
    fn observe_rejects_gaps_and_duplicates() {
        let mut c = SequenceCounter::resume_from(Some(Sequence::new(5).unwrap()));
        assert!(c.observe(Sequence::new(5).unwrap()).is_err());
        assert!(c.observe(Sequence::new(7).unwrap()).is_err());
        assert!(c.observe(Sequence::new(6).unwrap()).is_ok());
    }

    #[test]
    fn generation_fencing() {
        let g1 = Generation::INITIAL;
        let g2 = g1.next();
        assert!(g2.ensure_current(g2).is_ok());
        assert!(matches!(
            g1.ensure_current(g2),
            Err(ConflictError::StaleGeneration { .. })
        ));
        assert!(g2.ensure_current(g1).is_err());
    }

    #[test]
    fn overflow_is_handled() {
        let max = Sequence::new(u64::MAX).unwrap();
        assert_eq!(max.checked_next(), None);
        assert_eq!(max.next(), max);
        assert!(!max.is_followed_by(max));
    }

    proptest! {
        #[test]
        fn allocation_is_monotonic_and_contiguous(n in 1usize..200) {
            let mut c = SequenceCounter::new();
            let seqs: Vec<Sequence> = (0..n).map(|_| c.allocate()).collect();
            prop_assert!(is_contiguous(&seqs));
            prop_assert!(seqs.windows(2).all(|w| w[0] < w[1]));
            prop_assert_eq!(seqs[0], Sequence::FIRST);
            prop_assert_eq!(c.last(), seqs.last().copied());
        }

        #[test]
        fn observe_accepts_exactly_the_next(start in 1u64..1_000_000, delta in 0u64..5) {
            let last = Sequence::new(start).unwrap();
            let mut c = SequenceCounter::resume_from(Some(last));
            let candidate = Sequence::new(start + delta).unwrap();
            let r = c.observe(candidate);
            prop_assert_eq!(r.is_ok(), delta == 1);
        }

        #[test]
        fn serde_roundtrip(v in 1u64..u64::MAX) {
            let s = Sequence::new(v).unwrap();
            let json = serde_json::to_string(&s).unwrap();
            prop_assert_eq!(serde_json::from_str::<Sequence>(&json).unwrap(), s);
        }
    }
}
