//! A bounded, redacted ring of a server's log lines (stderr of a stdio
//! server, `notifications/message`, ignored non-protocol output).

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};

use craft_observability::Redactor;

use crate::sanitize::{strip_controls, truncate_bytes};

/// The most recent log lines of one server. Every line is redacted (known
/// secrets and secret-shaped values), stripped of control characters and cut
/// to a bounded length before it is stored; the ring keeps a bounded number of
/// lines and drops the oldest first.
#[derive(Debug)]
pub struct LogRing {
    lines: Mutex<VecDeque<String>>,
    capacity: usize,
    line_bytes: usize,
    redactor: Arc<Redactor>,
}

impl LogRing {
    /// A ring of `capacity` lines of at most `line_bytes` bytes each.
    #[must_use]
    pub fn new(capacity: usize, line_bytes: usize, redactor: Arc<Redactor>) -> Self {
        Self {
            lines: Mutex::new(VecDeque::with_capacity(capacity.min(1024))),
            capacity: capacity.max(1),
            line_bytes: line_bytes.max(16),
            redactor,
        }
    }

    /// Store one line from `source` (`stderr`, `log`, `stdout`).
    pub fn push(&self, source: &str, text: &str) {
        let mut line = strip_controls(&self.redactor.redact_str(text)).replace('\n', " ");
        if truncate_bytes(&mut line, self.line_bytes) {
            line.push('…');
        }
        let line = format!("[{source}] {line}");
        let mut lines = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        if lines.len() == self.capacity {
            lines.pop_front();
        }
        lines.push_back(line);
    }

    /// The stored lines, oldest first.
    #[must_use]
    pub fn snapshot(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .cloned()
            .collect()
    }

    /// The last stored line, if any.
    #[must_use]
    pub fn last(&self) -> Option<String> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .back()
            .cloned()
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn bounded_redacted_and_clean() {
        let redactor = Arc::new(Redactor::new().unwrap());
        redactor.register_secret("hunter2-very-secret-value");
        let ring = LogRing::new(3, 32, redactor);
        ring.push("stderr", "token hunter2-very-secret-value leaked");
        assert!(
            !ring.snapshot()[0].contains("hunter2"),
            "{:?}",
            ring.snapshot()
        );
        ring.push("stderr", "\u{1b}[2Jclear");
        assert!(!ring.snapshot()[1].contains('\u{1b}'));
        ring.push("stderr", &"x".repeat(100));
        assert!(ring.snapshot()[2].len() < 64);
        ring.push("log", "four");
        let lines = ring.snapshot();
        assert_eq!(lines.len(), 3);
        assert_eq!(ring.last().unwrap(), "[log] four");
    }
}
