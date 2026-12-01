//! Supervisor configuration, derived from `[server.background]` and
//! `[shutdown]` (`craft-config`).

use std::time::Duration;

use craft_config::{BackgroundConfig, ProcessShutdownPolicy, ShutdownConfig};
use craft_domain::entities::HeartbeatThresholds;

/// Everything the supervisor needs to know about time and limits.
///
/// All thresholds are configurable (PRD 01 §7.3). Time comparisons use the
/// injected domain `Clock`, never the wall clock, so tests drive them with a
/// `ManualClock`.
#[derive(Debug, Clone)]
pub struct SupervisorConfig {
    /// Expected worker heartbeat period.
    pub heartbeat_interval: Duration,
    /// Lease time-to-live granted at assignment and on each renewal. Must
    /// exceed the heartbeat interval.
    pub lease_ttl: chrono::Duration,
    /// Missed heartbeat intervals after which a running runtime is `Stalled`
    /// (`runtime.stalled`) and a worker is `Unhealthy`.
    pub missed_heartbeat_threshold: u32,
    /// Time a worker is given to stop gracefully during shutdown.
    pub worker_shutdown_timeout: Duration,
    /// Hard upper bound for the whole supervisor shutdown.
    pub shutdown_deadline: Duration,
    /// What to do with managed processes still running at shutdown.
    pub process_policy: ProcessShutdownPolicy,
    /// Maximum runtimes executing at once (across all workers).
    pub max_concurrent_runtimes: usize,
    /// Maximum turns waiting for a worker. A full queue rejects `enqueue` with
    /// `Unavailable`; the turn stays durably `Queued` and is re-offered by the
    /// next recovery pass.
    pub max_queued: usize,
    /// Attempts (first run included) for a turn that fails with a retryable
    /// error before it is finalized as failed.
    pub max_turn_attempts: u32,
    /// Pause before a retryable turn is rescheduled.
    pub retry_delay: Duration,
    /// Period of the monitoring loop.
    pub monitor_interval: Duration,
    /// Spawn the monitoring loop. Tests that drive time by hand call
    /// [`RuntimeSupervisor::monitor_once`](super::RuntimeSupervisor::monitor_once).
    pub spawn_monitor: bool,
    /// How long `stop` commands wait for a worker that is considered lost.
    pub abandon_wait: Duration,
    /// Treat runtimes whose worker did not register with *this* supervisor
    /// incarnation as lost at startup (true for in-process workers: they died
    /// with the previous daemon). Out-of-process workers set this to `false`
    /// and rely on lease expiry.
    pub assume_foreign_workers_dead: bool,
    /// Capacity of the host-event channel (backpressure on workers).
    pub host_event_capacity: usize,
    /// Software version recorded on executions.
    pub runtime_version: String,
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self::from_config(&BackgroundConfig::default(), &ShutdownConfig::default())
    }
}

impl SupervisorConfig {
    /// Derive from the loaded configuration.
    #[must_use]
    pub fn from_config(background: &BackgroundConfig, shutdown: &ShutdownConfig) -> Self {
        let ttl_secs = i64::try_from(background.lease_ttl_seconds).unwrap_or(i64::MAX);
        Self {
            heartbeat_interval: background.heartbeat_interval(),
            lease_ttl: chrono::Duration::seconds(ttl_secs),
            missed_heartbeat_threshold: background.missed_heartbeat_threshold.max(1),
            worker_shutdown_timeout: background.worker_shutdown_timeout(),
            shutdown_deadline: Duration::from_secs(shutdown.deadline_seconds),
            process_policy: shutdown.process_policy,
            max_concurrent_runtimes: 64,
            max_queued: 1024,
            max_turn_attempts: 3,
            retry_delay: Duration::ZERO,
            monitor_interval: background.heartbeat_interval(),
            spawn_monitor: true,
            abandon_wait: Duration::from_secs(2),
            assume_foreign_workers_dead: true,
            host_event_capacity: 256,
            runtime_version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    /// Silence after which a `Running` runtime is declared `Stalled`
    /// (strictly greater, matching `Runtime::is_heartbeat_overdue`).
    #[must_use]
    pub fn stall_after(&self) -> chrono::Duration {
        let interval = i64::try_from(self.heartbeat_interval.as_secs()).unwrap_or(i64::MAX);
        chrono::Duration::seconds(
            interval.saturating_mul(i64::from(self.missed_heartbeat_threshold)),
        )
    }

    /// Worker health thresholds for `Worker::evaluate_health`.
    #[must_use]
    pub fn heartbeat_thresholds(&self) -> HeartbeatThresholds {
        let interval = u32::try_from(self.heartbeat_interval.as_secs().max(1)).unwrap_or(u32::MAX);
        let unhealthy = self.missed_heartbeat_threshold.max(1);
        HeartbeatThresholds {
            interval_secs: interval,
            unhealthy_after_missed: unhealthy,
            offline_after_missed: unhealthy.saturating_mul(2),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_follow_the_background_config() {
        let c = SupervisorConfig::default();
        assert_eq!(c.heartbeat_interval, Duration::from_secs(10));
        assert_eq!(c.lease_ttl, chrono::Duration::seconds(45));
        assert_eq!(c.stall_after(), chrono::Duration::seconds(30));
        assert!(c.lease_ttl > chrono::Duration::from_std(c.heartbeat_interval).unwrap_or_default());
        assert!(c.heartbeat_thresholds().validate().is_ok());
    }
}
