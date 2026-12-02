//! Bounded per-process log buffer and output assembly.
//!
//! The buffer stores already redacted text. Offsets count bytes of the stored
//! text over the whole life of the process (both streams share one offset
//! space), so a client can resume with `logs_since(next_offset)` and detect
//! eviction through [`LogSlice::missed_bytes`].

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use serde::{Deserialize, Serialize};

use crate::executor::StreamKind;

/// One retained piece of output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogChunk {
    /// Offset of the first byte of `text` in the process's output.
    pub offset: u64,
    /// Source stream.
    pub stream: StreamKind,
    /// Redacted text.
    pub text: String,
}

impl LogChunk {
    /// Offset one past the last byte.
    #[must_use]
    pub fn end(&self) -> u64 {
        self.offset + self.text.len() as u64
    }
}

/// Result of a log query.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LogSlice {
    /// Chunks in offset order.
    pub chunks: Vec<LogChunk>,
    /// Offset to pass to the next `since` query.
    pub next_offset: u64,
    /// Bytes between the requested offset and the first returned byte that
    /// were evicted from the ring buffer (0 when nothing was missed).
    pub missed_bytes: u64,
}

impl LogSlice {
    /// All text concatenated (streams interleaved in arrival order).
    #[must_use]
    pub fn text(&self) -> String {
        self.chunks.iter().map(|c| c.text.as_str()).collect()
    }
}

#[derive(Debug, Default)]
struct Inner {
    chunks: VecDeque<LogChunk>,
    retained: usize,
    next_offset: u64,
}

/// A byte-bounded ring buffer of output chunks.
///
/// Retained text never exceeds `capacity` bytes: when full, whole chunks are
/// evicted from the front and the oldest surviving chunk is trimmed (at a
/// character boundary).
#[derive(Debug)]
pub struct LogBuffer {
    capacity: usize,
    inner: Mutex<Inner>,
}

fn ceil_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}

fn floor_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

impl LogBuffer {
    /// Create a buffer retaining at most `capacity` bytes (minimum 1).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            inner: Mutex::new(Inner::default()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Append `text`, returning the chunk as recorded (with its offset).
    pub fn push(&self, stream: StreamKind, text: String) -> LogChunk {
        let mut guard = self.lock();
        let inner = &mut *guard;
        let chunk = LogChunk {
            offset: inner.next_offset,
            stream,
            text,
        };
        inner.next_offset += chunk.text.len() as u64;
        inner.retained += chunk.text.len();
        inner.chunks.push_back(chunk.clone());
        while inner.retained > self.capacity {
            let excess = inner.retained - self.capacity;
            let Some(front) = inner.chunks.front_mut() else {
                break;
            };
            if front.text.len() <= excess {
                let len = front.text.len();
                inner.chunks.pop_front();
                inner.retained -= len;
            } else {
                let cut = ceil_boundary(&front.text, excess);
                front.text.drain(..cut);
                front.offset += cut as u64;
                // `cut >= excess`: rounded up to a character boundary.
                inner.retained -= cut;
            }
        }
        chunk
    }

    /// Bytes currently retained.
    #[must_use]
    pub fn retained_bytes(&self) -> usize {
        self.lock().retained
    }

    /// Total bytes ever appended (the next offset).
    #[must_use]
    pub fn total_bytes(&self) -> u64 {
        self.lock().next_offset
    }

    /// Chunks at or after `offset`, at most `max_bytes` of text.
    #[must_use]
    pub fn since(&self, offset: u64, max_bytes: usize) -> LogSlice {
        self.since_filtered(offset, max_bytes, None)
    }

    /// Like [`LogBuffer::since`], restricted to one stream when `stream` is
    /// set. Chunks of the other stream are skipped but `next_offset` still
    /// advances past them, so paging with a filter always terminates.
    #[must_use]
    pub fn since_filtered(
        &self,
        offset: u64,
        max_bytes: usize,
        stream: Option<StreamKind>,
    ) -> LogSlice {
        let inner = self.lock();
        let first_retained = inner.chunks.front().map_or(inner.next_offset, |c| c.offset);
        let mut collector = SliceCollector::new(offset, first_retained, max_bytes, stream);
        for chunk in &inner.chunks {
            if !collector.offer(chunk) {
                break;
            }
        }
        collector.finish()
    }

    /// The most recent `max_bytes` of text.
    #[must_use]
    pub fn tail(&self, max_bytes: usize) -> LogSlice {
        let total = self.total_bytes();
        let from = total.saturating_sub(max_bytes as u64);
        let mut slice = self.since(from, max_bytes.max(1));
        slice.missed_bytes = 0;
        slice
    }
}

/// Builds a [`LogSlice`] from chunks offered in offset order.
///
/// Shared by the in-memory ring and the on-disk log so both have exactly the
/// same paging semantics: a chunk starting before the requested offset is
/// trimmed at a character boundary, at most `max_bytes` of text are returned
/// (cut at a character boundary), and chunks of a filtered-out stream advance
/// `next_offset` without contributing text.
#[derive(Debug)]
pub(crate) struct SliceCollector {
    start: u64,
    budget: usize,
    next: u64,
    missed_bytes: u64,
    stream: Option<StreamKind>,
    chunks: Vec<LogChunk>,
}

impl SliceCollector {
    /// `offset` is the requested offset, `first_retained` the offset of the
    /// first byte still stored (earlier bytes were discarded).
    pub(crate) fn new(
        offset: u64,
        first_retained: u64,
        max_bytes: usize,
        stream: Option<StreamKind>,
    ) -> Self {
        let start = offset.max(first_retained);
        Self {
            start,
            budget: max_bytes,
            next: start,
            missed_bytes: first_retained.saturating_sub(offset),
            stream,
            chunks: Vec::new(),
        }
    }

    /// Offer the next chunk. Returns `false` once the slice is complete and
    /// no later chunk can change it.
    pub(crate) fn offer(&mut self, chunk: &LogChunk) -> bool {
        if chunk.end() <= self.start {
            return true;
        }
        if self.budget == 0 {
            return false;
        }
        if self.stream.is_some_and(|s| s != chunk.stream) {
            self.next = self.next.max(chunk.end());
            return true;
        }
        let skip = ceil_boundary(
            &chunk.text,
            usize::try_from(self.start.saturating_sub(chunk.offset)).unwrap_or(usize::MAX),
        );
        let avail = &chunk.text[skip..];
        if avail.is_empty() {
            // The offset fell inside the chunk's last character: nothing of
            // it remains, but paging must still move past it.
            self.next = self.next.max(chunk.end());
            return true;
        }
        let take = if avail.len() <= self.budget {
            avail.len()
        } else {
            floor_boundary(avail, self.budget)
        };
        if take == 0 {
            return false;
        }
        self.chunks.push(LogChunk {
            offset: chunk.offset + skip as u64,
            stream: chunk.stream,
            text: avail[..take].to_owned(),
        });
        self.budget -= take;
        self.next = chunk.offset + (skip + take) as u64;
        take == avail.len()
    }

    /// The collected slice.
    pub(crate) fn finish(self) -> LogSlice {
        LogSlice {
            chunks: self.chunks,
            next_offset: self.next,
            missed_bytes: self.missed_bytes,
        }
    }
}

/// Splits raw bytes into text segments that are safe to redact and publish:
/// complete lines, or (for partial lines) text that has been idle or grown
/// past [`LineAssembler::MAX_PENDING`]. Never splits a UTF-8 character.
#[derive(Debug, Default)]
pub struct LineAssembler {
    pending: Vec<u8>,
}

impl LineAssembler {
    /// A partial line longer than this is emitted without waiting for `\n`.
    pub const MAX_PENDING: usize = 4096;

    /// Feed bytes; returns text ready to publish, if any.
    pub fn feed(&mut self, bytes: &[u8]) -> Option<String> {
        self.pending.extend_from_slice(bytes);
        if let Some(pos) = self.pending.iter().rposition(|b| *b == b'\n') {
            let rest = self.pending.split_off(pos + 1);
            let line = std::mem::replace(&mut self.pending, rest);
            return Some(String::from_utf8_lossy(&line).into_owned());
        }
        if self.pending.len() >= Self::MAX_PENDING {
            return self.take_complete_chars();
        }
        None
    }

    /// Whether a partial line is waiting.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Emit pending text because the stream went idle, keeping an incomplete
    /// trailing UTF-8 sequence for the next read.
    pub fn flush_idle(&mut self) -> Option<String> {
        self.take_complete_chars()
    }

    /// Emit everything (end of stream); invalid bytes become U+FFFD.
    pub fn finish(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let all = std::mem::take(&mut self.pending);
        Some(String::from_utf8_lossy(&all).into_owned())
    }

    fn take_complete_chars(&mut self) -> Option<String> {
        if self.pending.is_empty() {
            return None;
        }
        let keep_from = match std::str::from_utf8(&self.pending) {
            Ok(_) => self.pending.len(),
            // `error_len() == None` means an incomplete sequence at the end.
            Err(e) if e.error_len().is_none() => e.valid_up_to(),
            Err(_) => self.pending.len(),
        };
        if keep_from == 0 {
            return None;
        }
        let rest = self.pending.split_off(keep_from);
        let ready = std::mem::replace(&mut self.pending, rest);
        Some(String::from_utf8_lossy(&ready).into_owned())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(slice: &LogSlice) -> String {
        slice.text()
    }

    #[test]
    fn offsets_are_contiguous_and_queries_resume() {
        let log = LogBuffer::new(1024);
        log.push(StreamKind::Stdout, "abc".into());
        log.push(StreamKind::Stderr, "def".into());
        let all = log.since(0, 100);
        assert_eq!(text(&all), "abcdef");
        assert_eq!(all.next_offset, 6);
        assert_eq!(all.missed_bytes, 0);
        log.push(StreamKind::Stdout, "ghi".into());
        let more = log.since(all.next_offset, 100);
        assert_eq!(text(&more), "ghi");
        assert_eq!(more.chunks[0].offset, 6);
        assert!(log.since(9, 10).chunks.is_empty());
    }

    #[test]
    fn ring_is_bounded_and_reports_missed_bytes() {
        let log = LogBuffer::new(10);
        for i in 0..20 {
            log.push(StreamKind::Stdout, format!("{i:02}"));
            assert!(log.retained_bytes() <= 10);
        }
        assert_eq!(log.total_bytes(), 40);
        let slice = log.since(0, 100);
        assert_eq!(slice.missed_bytes, 30);
        assert_eq!(text(&slice), "1516171819");
        assert_eq!(slice.chunks[0].offset, 30);
    }

    #[test]
    fn single_chunk_larger_than_capacity_is_trimmed() {
        let log = LogBuffer::new(4);
        log.push(StreamKind::Stdout, "0123456789".into());
        assert_eq!(log.retained_bytes(), 4);
        assert_eq!(text(&log.since(0, 100)), "6789");
        assert_eq!(log.since(0, 100).missed_bytes, 6);
    }

    #[test]
    fn trimming_respects_char_boundaries() {
        let log = LogBuffer::new(5);
        log.push(StreamKind::Stdout, "héllo wörld".into());
        assert!(log.retained_bytes() <= 5);
        let s = text(&log.since(0, 100));
        assert!(!s.is_empty() && s.len() <= 5, "{s:?}");
    }

    #[test]
    fn tail_and_max_bytes() {
        let log = LogBuffer::new(100);
        log.push(StreamKind::Stdout, "hello ".into());
        log.push(StreamKind::Stdout, "world".into());
        assert_eq!(text(&log.tail(5)), "world");
        assert_eq!(text(&log.tail(8)), "lo world");
        assert_eq!(text(&log.tail(1000)), "hello world");
        let limited = log.since(0, 8);
        assert_eq!(text(&limited), "hello wo");
        assert_eq!(limited.next_offset, 8);
    }

    #[test]
    fn assembler_emits_complete_lines_only() {
        let mut a = LineAssembler::default();
        assert_eq!(a.feed(b"par"), None);
        assert_eq!(a.feed(b"tial\nsecond"), Some("partial\n".into()));
        assert!(a.has_pending());
        assert_eq!(a.finish(), Some("second".into()));
        assert!(!a.has_pending());
    }

    #[test]
    fn assembler_never_splits_multibyte_characters_when_idle() {
        let mut a = LineAssembler::default();
        let bytes = "é".as_bytes();
        assert_eq!(a.feed(&bytes[..1]), None);
        assert_eq!(a.flush_idle(), None, "incomplete sequence is retained");
        assert_eq!(a.feed(&bytes[1..]), None);
        assert_eq!(a.flush_idle(), Some("é".into()));
    }

    #[test]
    fn long_partial_line_is_flushed() {
        let mut a = LineAssembler::default();
        let out = a.feed(&vec![b'x'; LineAssembler::MAX_PENDING]);
        assert_eq!(out.map(|s| s.len()), Some(LineAssembler::MAX_PENDING));
    }
}
