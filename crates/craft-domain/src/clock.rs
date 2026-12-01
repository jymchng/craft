//! Time sources.
//!
//! Domain logic never calls `Utc::now()` directly; every time-dependent
//! function takes the current time as a parameter. Callers obtain that time
//! from a [`Clock`]: [`SystemClock`] in production, [`FixedClock`] or
//! [`ManualClock`] in tests.

use std::fmt::Debug;
use std::sync::Mutex;

use chrono::{DateTime, Duration, TimeZone, Utc};

/// Source of the current time.
pub trait Clock: Send + Sync + Debug {
    /// Current time in UTC.
    fn now(&self) -> DateTime<Utc>;
}

/// Wall-clock time source. The only place in the crate that reads system time.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}

/// A clock that always returns the same instant.
#[derive(Debug, Clone, Copy)]
pub struct FixedClock(DateTime<Utc>);

impl FixedClock {
    /// Create a clock frozen at `at`.
    pub const fn new(at: DateTime<Utc>) -> Self {
        Self(at)
    }

    /// A clock frozen at a well-known instant (`2026-12-01T10:00:00Z`).
    pub fn epoch() -> Self {
        Self(test_epoch())
    }
}

impl Clock for FixedClock {
    fn now(&self) -> DateTime<Utc> {
        self.0
    }
}

/// A manually advanced clock for deterministic tests.
#[derive(Debug)]
pub struct ManualClock {
    now: Mutex<DateTime<Utc>>,
}

impl ManualClock {
    /// Create a manual clock starting at `start`.
    pub fn new(start: DateTime<Utc>) -> Self {
        Self {
            now: Mutex::new(start),
        }
    }

    /// Create a manual clock starting at the well-known test epoch.
    pub fn at_epoch() -> Self {
        Self::new(test_epoch())
    }

    /// Advance the clock by `by`.
    pub fn advance(&self, by: Duration) {
        let mut guard = self.now.lock().unwrap_or_else(|e| e.into_inner());
        *guard += by;
    }

    /// Set the clock to `to`.
    pub fn set(&self, to: DateTime<Utc>) {
        *self.now.lock().unwrap_or_else(|e| e.into_inner()) = to;
    }
}

impl Clock for ManualClock {
    fn now(&self) -> DateTime<Utc> {
        *self.now.lock().unwrap_or_else(|e| e.into_inner())
    }
}

/// The well-known instant used by [`FixedClock::epoch`]: `2026-12-01T10:00:00Z`.
pub fn test_epoch() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 1, 10, 0, 0)
        .single()
        .unwrap_or(DateTime::<Utc>::UNIX_EPOCH)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_clock_is_constant() {
        let c = FixedClock::epoch();
        assert_eq!(c.now(), c.now());
        assert_eq!(c.now(), test_epoch());
    }

    #[test]
    fn manual_clock_advances() {
        let c = ManualClock::at_epoch();
        let t0 = c.now();
        c.advance(Duration::seconds(30));
        assert_eq!(c.now() - t0, Duration::seconds(30));
        c.set(t0);
        assert_eq!(c.now(), t0);
    }

    #[test]
    fn system_clock_is_monotonic_enough() {
        let c = SystemClock;
        assert!(c.now() <= c.now() + Duration::seconds(1));
    }
}
