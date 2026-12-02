//! Where policies come from.
//!
//! Policies (configured and granted) are durable data owned by the control
//! plane. The broker loads the rules that can apply to a request through
//! [`PolicyStore`] and, when an approver chooses "allow for session/...",
//! hands new rules back through [`PolicyStore::add_rules`].
//!
//! Turn-scoped pre-approvals (an activated skill's `allowed-tools`) are read
//! through [`PolicyStore::pre_approvals`] for the turn making the request.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use craft_domain::entities::{PermissionMode, PolicyScope};
use craft_domain::ids::{SessionId, TurnId};

use crate::StoreError;
use crate::engine::PolicyRule;
use crate::preapproval::PreApproval;
use crate::request::RequestScope;

/// Source of policy rules.
#[async_trait]
pub trait PolicyStore: Send + Sync + std::fmt::Debug {
    /// Rules whose scope can apply to `scope` (global rules plus those for
    /// its project, workspace and session). Expired rules may be included;
    /// the engine ignores them.
    async fn rules_for(&self, scope: &RequestScope) -> Result<Vec<PolicyRule>, StoreError>;

    /// Persist new rules (grants).
    async fn add_rules(&self, rules: Vec<PolicyRule>) -> Result<(), StoreError>;

    /// The durable permission mode of the session in `scope`. The broker
    /// reads it on every evaluation; an error fails the evaluation closed.
    /// Default: [`PermissionMode::Default`] (stores without session state).
    async fn permission_mode(&self, _scope: &RequestScope) -> Result<PermissionMode, StoreError> {
        Ok(PermissionMode::Default)
    }

    /// The pre-approvals in effect for `turn` of the session in `scope`
    /// (the `allowed-tools` of the turn's activated skills). Empty once the
    /// turn has ended or when `turn` is not a turn of that session.
    ///
    /// The broker treats an error as "no pre-approvals": the action then
    /// asks, which is the safe direction. Default: none.
    async fn pre_approvals(
        &self,
        _scope: &RequestScope,
        _turn: TurnId,
    ) -> Result<Vec<PreApproval>, StoreError> {
        Ok(Vec::new())
    }
}

/// Process-local store for tests and embedding.
#[derive(Debug, Default)]
pub struct InMemoryPolicyStore {
    rules: Mutex<Vec<PolicyRule>>,
    fail: Mutex<bool>,
    modes: Mutex<HashMap<SessionId, PermissionMode>>,
    pre_approvals: Mutex<HashMap<(SessionId, TurnId), Vec<PreApproval>>>,
}

impl InMemoryPolicyStore {
    /// An empty store.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A store pre-loaded with `rules`.
    #[must_use]
    pub fn with_rules(rules: Vec<PolicyRule>) -> Self {
        Self {
            rules: Mutex::new(rules),
            ..Self::default()
        }
    }

    /// Set the permission mode of `session`.
    pub fn set_mode(&self, session: SessionId, mode: PermissionMode) {
        self.modes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session, mode);
    }

    /// Set the pre-approvals of `turn` in `session` (replacing earlier ones).
    pub fn set_pre_approvals(&self, session: SessionId, turn: TurnId, approvals: Vec<PreApproval>) {
        self.pre_approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert((session, turn), approvals);
    }

    /// End `turn`: its pre-approvals stop applying.
    pub fn end_turn(&self, session: SessionId, turn: TurnId) {
        self.pre_approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&(session, turn));
    }

    /// All rules.
    #[must_use]
    pub fn all(&self) -> Vec<PolicyRule> {
        self.rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Make the store fail (to test fail-closed behaviour).
    pub fn set_failing(&self, failing: bool) {
        *self.fail.lock().unwrap_or_else(PoisonError::into_inner) = failing;
    }

    fn check(&self) -> Result<(), StoreError> {
        if *self.fail.lock().unwrap_or_else(PoisonError::into_inner) {
            Err(StoreError("simulated failure".into()))
        } else {
            Ok(())
        }
    }
}

#[async_trait]
impl PolicyStore for InMemoryPolicyStore {
    async fn rules_for(&self, scope: &RequestScope) -> Result<Vec<PolicyRule>, StoreError> {
        self.check()?;
        Ok(self
            .all()
            .into_iter()
            .filter(|r| match r.policy.scope {
                PolicyScope::Global => true,
                PolicyScope::Project(p) => p == scope.project_id,
                PolicyScope::Workspace(w) => w == scope.workspace_id,
                PolicyScope::Session(s) => s == scope.session_id,
            })
            .collect())
    }

    async fn add_rules(&self, rules: Vec<PolicyRule>) -> Result<(), StoreError> {
        self.check()?;
        self.rules
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(rules);
        Ok(())
    }

    async fn permission_mode(&self, scope: &RequestScope) -> Result<PermissionMode, StoreError> {
        self.check()?;
        Ok(self
            .modes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&scope.session_id)
            .copied()
            .unwrap_or_default())
    }

    async fn pre_approvals(
        &self,
        scope: &RequestScope,
        turn: TurnId,
    ) -> Result<Vec<PreApproval>, StoreError> {
        self.check()?;
        Ok(self
            .pre_approvals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(scope.session_id, turn))
            .cloned()
            .unwrap_or_default())
    }
}
