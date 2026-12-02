//! Delivery guards (MSG-18): body size cap, per-sender rate limit, duplicate
//! suppression, loop limit and per-recipient queue cap.
//!
//! The guards protect the daemon and the user's token budget. They are not a
//! trust boundary and they are **equal for every session**: no session gets
//! a different budget because of what it is or who it talks to. Values come
//! from the `[messaging]` configuration ([`MessagingLimits`]).
//!
//! The rate and duplicate windows are in memory (a daemon restart resets
//! them); the queue cap and the hop counter are derived from durable state.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use craft_domain::entities::MAX_MESSAGE_BODY_BYTES;
use craft_domain::ids::SessionId;

use crate::services::error::{ErrorKind, ServiceError, ServiceResult};

/// Messaging configuration (`[messaging]`), applied equally to every session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessagingLimits {
    /// Largest accepted body in bytes (at most
    /// [`MAX_MESSAGE_BODY_BYTES`]).
    pub max_body_bytes: usize,
    /// Messages one sender may send per [`rate_window`](Self::rate_window).
    pub rate_limit: u32,
    /// Window of the rate limit.
    pub rate_window: Duration,
    /// Identical body from the same sender to the same recipient within this
    /// window is refused as a duplicate.
    pub duplicate_window: Duration,
    /// Longest agent-to-agent chain since the last user input.
    pub max_hops: u32,
    /// Most undelivered messages a recipient holds.
    pub queue_cap: u32,
    /// Lifetime of a `notify_when_idle` subscription.
    pub idle_watch_ttl: chrono::Duration,
    /// Most pending idle subscriptions on one watched session.
    pub max_idle_watches: usize,
    /// Most sessions considered for discovery and name resolution.
    pub max_directory: usize,
}

impl Default for MessagingLimits {
    fn default() -> Self {
        Self {
            max_body_bytes: 64 * 1024,
            rate_limit: 30,
            rate_window: Duration::from_secs(60),
            duplicate_window: Duration::from_secs(10),
            max_hops: 20,
            queue_cap: 50,
            idle_watch_ttl: chrono::Duration::hours(12),
            max_idle_watches: 32,
            max_directory: 500,
        }
    }
}

impl MessagingLimits {
    /// The effective body cap (never above the domain's hard cap).
    #[must_use]
    pub fn body_cap(&self) -> usize {
        self.max_body_bytes.clamp(1, MAX_MESSAGE_BODY_BYTES)
    }
}

/// A refusal with a stable machine-readable `reason` detail.
pub(crate) fn refused(reason: &'static str, message: impl Into<String>) -> ServiceError {
    ServiceError::conflict(message)
        .with_detail("reason", reason)
        .with_detail("refused", true)
}

/// Who a rate window belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum SenderKey {
    Session(SessionId),
    User(String),
}

#[derive(Debug, Default)]
struct Windows {
    sends: HashMap<SenderKey, VecDeque<Instant>>,
    recent: HashMap<(SenderKey, SessionId), VecDeque<(Instant, u64)>>,
}

/// In-memory send windows (rate limit and duplicate suppression).
#[derive(Debug, Default)]
pub(crate) struct SendWindows {
    inner: Mutex<Windows>,
}

impl SendWindows {
    /// Check and record one send of `body_hash` from `sender` to `to`.
    pub(crate) fn admit(
        &self,
        limits: &MessagingLimits,
        sender: &SenderKey,
        to: &SessionId,
        body_hash: u64,
        now: Instant,
    ) -> ServiceResult<()> {
        let mut w = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        let window = limits.rate_window;
        let sends = w.sends.entry(sender.clone()).or_default();
        while sends
            .front()
            .is_some_and(|t| now.duration_since(*t) >= window)
        {
            sends.pop_front();
        }
        if limits.rate_limit > 0 && sends.len() >= limits.rate_limit as usize {
            let retry = sends
                .front()
                .map_or(window, |t| window.saturating_sub(now.duration_since(*t)));
            return Err(ServiceError::new(
                ErrorKind::RateLimited,
                format!(
                    "too many messages from this sender ({} per {}s); batch them into fewer messages",
                    limits.rate_limit,
                    window.as_secs()
                ),
            )
            .with_detail("reason", "rate_limited")
            .with_detail("refused", true)
            .with_retry_after(retry));
        }
        let dup_window = limits.duplicate_window;
        let recent = w.recent.entry((sender.clone(), *to)).or_default();
        while recent
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) >= dup_window)
        {
            recent.pop_front();
        }
        if recent.iter().any(|(_, h)| *h == body_hash) {
            return Err(refused(
                "duplicate",
                "the same message was just sent to this session; it is not sent twice",
            ));
        }
        recent.push_back((now, body_hash));
        w.sends.entry(sender.clone()).or_default().push_back(now);
        // Bound memory: forget idle senders.
        if w.sends.len() > 4096 {
            w.sends
                .retain(|_, q| q.back().is_some_and(|t| now.duration_since(*t) < window));
            w.recent.retain(|_, q| {
                q.back()
                    .is_some_and(|(t, _)| now.duration_since(*t) < dup_window)
            });
        }
        Ok(())
    }
}

/// FNV-1a hash of a body (duplicate detection only).
pub(crate) fn body_hash(body: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in body.trim().as_bytes() {
        h = (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rate_limit_and_duplicates() {
        let limits = MessagingLimits {
            rate_limit: 2,
            ..MessagingLimits::default()
        };
        let w = SendWindows::default();
        let s = SenderKey::Session(SessionId::new());
        let to = SessionId::new();
        let t0 = Instant::now();
        w.admit(&limits, &s, &to, 1, t0).unwrap();
        let dup = w.admit(&limits, &s, &to, 1, t0).unwrap_err();
        assert_eq!(dup.details().get("reason").unwrap(), "duplicate");
        w.admit(&limits, &s, &to, 2, t0).unwrap();
        let limited = w.admit(&limits, &s, &to, 3, t0).unwrap_err();
        assert_eq!(limited.kind(), ErrorKind::RateLimited);
        // After the window the sender may send again.
        w.admit(&limits, &s, &to, 3, t0 + Duration::from_secs(61))
            .unwrap();
    }

    #[test]
    fn body_cap_is_clamped() {
        let l = MessagingLimits {
            max_body_bytes: usize::MAX,
            ..MessagingLimits::default()
        };
        assert_eq!(l.body_cap(), MAX_MESSAGE_BODY_BYTES);
    }
}
