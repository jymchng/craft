//! Client-side duplicate and gap detection.

use super::{EventBatch, EventEnvelope, ReplayParams};
use crate::ids::SessionId;

/// A detected hole in the event sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    /// First missing sequence number.
    pub expected: u64,
    /// The sequence (or coverage start + 1) that was received instead.
    pub received: u64,
    /// True the first time this gap is reported; false for follow-up arrivals
    /// while the gap is still open, so callers send only one replay request.
    pub is_new: bool,
}

/// Result of observing one sequence number or coverage range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Observation {
    /// In order; state advanced.
    Accept,
    /// Already processed; skip it (idempotent consumption).
    Duplicate,
    /// Events are missing; request a replay (or a fresh snapshot).
    Gap(Gap),
}

/// Result of processing an [`EventBatch`].
#[derive(Debug, Clone, PartialEq)]
pub enum BatchOutcome<'a> {
    /// The batch advanced the cursor; `fresh` holds the events not seen before
    /// (events already processed, if the batch overlapped, are excluded).
    Accepted {
        /// Events to process, ascending.
        fresh: Vec<&'a EventEnvelope>,
    },
    /// Everything in the batch was already processed.
    Duplicate,
    /// The batch starts beyond the processed cursor.
    Gap(Gap),
}

/// Tracks the highest contiguous sequence a client has processed.
///
/// Two modes are supported and may be mixed:
///
/// * **per-event** ([`observe`](Self::observe)) for unfiltered streams, where
///   every sequence number must arrive;
/// * **coverage** ([`observe_coverage`](Self::observe_coverage) /
///   [`process_batch`](Self::process_batch)) for filtered streams, where the
///   server states which range a batch covers.
///
/// Out-of-order delivery is handled by *not* advancing past a hole: a late
/// event that fills the hole is accepted, and subsequently redelivered later
/// events are accepted in turn.
///
/// ```
/// use craft_protocol::events::{GapDetector, Observation};
///
/// let mut d = GapDetector::new(10);
/// assert_eq!(d.observe(11), Observation::Accept);
/// assert_eq!(d.observe(11), Observation::Duplicate);
/// assert!(matches!(d.observe(14), Observation::Gap(g) if g.expected == 12 && g.is_new));
/// assert_eq!(d.observe(12), Observation::Accept);
/// assert_eq!(d.observe(13), Observation::Accept);
/// assert_eq!(d.observe(14), Observation::Accept);
/// assert_eq!(d.last_sequence(), 14);
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GapDetector {
    last: u64,
    open_gap_until: Option<u64>,
}

impl GapDetector {
    /// Starts with `last_processed` as the cursor (`0` for a fresh session).
    #[must_use]
    pub fn new(last_processed: u64) -> Self {
        Self {
            last: last_processed,
            open_gap_until: None,
        }
    }

    /// The highest contiguous sequence processed; the value to pass as
    /// `after_sequence` when subscribing, replaying or acknowledging.
    #[must_use]
    pub fn last_sequence(&self) -> u64 {
        self.last
    }

    /// Whether a gap has been reported and not yet filled.
    #[must_use]
    pub fn has_open_gap(&self) -> bool {
        self.open_gap_until.is_some()
    }

    /// Re-bases the detector, for example after loading a snapshot following
    /// a `cursor_expired` error or an unrecoverable gap. Clears any open gap.
    pub fn reset(&mut self, sequence: u64) {
        self.last = sequence;
        self.open_gap_until = None;
    }

    /// The replay request that fills the current hole.
    #[must_use]
    pub fn replay_request(&self, session_id: SessionId) -> ReplayParams {
        ReplayParams {
            session_id,
            after_sequence: self.last,
            limit: None,
            filter: None,
        }
    }

    fn note_gap(&mut self, expected: u64, received: u64, until: u64) -> Observation {
        let is_new = self.open_gap_until.is_none();
        self.open_gap_until = Some(self.open_gap_until.map_or(until, |g| g.max(until)));
        Observation::Gap(Gap {
            expected,
            received,
            is_new,
        })
    }

    fn advance(&mut self, to: u64) {
        self.last = to;
        if self.open_gap_until.is_some_and(|g| self.last >= g) {
            self.open_gap_until = None;
        }
    }

    /// Observes a single event sequence number on an unfiltered stream.
    pub fn observe(&mut self, sequence: u64) -> Observation {
        if sequence <= self.last {
            Observation::Duplicate
        } else if sequence == self.last + 1 {
            self.advance(sequence);
            Observation::Accept
        } else {
            self.note_gap(self.last + 1, sequence, sequence)
        }
    }

    /// Observes a coverage range `(after, through]`.
    pub fn observe_coverage(&mut self, after: u64, through: u64) -> Observation {
        if through <= self.last || after >= through {
            Observation::Duplicate
        } else if after <= self.last {
            self.advance(through);
            Observation::Accept
        } else {
            self.note_gap(self.last + 1, after + 1, through)
        }
    }

    /// Processes a batch: determines which events are new and advances the cursor.
    pub fn process_batch<'a>(&mut self, batch: &'a EventBatch) -> BatchOutcome<'a> {
        let before = self.last;
        match self.observe_coverage(batch.after_sequence, batch.through_sequence) {
            Observation::Accept => BatchOutcome::Accepted {
                fresh: batch
                    .events
                    .iter()
                    .filter(|e| e.sequence > before)
                    .collect(),
            },
            Observation::Duplicate => BatchOutcome::Duplicate,
            Observation::Gap(g) => BatchOutcome::Gap(g),
        }
    }
}
