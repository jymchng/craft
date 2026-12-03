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
    /// Cost in micro-US-dollars (1 USD = 1_000_000). Meaningful only when
    /// the record is [priced](UsageRecord::is_priced): an unpriced record
    /// carries `0`.
    pub cost_micro_usd: u64,
    /// Provider request duration in milliseconds.
    pub duration_ms: u64,
    /// When recorded.
    pub recorded_at: DateTime<Utc>,
    /// What priced the usage (for example [`PRICE_SOURCE_COST_ESTIMATOR`]);
    /// `None` when no price was known. Records written before the field
    /// existed have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_source: Option<String>,
}

/// [`UsageRecord::price_source`] of a cost computed by the runtime's
/// configured cost estimator (a price table).
pub const PRICE_SOURCE_COST_ESTIMATOR: &str = "cost_estimator";
/// [`UsageRecord::price_source`] of a record written before price sources
/// were recorded whose cost is non-zero.
pub const PRICE_SOURCE_LEGACY: &str = "legacy";

impl UsageRecord {
    /// Whether the cost is known. A record without a price source is priced
    /// only when it carries a non-zero cost (records written before price
    /// sources existed); a zero cost without a source is "unpriced", never
    /// "free".
    #[must_use]
    pub fn is_priced(&self) -> bool {
        self.price_source.is_some() || self.cost_micro_usd > 0
    }

    /// The price source, with [`PRICE_SOURCE_LEGACY`] for priced records
    /// written before sources existed.
    #[must_use]
    pub fn effective_price_source(&self) -> Option<&str> {
        match &self.price_source {
            Some(s) => Some(s.as_str()),
            None if self.cost_micro_usd > 0 => Some(PRICE_SOURCE_LEGACY),
            None => None,
        }
    }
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
    /// Of `requests`, those whose cost is known
    /// ([`UsageRecord::is_priced`]). `cost_micro_usd` is complete only when
    /// it equals `requests`.
    #[serde(default)]
    pub priced_requests: u64,
}

impl UsageTotals {
    /// Fold one record into the totals (saturating).
    pub fn add(&mut self, record: &UsageRecord) {
        self.tokens = self.tokens.saturating_add(record.tokens);
        self.cost_micro_usd = self.cost_micro_usd.saturating_add(record.cost_micro_usd);
        self.requests = self.requests.saturating_add(1);
        if record.is_priced() {
            self.priced_requests = self.priced_requests.saturating_add(1);
        }
    }

    /// Whether every request is priced, so `cost_micro_usd` is the full
    /// cost. True without requests (nothing to price: the cost is a known 0).
    #[must_use]
    pub const fn fully_priced(&self) -> bool {
        self.priced_requests == self.requests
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
            price_source: None,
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

    #[test]
    fn zero_cost_without_a_source_is_unpriced() {
        let unpriced = rec(1, 2, 0);
        assert!(!unpriced.is_priced());
        assert_eq!(unpriced.effective_price_source(), None);
        let mut free = rec(1, 2, 0);
        free.price_source = Some(PRICE_SOURCE_COST_ESTIMATOR.to_owned());
        assert!(free.is_priced());
        let legacy = rec(1, 2, 5);
        assert_eq!(legacy.effective_price_source(), Some(PRICE_SOURCE_LEGACY));
        let t = UsageTotals::of(&[unpriced.clone(), free.clone()]);
        assert_eq!((t.requests, t.priced_requests), (2, 1));
        assert!(!t.fully_priced());
        assert!(UsageTotals::of(&[free]).fully_priced());
        assert!(UsageTotals::default().fully_priced());
        // Records stored before the field existed decode as unpriced.
        let mut json = serde_json::to_value(&unpriced).unwrap();
        json.as_object_mut().unwrap().remove("price_source");
        let back: UsageRecord = serde_json::from_value(json).unwrap();
        assert_eq!(back, unpriced);
    }
}
