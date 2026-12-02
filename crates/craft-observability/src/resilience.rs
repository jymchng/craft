//! Retry policies and circuit breakers (PRD 24.2, 24.3).
//!
//! Time and randomness are injectable ([`Clock`], [`JitterSource`]) so behaviour
//! is deterministic in tests. [`retry_async`] is cancellation-aware and uses
//! `tokio::time` for sleeping, so it also works with a paused tokio clock.
//!
//! Retries are explicit: the caller declares the operation's [`Idempotency`] and
//! classifies each error into a [`RetryDecision`]. Non-idempotent operations are
//! only retried when the classifier asserts the failure happened before any side
//! effect ([`RetryDecision::RetrySafe`]). Never blindly retry destructive shell
//! commands.

use std::fmt;
use std::future::Future;
use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use craft_config::{CircuitBreakerConfig, JitterMode, RetryConfig};
use tokio_util::sync::CancellationToken;

// ---------------------------------------------------------------------------
// Clock and randomness
// ---------------------------------------------------------------------------

/// A monotonic clock. `now()` is the elapsed time since an arbitrary epoch.
pub trait Clock: Send + Sync + fmt::Debug {
    /// Current monotonic time.
    fn now(&self) -> Duration;
}

/// The real monotonic clock.
#[derive(Debug, Clone, Copy)]
pub struct SystemClock {
    origin: Instant,
}

impl SystemClock {
    /// Creates a clock whose epoch is now.
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now(&self) -> Duration {
        self.origin.elapsed()
    }
}

/// A manually advanced clock for tests.
#[derive(Debug, Default)]
pub struct ManualClock {
    nanos: AtomicU64,
}

impl ManualClock {
    /// Creates a clock at time zero.
    pub fn new() -> Self {
        Self::default()
    }
    /// Advances the clock.
    pub fn advance(&self, d: Duration) {
        let n = u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
        self.nanos.fetch_add(n, Ordering::SeqCst);
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Duration {
        Duration::from_nanos(self.nanos.load(Ordering::SeqCst))
    }
}

/// A source of uniform random numbers in `[0, 1)`.
pub trait JitterSource: Send + Sync + fmt::Debug {
    /// Next value in `[0, 1)`.
    fn next_unit(&self) -> f64;
}

/// SplitMix64 generator. Seed it for reproducible sequences or use
/// [`SplitMix64::from_entropy`] for production jitter. Not cryptographic.
#[derive(Debug)]
pub struct SplitMix64 {
    state: AtomicU64,
}

impl SplitMix64 {
    /// Deterministic generator from `seed`.
    pub fn from_seed(seed: u64) -> Self {
        Self {
            state: AtomicU64::new(seed),
        }
    }

    /// Generator seeded from the standard library's per-process random state.
    pub fn from_entropy() -> Self {
        let seed = std::collections::hash_map::RandomState::new()
            .build_hasher()
            .finish();
        Self::from_seed(seed)
    }
}

impl JitterSource for SplitMix64 {
    fn next_unit(&self) -> f64 {
        let mut z = self
            .state
            .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
            .wrapping_add(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^= z >> 31;
        (z >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// Always returns the same value (clamped to `[0, 1)`); for tests.
#[derive(Debug, Clone, Copy)]
pub struct FixedJitter(pub f64);

impl JitterSource for FixedJitter {
    fn next_unit(&self) -> f64 {
        self.0.clamp(0.0, 0.999_999_999)
    }
}

// ---------------------------------------------------------------------------
// Retry
// ---------------------------------------------------------------------------

/// A shared token bucket limiting retries relative to successes, so a failing
/// dependency cannot trigger a retry storm. Starts full; each retry costs one
/// token; each success earns `ratio` tokens (up to the maximum).
#[derive(Debug)]
pub struct RetryBudget {
    milli_tokens: AtomicU64,
    max_milli: u64,
    deposit_milli: u64,
}

impl RetryBudget {
    /// Creates a full budget of `max_tokens`, earning `ratio` tokens per success.
    pub fn new(max_tokens: u32, ratio: f64) -> Self {
        let max_milli = u64::from(max_tokens) * 1000;
        let ratio = if ratio.is_finite() {
            ratio.clamp(0.0, 1.0)
        } else {
            0.0
        };
        Self {
            milli_tokens: AtomicU64::new(max_milli),
            max_milli,
            deposit_milli: (ratio * 1000.0).round() as u64,
        }
    }

    /// Records a successful call.
    pub fn on_success(&self) {
        let _ = self
            .milli_tokens
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                Some((cur + self.deposit_milli).min(self.max_milli))
            });
    }

    /// Takes one token for a retry; returns false when the budget is exhausted.
    pub fn try_withdraw(&self) -> bool {
        self.milli_tokens
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |cur| {
                cur.checked_sub(1000)
            })
            .is_ok()
    }

    /// Tokens currently available.
    pub fn available(&self) -> f64 {
        self.milli_tokens.load(Ordering::SeqCst) as f64 / 1000.0
    }
}

/// Retry configuration. Cheap to clone; clones share the jitter source and budget.
#[derive(Clone)]
pub struct RetryPolicy {
    max_attempts: u32,
    initial_backoff: Duration,
    max_backoff: Duration,
    multiplier: f64,
    jitter: JitterMode,
    rng: Arc<dyn JitterSource>,
    budget: Option<Arc<RetryBudget>>,
}

impl fmt::Debug for RetryPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RetryPolicy")
            .field("max_attempts", &self.max_attempts)
            .field("initial_backoff", &self.initial_backoff)
            .field("max_backoff", &self.max_backoff)
            .field("multiplier", &self.multiplier)
            .field("jitter", &self.jitter)
            .field("budget", &self.budget)
            .finish_non_exhaustive()
    }
}

impl RetryPolicy {
    /// A policy with `max_attempts` total attempts and the default backoff
    /// (500 ms, x2, capped at 30 s, full jitter, no budget).
    pub fn new(max_attempts: u32) -> Self {
        Self {
            max_attempts: max_attempts.max(1),
            initial_backoff: Duration::from_millis(500),
            max_backoff: Duration::from_secs(30),
            multiplier: 2.0,
            jitter: JitterMode::Full,
            rng: Arc::new(SplitMix64::from_entropy()),
            budget: None,
        }
    }

    /// A policy that never retries.
    pub fn none() -> Self {
        Self::new(1)
    }

    /// Builds a policy from `[retry]` configuration, including a fresh shared
    /// budget when `budget_max_tokens > 0`.
    pub fn from_config(cfg: &RetryConfig) -> Self {
        let mut p = Self::new(cfg.max_attempts);
        p.initial_backoff = Duration::from_millis(cfg.initial_backoff_ms);
        p.max_backoff = Duration::from_millis(cfg.max_backoff_ms.max(cfg.initial_backoff_ms));
        p.multiplier = if cfg.multiplier.is_finite() && cfg.multiplier >= 1.0 {
            cfg.multiplier
        } else {
            2.0
        };
        p.jitter = cfg.jitter;
        if cfg.budget_max_tokens > 0 {
            p.budget = Some(Arc::new(RetryBudget::new(
                cfg.budget_max_tokens,
                cfg.budget_token_ratio,
            )));
        }
        p
    }

    /// Sets the backoff range.
    #[must_use]
    pub fn with_backoff(mut self, initial: Duration, max: Duration) -> Self {
        self.initial_backoff = initial;
        self.max_backoff = max.max(initial);
        self
    }

    /// Sets the exponential multiplier (values below 1.0 are raised to 1.0).
    #[must_use]
    pub fn with_multiplier(mut self, multiplier: f64) -> Self {
        self.multiplier = if multiplier.is_finite() {
            multiplier.max(1.0)
        } else {
            1.0
        };
        self
    }

    /// Sets the jitter mode.
    #[must_use]
    pub fn with_jitter(mut self, jitter: JitterMode) -> Self {
        self.jitter = jitter;
        self
    }

    /// Injects the randomness source.
    #[must_use]
    pub fn with_rng(mut self, rng: Arc<dyn JitterSource>) -> Self {
        self.rng = rng;
        self
    }

    /// Attaches a (shared) retry budget.
    #[must_use]
    pub fn with_budget(mut self, budget: Arc<RetryBudget>) -> Self {
        self.budget = Some(budget);
        self
    }

    /// Total attempts, including the first.
    pub fn max_attempts(&self) -> u32 {
        self.max_attempts
    }

    /// The configured retry budget, if any.
    pub fn budget(&self) -> Option<&Arc<RetryBudget>> {
        self.budget.as_ref()
    }

    /// Un-jittered backoff before retry number `retry` (1 = the wait after the
    /// first failed attempt). Pure and monotonic, capped at the maximum.
    pub fn backoff_ceiling(&self, retry: u32) -> Duration {
        let exp = i32::try_from(retry.saturating_sub(1)).unwrap_or(i32::MAX);
        let secs = self.initial_backoff.as_secs_f64() * self.multiplier.powi(exp);
        Duration::try_from_secs_f64(secs).map_or(self.max_backoff, |d| d.min(self.max_backoff))
    }

    /// Backoff before retry number `retry` with jitter applied.
    pub fn delay_for(&self, retry: u32) -> Duration {
        let base = self.backoff_ceiling(retry);
        match self.jitter {
            JitterMode::None => base,
            JitterMode::Full => base.mul_f64(self.rng.next_unit()),
            JitterMode::Equal => {
                let half = base / 2;
                half + half.mul_f64(self.rng.next_unit())
            }
        }
    }
}

/// How a failed attempt should be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetryDecision {
    /// Do not retry.
    Stop,
    /// Retry with the policy's backoff, if the operation is idempotent.
    Retry,
    /// Retry after the given server-suggested delay (capped at the policy's
    /// maximum backoff), if the operation is idempotent.
    RetryAfter(Duration),
    /// Retry even for non-idempotent operations: the failure is known to have
    /// occurred before any side effect (e.g. connection refused).
    RetrySafe,
}

/// Whether repeating an operation is harmless.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Idempotency {
    /// Repeating the operation has no additional effect.
    Idempotent,
    /// Repeating the operation may duplicate side effects.
    NonIdempotent,
}

/// Why [`retry_async`] gave up.
#[derive(Debug, thiserror::Error)]
pub enum RetryError<E: fmt::Display> {
    /// The error is not retryable (classifier said stop, or the operation is
    /// non-idempotent and the failure is not known to be side-effect free).
    #[error("operation failed after {attempts} attempt(s) and is not retryable: {error}")]
    NonRetryable {
        /// Attempts made.
        attempts: u32,
        /// The last error.
        error: E,
    },
    /// All attempts were used.
    #[error("operation failed after exhausting {attempts} attempt(s): {error}")]
    Exhausted {
        /// Attempts made.
        attempts: u32,
        /// The last error.
        error: E,
    },
    /// The shared retry budget had no tokens left.
    #[error("retry budget exhausted after {attempts} attempt(s): {error}")]
    BudgetExhausted {
        /// Attempts made.
        attempts: u32,
        /// The last error.
        error: E,
    },
    /// The cancellation token fired.
    #[error("cancelled after {attempts} attempt(s)")]
    Cancelled {
        /// Attempts started.
        attempts: u32,
        /// The last error, if an attempt had already failed.
        last_error: Option<E>,
    },
}

impl<E: fmt::Display> RetryError<E> {
    /// Number of attempts made or started.
    pub fn attempts(&self) -> u32 {
        match self {
            RetryError::NonRetryable { attempts, .. }
            | RetryError::Exhausted { attempts, .. }
            | RetryError::BudgetExhausted { attempts, .. }
            | RetryError::Cancelled { attempts, .. } => *attempts,
        }
    }
}

/// Runs `op` until it succeeds, the policy gives up, or `cancel` fires.
///
/// `op` receives the 1-based attempt number. Cancellation interrupts both a
/// running attempt (its future is dropped) and the backoff sleep.
pub async fn retry_async<T, E, Fut, Op, Cl>(
    policy: &RetryPolicy,
    idempotency: Idempotency,
    cancel: &CancellationToken,
    classify: Cl,
    mut op: Op,
) -> Result<T, RetryError<E>>
where
    E: fmt::Display,
    Op: FnMut(u32) -> Fut,
    Fut: Future<Output = Result<T, E>>,
    Cl: Fn(&E) -> RetryDecision,
{
    let mut attempt: u32 = 0;
    let mut last_error: Option<E> = None;
    loop {
        if cancel.is_cancelled() {
            return Err(RetryError::Cancelled {
                attempts: attempt,
                last_error,
            });
        }
        attempt += 1;
        let outcome = tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(RetryError::Cancelled { attempts: attempt, last_error });
            }
            r = op(attempt) => r,
        };
        let error = match outcome {
            Ok(v) => {
                if let Some(b) = policy.budget() {
                    b.on_success();
                }
                return Ok(v);
            }
            Err(e) => e,
        };

        let decision = classify(&error);
        let retryable = match (decision, idempotency) {
            (RetryDecision::Stop, _) => false,
            (RetryDecision::RetrySafe, _) => true,
            (RetryDecision::Retry | RetryDecision::RetryAfter(_), Idempotency::Idempotent) => true,
            (RetryDecision::Retry | RetryDecision::RetryAfter(_), Idempotency::NonIdempotent) => {
                false
            }
        };
        if !retryable {
            return Err(RetryError::NonRetryable {
                attempts: attempt,
                error,
            });
        }
        if attempt >= policy.max_attempts() {
            return Err(RetryError::Exhausted {
                attempts: attempt,
                error,
            });
        }
        if let Some(b) = policy.budget()
            && !b.try_withdraw()
        {
            return Err(RetryError::BudgetExhausted {
                attempts: attempt,
                error,
            });
        }

        let delay = match decision {
            RetryDecision::RetryAfter(d) => d.min(policy.max_backoff),
            _ => policy.delay_for(attempt),
        };
        tracing::debug!(
            attempt,
            delay_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX),
            "retrying after failure"
        );
        tokio::select! {
            biased;
            () = cancel.cancelled() => {
                return Err(RetryError::Cancelled { attempts: attempt, last_error: Some(error) });
            }
            () = tokio::time::sleep(delay) => {}
        }
        last_error = Some(error);
    }
}

// ---------------------------------------------------------------------------
// Circuit breaker
// ---------------------------------------------------------------------------

/// Circuit breaker state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CircuitState {
    /// Calls flow; consecutive failures are counted.
    Closed,
    /// Calls are rejected until the open duration elapses.
    Open,
    /// A limited number of probe calls are allowed.
    HalfOpen,
}

/// Returned when a call is rejected.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("circuit is {state:?}; retry in {retry_after:?}")]
pub struct CircuitOpen {
    /// State that caused the rejection.
    pub state: CircuitState,
    /// Suggested wait before trying again (zero if the half-open probe slots are busy).
    pub retry_after: Duration,
}

/// Error from [`CircuitBreaker::call`].
#[derive(Debug, thiserror::Error)]
pub enum CircuitError<E: fmt::Display> {
    /// The circuit rejected the call without running it.
    #[error(transparent)]
    Open(#[from] CircuitOpen),
    /// The call ran and failed.
    #[error("{0}")]
    Inner(E),
}

#[derive(Debug)]
struct BreakerState {
    state: CircuitState,
    /// Incremented on every transition; permits from older epochs are ignored.
    epoch: u64,
    consecutive_failures: u32,
    opened_at: Duration,
    half_open_in_flight: u32,
    half_open_successes: u32,
}

/// A circuit breaker (consecutive-failure model).
///
/// Acquire a [`Permit`] before calling the dependency and report the outcome
/// on it. A permit dropped without an outcome (e.g. the caller was cancelled)
/// is neutral: it neither counts as success nor failure.
#[derive(Debug)]
pub struct CircuitBreaker {
    name: String,
    cfg: CircuitBreakerConfig,
    clock: Arc<dyn Clock>,
    inner: Mutex<BreakerState>,
}

/// Permission to make one call through a [`CircuitBreaker`].
#[derive(Debug)]
#[must_use = "report the outcome with record_success or record_failure"]
pub struct Permit<'a> {
    breaker: &'a CircuitBreaker,
    epoch: u64,
    probe: bool,
    done: bool,
}

impl CircuitBreaker {
    /// Creates a breaker with an injected clock.
    pub fn new(name: impl Into<String>, cfg: &CircuitBreakerConfig, clock: Arc<dyn Clock>) -> Self {
        Self {
            name: name.into(),
            cfg: cfg.clone(),
            clock,
            inner: Mutex::new(BreakerState {
                state: CircuitState::Closed,
                epoch: 0,
                consecutive_failures: 0,
                opened_at: Duration::ZERO,
                half_open_in_flight: 0,
                half_open_successes: 0,
            }),
        }
    }

    /// Creates a breaker using the real clock.
    pub fn with_system_clock(name: impl Into<String>, cfg: &CircuitBreakerConfig) -> Self {
        Self::new(name, cfg, Arc::new(SystemClock::new()))
    }

    /// The breaker's name (for logs and metrics labels).
    pub fn name(&self) -> &str {
        &self.name
    }

    fn open_duration(&self) -> Duration {
        Duration::from_secs(self.cfg.open_duration_seconds)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, BreakerState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn transition(&self, s: &mut BreakerState, to: CircuitState) {
        if s.state != to {
            tracing::info!(breaker = %self.name, from = ?s.state, to = ?to, "circuit breaker state change");
        }
        s.state = to;
        s.epoch += 1;
        s.consecutive_failures = 0;
        s.half_open_in_flight = 0;
        s.half_open_successes = 0;
        if to == CircuitState::Open {
            s.opened_at = self.clock.now();
        }
    }

    /// Moves Open -> HalfOpen once the open duration has elapsed.
    fn refresh(&self, s: &mut BreakerState) {
        if s.state == CircuitState::Open
            && self.clock.now().saturating_sub(s.opened_at) >= self.open_duration()
        {
            self.transition(s, CircuitState::HalfOpen);
        }
    }

    /// Current state (applies the pending Open -> HalfOpen transition).
    pub fn state(&self) -> CircuitState {
        let mut s = self.lock();
        self.refresh(&mut s);
        s.state
    }

    /// Requests permission for one call.
    pub fn try_acquire(&self) -> Result<Permit<'_>, CircuitOpen> {
        let mut s = self.lock();
        self.refresh(&mut s);
        match s.state {
            CircuitState::Closed => Ok(Permit {
                breaker: self,
                epoch: s.epoch,
                probe: false,
                done: false,
            }),
            CircuitState::Open => {
                let waited = self.clock.now().saturating_sub(s.opened_at);
                Err(CircuitOpen {
                    state: CircuitState::Open,
                    retry_after: self.open_duration().saturating_sub(waited),
                })
            }
            CircuitState::HalfOpen => {
                if s.half_open_in_flight < self.cfg.half_open_max_calls {
                    s.half_open_in_flight += 1;
                    Ok(Permit {
                        breaker: self,
                        epoch: s.epoch,
                        probe: true,
                        done: false,
                    })
                } else {
                    Err(CircuitOpen {
                        state: CircuitState::HalfOpen,
                        retry_after: Duration::ZERO,
                    })
                }
            }
        }
    }

    /// Runs `f` through the breaker. `is_failure` decides whether an error
    /// counts against the dependency (e.g. a 4xx validation error should not).
    /// If the returned future is dropped, the call is neutral.
    pub async fn call<T, E, F, Fut>(
        &self,
        is_failure: impl Fn(&E) -> bool,
        f: F,
    ) -> Result<T, CircuitError<E>>
    where
        E: fmt::Display,
        F: FnOnce() -> Fut,
        Fut: Future<Output = Result<T, E>>,
    {
        let permit = self.try_acquire()?;
        match f().await {
            Ok(v) => {
                permit.record_success();
                Ok(v)
            }
            Err(e) => {
                if is_failure(&e) {
                    permit.record_failure();
                } else {
                    permit.record_success();
                }
                Err(CircuitError::Inner(e))
            }
        }
    }

    /// Forces the breaker closed (operator action).
    pub fn reset(&self) {
        let mut s = self.lock();
        self.transition(&mut s, CircuitState::Closed);
    }
}

impl Permit<'_> {
    /// Reports a successful call.
    pub fn record_success(mut self) {
        self.done = true;
        let b = self.breaker;
        let mut s = b.lock();
        if s.epoch != self.epoch {
            return;
        }
        match s.state {
            CircuitState::Closed => s.consecutive_failures = 0,
            CircuitState::HalfOpen => {
                s.half_open_in_flight = s.half_open_in_flight.saturating_sub(1);
                s.half_open_successes += 1;
                if s.half_open_successes >= b.cfg.success_threshold {
                    b.transition(&mut s, CircuitState::Closed);
                }
            }
            CircuitState::Open => {}
        }
    }

    /// Reports a failed call.
    pub fn record_failure(mut self) {
        self.done = true;
        let b = self.breaker;
        let mut s = b.lock();
        if s.epoch != self.epoch {
            return;
        }
        match s.state {
            CircuitState::Closed => {
                s.consecutive_failures += 1;
                if s.consecutive_failures >= b.cfg.failure_threshold {
                    b.transition(&mut s, CircuitState::Open);
                }
            }
            CircuitState::HalfOpen => b.transition(&mut s, CircuitState::Open),
            CircuitState::Open => {}
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        if self.done || !self.probe {
            return;
        }
        let mut s = self.breaker.lock();
        if s.epoch == self.epoch && s.state == CircuitState::HalfOpen {
            s.half_open_in_flight = s.half_open_in_flight.saturating_sub(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    fn policy_no_jitter(max: u32) -> RetryPolicy {
        RetryPolicy::new(max)
            .with_backoff(Duration::from_millis(100), Duration::from_millis(1000))
            .with_multiplier(2.0)
            .with_jitter(JitterMode::None)
    }

    // --- pure backoff -----------------------------------------------------

    #[test]
    fn backoff_is_exponential_and_capped() {
        let p = policy_no_jitter(10);
        let ms: Vec<u128> = (1..=6).map(|n| p.backoff_ceiling(n).as_millis()).collect();
        assert_eq!(ms, vec![100, 200, 400, 800, 1000, 1000]);
        assert_eq!(p.backoff_ceiling(u32::MAX), Duration::from_millis(1000)); // no overflow/panic
    }

    #[test]
    fn jitter_modes_with_fixed_rng() {
        let base = policy_no_jitter(5).with_rng(Arc::new(FixedJitter(0.5)));
        assert_eq!(
            base.clone().with_jitter(JitterMode::None).delay_for(2),
            Duration::from_millis(200)
        );
        assert_eq!(
            base.clone().with_jitter(JitterMode::Full).delay_for(2),
            Duration::from_millis(100)
        );
        assert_eq!(
            base.with_jitter(JitterMode::Equal).delay_for(2),
            Duration::from_millis(150)
        );
    }

    #[test]
    fn seeded_rng_is_reproducible_and_in_range() {
        let a = SplitMix64::from_seed(42);
        let b = SplitMix64::from_seed(42);
        for _ in 0..1000 {
            let (x, y) = (a.next_unit(), b.next_unit());
            assert_eq!(x, y);
            assert!((0.0..1.0).contains(&x));
        }
        let p1 = policy_no_jitter(5)
            .with_jitter(JitterMode::Full)
            .with_rng(Arc::new(SplitMix64::from_seed(7)));
        let p2 = policy_no_jitter(5)
            .with_jitter(JitterMode::Full)
            .with_rng(Arc::new(SplitMix64::from_seed(7)));
        let d1: Vec<_> = (1..5).map(|n| p1.delay_for(n)).collect();
        let d2: Vec<_> = (1..5).map(|n| p2.delay_for(n)).collect();
        assert_eq!(d1, d2);
        for (i, d) in d1.iter().enumerate() {
            assert!(*d <= p1.backoff_ceiling(u32::try_from(i + 1).unwrap()));
        }
    }

    #[test]
    fn from_config_maps_fields() {
        let cfg = RetryConfig {
            max_attempts: 4,
            initial_backoff_ms: 10,
            max_backoff_ms: 50,
            multiplier: 3.0,
            jitter: JitterMode::None,
            budget_max_tokens: 2,
            budget_token_ratio: 0.5,
        };
        let p = RetryPolicy::from_config(&cfg);
        assert_eq!(p.max_attempts(), 4);
        assert_eq!(p.backoff_ceiling(1), Duration::from_millis(10));
        assert_eq!(p.backoff_ceiling(2), Duration::from_millis(30));
        assert_eq!(p.backoff_ceiling(3), Duration::from_millis(50));
        assert_eq!(p.budget().unwrap().available(), 2.0);
        let none = RetryPolicy::from_config(&RetryConfig {
            budget_max_tokens: 0,
            ..cfg
        });
        assert!(none.budget().is_none());
    }

    #[test]
    fn budget_withdraws_and_refills() {
        let b = RetryBudget::new(2, 0.5);
        assert!(b.try_withdraw());
        assert!(b.try_withdraw());
        assert!(!b.try_withdraw());
        b.on_success();
        assert!(!b.try_withdraw()); // 0.5 token
        b.on_success();
        assert!(b.try_withdraw()); // 1.0 token
        for _ in 0..100 {
            b.on_success();
        }
        assert_eq!(b.available(), 2.0); // capped
    }

    // --- retry_async ------------------------------------------------------

    #[derive(Debug)]
    struct TestErr(&'static str);
    impl fmt::Display for TestErr {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str(self.0)
        }
    }

    #[tokio::test(start_paused = true)]
    async fn retries_with_exact_backoff_then_succeeds() {
        let p = policy_no_jitter(5);
        let start = tokio::time::Instant::now();
        let r = retry_async(
            &p,
            Idempotency::Idempotent,
            &CancellationToken::new(),
            |_: &TestErr| RetryDecision::Retry,
            |n| async move { if n < 4 { Err(TestErr("boom")) } else { Ok(n) } },
        )
        .await;
        assert_eq!(r.unwrap(), 4);
        assert_eq!(start.elapsed(), Duration::from_millis(100 + 200 + 400));
    }

    #[tokio::test(start_paused = true)]
    async fn exhaustion_returns_last_error() {
        let calls = AtomicU32::new(0);
        let p = policy_no_jitter(3);
        let r: Result<(), _> = retry_async(
            &p,
            Idempotency::Idempotent,
            &CancellationToken::new(),
            |_| RetryDecision::Retry,
            |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Err(TestErr("nope")) }
            },
        )
        .await;
        match r {
            Err(RetryError::Exhausted { attempts, error }) => {
                assert_eq!(attempts, 3);
                assert_eq!(error.0, "nope");
            }
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn classifier_stop_is_not_retried() {
        let calls = AtomicU32::new(0);
        let r: Result<(), _> = retry_async(
            &policy_no_jitter(5),
            Idempotency::Idempotent,
            &CancellationToken::new(),
            |_| RetryDecision::Stop,
            |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Err(TestErr("fatal")) }
            },
        )
        .await;
        assert!(matches!(
            r,
            Err(RetryError::NonRetryable { attempts: 1, .. })
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn non_idempotent_only_retries_safe_failures() {
        let calls = AtomicU32::new(0);
        let r: Result<(), _> = retry_async(
            &policy_no_jitter(5),
            Idempotency::NonIdempotent,
            &CancellationToken::new(),
            |_| RetryDecision::Retry,
            |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Err(TestErr("maybe-executed")) }
            },
        )
        .await;
        assert!(matches!(
            r,
            Err(RetryError::NonRetryable { attempts: 1, .. })
        ));

        let calls = AtomicU32::new(0);
        let r = retry_async(
            &policy_no_jitter(5),
            Idempotency::NonIdempotent,
            &CancellationToken::new(),
            |_: &TestErr| RetryDecision::RetrySafe,
            |n| {
                calls.fetch_add(1, Ordering::SeqCst);
                async move {
                    if n < 3 {
                        Err(TestErr("connection refused"))
                    } else {
                        Ok(())
                    }
                }
            },
        )
        .await;
        assert!(r.is_ok());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn retry_after_hint_is_used_and_capped() {
        let p = policy_no_jitter(3); // max backoff 1s
        let start = tokio::time::Instant::now();
        let r = retry_async(
            &p,
            Idempotency::Idempotent,
            &CancellationToken::new(),
            |e: &TestErr| {
                if e.0 == "slow" {
                    RetryDecision::RetryAfter(Duration::from_secs(60))
                } else {
                    RetryDecision::RetryAfter(Duration::from_millis(250))
                }
            },
            |n| async move {
                match n {
                    1 => Err(TestErr("short")),
                    2 => Err(TestErr("slow")),
                    _ => Ok(()),
                }
            },
        )
        .await;
        assert!(r.is_ok());
        assert_eq!(start.elapsed(), Duration::from_millis(250 + 1000));
    }

    #[tokio::test(start_paused = true)]
    async fn budget_stops_retry_storms() {
        let budget = Arc::new(RetryBudget::new(1, 0.0));
        let p = policy_no_jitter(10).with_budget(Arc::clone(&budget));
        let calls = AtomicU32::new(0);
        let r: Result<(), _> = retry_async(
            &p,
            Idempotency::Idempotent,
            &CancellationToken::new(),
            |_| RetryDecision::Retry,
            |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Err(TestErr("down")) }
            },
        )
        .await;
        assert!(matches!(
            r,
            Err(RetryError::BudgetExhausted { attempts: 2, .. })
        ));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_during_backoff_sleep() {
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(50)).await;
            c2.cancel();
        });
        let start = tokio::time::Instant::now();
        let r: Result<(), _> = retry_async(
            &policy_no_jitter(5),
            Idempotency::Idempotent,
            &cancel,
            |_| RetryDecision::Retry,
            |_| async { Err(TestErr("x")) },
        )
        .await;
        match r {
            Err(RetryError::Cancelled {
                attempts: 1,
                last_error: Some(e),
            }) => assert_eq!(e.0, "x"),
            other => panic!("unexpected {other:?}"),
        }
        assert_eq!(start.elapsed(), Duration::from_millis(50)); // woke early, did not sleep the full 100ms
    }

    #[tokio::test(start_paused = true)]
    async fn cancellation_during_attempt_drops_the_future() {
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(10)).await;
            c2.cancel();
        });
        let finished = Arc::new(AtomicU32::new(0));
        let f2 = Arc::clone(&finished);
        let r: Result<(), RetryError<TestErr>> = retry_async(
            &policy_no_jitter(5),
            Idempotency::Idempotent,
            &cancel,
            |_| RetryDecision::Retry,
            move |_| {
                let f = Arc::clone(&f2);
                async move {
                    tokio::time::sleep(Duration::from_secs(3600)).await;
                    f.fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
            },
        )
        .await;
        assert!(matches!(
            r,
            Err(RetryError::Cancelled {
                attempts: 1,
                last_error: None
            })
        ));
        assert_eq!(finished.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn already_cancelled_makes_no_attempt() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let calls = AtomicU32::new(0);
        let r: Result<(), RetryError<TestErr>> = retry_async(
            &policy_no_jitter(5),
            Idempotency::Idempotent,
            &cancel,
            |_| RetryDecision::Retry,
            |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                async { Ok(()) }
            },
        )
        .await;
        assert!(matches!(r, Err(RetryError::Cancelled { attempts: 0, .. })));
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    // --- circuit breaker --------------------------------------------------

    fn breaker(clock: &Arc<ManualClock>) -> CircuitBreaker {
        let cfg = CircuitBreakerConfig {
            failure_threshold: 3,
            success_threshold: 2,
            open_duration_seconds: 10,
            half_open_max_calls: 2,
        };
        CircuitBreaker::new("test", &cfg, clock.clone())
    }

    fn fail(b: &CircuitBreaker) {
        b.try_acquire().unwrap().record_failure();
    }

    #[test]
    fn closed_opens_after_consecutive_failures_only() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        fail(&b);
        fail(&b);
        b.try_acquire().unwrap().record_success(); // resets the streak
        fail(&b);
        fail(&b);
        assert_eq!(b.state(), CircuitState::Closed);
        fail(&b);
        assert_eq!(b.state(), CircuitState::Open);
    }

    #[test]
    fn open_rejects_with_retry_after_then_half_opens() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        for _ in 0..3 {
            fail(&b);
        }
        clock.advance(Duration::from_secs(4));
        let err = b.try_acquire().unwrap_err();
        assert_eq!(err.state, CircuitState::Open);
        assert_eq!(err.retry_after, Duration::from_secs(6));
        clock.advance(Duration::from_secs(6));
        assert_eq!(b.state(), CircuitState::HalfOpen);
    }

    #[test]
    fn half_open_limits_probes_and_closes_after_successes() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        for _ in 0..3 {
            fail(&b);
        }
        clock.advance(Duration::from_secs(10));
        let p1 = b.try_acquire().unwrap();
        let p2 = b.try_acquire().unwrap();
        let rejected = b.try_acquire().unwrap_err();
        assert_eq!(rejected.state, CircuitState::HalfOpen);
        p1.record_success();
        assert_eq!(b.state(), CircuitState::HalfOpen);
        p2.record_success();
        assert_eq!(b.state(), CircuitState::Closed);
        // Fresh failure budget after closing.
        fail(&b);
        assert_eq!(b.state(), CircuitState::Closed);
    }

    #[test]
    fn half_open_failure_reopens_and_restarts_timer() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        for _ in 0..3 {
            fail(&b);
        }
        clock.advance(Duration::from_secs(10));
        let ok = b.try_acquire().unwrap();
        b.try_acquire().unwrap().record_failure();
        assert_eq!(b.state(), CircuitState::Open);
        // A straggler from the previous half-open epoch must not close it.
        ok.record_success();
        assert_eq!(b.state(), CircuitState::Open);
        clock.advance(Duration::from_secs(9));
        assert_eq!(b.state(), CircuitState::Open);
        clock.advance(Duration::from_secs(1));
        assert_eq!(b.state(), CircuitState::HalfOpen);
    }

    #[test]
    fn dropped_permit_is_neutral_and_frees_the_probe_slot() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        for _ in 0..3 {
            fail(&b);
        }
        clock.advance(Duration::from_secs(10));
        let p1 = b.try_acquire().unwrap();
        let p2 = b.try_acquire().unwrap();
        assert!(b.try_acquire().is_err());
        drop(p1);
        drop(p2);
        assert_eq!(b.state(), CircuitState::HalfOpen);
        assert!(b.try_acquire().is_ok());
        // Closed-state drop does not count as a failure.
        let b2 = breaker(&clock);
        for _ in 0..10 {
            drop(b2.try_acquire().unwrap());
        }
        assert_eq!(b2.state(), CircuitState::Closed);
    }

    #[test]
    fn reset_closes() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        for _ in 0..3 {
            fail(&b);
        }
        b.reset();
        assert_eq!(b.state(), CircuitState::Closed);
        assert!(b.try_acquire().is_ok());
    }

    #[tokio::test]
    async fn call_helper_counts_only_real_failures() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        for _ in 0..5 {
            let r: Result<(), _> = b
                .call(
                    |e: &TestErr| e.0 != "validation",
                    || async { Err(TestErr("validation")) },
                )
                .await;
            assert!(matches!(r, Err(CircuitError::Inner(_))));
        }
        assert_eq!(b.state(), CircuitState::Closed);
        for _ in 0..3 {
            let _: Result<(), _> = b
                .call(|_: &TestErr| true, || async { Err(TestErr("5xx")) })
                .await;
        }
        assert_eq!(b.state(), CircuitState::Open);
        let r: Result<(), _> = b.call(|_: &TestErr| true, || async { Ok(()) }).await;
        assert!(matches!(r, Err(CircuitError::Open(_))));
    }

    #[tokio::test]
    async fn dropping_a_call_future_is_neutral() {
        let clock = Arc::new(ManualClock::new());
        let b = breaker(&clock);
        for _ in 0..3 {
            fail(&b);
        }
        clock.advance(Duration::from_secs(10));
        {
            let fut = b.call(
                |_: &TestErr| true,
                std::future::pending::<Result<(), TestErr>>,
            );
            let _ = tokio::time::timeout(Duration::from_millis(10), fut).await;
        }
        // The probe slot was released: both probes are available again.
        let _p1 = b.try_acquire().unwrap();
        let _p2 = b.try_acquire().unwrap();
    }

    #[test]
    fn breaker_is_thread_safe_under_contention() {
        let clock = Arc::new(ManualClock::new());
        let cfg = CircuitBreakerConfig {
            failure_threshold: 1_000_000,
            success_threshold: 1,
            open_duration_seconds: 1,
            half_open_max_calls: 1,
        };
        let b = Arc::new(CircuitBreaker::new("c", &cfg, clock));
        let hs: Vec<_> = (0..8)
            .map(|i| {
                let b = Arc::clone(&b);
                std::thread::spawn(move || {
                    for j in 0..5000 {
                        if let Ok(p) = b.try_acquire() {
                            if (i + j) % 2 == 0 {
                                p.record_success()
                            } else {
                                p.record_failure()
                            }
                        }
                    }
                })
            })
            .collect();
        for h in hs {
            h.join().unwrap();
        }
        assert_eq!(b.state(), CircuitState::Closed);
    }
}
