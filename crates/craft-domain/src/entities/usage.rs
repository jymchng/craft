//! Usage records.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use super::common::TokenUsage;
use crate::ids::{RuntimeId, SessionId, TurnId};
use crate::names::{ModelId, ProviderId};

/// Usage and cost of one provider interaction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UsageRecord {
    /// Session charged.
    pub session_id: SessionId,
    /// Turn charged.
    #[serde(default)]
    pub turn_id: Option<TurnId>,
    /// Runtime that made the request.
    #[serde(default)]
    pub runtime_id: Option<RuntimeId>,
    /// Provider used.
    pub provider_id: ProviderId,
    /// Model used.
    pub model_id: ModelId,
    /// Token counts.
    pub tokens: TokenUsage,
    /// Cost in micro-US-dollars (1 USD = 1_000_000).
    pub cost_micro_usd: u64,
    /// Provider request duration in milliseconds.
    pub duration_ms: u64,
    /// When recorded.
    pub recorded_at: DateTime<Utc>,
}

/// Aggregate over several [`UsageRecord`]s.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UsageTotals {
    /// Token totals.
    pub tokens: TokenUsage,
    /// Cost total in micro-US-dollars.
    pub cost_micro_usd: u64,
    /// Number of provider requests.
    pub requests: u64,
}

impl UsageTotals {
    /// Fold one record into the totals (saturating).
    pub fn add(&mut self, record: &UsageRecord) {
        self.tokens = self.tokens.saturating_add(record.tokens);
        self.cost_micro_usd = self.cost_micro_usd.saturating_add(record.cost_micro_usd);
        self.requests = self.requests.saturating_add(1);
    }

    /// Sum a slice of records.
    #[must_use]
    pub fn of(records: &[UsageRecord]) -> Self {
        let mut t = Self::default();
        for r in records {
            t.add(r);
        }
        t
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clock::test_epoch;

    fn rec(input: u64, output: u64, cost: u64) -> UsageRecord {
        UsageRecord {
            session_id: SessionId::new(),
            turn_id: None,
            runtime_id: None,
            provider_id: ProviderId::new("anthropic").unwrap(),
            model_id: ModelId::new("m").unwrap(),
            tokens: TokenUsage {
                input_tokens: input,
                output_tokens: output,
                ..TokenUsage::default()
            },
            cost_micro_usd: cost,
            duration_ms: 10,
            recorded_at: test_epoch(),
        }
    }

    #[test]
    fn totals_accumulate() {
        let t = UsageTotals::of(&[rec(1, 2, 3), rec(10, 20, 30)]);
        assert_eq!(t.tokens.total(), 33);
        assert_eq!(t.cost_micro_usd, 33);
        assert_eq!(t.requests, 2);
        assert_eq!(UsageTotals::of(&[]), UsageTotals::default());
    }
}
