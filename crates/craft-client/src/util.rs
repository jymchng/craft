//! Small local helpers: jittered exponential backoff, URL redaction and task
//! accounting. Implemented locally so the SDK needs no RNG dependency.

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use tokio::task::JoinSet;
use url::Url;

/// How randomness is applied to a backoff delay.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Jitter {
    /// Deterministic delays (useful in tests).
    None,
    /// Uniform in `[0, delay]`.
    Full,
    /// Half fixed, half uniform: uniform in `[delay / 2, delay]`.
    #[default]
    Equal,
}

/// Exponential backoff parameters shared by [`RetryPolicy`](crate::RetryPolicy)
/// and [`ReconnectPolicy`](crate::ReconnectPolicy).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct Backoff {
    pub initial: Duration,
    pub max: Duration,
    pub multiplier: f64,
    pub jitter: Jitter,
}

impl Backoff {
    /// Delay before retry number `attempt` (0 is the first retry).
    pub(crate) fn delay(&self, attempt: u32) -> Duration {
        let exponent = i32::try_from(attempt.min(32)).unwrap_or(32);
        let raw = self.initial.as_secs_f64() * self.multiplier.max(1.0).powi(exponent);
        let capped = raw.min(self.max.as_secs_f64()).max(0.0);
        let scaled = match self.jitter {
            Jitter::None => capped,
            Jitter::Full => capped * unit_random(),
            Jitter::Equal => capped * (0.5 + 0.5 * unit_random()),
        };
        Duration::from_secs_f64(scaled)
    }
}

static RNG_STATE: AtomicU64 = AtomicU64::new(0);

/// A pseudo-random number in `[0, 1)`: splitmix64 over an atomic counter that
/// is seeded from the clock. Not cryptographic; only used to spread retries.
pub(crate) fn unit_random() -> f64 {
    let seed = RNG_STATE.load(Ordering::Relaxed);
    if seed == 0 {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0x9E37_79B9_7F4A_7C15, |d| d.as_nanos() as u64);
        // First caller wins; later callers keep the winner's seed.
        let _ = RNG_STATE.compare_exchange(0, nanos | 1, Ordering::Relaxed, Ordering::Relaxed);
    }
    let mut z = RNG_STATE
        .fetch_add(0x9E37_79B9_7F4A_7C15, Ordering::Relaxed)
        .wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^= z >> 31;
    // 53 random mantissa bits.
    (z >> 11) as f64 / (1u64 << 53) as f64
}

/// Renders a URL for logs, `Debug` output and errors: userinfo and query
/// strings (which may carry credentials) are dropped.
pub(crate) fn redact_url(url: &Url) -> String {
    let mut redacted = url.clone();
    let _ = redacted.set_username("");
    let _ = redacted.set_password(None);
    redacted.set_query(None);
    redacted.set_fragment(None);
    redacted.to_string()
}

/// Counts live SDK tasks so tests and operators can assert that nothing leaks.
#[derive(Debug, Clone, Default)]
pub(crate) struct TaskCounter(Arc<AtomicUsize>);

impl TaskCounter {
    pub(crate) fn live(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }

    fn guard(&self) -> TaskGuard {
        self.0.fetch_add(1, Ordering::SeqCst);
        TaskGuard(self.0.clone())
    }

    /// Spawns `future` into `set`, counted until it completes, is aborted or
    /// panics.
    pub(crate) fn spawn<F>(&self, set: &mut JoinSet<()>, future: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let guard = self.guard();
        set.spawn(async move {
            let _guard = guard;
            future.await;
        });
    }
}

struct TaskGuard(Arc<AtomicUsize>);

impl Drop for TaskGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// Logs panics of finished tasks and drains already-finished ones.
pub(crate) fn reap(set: &mut JoinSet<()>) {
    while let Some(result) = set.try_join_next() {
        log_join(result);
    }
}

pub(crate) fn log_join(result: Result<(), tokio::task::JoinError>) {
    if let Err(error) = result
        && error.is_panic()
    {
        tracing::error!(%error, "craft-client task panicked");
    }
}

/// Waits for every task of `set` until `deadline` elapses, then aborts the rest.
/// Returns the number of tasks that had to be aborted.
pub(crate) async fn join_with_deadline(set: &mut JoinSet<()>, deadline: Duration) -> usize {
    let finished = tokio::time::timeout(deadline, async {
        while let Some(result) = set.join_next().await {
            log_join(result);
        }
    })
    .await;
    if finished.is_ok() {
        return 0;
    }
    let remaining = set.len();
    set.abort_all();
    while let Some(result) = set.join_next().await {
        // Aborted tasks report a cancelled JoinError; panics are still logged.
        log_join(result);
    }
    remaining
}
