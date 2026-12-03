//! [`ApiTokenRepo`] for [`MemoryStore`].

use async_trait::async_trait;
use chrono::{DateTime, Utc};

use super::MemoryStore;
use crate::ports::{ApiTokenRecord, ApiTokenRepo, PortError, PortResult};

const ENTITY: &str = "api_token";

#[async_trait]
impl ApiTokenRepo for MemoryStore {
    async fn create(&self, record: ApiTokenRecord) -> PortResult<()> {
        let mut st = self.lock();
        if st.api_tokens.contains_key(&record.id) {
            return Err(PortError::already_exists(ENTITY, &record.id));
        }
        st.api_tokens.insert(record.id.clone(), record);
        Ok(())
    }

    async fn put(&self, record: ApiTokenRecord) -> PortResult<()> {
        self.lock().api_tokens.insert(record.id.clone(), record);
        Ok(())
    }

    async fn get(&self, id: &str) -> PortResult<ApiTokenRecord> {
        self.lock()
            .api_tokens
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found(ENTITY, id))
    }

    async fn list(&self) -> PortResult<Vec<ApiTokenRecord>> {
        let mut all: Vec<ApiTokenRecord> = self.lock().api_tokens.values().cloned().collect();
        all.sort_by(|a, b| (a.created_at, &a.id).cmp(&(b.created_at, &b.id)));
        Ok(all)
    }

    async fn revoke(&self, id: &str, at: DateTime<Utc>) -> PortResult<bool> {
        let mut st = self.lock();
        let record = st
            .api_tokens
            .get_mut(id)
            .ok_or_else(|| PortError::not_found(ENTITY, id))?;
        if record.revoked_at.is_some() {
            return Ok(false);
        }
        record.revoked_at = Some(at);
        Ok(true)
    }

    async fn record_use(&self, id: &str, at: DateTime<Utc>) -> PortResult<()> {
        let mut st = self.lock();
        let record = st
            .api_tokens
            .get_mut(id)
            .ok_or_else(|| PortError::not_found(ENTITY, id))?;
        if record.last_used_at.is_none_or(|t| t < at) {
            record.last_used_at = Some(at);
        }
        Ok(())
    }
}
