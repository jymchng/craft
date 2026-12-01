//! The authenticated caller and the access it resolves to.
//!
//! A [`Principal`] is built **per request** by whoever authenticated the
//! caller (the server, an in-process embedding, a test). The services never
//! authenticate; they authorize every operation with
//! [`craft_domain::authz`]:
//!
//! 1. *Base access* to a session comes from ownership
//!    ([`Session::owner_id`]), explicit [`Grant`]s (per session or per
//!    project) and the operator grant.
//! 2. If the calling client has a connected attachment to the session, the
//!    attachment's access level acts as a **cap**: an owner who attached a
//!    read-only client cannot mutate through that client.
//! 3. A principal with no base access gets `NotFound` (the session is "not
//!    visible"), never a hint that it exists.
//!
//! Raw payload and diagnostic artifact access is a *separate* permission
//! ([`Grant::RawPayloadRead`]) and is never implied by session access.

use craft_domain::authz::{AccessLevel, Operation};
use craft_domain::entities::Session;
use craft_domain::ids::{ClientId, CorrelationId, ProjectId, SessionId, UserId};

use super::error::{ServiceError, ServiceResult};

/// A permission handed to a principal by the authentication / sharing layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Grant {
    /// Explicit access to one session (sharing).
    Session {
        /// The shared session.
        session_id: SessionId,
        /// Access level granted.
        level: AccessLevel,
    },
    /// Access to every session and workspace of a project.
    Project {
        /// The project.
        project_id: ProjectId,
        /// Access level granted.
        level: AccessLevel,
    },
    /// May read raw / diagnostic payloads (separate from session access).
    RawPayloadRead,
    /// Operator: full access to every session, and the right to run
    /// diagnostics and recovery. Used by the daemon itself and by admins.
    Operator,
}

/// The authenticated caller of a service operation.
#[derive(Debug, Clone, PartialEq)]
pub struct Principal {
    /// The user the request acts for.
    pub user_id: UserId,
    /// The client connection the request arrives through, if any.
    pub client_id: Option<ClientId>,
    /// Grants beyond ownership.
    pub grants: Vec<Grant>,
    /// Correlation id of the request (generated when absent).
    pub correlation_id: Option<CorrelationId>,
}

impl Principal {
    /// A plain user without client or grants.
    #[must_use]
    pub fn user(user_id: UserId) -> Self {
        Self {
            user_id,
            client_id: None,
            grants: Vec::new(),
            correlation_id: None,
        }
    }

    /// The daemon itself (recovery, relay, sweepers): operator grant.
    #[must_use]
    pub fn system() -> Self {
        Self::user(UserId::new()).with_grant(Grant::Operator)
    }

    /// Act through `client`.
    #[must_use]
    pub fn with_client(mut self, client: ClientId) -> Self {
        self.client_id = Some(client);
        self
    }

    /// Add a grant.
    #[must_use]
    pub fn with_grant(mut self, grant: Grant) -> Self {
        self.grants.push(grant);
        self
    }

    /// Use a caller-supplied correlation id.
    #[must_use]
    pub fn with_correlation(mut self, id: CorrelationId) -> Self {
        self.correlation_id = Some(id);
        self
    }

    /// Whether the principal is an operator.
    #[must_use]
    pub fn is_operator(&self) -> bool {
        self.grants.contains(&Grant::Operator)
    }

    /// Require the operator grant.
    pub fn require_operator(&self, operation: &str) -> ServiceResult<()> {
        if self.is_operator() {
            Ok(())
        } else {
            Err(ServiceError::authorization(operation, "operator"))
        }
    }

    /// Whether the separate raw-payload permission is held.
    #[must_use]
    pub fn can_read_raw_payload(&self) -> bool {
        self.grants.contains(&Grant::RawPayloadRead)
    }

    /// Require [`Grant::RawPayloadRead`].
    pub fn require_raw_payload(&self) -> ServiceResult<()> {
        if self.can_read_raw_payload() {
            Ok(())
        } else {
            Err(ServiceError::authorization(
                "raw_payload.read",
                "raw_payload.read",
            ))
        }
    }

    /// Access levels this principal holds on `session` irrespective of any
    /// attachment (ownership, grants, operator).
    #[must_use]
    pub fn base_levels(&self, session: &Session) -> Vec<AccessLevel> {
        let mut levels = Vec::new();
        if session.owner_id == self.user_id || self.is_operator() {
            levels.push(AccessLevel::Owner);
        }
        for g in &self.grants {
            match g {
                Grant::Session { session_id, level } if *session_id == session.id => {
                    levels.push(*level);
                }
                Grant::Project { project_id, level } if *project_id == session.project_id => {
                    levels.push(*level);
                }
                _ => {}
            }
        }
        levels
    }

    /// Access levels held on a project.
    #[must_use]
    pub fn project_levels(&self, project: ProjectId, owner: UserId) -> Vec<AccessLevel> {
        let mut levels = Vec::new();
        if owner == self.user_id || self.is_operator() {
            levels.push(AccessLevel::Owner);
        }
        for g in &self.grants {
            if let Grant::Project { project_id, level } = g
                && *project_id == project
            {
                levels.push(*level);
            }
        }
        levels
    }
}

/// What a principal may do with one session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionAccess {
    base: Vec<AccessLevel>,
    cap: Option<AccessLevel>,
}

impl SessionAccess {
    /// Build from base levels and an optional attachment cap.
    #[must_use]
    pub fn new(base: Vec<AccessLevel>, cap: Option<AccessLevel>) -> Self {
        Self { base, cap }
    }

    /// Whether any access at all exists.
    #[must_use]
    pub fn is_visible(&self) -> bool {
        !self.base.is_empty()
    }

    /// Whether the principal itself holds `level` (before any attachment cap).
    #[must_use]
    pub fn holds(&self, level: AccessLevel) -> bool {
        self.base.contains(&level)
    }

    /// Whether `op` is permitted: some base level allows it **and** the
    /// attachment cap (when present) allows it too.
    #[must_use]
    pub fn allows(&self, op: Operation) -> bool {
        self.base.iter().any(|l| l.allows(op)) && self.cap.is_none_or(|c| c.allows(op))
    }

    /// Authorize `op`, producing an `authorization` error otherwise.
    pub fn require(&self, op: Operation) -> ServiceResult<()> {
        if self.allows(op) {
            Ok(())
        } else {
            let required = [
                AccessLevel::Editor,
                AccessLevel::Approver,
                AccessLevel::Owner,
            ]
            .into_iter()
            .find(|l| l.allows(op))
            .map_or("owner".to_owned(), |l| format!("{l:?}").to_lowercase());
            Err(ServiceError::authorization(op.as_str(), &required))
        }
    }

    /// The level to record on an approval decision or attachment: the first
    /// base level that allows `op` (owner preferred), capped by the
    /// attachment.
    #[must_use]
    pub fn level_for(&self, op: Operation) -> Option<AccessLevel> {
        if !self.allows(op) {
            return None;
        }
        [
            AccessLevel::Owner,
            AccessLevel::Approver,
            AccessLevel::Editor,
            AccessLevel::Observer,
        ]
        .into_iter()
        .find(|l| self.base.contains(l) && l.allows(op))
    }

    /// The most privileged base level, used when attaching.
    #[must_use]
    pub fn best_level(&self) -> Option<AccessLevel> {
        [
            AccessLevel::Owner,
            AccessLevel::Editor,
            AccessLevel::Approver,
            AccessLevel::Observer,
        ]
        .into_iter()
        .find(|l| self.base.contains(l))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_restricts_owner() {
        let a = SessionAccess::new(vec![AccessLevel::Owner], Some(AccessLevel::Observer));
        assert!(a.allows(Operation::Get));
        assert!(!a.allows(Operation::SubmitInput));
        assert!(a.require(Operation::SubmitInput).is_err());
    }

    #[test]
    fn no_base_is_invisible() {
        let a = SessionAccess::new(vec![], None);
        assert!(!a.is_visible());
        assert!(!a.allows(Operation::Get));
    }

    #[test]
    fn union_of_base_levels() {
        let a = SessionAccess::new(vec![AccessLevel::Observer, AccessLevel::Approver], None);
        assert!(a.allows(Operation::ResolveApproval));
        assert!(!a.allows(Operation::Update));
        assert_eq!(
            a.level_for(Operation::ResolveApproval),
            Some(AccessLevel::Approver)
        );
    }
}
