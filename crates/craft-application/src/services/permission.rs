//! [`PermissionService`]: the session's permission mode and the read-only
//! view of the policy rules in effect.
//!
//! # Permission modes
//!
//! The mode is durable session state ([`Session::permission_mode`]) that the
//! daemon's permission broker reads on **every** tool permission evaluation;
//! a client never enforces it. Changing it commits the session row and
//! `session.permission_mode.changed` in one write, so the change survives a
//! restart and every client sees it. Approvals already pending are not
//! re-evaluated: the mode applies to evaluations after the change.
//!
//! Authorization (separation of duties, see `craft_domain::authz`):
//!
//! | Target mode | Needs |
//! |---|---|
//! | `default`, `plan` (only narrow what policy allows) | `Update` (owner, editor) |
//! | `accept_edits` (pre-approves in-workspace writes) | `Update` **and** `ResolveApproval` (owner) |
//! | `bypass` (pre-approves every ask) | as `accept_edits`, plus the operator switch `permissions.allow_bypass_mode` |
//!
//! An editor may make a session *safer* but cannot pre-approve actions,
//! because approving is a separate duty an editor does not hold.

use std::sync::Arc;

use craft_domain::authz::Operation;
use craft_domain::entities::{PermissionMode, Session};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::SessionPermissionModeChangedPayload;
use craft_domain::ids::SessionId;

use super::context::ServiceContext;
use super::error::{ServiceError, ServiceResult};
use super::external::EffectivePolicy;
use super::principal::Principal;
use crate::ports::Versioned;

/// Longest accepted reason for a mode change, in characters.
pub const MAX_MODE_REASON_CHARS: usize = 512;

/// The rules in effect for a session plus its mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PolicyListing {
    /// The session's current permission mode.
    pub permission_mode: PermissionMode,
    /// Whether the operator enabled `bypass`.
    pub bypass_mode_enabled: bool,
    /// Rules, ordered by (source, scope specificity, creation time, id).
    pub policies: Vec<EffectivePolicy>,
}

/// Permission-mode and policy-listing use cases.
#[derive(Debug, Clone)]
pub struct PermissionService {
    ctx: Arc<ServiceContext>,
}

impl PermissionService {
    /// New service over `ctx`.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self { ctx }
    }

    /// Change the permission mode of `id`. Idempotent: setting the current
    /// mode returns the session unchanged and emits nothing.
    ///
    /// # Errors
    ///
    /// `not_found` for an invisible session, `authorization` for a principal
    /// lacking the rights in the [module table](self), `unsupported` for
    /// `bypass` when the operator has not enabled it, `validation` for an
    /// over-long reason.
    pub async fn set_permission_mode(
        &self,
        principal: &Principal,
        id: &SessionId,
        mode: PermissionMode,
        reason: Option<String>,
    ) -> ServiceResult<Versioned<Session>> {
        if mode == PermissionMode::Bypass && !self.ctx.collab.approval_policy.bypass_mode_enabled()
        {
            return Err(ServiceError::unsupported(
                "permission mode `bypass` is disabled by the daemon configuration \
                 (permissions.allow_bypass_mode)",
            ));
        }
        let reason = reason
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty());
        if reason
            .as_ref()
            .is_some_and(|r| r.chars().count() > MAX_MODE_REASON_CHARS)
        {
            return Err(ServiceError::validation(
                "reason",
                format!("must be at most {MAX_MODE_REASON_CHARS} characters"),
            ));
        }
        let cmd = self.ctx.command(principal, "session.set_permission_mode");
        self.ctx
            .traced(&cmd, Some(*id), async {
                self.ctx
                    .retry_races(|| {
                        let reason = reason.clone();
                        async move {
                            let (current, access) = self
                                .ctx
                                .authorize_session(principal, id, Operation::Update)
                                .await?;
                            if matches!(mode, PermissionMode::AcceptEdits | PermissionMode::Bypass)
                                && !access.allows(Operation::ResolveApproval)
                            {
                                return Err(ServiceError::authorization(
                                    "session.set_permission_mode",
                                    "owner (a mode that pre-approves actions needs approval rights)",
                                ));
                            }
                            let mut s = current.value.clone();
                            let from = s.permission_mode;
                            if !s.set_permission_mode(mode, self.ctx.now()) {
                                return Ok(current);
                            }
                            let ev = self.ctx.event(
                                &cmd,
                                s.id,
                                EventPayload::SessionPermissionModeChanged(
                                    SessionPermissionModeChangedPayload {
                                        from,
                                        to: mode,
                                        changed_by: Some(principal.user_id),
                                        reason,
                                    },
                                ),
                            )?;
                            Ok(self
                                .ctx
                                .ports
                                .sessions
                                .update(s, current.revision, vec![ev])
                                .await?
                                .0)
                        }
                    })
                    .await
            })
            .await
    }

    /// The rules in effect for `id` and its permission mode. Read-only; any
    /// access level that can see the session may look.
    ///
    /// # Errors
    ///
    /// `not_found` for an invisible session, or a backend failure.
    pub async fn list_policies(
        &self,
        principal: &Principal,
        id: &SessionId,
    ) -> ServiceResult<PolicyListing> {
        let (session, _) = self
            .ctx
            .authorize_session(principal, id, Operation::Get)
            .await?;
        let policy = &self.ctx.collab.approval_policy;
        let mut policies = policy.list_policies(&session.value).await?;
        policies.sort_by(|a, b| {
            (a.source as u8, a.scope.specificity(), a.created_at, a.id).cmp(&(
                b.source as u8,
                b.scope.specificity(),
                b.created_at,
                b.id,
            ))
        });
        Ok(PolicyListing {
            permission_mode: session.value.permission_mode,
            bypass_mode_enabled: policy.bypass_mode_enabled(),
            policies,
        })
    }
}
