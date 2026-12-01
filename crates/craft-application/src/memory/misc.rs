//! Usage, configuration and idempotency stores for [`MemoryStore`].

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use craft_domain::entities::{UsageRecord, UsageTotals};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ProviderInvocationId, SessionId, TurnId};

use super::state::Rec;
use super::{MemoryStore, num_key, paginate};
use crate::ports::{
    ConfigScope, ConfigStore, IdempotencyRecord, IdempotencyScope, IdempotencyState,
    IdempotencyStore, Page, PageRequest, PortError, PortResult, Revision, SortDirection, UsageRepo,
    Versioned,
};

#[async_trait]
impl UsageRepo for MemoryStore {
    async fn record(
        &self,
        record: UsageRecord,
        invocation: Option<ProviderInvocationId>,
    ) -> PortResult<bool> {
        let mut st = self.lock();
        if let Some(inv) = invocation
            && !st.usage_invocations.insert(inv)
        {
            return Ok(false);
        }
        st.usage.push(record);
        Ok(true)
    }

    async fn totals_for_session(&self, session: &SessionId) -> PortResult<UsageTotals> {
        let st = self.lock();
        let mut totals = UsageTotals::default();
        for r in st.usage.iter().filter(|r| r.session_id == *session) {
            totals.add(r);
        }
        Ok(totals)
    }

    async fn totals_for_turn(&self, turn: &TurnId) -> PortResult<UsageTotals> {
        let st = self.lock();
        let mut totals = UsageTotals::default();
        for r in st.usage.iter().filter(|r| r.turn_id == Some(*turn)) {
            totals.add(r);
        }
        Ok(totals)
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<UsageRecord>> {
        let st = self.lock();
        // Insertion order is the stable tiebreaker.
        let rows: Vec<_> = st
            .usage
            .iter()
            .enumerate()
            .filter(|(_, r)| r.session_id == *session)
            .map(|(i, r)| (num_key(i as u64), String::new(), r.clone()))
            .collect();
        paginate(rows, SortDirection::Ascending, page)
    }
}

fn validate_config_key(key: &str) -> PortResult<()> {
    let ok = !key.is_empty()
        && key.len() <= 128
        && key.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'_' | b'-')
        });
    if ok {
        Ok(())
    } else {
        Err(PortError::Constraint(format!(
            "invalid config key `{key}`: use 1-128 chars of [a-z0-9._-]"
        )))
    }
}

#[async_trait]
impl ConfigStore for MemoryStore {
    async fn get(
        &self,
        scope: &ConfigScope,
        key: &str,
    ) -> PortResult<Option<Versioned<serde_json::Value>>> {
        Ok(self
            .lock()
            .config
            .get(&(*scope, key.to_owned()))
            .map(|r| Versioned::new(r.revision, r.value.clone())))
    }

    async fn put(
        &self,
        scope: &ConfigScope,
        key: &str,
        value: serde_json::Value,
        expected: Option<Revision>,
    ) -> PortResult<Revision> {
        validate_config_key(key)?;
        let mut st = self.lock();
        let k = (*scope, key.to_owned());
        let stored = st.config.get(&k).map(|r| r.revision);
        match (expected, stored) {
            (None, None) => {}
            (None, Some(have)) => {
                return Err(PortError::conflict("config", "no document", have));
            }
            (Some(want), None) => {
                return Err(PortError::conflict("config", want, "no document"));
            }
            (Some(want), Some(have)) if want != have => {
                return Err(PortError::conflict("config", want, have));
            }
            (Some(_), Some(_)) => {}
        }
        let revision = stored.map_or(Revision::INITIAL, Revision::next);
        st.config.insert(k, Rec { revision, value });
        Ok(revision)
    }

    async fn delete(&self, scope: &ConfigScope, key: &str) -> PortResult<()> {
        self.lock().config.remove(&(*scope, key.to_owned()));
        Ok(())
    }

    async fn list(
        &self,
        scope: &ConfigScope,
    ) -> PortResult<Vec<(String, Versioned<serde_json::Value>)>> {
        Ok(self
            .lock()
            .config
            .iter()
            .filter(|((s, _), _)| s == scope)
            .map(|((_, k), r)| (k.clone(), Versioned::new(r.revision, r.value.clone())))
            .collect())
    }
}

#[async_trait]
impl IdempotencyStore for MemoryStore {
    async fn begin(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        fingerprint: &str,
        now: DateTime<Utc>,
        ttl: Duration,
    ) -> PortResult<IdempotencyState> {
        let mut st = self.lock();
        let k = (scope.clone(), key.clone());
        if let Some(rec) = st.idempotency.get(&k)
            && rec.expires_at > now
        {
            if rec.fingerprint != fingerprint {
                return Ok(IdempotencyState::FingerprintMismatch);
            }
            return Ok(match &rec.response {
                Some(r) => IdempotencyState::Replay(r.clone()),
                None => IdempotencyState::InFlight,
            });
        }
        st.idempotency.insert(
            k,
            IdempotencyRecord {
                fingerprint: fingerprint.to_owned(),
                response: None,
                created_at: now,
                expires_at: now + ttl,
            },
        );
        Ok(IdempotencyState::Started)
    }

    async fn complete(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        response: serde_json::Value,
        _now: DateTime<Utc>,
    ) -> PortResult<()> {
        let mut st = self.lock();
        let rec = st
            .idempotency
            .get_mut(&(scope.clone(), key.clone()))
            .ok_or_else(|| PortError::not_found("idempotency_key", key))?;
        rec.response = Some(response);
        Ok(())
    }

    async fn abandon(&self, scope: &IdempotencyScope, key: &IdempotencyKey) -> PortResult<()> {
        let mut st = self.lock();
        let k = (scope.clone(), key.clone());
        if st.idempotency.get(&k).is_some_and(|r| r.response.is_none()) {
            st.idempotency.remove(&k);
        }
        Ok(())
    }

    async fn get(
        &self,
        scope: &IdempotencyScope,
        key: &IdempotencyKey,
        now: DateTime<Utc>,
    ) -> PortResult<Option<IdempotencyRecord>> {
        Ok(self
            .lock()
            .idempotency
            .get(&(scope.clone(), key.clone()))
            .filter(|r| r.expires_at > now)
            .cloned())
    }

    async fn purge_expired(&self, now: DateTime<Utc>) -> PortResult<u64> {
        let mut st = self.lock();
        let before = st.idempotency.len();
        st.idempotency.retain(|_, r| r.expires_at > now);
        Ok(u64::try_from(before - st.idempotency.len()).unwrap_or(u64::MAX))
    }
}
