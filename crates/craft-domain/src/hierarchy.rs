//! Session hierarchy limits.
//!
//! Parent agents delegate work to child sessions (PRD §14). To prevent
//! uncontrolled recursive delegation and unbounded fan-out, every spawn is
//! validated against [`DelegationLimits`] before a child session is created.
//!
//! Depth is stored on the session ([`SessionDepth`], root = 0) so validation
//! is O(1); cycle detection additionally needs the ancestor chain.

use serde::{Deserialize, Serialize};

use crate::errors::{ConflictError, DomainResult, ValidationError};
use crate::ids::SessionId;

/// Default maximum depth of the session tree (root session has depth 0).
pub const MAX_DELEGATION_DEPTH: u8 = 4;

/// Default maximum number of live children a single session may have.
pub const MAX_CHILDREN_PER_SESSION: u32 = 16;

/// Depth of a session in the delegation tree. The root session has depth 0.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default, Serialize, Deserialize,
)]
#[serde(transparent)]
pub struct SessionDepth(u8);

impl SessionDepth {
    /// Depth of a root (parentless) session.
    pub const ROOT: Self = Self(0);

    /// Raw depth value.
    #[must_use]
    pub const fn get(self) -> u8 {
        self.0
    }

    /// Depth of a child of a session at this depth, ignoring limits.
    #[must_use]
    pub const fn child_unchecked(self) -> Self {
        Self(self.0.saturating_add(1))
    }
}

/// Limits applied when a session delegates to a child session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DelegationLimits {
    /// Maximum permitted depth of any session (root is 0).
    pub max_depth: u8,
    /// Maximum number of non-terminal children per parent.
    pub max_children: u32,
}

impl Default for DelegationLimits {
    fn default() -> Self {
        Self {
            max_depth: MAX_DELEGATION_DEPTH,
            max_children: MAX_CHILDREN_PER_SESSION,
        }
    }
}

impl DelegationLimits {
    /// Validate a prospective spawn of `child` under `parent`.
    ///
    /// * `parent_depth` -- depth of the delegating session.
    /// * `active_children` -- number of non-terminal children `parent` already has.
    /// * `ancestors` -- the parent's ancestors (excluding the parent itself), used
    ///   to reject cycles. `child` is normally a fresh id, but forks and
    ///   re-parenting must still be checked.
    ///
    /// Returns the depth of the new child on success.
    pub fn validate_spawn(
        &self,
        parent: SessionId,
        parent_depth: SessionDepth,
        active_children: u32,
        ancestors: &[SessionId],
        child: SessionId,
    ) -> DomainResult<SessionDepth> {
        if child == parent || ancestors.contains(&child) {
            return Err(ValidationError::new(
                "child_session_id",
                "delegation would create a cycle in the session tree",
            )
            .into());
        }
        let child_depth = parent_depth.child_unchecked();
        if parent_depth.get() >= self.max_depth || child_depth.get() > self.max_depth {
            return Err(ConflictError::DelegationLimit {
                message: format!(
                    "maximum delegation depth {} reached (parent depth {})",
                    self.max_depth,
                    parent_depth.get()
                ),
            }
            .into());
        }
        if active_children >= self.max_children {
            return Err(ConflictError::DelegationLimit {
                message: format!(
                    "parent already has {active_children} active children (max {})",
                    self.max_children
                ),
            }
            .into());
        }
        Ok(child_depth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::errors::DomainError;

    #[test]
    fn depth_limit_is_enforced() {
        let limits = DelegationLimits {
            max_depth: 2,
            max_children: 3,
        };
        let parent = SessionId::new();
        let ok = limits
            .validate_spawn(parent, SessionDepth::ROOT, 0, &[], SessionId::new())
            .unwrap();
        assert_eq!(ok.get(), 1);
        let ok2 = limits
            .validate_spawn(parent, SessionDepth(1), 0, &[], SessionId::new())
            .unwrap();
        assert_eq!(ok2.get(), 2);
        let err = limits
            .validate_spawn(parent, SessionDepth(2), 0, &[], SessionId::new())
            .unwrap_err();
        assert!(matches!(
            err,
            DomainError::Conflict(ConflictError::DelegationLimit { .. })
        ));
    }

    #[test]
    fn fan_out_limit_is_enforced() {
        let limits = DelegationLimits {
            max_depth: 4,
            max_children: 2,
        };
        let parent = SessionId::new();
        assert!(
            limits
                .validate_spawn(parent, SessionDepth::ROOT, 1, &[], SessionId::new())
                .is_ok()
        );
        assert!(
            limits
                .validate_spawn(parent, SessionDepth::ROOT, 2, &[], SessionId::new())
                .is_err()
        );
    }

    #[test]
    fn cycles_are_rejected() {
        let limits = DelegationLimits::default();
        let grandparent = SessionId::new();
        let parent = SessionId::new();
        let e = limits
            .validate_spawn(parent, SessionDepth(1), 0, &[grandparent], grandparent)
            .unwrap_err();
        assert!(matches!(e, DomainError::Validation(_)));
        let e = limits
            .validate_spawn(parent, SessionDepth(1), 0, &[grandparent], parent)
            .unwrap_err();
        assert!(matches!(e, DomainError::Validation(_)));
    }

    #[test]
    fn default_limits_match_constants() {
        let d = DelegationLimits::default();
        assert_eq!(d.max_depth, MAX_DELEGATION_DEPTH);
        assert_eq!(d.max_children, MAX_CHILDREN_PER_SESSION);
    }
}
