//! Per-connection token-bucket rate limiter.

use std::time::{Duration, Instant};

/// A token bucket refilled continuously at `rate` tokens per second up to
/// `capacity`.
#[derive(Debug)]
pub struct TokenBucket {
    capacity: f64,
    rate: f64,
    tokens: f64,
    last: Instant,
}

impl TokenBucket {
    /// A full bucket.
    #[must_use]
    pub fn new(rate_per_second: f64, burst: u32) -> Self {
        Self {
            capacity: f64::from(burst),
            rate: rate_per_second,
            tokens: f64::from(burst),
            last: Instant::now(),
        }
    }

    /// Takes one token.
    ///
    /// # Errors
    ///
    /// The time after which a token will be available.
    pub fn try_take(&mut self) -> Result<(), Duration> {
        self.try_take_at(Instant::now())
    }

    fn try_take_at(&mut self, now: Instant) -> Result<(), Duration> {
        let elapsed = now.saturating_duration_since(self.last).as_secs_f64();
        self.last = now;
        self.tokens = (self.tokens + elapsed * self.rate).min(self.capacity);
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            Ok(())
        } else {
            let missing = 1.0 - self.tokens;
            Err(Duration::from_secs_f64((missing / self.rate).max(0.001)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn burst_then_limited_then_refilled() {
        let mut b = TokenBucket::new(10.0, 3);
        let t0 = Instant::now();
        assert!(b.try_take_at(t0).is_ok());
        assert!(b.try_take_at(t0).is_ok());
        assert!(b.try_take_at(t0).is_ok());
        let wait = b.try_take_at(t0).unwrap_err();
        assert!(wait <= Duration::from_millis(101) && wait >= Duration::from_millis(1));
        assert!(b.try_take_at(t0 + Duration::from_millis(150)).is_ok());
    }
}
