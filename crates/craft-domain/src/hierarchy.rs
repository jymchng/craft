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

/// Default maximum depth of the session tree (root session has depth 0):
/// three layers of children below the root, as in Claude Code.
pub const MAX_DELEGATION_DEPTH: u8 = 3;

/// Default maximum number of live children a single session may have.
pub const MAX_CHILDREN_PER_SESSION: u32 = 20;

/// Default maximum number of live (non-terminal) descendants of one root
/// session: Claude Code's 20 concurrently running subagents.
pub const MAX_LIVE_DESCENDANTS: u32 = 20;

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
    /// Maximum number of non-terminal descendants of one root session.
    #[serde(default = "default_live_descendants")]
    pub max_live_descendants: u32,
}

const fn default_live_descendants() -> u32 {
    MAX_LIVE_DESCENDANTS
}

impl Default for DelegationLimits {
    fn default() -> Self {
        Self {
            max_depth: MAX_DELEGATION_DEPTH,
            max_children: MAX_CHILDREN_PER_SESSION,
            max_live_descendants: MAX_LIVE_DESCENDANTS,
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
                    "Delegation depth limit reached: a child at depth {} would exceed the \
                     maximum depth {} below the root. Do not retry; do the work yourself.",
                    child_depth.get(),
                    self.max_depth,
                ),
            }
            .into());
        }
        if active_children >= self.max_children {
            return Err(ConflictError::DelegationLimit {
                message: format!(
                    "Child limit reached: this session already has {active_children} active \
                     children (max {}). Do not retry now; wait for a child to finish.",
                    self.max_children
                ),
            }
            .into());
        }
        Ok(child_depth)
    }

    /// Validate the live descendants of the root session before a spawn
    /// anywhere in its tree (Claude Code: `Concurrent subagent limit
    /// reached`).
    pub fn validate_live_descendants(&self, live_descendants: u32) -> DomainResult<()> {
        if live_descendants >= self.max_live_descendants {
            return Err(ConflictError::DelegationLimit {
                message: format!(
                    "Concurrent subagent limit reached: {live_descendants} delegated agents are \
                     running in this session tree (max {}). Do not retry now; wait for one to \
                     finish.",
                    self.max_live_descendants
                ),
            }
            .into());
        }
        Ok(())
    }

    /// Check the values (each limit at least 1; depth at most 16).
    pub fn validate(&self) -> DomainResult<()> {
        if self.max_depth == 0 || self.max_depth > 16 {
            return Err(ValidationError::new("max_depth", "must be within 1..=16").into());
        }
        if self.max_children == 0 {
            return Err(ValidationError::new("max_children", "must be at least 1").into());
        }
        if self.max_live_descendants == 0 {
            return Err(ValidationError::new("max_live_descendants", "must be at least 1").into());
        }
        Ok(())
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
            max_live_descendants: 20,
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
            max_live_descendants: 20,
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
    fn defaults_follow_claude_code_depth_three_and_twenty_concurrent() {
        let limits = DelegationLimits::default();
        let parent = SessionId::new();
        assert_eq!(
            limits
                .validate_spawn(parent, SessionDepth(2), 0, &[], SessionId::new())
                .unwrap()
                .get(),
            3
        );
        let e = limits
            .validate_spawn(parent, SessionDepth(3), 0, &[], SessionId::new())
            .unwrap_err();
        assert!(e.to_string().contains("Do not retry"), "{e}");
        assert!(limits.validate_live_descendants(19).is_ok());
        let e = limits.validate_live_descendants(20).unwrap_err();
        assert!(e.to_string().contains("Concurrent subagent limit reached"));
        assert!(limits.validate().is_ok());
        assert!(
            DelegationLimits {
                max_depth: 0,
                ..limits
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn default_limits_match_constants() {
        let d = DelegationLimits::default();
        assert_eq!(d.max_depth, MAX_DELEGATION_DEPTH);
        assert_eq!(d.max_children, MAX_CHILDREN_PER_SESSION);
    }
}
