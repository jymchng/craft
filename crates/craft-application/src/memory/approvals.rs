//! Approval and policy repositories for [`MemoryStore`].

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_domain::entities::{
    ApprovalRequest, Approver, DecisionKind, DecisionOutcome, PermissionPolicy, PolicyScope,
};
use craft_domain::ids::{ApprovalId, PolicyId, SessionId};
use craft_domain::state::ApprovalStatus;

use super::MemoryStore;
use super::state::Rec;
use crate::ports::{ApprovalRepo, PolicyRepo, PortError, PortResult};

#[async_trait]
impl ApprovalRepo for MemoryStore {
    async fn create(&self, request: ApprovalRequest) -> PortResult<()> {
        let mut st = self.lock();
        if request.status != ApprovalStatus::Pending {
            return Err(PortError::Constraint(
                "an approval request must be created pending".to_owned(),
            ));
        }
        if st.approvals.contains_key(&request.id) {
            return Err(PortError::already_exists("approval", request.id));
        }
        st.approvals.insert(request.id, Rec::new(request));
        Ok(())
    }

    async fn get(&self, id: &ApprovalId) -> PortResult<ApprovalRequest> {
        self.lock()
            .approvals
            .get(id)
            .map(|r| r.value.clone())
            .ok_or_else(|| PortError::not_found("approval", id))
    }

    async fn decide(
        &self,
        id: &ApprovalId,
        approver: Approver,
        decision: DecisionKind,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> PortResult<(ApprovalRequest, DecisionOutcome)> {
        let mut st = self.lock();
        let rec = st
            .approvals
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("approval", id))?;
        // Decide on a copy; store it only if the domain accepted the call. A
        // late decision resolves the request to `Expired` and *is* stored.
        let mut next = rec.value.clone();
        let outcome = next
            .decide(approver, decision, reason, now)
            .map_err(PortError::from)?;
        rec.value = next.clone();
        rec.revision = rec.revision.next();
        Ok((next, outcome))
    }

    async fn cancel(&self, id: &ApprovalId, now: DateTime<Utc>) -> PortResult<ApprovalRequest> {
        let mut st = self.lock();
        let rec = st
            .approvals
            .get_mut(id)
            .ok_or_else(|| PortError::not_found("approval", id))?;
        let mut next = rec.value.clone();
        next.cancel(now).map_err(PortError::from)?;
        rec.value = next.clone();
        rec.revision = rec.revision.next();
        Ok(next)
    }

    async fn expire_due(&self, now: DateTime<Utc>) -> PortResult<Vec<ApprovalRequest>> {
        let mut st = self.lock();
        let mut changed = Vec::new();
        for rec in st.approvals.values_mut() {
            if rec.value.expire_if_due(now) {
                rec.revision = rec.revision.next();
                changed.push(rec.value.clone());
            }
        }
        changed.sort_by_key(|a| (a.created_at, a.id));
        Ok(changed)
    }

    async fn list_pending(&self, session: &SessionId) -> PortResult<Vec<ApprovalRequest>> {
        let st = self.lock();
        let mut out: Vec<ApprovalRequest> = st
            .approvals
            .values()
            .filter(|r| r.value.session_id == *session && r.value.status == ApprovalStatus::Pending)
            .map(|r| r.value.clone())
            .collect();
        out.sort_by_key(|a| (a.created_at, a.id));
        Ok(out)
    }

    async fn list_by_session(&self, session: &SessionId) -> PortResult<Vec<ApprovalRequest>> {
        let st = self.lock();
        let mut out: Vec<ApprovalRequest> = st
            .approvals
            .values()
            .filter(|r| r.value.session_id == *session)
            .map(|r| r.value.clone())
            .collect();
        out.sort_by_key(|a| (a.created_at, a.id));
        Ok(out)
    }
}

#[async_trait]
impl PolicyRepo for MemoryStore {
    async fn put(&self, policy: PermissionPolicy) -> PortResult<()> {
        self.lock().policies.insert(policy.id, policy);
        Ok(())
    }

    async fn get(&self, id: &PolicyId) -> PortResult<PermissionPolicy> {
        self.lock()
            .policies
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("policy", id))
    }

    async fn delete(&self, id: &PolicyId) -> PortResult<()> {
        self.lock().policies.remove(id);
        Ok(())
    }

    async fn list_applicable(
        &self,
        scopes: &[PolicyScope],
        now: DateTime<Utc>,
    ) -> PortResult<Vec<PermissionPolicy>> {
        let st = self.lock();
        let mut out: Vec<PermissionPolicy> = st
            .policies
            .values()
            .filter(|p| scopes.contains(&p.scope))
            .filter(|p| p.expires_at.is_none_or(|e| now < e))
            .cloned()
            .collect();
        out.sort_by_key(|p| (p.created_at, p.id));
        Ok(out)
    }
}
