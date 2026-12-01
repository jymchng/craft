//! The Worker entity (PRD §7.2-7.3).
//!
//! A worker executes runtime tasks. It is not an agent and not the owner of
//! durable session state: every assignment is bounded by an
//! [`ExecutionLease`](super::ExecutionLease).

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use super::common::{ResourceUsage, validate_label};
use crate::errors::{ConflictError, DomainResult, ValidationError};
use crate::ids::{ExecutorId, WorkerId};
use crate::state::{StateMachine, WorkerStatus};

/// How many runtimes a worker can host.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerCapacity {
    /// Maximum concurrent runtimes (>= 1).
    pub max_runtimes: u32,
    /// Runtimes currently assigned.
    pub active_runtimes: u32,
}

impl WorkerCapacity {
    /// Free slots.
    #[must_use]
    pub const fn available(&self) -> u32 {
        self.max_runtimes.saturating_sub(self.active_runtimes)
    }
}

/// Configurable heartbeat thresholds (PRD §7.3: "thresholds must be configurable").
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeartbeatThresholds {
    /// Expected heartbeat interval in seconds.
    pub interval_secs: u32,
    /// Missed intervals after which a worker is `Unhealthy`.
    pub unhealthy_after_missed: u32,
    /// Missed intervals after which a worker is `Offline`.
    pub offline_after_missed: u32,
}

impl Default for HeartbeatThresholds {
    fn default() -> Self {
        Self {
            interval_secs: 5,
            unhealthy_after_missed: 3,
            offline_after_missed: 6,
        }
    }
}

impl HeartbeatThresholds {
    /// Validate ordering and non-zero values.
    pub fn validate(&self) -> DomainResult<()> {
        if self.interval_secs == 0 || self.unhealthy_after_missed == 0 {
            return Err(ValidationError::new("heartbeat_thresholds", "must be > 0").into());
        }
        if self.offline_after_missed <= self.unhealthy_after_missed {
            return Err(ValidationError::new(
                "offline_after_missed",
                "must be greater than unhealthy_after_missed",
            )
            .into());
        }
        Ok(())
    }

    /// Number of whole heartbeat intervals missed given `elapsed` since the
    /// last heartbeat (the first interval is not "missed").
    #[must_use]
    pub fn missed(&self, elapsed: Duration) -> u32 {
        let interval = i64::from(self.interval_secs.max(1));
        let missed = (elapsed.num_seconds() / interval).saturating_sub(1).max(0);
        u32::try_from(missed).unwrap_or(u32::MAX)
    }
}

/// Reported health of a worker.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WorkerHealth {
    /// Last heartbeat received.
    #[serde(default)]
    pub last_heartbeat_at: Option<DateTime<Utc>>,
    /// Heartbeat intervals missed as of the last evaluation.
    #[serde(default)]
    pub missed_heartbeats: u32,
    /// Latest resource usage report.
    #[serde(default)]
    pub resource_usage: Option<ResourceUsage>,
    /// What the worker says it is doing.
    #[serde(default)]
    pub current_operation: Option<String>,
}

/// A process that executes runtime tasks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worker {
    /// Identity.
    pub id: WorkerId,
    /// Display name.
    pub name: String,
    /// Worker software version.
    pub version: String,
    /// Status.
    pub status: WorkerStatus,
    /// Capacity.
    pub capacity: WorkerCapacity,
    /// Health.
    #[serde(default)]
    pub health: WorkerHealth,
    /// Executors this worker can drive.
    #[serde(default)]
    pub executor_ids: Vec<ExecutorId>,
    /// Registration time.
    pub registered_at: DateTime<Utc>,
}

impl Worker {
    /// Register a worker in `Registering` status.
    pub fn register(
        name: impl Into<String>,
        version: impl Into<String>,
        max_runtimes: u32,
        executor_ids: Vec<ExecutorId>,
        now: DateTime<Utc>,
    ) -> DomainResult<Self> {
        let name = name.into();
        validate_label("name", &name, 128)?;
        if max_runtimes == 0 {
            return Err(ValidationError::new("max_runtimes", "must be >= 1").into());
        }
        Ok(Self {
            id: WorkerId::new(),
            name,
            version: version.into(),
            status: WorkerStatus::INITIAL,
            capacity: WorkerCapacity {
                max_runtimes,
                active_runtimes: 0,
            },
            health: WorkerHealth {
                last_heartbeat_at: Some(now),
                ..WorkerHealth::default()
            },
            executor_ids,
            registered_at: now,
        })
    }

    /// `Registering -> Ready` (or `Unhealthy -> Ready`).
    pub fn mark_ready(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(WorkerStatus::Ready)?;
        Ok(())
    }

    /// Record a heartbeat. An `Unhealthy` worker recovers to `Ready`; an
    /// `Offline` worker must re-register instead.
    pub fn heartbeat(
        &mut self,
        now: DateTime<Utc>,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> DomainResult<()> {
        if self.status == WorkerStatus::Offline {
            return Err(ConflictError::InvalidState {
                entity: "worker",
                state: "offline".to_owned(),
            }
            .into());
        }
        if self.status == WorkerStatus::Unhealthy {
            self.status = self.status.transition(WorkerStatus::Ready)?;
        }
        self.health.last_heartbeat_at = Some(now);
        self.health.missed_heartbeats = 0;
        self.health.resource_usage = usage;
        self.health.current_operation = current_operation;
        Ok(())
    }

    /// Re-evaluate health at `now`, applying `Ready -> Unhealthy` or
    /// `-> Offline` per `thresholds`. Returns the new status if it changed.
    pub fn evaluate_health(
        &mut self,
        now: DateTime<Utc>,
        thresholds: &HeartbeatThresholds,
    ) -> Option<WorkerStatus> {
        let last = self.health.last_heartbeat_at.unwrap_or(self.registered_at);
        let missed = thresholds.missed(now - last);
        self.health.missed_heartbeats = missed;
        let target = if missed >= thresholds.offline_after_missed {
            WorkerStatus::Offline
        } else if missed >= thresholds.unhealthy_after_missed {
            WorkerStatus::Unhealthy
        } else {
            return None;
        };
        if self.status == target {
            return None;
        }
        match self.status.transition(target) {
            Ok(next) => {
                self.status = next;
                if next == WorkerStatus::Offline {
                    self.capacity.active_runtimes = 0;
                }
                Some(next)
            }
            Err(_) => None,
        }
    }

    /// Reserve a runtime slot. Only `Ready` workers with free capacity accept.
    pub fn reserve_slot(&mut self) -> DomainResult<()> {
        if !self.status.accepts_assignments() {
            return Err(ConflictError::InvalidState {
                entity: "worker",
                state: self.status.to_string(),
            }
            .into());
        }
        if self.capacity.available() == 0 {
            return Err(ConflictError::CapacityExceeded {
                max: self.capacity.max_runtimes,
            }
            .into());
        }
        self.capacity.active_runtimes += 1;
        Ok(())
    }

    /// Release a previously reserved slot (saturating).
    pub fn release_slot(&mut self) {
        self.capacity.active_runtimes = self.capacity.active_runtimes.saturating_sub(1);
    }

    /// Begin draining: no new assignments.
    pub fn drain(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(WorkerStatus::Draining)?;
        Ok(())
    }

    /// Mark the worker offline.
    pub fn mark_offline(&mut self) -> DomainResult<()> {
        self.status = self.status.transition(WorkerStatus::Offline)?;
        self.capacity.active_runtimes = 0;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn ready_worker(max: u32) -> Worker {
        let mut w = Worker::register("w1", "0.1.0", max, vec![], test_epoch()).unwrap();
        w.mark_ready().unwrap();
        w
    }

    #[test]
    fn registration_validation() {
        assert!(Worker::register("w", "1", 0, vec![], test_epoch()).is_err());
        assert!(Worker::register(" ", "1", 1, vec![], test_epoch()).is_err());
    }

    #[test]
    fn capacity_is_enforced() {
        let mut w = ready_worker(2);
        w.reserve_slot().unwrap();
        w.reserve_slot().unwrap();
        assert!(matches!(
            w.reserve_slot().unwrap_err(),
            crate::errors::DomainError::Conflict(ConflictError::CapacityExceeded { max: 2 })
        ));
        w.release_slot();
        w.reserve_slot().unwrap();
        w.release_slot();
        w.release_slot();
        w.release_slot();
        assert_eq!(w.capacity.active_runtimes, 0, "release saturates");
    }

    #[test]
    fn only_ready_workers_accept_slots() {
        let mut w = Worker::register("w", "1", 2, vec![], test_epoch()).unwrap();
        assert!(w.reserve_slot().is_err(), "registering");
        w.mark_ready().unwrap();
        w.drain().unwrap();
        assert!(w.reserve_slot().is_err(), "draining");
    }

    #[test]
    fn missed_heartbeat_computation() {
        let t = HeartbeatThresholds::default();
        assert_eq!(t.missed(Duration::seconds(0)), 0);
        assert_eq!(t.missed(Duration::seconds(9)), 0);
        assert_eq!(t.missed(Duration::seconds(10)), 1);
        assert_eq!(t.missed(Duration::seconds(20)), 3);
        assert_eq!(t.missed(Duration::seconds(-100)), 0);
    }

    #[test]
    fn health_evaluation_degrades_and_recovers() {
        let t0 = test_epoch();
        let th = HeartbeatThresholds::default();
        let mut w = ready_worker(2);
        w.reserve_slot().unwrap();
        assert_eq!(w.evaluate_health(t0 + Duration::seconds(5), &th), None);
        assert_eq!(
            w.evaluate_health(t0 + Duration::seconds(20), &th),
            Some(WorkerStatus::Unhealthy)
        );
        // Repeated evaluation does not re-fire.
        assert_eq!(w.evaluate_health(t0 + Duration::seconds(21), &th), None);
        assert!(
            w.reserve_slot().is_err(),
            "unhealthy workers get no assignments"
        );
        // A heartbeat recovers it.
        w.heartbeat(t0 + Duration::seconds(22), None, None).unwrap();
        assert_eq!(w.status, WorkerStatus::Ready);
        assert_eq!(w.health.missed_heartbeats, 0);
        // Long silence takes it offline and drops its slots.
        assert_eq!(
            w.evaluate_health(t0 + Duration::seconds(22 + 40), &th),
            Some(WorkerStatus::Offline)
        );
        assert_eq!(w.capacity.active_runtimes, 0);
        assert!(
            w.heartbeat(t0 + Duration::seconds(100), None, None)
                .is_err()
        );
    }

    #[test]
    fn threshold_validation() {
        assert!(HeartbeatThresholds::default().validate().is_ok());
        let bad = HeartbeatThresholds {
            offline_after_missed: 3,
            ..HeartbeatThresholds::default()
        };
        assert!(bad.validate().is_err());
        let zero = HeartbeatThresholds {
            interval_secs: 0,
            ..HeartbeatThresholds::default()
        };
        assert!(zero.validate().is_err());
    }
}
