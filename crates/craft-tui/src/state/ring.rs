//! Bounded FIFO buffer used for every scrollback-like collection of the TUI
//! (activity timeline, process logs, tool output, toasts, input history).
//!
//! Memory rule of the TUI: nothing that grows with server traffic is stored in
//! an unbounded collection. A [`RingBuffer`] evicts the oldest element once
//! `capacity` is reached and counts what it dropped, so the UI can say
//! "N earlier lines dropped".

use std::collections::VecDeque;

/// A FIFO with a hard capacity; pushing into a full buffer evicts the oldest
/// element.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RingBuffer<T> {
    capacity: usize,
    items: VecDeque<T>,
    dropped: u64,
}

impl<T> RingBuffer<T> {
    /// Creates a buffer holding at most `capacity` elements (minimum 1).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            items: VecDeque::new(),
            dropped: 0,
        }
    }

    /// Appends `value`, returning the evicted oldest element when full.
    pub fn push(&mut self, value: T) -> Option<T> {
        let evicted = if self.items.len() >= self.capacity {
            self.dropped = self.dropped.saturating_add(1);
            self.items.pop_front()
        } else {
            None
        };
        self.items.push_back(value);
        evicted
    }

    /// Number of stored elements (never more than the capacity).
    #[must_use]
    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// True when nothing is stored.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// The hard capacity.
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.capacity
    }

    /// How many elements were evicted so far.
    #[must_use]
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Oldest-to-newest iteration.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator {
        self.items.iter()
    }

    /// Element at `index` (0 is the oldest).
    #[must_use]
    pub fn get(&self, index: usize) -> Option<&T> {
        self.items.get(index)
    }

    /// The newest element.
    #[must_use]
    pub fn back(&self) -> Option<&T> {
        self.items.back()
    }

    /// Removes and returns the newest element.
    pub fn pop_back(&mut self) -> Option<T> {
        self.items.pop_back()
    }

    /// Removes and returns the oldest element (not counted as dropped).
    pub fn pop_front(&mut self) -> Option<T> {
        self.items.pop_front()
    }

    /// Removes everything and resets the drop counter.
    pub fn clear(&mut self) {
        self.items.clear();
        self.dropped = 0;
    }

    /// Keeps only the elements for which `keep` returns true.
    pub fn retain(&mut self, keep: impl FnMut(&T) -> bool) {
        self.items.retain(keep);
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::RingBuffer;

    #[test]
    fn evicts_oldest_and_counts_drops() {
        let mut ring = RingBuffer::new(2);
        assert_eq!(ring.push(1), None);
        assert_eq!(ring.push(2), None);
        assert_eq!(ring.push(3), Some(1));
        assert_eq!(ring.iter().copied().collect::<Vec<_>>(), vec![2, 3]);
        assert_eq!(ring.dropped(), 1);
        assert_eq!(ring.back(), Some(&3));
    }

    #[test]
    fn zero_capacity_is_clamped_to_one() {
        let mut ring = RingBuffer::new(0);
        ring.push('a');
        ring.push('b');
        assert_eq!(ring.len(), 1);
        assert_eq!(ring.capacity(), 1);
    }

    proptest! {
        #[test]
        fn never_exceeds_capacity(
            capacity in 0usize..64,
            values in proptest::collection::vec(any::<u32>(), 0..512),
        ) {
            let mut ring = RingBuffer::new(capacity);
            for value in &values {
                ring.push(*value);
                prop_assert!(ring.len() <= ring.capacity());
            }
            let kept = ring.len();
            prop_assert_eq!(kept, values.len().min(ring.capacity()));
            prop_assert_eq!(ring.dropped() as usize, values.len() - kept);
            let tail: Vec<u32> = values[values.len() - kept..].to_vec();
            prop_assert_eq!(ring.iter().copied().collect::<Vec<_>>(), tail);
        }
    }
}
