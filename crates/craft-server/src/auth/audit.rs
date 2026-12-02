//! Audit trail of authentication failures.
//!
//! Failures are logged at most `limit` times per minute (the rest are
//! counted and summarised) so a credential-stuffing run cannot flood the log,
//! and a log line never contains credential material, only the transport, the
//! peer address and a coarse reason.

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Rate-limited audit logger for authentication failures.
#[derive(Debug)]
pub struct AuthAudit {
    limit: u32,
    window: Mutex<(Instant, u32)>,
    suppressed: AtomicU64,
    total: AtomicU64,
}

impl AuthAudit {
    /// Allows `limit_per_minute` log lines per minute.
    #[must_use]
    pub fn new(limit_per_minute: u32) -> Self {
        Self {
            limit: limit_per_minute,
            window: Mutex::new((Instant::now(), 0)),
            suppressed: AtomicU64::new(0),
            total: AtomicU64::new(0),
        }
    }

    /// Total failures recorded.
    #[must_use]
    pub fn total_failures(&self) -> u64 {
        self.total.load(Ordering::Relaxed)
    }

    /// Records one failed authentication.
    pub fn failure(&self, transport: &str, peer: &str, reason: &str) {
        self.total.fetch_add(1, Ordering::Relaxed);
        let (emit, suppressed) = {
            let mut w = self
                .window
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if w.0.elapsed() >= Duration::from_secs(60) {
                *w = (Instant::now(), 0);
            }
            if w.1 < self.limit {
                w.1 += 1;
                (true, self.suppressed.swap(0, Ordering::Relaxed))
            } else {
                self.suppressed.fetch_add(1, Ordering::Relaxed);
                (false, 0)
            }
        };
        if emit {
            tracing::warn!(
                component = "server",
                audit = "authentication_failure",
                transport,
                peer,
                reason,
                suppressed_since_last = suppressed,
                "authentication failed"
            );
        }
    }
}
