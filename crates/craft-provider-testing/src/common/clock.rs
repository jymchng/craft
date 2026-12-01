//! Injectable time source for request timestamps.
//!
//! Mocks never read the wall clock. [`RecordedRequest::received_at`] is a
//! [`Duration`] offset from the clock's epoch, produced by a [`Clock`]:
//!
//! * [`TokioClock`] (default) measures `tokio::time::Instant`, so it follows
//!   `tokio::time::pause()` / `advance()` and is fully deterministic in
//!   virtual-time tests.
//! * [`ManualClock`] only moves when a test says so.
//!
//! [`RecordedRequest::received_at`]: crate::common::RecordedRequest::received_at

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// A monotonic time source.
///
/// Implementations must be cheap and must not block.
pub trait Clock: Send + Sync + fmt::Debug {
    /// Time elapsed since this clock's epoch.
    fn now(&self) -> Duration;
}

/// A [`Clock`] backed by `tokio::time::Instant`; honours paused/virtual time.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::{Clock, TokioClock};
///
/// # #[tokio::main(flavor = "current_thread", start_paused = true)]
/// # async fn main() {
/// let clock = TokioClock::new();
/// let t0 = clock.now();
/// tokio::time::advance(std::time::Duration::from_secs(5)).await;
/// assert_eq!(clock.now() - t0, std::time::Duration::from_secs(5));
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct TokioClock {
    epoch: tokio::time::Instant,
}

impl TokioClock {
    /// A clock whose epoch is "now".
    #[must_use]
    pub fn new() -> Self {
        Self {
            epoch: tokio::time::Instant::now(),
        }
    }
}

impl Default for TokioClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for TokioClock {
    fn now(&self) -> Duration {
        self.epoch.elapsed()
    }
}

/// A [`Clock`] that moves only when [`advance`](Self::advance) or
/// [`set`](Self::set) is called.
///
/// # Example
///
/// ```
/// use std::time::Duration;
/// use craft_provider_testing::common::{Clock, ManualClock};
///
/// let clock = ManualClock::new();
/// assert_eq!(clock.now(), Duration::ZERO);
/// clock.advance(Duration::from_millis(250));
/// assert_eq!(clock.now(), Duration::from_millis(250));
/// ```
#[derive(Debug, Default)]
pub struct ManualClock {
    nanos: AtomicU64,
}

impl ManualClock {
    /// A clock at its epoch.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Moves the clock forward (saturating).
    pub fn advance(&self, by: Duration) {
        let by = u64::try_from(by.as_nanos()).unwrap_or(u64::MAX);
        let _ = self
            .nanos
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |v| {
                Some(v.saturating_add(by))
            });
    }

    /// Sets the absolute offset from the epoch.
    pub fn set(&self, to: Duration) {
        let to = u64::try_from(to.as_nanos()).unwrap_or(u64::MAX);
        self.nanos.store(to, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        Duration::from_nanos(self.nanos.load(Ordering::SeqCst))
    }
}
