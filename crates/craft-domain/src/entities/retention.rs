//! Retention policies (PRD 04 §14.4).
//!
//! A [`RetentionPolicy`] says how long each class of data is kept within a
//! [`RetentionScope`]. Policies are layered: **session** overrides **project**
//! overrides **global**; resolution is deterministic ([`resolve_retention`]).
//! Expiry decisions are pure; the sweep that acts on them lives in the event
//! store / artifact store and records what it removed (see
//! [`RedactionRecord`](super::RedactionRecord)).

use std::collections::BTreeMap;

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

use crate::errors::ValidationError;
use crate::ids::{ProjectId, SessionId};

/// Classes of data that have a retention period.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RetainedData {
    /// Transcript messages.
    Transcript,
    /// Durable events.
    Events,
    /// Logs.
    Logs,
    /// Traces.
    Traces,
    /// Metrics.
    Metrics,
    /// Raw provider payloads (strictest default).
    RawProviderPayloads,
    /// Tool inputs and outputs.
    ToolOutputs,
    /// Checkpoints.
    Checkpoints,
    /// Replay artifacts.
    ReplayArtifacts,
}

impl RetainedData {
    /// Every class.
    pub const ALL: [RetainedData; 9] = [
        Self::Transcript,
        Self::Events,
        Self::Logs,
        Self::Traces,
        Self::Metrics,
        Self::RawProviderPayloads,
        Self::ToolOutputs,
        Self::Checkpoints,
        Self::ReplayArtifacts,
    ];

    /// Built-in period used when no policy says otherwise. Durable history is
    /// kept; diagnostic data is bounded.
    #[must_use]
    pub const fn default_period(self) -> RetentionPeriod {
        match self {
            Self::Transcript | Self::Events | Self::Checkpoints => RetentionPeriod::Indefinite,
            Self::RawProviderPayloads => RetentionPeriod::Days(7),
            Self::Logs | Self::Traces | Self::Metrics => RetentionPeriod::Days(30),
            Self::ToolOutputs | Self::ReplayArtifacts => RetentionPeriod::Days(90),
        }
    }
}

/// How long data is kept.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "type", content = "days", rename_all = "snake_case")]
pub enum RetentionPeriod {
    /// Keep until explicitly deleted.
    Indefinite,
    /// Keep for this many days after creation (> 0).
    Days(u32),
}

impl RetentionPeriod {
    /// When data created at `created_at` expires; `None` if never.
    #[must_use]
    pub fn expires_at(self, created_at: DateTime<Utc>) -> Option<DateTime<Utc>> {
        match self {
            Self::Indefinite => None,
            Self::Days(d) => Some(created_at + Duration::days(i64::from(d))),
        }
    }

    /// Whether data created at `created_at` is expired at `now`
    /// (`now >= created_at + period`).
    #[must_use]
    pub fn is_expired(self, created_at: DateTime<Utc>, now: DateTime<Utc>) -> bool {
        self.expires_at(created_at).is_some_and(|e| now >= e)
    }
}

/// Which data a policy applies to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "scope", content = "id", rename_all = "snake_case")]
pub enum RetentionScope {
    /// Installation-wide default.
    Global,
    /// One project.
    Project(ProjectId),
    /// One session (override).
    Session(SessionId),
}

impl RetentionScope {
    /// Specificity rank: higher wins.
    #[must_use]
    pub const fn specificity(&self) -> u8 {
        match self {
            Self::Global => 0,
            Self::Project(_) => 1,
            Self::Session(_) => 2,
        }
    }
}

/// Retention periods for a scope. Classes not listed fall through to the next
/// less specific scope, then to [`RetainedData::default_period`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RetentionPolicy {
    /// Where the policy applies.
    pub scope: RetentionScope,
    /// Overrides per data class.
    #[serde(default)]
    pub periods: BTreeMap<RetainedData, RetentionPeriod>,
}

impl RetentionPolicy {
    /// An empty policy for `scope`.
    #[must_use]
    pub fn new(scope: RetentionScope) -> Self {
        Self {
            scope,
            periods: BTreeMap::new(),
        }
    }

    /// Set the period for `data`.
    pub fn with(mut self, data: RetainedData, period: RetentionPeriod) -> Self {
        self.periods.insert(data, period);
        self
    }

    /// Validate: `Days(0)` is rejected (use a deletion workflow instead).
    pub fn validate(&self) -> Result<(), ValidationError> {
        for (data, p) in &self.periods {
            if matches!(p, RetentionPeriod::Days(0)) {
                return Err(ValidationError::new(
                    "periods",
                    format!("{data:?}: zero-day retention is not allowed"),
                ));
            }
        }
        Ok(())
    }
}

/// Resolve the effective period for `data` of `session` in `project`:
/// the most specific applicable policy that lists `data` wins, else the
/// built-in default. Policies for other sessions/projects are ignored.
#[must_use]
pub fn resolve_retention(
    policies: &[RetentionPolicy],
    project: ProjectId,
    session: SessionId,
    data: RetainedData,
) -> RetentionPeriod {
    policies
        .iter()
        .filter(|p| match p.scope {
            RetentionScope::Global => true,
            RetentionScope::Project(id) => id == project,
            RetentionScope::Session(id) => id == session,
        })
        .filter_map(|p| {
            p.periods
                .get(&data)
                .map(|period| (p.scope.specificity(), *period))
        })
        .max_by_key(|(s, _)| *s)
        .map_or_else(|| data.default_period(), |(_, p)| p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    #[test]
    fn expiry_boundaries() {
        let t0 = test_epoch();
        let p = RetentionPeriod::Days(7);
        assert!(!p.is_expired(t0, t0 + Duration::days(7) - Duration::seconds(1)));
        assert!(p.is_expired(t0, t0 + Duration::days(7)));
        assert!(!RetentionPeriod::Indefinite.is_expired(t0, t0 + Duration::days(100_000)));
        assert_eq!(RetentionPeriod::Indefinite.expires_at(t0), None);
    }

    #[test]
    fn most_specific_scope_wins() {
        let (prj, ses) = (ProjectId::new(), SessionId::new());
        let policies = [
            RetentionPolicy::new(RetentionScope::Global)
                .with(RetainedData::Traces, RetentionPeriod::Days(10))
                .with(RetainedData::Logs, RetentionPeriod::Days(11)),
            RetentionPolicy::new(RetentionScope::Project(prj))
                .with(RetainedData::Traces, RetentionPeriod::Days(20)),
            RetentionPolicy::new(RetentionScope::Session(ses))
                .with(RetainedData::Traces, RetentionPeriod::Indefinite),
            // Another session's override must never apply.
            RetentionPolicy::new(RetentionScope::Session(SessionId::new()))
                .with(RetainedData::Logs, RetentionPeriod::Days(1)),
        ];
        let r = |d| resolve_retention(&policies, prj, ses, d);
        assert_eq!(r(RetainedData::Traces), RetentionPeriod::Indefinite);
        assert_eq!(r(RetainedData::Logs), RetentionPeriod::Days(11));
        // Unlisted -> built-in default.
        assert_eq!(
            r(RetainedData::RawProviderPayloads),
            RetentionPeriod::Days(7)
        );
        assert_eq!(r(RetainedData::Events), RetentionPeriod::Indefinite);
        // Order of the slice is irrelevant.
        let mut rev = policies.to_vec();
        rev.reverse();
        assert_eq!(
            resolve_retention(&rev, prj, ses, RetainedData::Traces),
            RetentionPeriod::Indefinite
        );
    }

    #[test]
    fn zero_days_rejected_and_serde() {
        let bad = RetentionPolicy::new(RetentionScope::Global)
            .with(RetainedData::Logs, RetentionPeriod::Days(0));
        assert!(bad.validate().is_err());
        let p = RetentionPolicy::new(RetentionScope::Project(ProjectId::new()))
            .with(RetainedData::Logs, RetentionPeriod::Days(3))
            .with(RetainedData::Events, RetentionPeriod::Indefinite);
        assert!(p.validate().is_ok());
        let j = serde_json::to_string(&p).unwrap();
        assert_eq!(serde_json::from_str::<RetentionPolicy>(&j).unwrap(), p);
    }

    #[test]
    fn raw_payloads_default_is_the_strictest() {
        for d in RetainedData::ALL {
            if let (RetentionPeriod::Days(raw), RetentionPeriod::Days(other)) = (
                RetainedData::RawProviderPayloads.default_period(),
                d.default_period(),
            ) {
                assert!(raw <= other, "{d:?}");
            }
        }
    }
}
