//! Execution leases and fencing tokens (PRD §6.6, §7.2).
//!
//! Every worker assignment carries a verifiable [`ExecutionLease`]. The
//! [`FencingToken`] inside it identifies exactly which
//! `(session, runtime, generation, worker)` is entitled to publish events or
//! mutate session state. The control plane re-validates the presented token on
//! **every** write; a worker whose lease expired or whose runtime was replaced
//! (higher generation) is fenced out.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::{ConflictError, DomainResult, ValidationError};
use crate::ids::{RuntimeId, SessionId, WorkerId};
use crate::sequence::Generation;

/// Identifies who is entitled to act for a runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FencingToken {
    /// Session the work belongs to.
    pub session_id: SessionId,
    /// Runtime executing the work.
    pub runtime_id: RuntimeId,
    /// Runtime generation at issue time.
    pub generation: Generation,
    /// Worker holding the lease.
    pub worker_id: WorkerId,
}

/// A time-limited, fenced grant of execution to a worker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionLease {
    /// Fencing token identifying the holder.
    pub token: FencingToken,
    /// When the lease was issued (or last renewed).
    pub issued_at: DateTime<Utc>,
    /// Instant at which the lease stops being valid (exclusive upper bound).
    pub expires_at: DateTime<Utc>,
}

impl ExecutionLease {
    /// Issue a lease valid for `ttl` from `now`. `ttl` must be positive.
    pub fn issue(token: FencingToken, now: DateTime<Utc>, ttl: Duration) -> DomainResult<Self> {
        if ttl <= Duration::zero() {
            return Err(ValidationError::new("ttl", "lease ttl must be positive").into());
        }
        Ok(Self {
            token,
            issued_at: now,
            expires_at: now + ttl,
        })
    }

    /// Whether the lease has expired at `now` (`now >= expires_at`).
    #[must_use]
    pub fn is_expired(&self, now: DateTime<Utc>) -> bool {
        now >= self.expires_at
    }

    /// Time left, or zero if expired.
    #[must_use]
    pub fn remaining(&self, now: DateTime<Utc>) -> Duration {
        (self.expires_at - now).max(Duration::zero())
    }

    /// Validate that `presented` is exactly this lease's holder and that the
    /// lease is still live.
    ///
    /// Check order (first failure wins): session, runtime, generation
    /// (older presented generation is reported as
    /// [`ConflictError::StaleGeneration`]), worker, expiry.
    pub fn validate(
        &self,
        presented: &FencingToken,
        now: DateTime<Utc>,
    ) -> Result<(), ConflictError> {
        if presented.session_id != self.token.session_id {
            return Err(ConflictError::LeaseMismatch {
                field: "session_id",
            });
        }
        if presented.runtime_id != self.token.runtime_id {
            return Err(ConflictError::LeaseMismatch {
                field: "runtime_id",
            });
        }
        if presented.generation < self.token.generation {
            return Err(ConflictError::StaleGeneration {
                presented: presented.generation,
                current: self.token.generation,
            });
        }
        if presented.generation > self.token.generation {
            return Err(ConflictError::LeaseMismatch {
                field: "generation",
            });
        }
        if presented.worker_id != self.token.worker_id {
            return Err(ConflictError::LeaseMismatch { field: "worker_id" });
        }
        if self.is_expired(now) {
            return Err(ConflictError::LeaseExpired {
                expired_at: self.expires_at,
                now,
            });
        }
        Ok(())
    }

    /// Renew the lease for `ttl` from `now` after validating `presented`.
    /// Expired leases cannot be renewed; the holder must obtain a new one.
    pub fn renew(
        &mut self,
        presented: &FencingToken,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> DomainResult<()> {
        if ttl <= Duration::zero() {
            return Err(ValidationError::new("ttl", "lease ttl must be positive").into());
        }
        self.validate(presented, now)?;
        self.issued_at = now;
        self.expires_at = now + ttl;
        Ok(())
    }

    /// Whether `self` replaces `other`: same session and runtime, strictly
    /// higher generation.
    #[must_use]
    pub fn supersedes(&self, other: &ExecutionLease) -> bool {
        self.token.session_id == other.token.session_id
            && self.token.runtime_id == other.token.runtime_id
            && self.token.generation > other.token.generation
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;
    use crate::errors::DomainError;

    fn token() -> FencingToken {
        FencingToken {
            session_id: SessionId::new(),
            runtime_id: RuntimeId::new(),
            generation: Generation::INITIAL,
            worker_id: WorkerId::new(),
        }
    }

    #[test]
    fn ttl_must_be_positive() {
        assert!(ExecutionLease::issue(token(), test_epoch(), Duration::zero()).is_err());
        assert!(ExecutionLease::issue(token(), test_epoch(), Duration::seconds(-1)).is_err());
    }

    #[test]
    fn expiry_boundary_is_exclusive() {
        let now = test_epoch();
        let t = token();
        let l = ExecutionLease::issue(t, now, Duration::seconds(30)).unwrap();
        assert!(!l.is_expired(now));
        assert!(!l.is_expired(now + Duration::seconds(29)));
        assert!(l.is_expired(now + Duration::seconds(30)));
        assert!(l.validate(&t, now + Duration::seconds(29)).is_ok());
        assert!(matches!(
            l.validate(&t, now + Duration::seconds(30)),
            Err(ConflictError::LeaseExpired { .. })
        ));
        assert_eq!(
            l.remaining(now + Duration::seconds(10)),
            Duration::seconds(20)
        );
        assert_eq!(l.remaining(now + Duration::hours(1)), Duration::zero());
    }

    #[test]
    fn each_token_component_is_fenced() {
        let now = test_epoch();
        let t = token();
        let l = ExecutionLease::issue(t, now, Duration::seconds(30)).unwrap();
        let mut bad = t;
        bad.session_id = SessionId::new();
        assert_eq!(
            l.validate(&bad, now),
            Err(ConflictError::LeaseMismatch {
                field: "session_id"
            })
        );
        let mut bad = t;
        bad.runtime_id = RuntimeId::new();
        assert_eq!(
            l.validate(&bad, now),
            Err(ConflictError::LeaseMismatch {
                field: "runtime_id"
            })
        );
        let mut bad = t;
        bad.worker_id = WorkerId::new();
        assert_eq!(
            l.validate(&bad, now),
            Err(ConflictError::LeaseMismatch { field: "worker_id" })
        );
    }

    #[test]
    fn stale_generation_is_reported_distinctly() {
        let now = test_epoch();
        let mut t = token();
        t.generation = Generation::new(3).unwrap();
        let l = ExecutionLease::issue(t, now, Duration::seconds(30)).unwrap();
        let mut stale = t;
        stale.generation = Generation::new(2).unwrap();
        assert!(matches!(
            l.validate(&stale, now),
            Err(ConflictError::StaleGeneration { .. })
        ));
        let mut future = t;
        future.generation = Generation::new(4).unwrap();
        assert_eq!(
            l.validate(&future, now),
            Err(ConflictError::LeaseMismatch {
                field: "generation"
            })
        );
    }

    #[test]
    fn renew_extends_but_never_resurrects() {
        let now = test_epoch();
        let t = token();
        let mut l = ExecutionLease::issue(t, now, Duration::seconds(30)).unwrap();
        let later = now + Duration::seconds(20);
        l.renew(&t, later, Duration::seconds(30)).unwrap();
        assert_eq!(l.expires_at, later + Duration::seconds(30));
        // An expired lease cannot be renewed.
        let way_later = l.expires_at + Duration::seconds(1);
        let before = l;
        let err = l.renew(&t, way_later, Duration::seconds(30)).unwrap_err();
        assert!(matches!(
            err,
            DomainError::Conflict(ConflictError::LeaseExpired { .. })
        ));
        assert_eq!(l, before);
        // Wrong holder cannot renew.
        let mut other = t;
        other.worker_id = WorkerId::new();
        assert!(l.renew(&other, later, Duration::seconds(30)).is_err());
    }

    #[test]
    fn supersession_requires_higher_generation() {
        let now = test_epoch();
        let t1 = token();
        let mut t2 = t1;
        t2.generation = t1.generation.next();
        t2.worker_id = WorkerId::new();
        let l1 = ExecutionLease::issue(t1, now, Duration::seconds(30)).unwrap();
        let l2 = ExecutionLease::issue(t2, now, Duration::seconds(30)).unwrap();
        assert!(l2.supersedes(&l1));
        assert!(!l1.supersedes(&l2));
        assert!(!l1.supersedes(&l1));
        // The old holder is now fenced against the new lease.
        assert!(matches!(
            l2.validate(&t1, now),
            Err(ConflictError::StaleGeneration { .. })
        ));
        // Different runtime never supersedes.
        let mut t3 = t2;
        t3.runtime_id = RuntimeId::new();
        let l3 = ExecutionLease::issue(t3, now, Duration::seconds(30)).unwrap();
        assert!(!l3.supersedes(&l1));
    }
}
