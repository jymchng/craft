//! Approvals, permission policies and delegations.
//!
//! `decide` is the atomic compare-and-set required by PRD 01 6.6: the status check, the
//! authorization, the duplicate-vote check and the state change are the domain's
//! `ApprovalRequest::decide` applied to the row read **inside** the write transaction, so of N
//! concurrent decisions exactly one is recorded and the rest observe the settled state. An
//! expired approval is resolved to `Expired` (never `Approved`), and that resolution is stored.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    ApprovalRepo, DelegationRepo, PolicyRepo, PortError, PortResult, Revision,
};
use craft_domain::entities::{
    AgentDelegation, ApprovalRequest, Approver, DecisionKind, DecisionOutcome, PermissionPolicy,
    PolicyScope,
};
use craft_domain::ids::{ApprovalId, DelegationId, PolicyId, SessionId};
use craft_domain::state::{ApprovalStatus, DelegationStatus};
use sqlx::SqliteConnection;

use crate::codec::{DbId, Val, enum_name, ts};
use crate::entities::scope_key;
use crate::error::db;
use crate::store::{Env, SqliteStore};
use crate::stored::{insert, load, load_opt, overwrite, query_values, upsert};

/// Mirror `ApprovalRequest::decisions` into `approval_decisions` (`UNIQUE` per approver).
async fn sync_decisions(c: &mut SqliteConnection, approval: &ApprovalRequest) -> PortResult<()> {
    sqlx::query("DELETE FROM approval_decisions WHERE approval_id = ?")
        .bind(approval.id.to_db())
        .execute(&mut *c)
        .await
        .map_err(db)?;
    for d in &approval.decisions {
        sqlx::query(
            "INSERT INTO approval_decisions (approval_id, decided_by, decision, reason, decided_at) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(approval.id.to_db())
        .bind(d.decided_by.to_db())
        .bind(enum_name(&d.decision)?)
        .bind(d.reason.clone())
        .bind(ts(d.decided_at)?)
        .execute(&mut *c)
        .await
        .map_err(db)?;
    }
    Ok(())
}

/// Unit-of-work semantics for an approval write: optional compare-and-set on the status.
pub(crate) async fn put_approval(
    c: &mut SqliteConnection,
    env: Env,
    approval: &ApprovalRequest,
    expected_status: Option<ApprovalStatus>,
) -> PortResult<Revision> {
    let stored = load_opt::<ApprovalRequest>(c, approval.id).await?;
    match (expected_status, &stored) {
        (Some(want), Some(rec)) if rec.value.status != want => {
            return Err(PortError::conflict(
                "approval",
                want.as_str(),
                rec.value.status.as_str(),
            ));
        }
        (Some(want), None) => {
            return Err(PortError::not_found(
                "approval",
                format!("{} ({want})", approval.id),
            ));
        }
        _ => {}
    }
    let revision = match stored {
        None => insert(c, env, approval).await?,
        Some(rec) => {
            let next = rec.revision.next();
            overwrite(c, env, approval, next).await?;
            next
        }
    };
    sync_decisions(c, approval).await?;
    Ok(revision)
}

#[async_trait]
impl ApprovalRepo for SqliteStore {
    async fn create(&self, request: ApprovalRequest) -> PortResult<()> {
        if request.status != ApprovalStatus::Pending {
            return Err(PortError::Constraint(
                "an approval request must be created pending".to_owned(),
            ));
        }
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            insert(&mut tx, env, &request).await?;
            sync_decisions(&mut tx, &request).await
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &ApprovalId) -> PortResult<ApprovalRequest> {
        let mut c = self.read_conn().await?;
        Ok(load::<ApprovalRequest>(&mut c, *id).await?.value)
    }

    async fn decide(
        &self,
        id: &ApprovalId,
        approver: Approver,
        decision: DecisionKind,
        reason: Option<String>,
        now: DateTime<Utc>,
    ) -> PortResult<(ApprovalRequest, DecisionOutcome)> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<ApprovalRequest>(&mut tx, id).await?;
            // Decide on a copy; it is stored only if the domain accepted the call. A late
            // decision resolves the request to `Expired` and that *is* stored.
            let mut next = stored.value;
            let outcome = next
                .decide(approver, decision, reason, now)
                .map_err(PortError::from)?;
            overwrite(&mut tx, env, &next, stored.revision.next()).await?;
            sync_decisions(&mut tx, &next).await?;
            Ok((next, outcome))
        }
        .await;
        tx.finish(r).await
    }

    async fn cancel(&self, id: &ApprovalId, now: DateTime<Utc>) -> PortResult<ApprovalRequest> {
        let (id, env) = (*id, self.env());
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<ApprovalRequest>(&mut tx, id).await?;
            let mut next = stored.value;
            next.cancel(now).map_err(PortError::from)?;
            overwrite(&mut tx, env, &next, stored.revision.next()).await?;
            sync_decisions(&mut tx, &next).await?;
            Ok(next)
        }
        .await;
        tx.finish(r).await
    }

    async fn expire_due(&self, now: DateTime<Utc>) -> PortResult<Vec<ApprovalRequest>> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let due = crate::stored::query_docs::<ApprovalRequest>(
                &mut tx,
                "SELECT revision, doc FROM approval_requests \
                 WHERE status = 'pending' AND expires_at <= ? ORDER BY created_at, id"
                    .to_owned(),
                &[Val::Int(ts(now)?)],
            )
            .await?;
            let mut changed = Vec::new();
            for rec in due {
                let mut next = rec.value;
                if next.expire_if_due(now) {
                    overwrite(&mut tx, env, &next, rec.revision.next()).await?;
                    changed.push(next);
                }
            }
            Ok(changed)
        }
        .await;
        tx.finish(r).await
    }

    async fn list_pending(&self, session: &SessionId) -> PortResult<Vec<ApprovalRequest>> {
        let mut c = self.read_conn().await?;
        query_values::<ApprovalRequest>(
            &mut c,
            "SELECT revision, doc FROM approval_requests WHERE session_id = ? \
             AND status = 'pending' ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(session.to_db())],
        )
        .await
    }

    async fn list_by_session(&self, session: &SessionId) -> PortResult<Vec<ApprovalRequest>> {
        let mut c = self.read_conn().await?;
        query_values::<ApprovalRequest>(
            &mut c,
            "SELECT revision, doc FROM approval_requests WHERE session_id = ? \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(session.to_db())],
        )
        .await
    }
}

#[async_trait]
impl PolicyRepo for SqliteStore {
    async fn put(&self, policy: PermissionPolicy) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = upsert(&mut tx, env, &policy).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &PolicyId) -> PortResult<PermissionPolicy> {
        let mut c = self.read_conn().await?;
        Ok(load::<PermissionPolicy>(&mut c, *id).await?.value)
    }

    async fn delete(&self, id: &PolicyId) -> PortResult<()> {
        let id = *id;
        let mut tx = self.begin_write().await?;
        let r: PortResult<()> = async {
            sqlx::query("DELETE FROM permission_policies WHERE id = ?")
                .bind(id.to_db())
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            Ok(())
        }
        .await;
        tx.finish(r).await
    }

    async fn list_applicable(
        &self,
        scopes: &[PolicyScope],
        now: DateTime<Utc>,
    ) -> PortResult<Vec<PermissionPolicy>> {
        if scopes.is_empty() {
            return Ok(Vec::new());
        }
        let mut binds = Vec::with_capacity(scopes.len() + 1);
        for s in scopes {
            binds.push(Val::Text(scope_key(s)?));
        }
        binds.push(Val::Int(ts(now)?));
        let sql = format!(
            "SELECT revision, doc FROM permission_policies WHERE scope_key IN ({}) \
             AND (expires_at IS NULL OR expires_at > ?) ORDER BY created_at, id",
            vec!["?"; scopes.len()].join(", ")
        );
        let mut c = self.read_conn().await?;
        query_values::<PermissionPolicy>(&mut c, sql, &binds).await
    }
}

#[async_trait]
impl DelegationRepo for SqliteStore {
    async fn create(&self, delegation: AgentDelegation) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = insert(&mut tx, env, &delegation).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &DelegationId) -> PortResult<AgentDelegation> {
        let mut c = self.read_conn().await?;
        Ok(load::<AgentDelegation>(&mut c, *id).await?.value)
    }

    async fn update(
        &self,
        delegation: AgentDelegation,
        expected_status: DelegationStatus,
    ) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<AgentDelegation>(&mut tx, delegation.id).await?;
            if stored.value.status != expected_status {
                return Err(PortError::conflict(
                    "delegation",
                    expected_status,
                    stored.value.status,
                ));
            }
            overwrite(&mut tx, env, &delegation, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_parent(&self, parent: &SessionId) -> PortResult<Vec<AgentDelegation>> {
        let mut c = self.read_conn().await?;
        query_values::<AgentDelegation>(
            &mut c,
            "SELECT revision, doc FROM agent_delegations WHERE parent_session_id = ? \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(parent.to_db())],
        )
        .await
    }

    async fn find_by_child(&self, child: &SessionId) -> PortResult<Option<AgentDelegation>> {
        let mut c = self.read_conn().await?;
        Ok(query_values::<AgentDelegation>(
            &mut c,
            "SELECT revision, doc FROM agent_delegations WHERE child_session_id = ? \
             ORDER BY created_at, id LIMIT 1"
                .to_owned(),
            &[Val::Blob(child.to_db())],
        )
        .await?
        .pop())
    }

    async fn list_active_by_parent(&self, parent: &SessionId) -> PortResult<Vec<AgentDelegation>> {
        let mut c = self.read_conn().await?;
        query_values::<AgentDelegation>(
            &mut c,
            "SELECT revision, doc FROM agent_delegations WHERE parent_session_id = ? AND active = 1 \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(parent.to_db())],
        )
        .await
    }

    async fn list_active(&self, limit: u32) -> PortResult<Vec<AgentDelegation>> {
        let mut c = self.read_conn().await?;
        query_values::<AgentDelegation>(
            &mut c,
            "SELECT revision, doc FROM agent_delegations WHERE active = 1 \
             ORDER BY created_at, id LIMIT ?"
                .to_owned(),
            &[Val::Int(i64::from(limit))],
        )
        .await
    }
}
