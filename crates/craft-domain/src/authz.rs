//! Session-level authorization matrix.
//!
//! An [`Attachment`](crate::entities::Attachment) carries an [`AccessLevel`].
//! [`AccessLevel::allows`] answers whether that level may perform a given
//! [`Operation`] (PRD §6.2 plus input submission and approval resolution).
//!
//! | Operation | Owner | Editor | Approver | Observer |
//! |---|:-:|:-:|:-:|:-:|
//! | `Create` (project-level; no attachment exists yet) | yes | no | no | no |
//! | `Get`, `List`, `Attach`, `Detach`, `Subscribe`, `Unsubscribe` | yes | yes | yes | yes |
//! | `Update`, `Fork`, `Clone`, `Resume`, `Interrupt`, `Cancel`, `SubmitInput`, `SetExecutionMode`, `Archive`, `Unarchive` | yes | yes | no | no |
//! | `ResolveApproval` | yes | no | yes | no |
//! | `Terminate`, `Delete` | yes | no | no | no |
//!
//! Notes:
//!
//! * `Approver` is a *narrow* role: it can observe and resolve approvals but
//!   cannot steer the agent. `Editor` can steer but cannot approve, so that
//!   approval stays a deliberate, separable duty.
//! * Approval *rules* (owner-only, designated approvers, N-of-M) are layered on
//!   top of this matrix by [`ApprovalRequest`](crate::entities::ApprovalRequest).
//! * `Create` is authorized against the project, not an attachment; it is part
//!   of the enum so the whole operation vocabulary lives in one place.

use serde::{Deserialize, Serialize};

use crate::errors::UnauthorizedError;

/// A session operation that requires authorization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Operation {
    /// `session.create`
    Create,
    /// `session.get`
    Get,
    /// `session.list`
    List,
    /// `session.update`
    Update,
    /// `session.delete` -- destructive; removes history.
    Delete,
    /// `session.archive`
    Archive,
    /// `session.unarchive`
    Unarchive,
    /// `session.fork`
    Fork,
    /// `session.clone`
    Clone,
    /// `session.attach`
    Attach,
    /// `session.detach`
    Detach,
    /// `session.resume`
    Resume,
    /// `session.interrupt` -- stop the current turn.
    Interrupt,
    /// `session.cancel` -- cancel queued or active work.
    Cancel,
    /// `session.terminate` -- stop the associated runtime.
    Terminate,
    /// `session.subscribe`
    Subscribe,
    /// `session.unsubscribe`
    Unsubscribe,
    /// `session.set_execution_mode`
    SetExecutionMode,
    /// Submit user input / start a turn.
    SubmitInput,
    /// Approve or reject a pending approval request.
    ResolveApproval,
}

impl Operation {
    /// Every operation, for exhaustive iteration.
    pub const ALL: [Operation; 20] = [
        Self::Create,
        Self::Get,
        Self::List,
        Self::Update,
        Self::Delete,
        Self::Archive,
        Self::Unarchive,
        Self::Fork,
        Self::Clone,
        Self::Attach,
        Self::Detach,
        Self::Resume,
        Self::Interrupt,
        Self::Cancel,
        Self::Terminate,
        Self::Subscribe,
        Self::Unsubscribe,
        Self::SetExecutionMode,
        Self::SubmitInput,
        Self::ResolveApproval,
    ];

    /// Stable dotted name, e.g. `session.set_execution_mode`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Create => "session.create",
            Self::Get => "session.get",
            Self::List => "session.list",
            Self::Update => "session.update",
            Self::Delete => "session.delete",
            Self::Archive => "session.archive",
            Self::Unarchive => "session.unarchive",
            Self::Fork => "session.fork",
            Self::Clone => "session.clone",
            Self::Attach => "session.attach",
            Self::Detach => "session.detach",
            Self::Resume => "session.resume",
            Self::Interrupt => "session.interrupt",
            Self::Cancel => "session.cancel",
            Self::Terminate => "session.terminate",
            Self::Subscribe => "session.subscribe",
            Self::Unsubscribe => "session.unsubscribe",
            Self::SetExecutionMode => "session.set_execution_mode",
            Self::SubmitInput => "session.submit_input",
            Self::ResolveApproval => "session.resolve_approval",
        }
    }

    /// Whether the operation cannot change any state.
    #[must_use]
    pub const fn is_read_only(self) -> bool {
        matches!(
            self,
            Self::Get
                | Self::List
                | Self::Attach
                | Self::Detach
                | Self::Subscribe
                | Self::Unsubscribe
        )
    }

    /// Whether the operation irrecoverably removes data or stops execution
    /// machinery.
    #[must_use]
    pub const fn is_destructive(self) -> bool {
        matches!(self, Self::Delete | Self::Terminate)
    }
}

impl std::fmt::Display for Operation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Access level granted to an attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccessLevel {
    /// Full control, including destructive operations.
    Owner,
    /// May steer the agent but not approve or destroy.
    Editor,
    /// Read-only observer.
    Observer,
    /// Observer who may additionally resolve approvals.
    Approver,
}

impl AccessLevel {
    /// Every level, for exhaustive iteration.
    pub const ALL: [AccessLevel; 4] = [Self::Owner, Self::Editor, Self::Observer, Self::Approver];

    /// Whether this level may perform `op`.
    #[must_use]
    pub const fn allows(self, op: Operation) -> bool {
        use Operation::*;
        match self {
            Self::Owner => true,
            Self::Editor => matches!(
                op,
                Get | List
                    | Attach
                    | Detach
                    | Subscribe
                    | Unsubscribe
                    | Update
                    | Fork
                    | Clone
                    | Resume
                    | Interrupt
                    | Cancel
                    | SubmitInput
                    | SetExecutionMode
                    | Archive
                    | Unarchive
            ),
            Self::Observer => matches!(op, Get | List | Attach | Detach | Subscribe | Unsubscribe),
            Self::Approver => matches!(
                op,
                Get | List | Attach | Detach | Subscribe | Unsubscribe | ResolveApproval
            ),
        }
    }

    /// Return `Ok(())` if allowed, otherwise an [`UnauthorizedError`].
    pub fn authorize(self, op: Operation) -> Result<(), UnauthorizedError> {
        if self.allows(op) {
            Ok(())
        } else {
            Err(UnauthorizedError {
                access: self,
                operation: op,
            })
        }
    }

    /// Whether this level may issue commands that steer the agent.
    #[must_use]
    pub const fn can_steer(self) -> bool {
        self.allows(Operation::SubmitInput)
    }

    /// Whether this level may resolve approvals.
    #[must_use]
    pub const fn can_approve(self) -> bool {
        self.allows(Operation::ResolveApproval)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use Operation::*;

    fn allowed(level: AccessLevel) -> Vec<Operation> {
        Operation::ALL
            .iter()
            .copied()
            .filter(|op| level.allows(*op))
            .collect()
    }

    #[test]
    fn owner_may_do_everything() {
        assert_eq!(allowed(AccessLevel::Owner), Operation::ALL.to_vec());
    }

    #[test]
    fn editor_matrix() {
        let expected = vec![
            Get,
            List,
            Update,
            Archive,
            Unarchive,
            Fork,
            Clone,
            Attach,
            Detach,
            Resume,
            Interrupt,
            Cancel,
            Subscribe,
            Unsubscribe,
            SetExecutionMode,
            SubmitInput,
        ];
        let mut got = allowed(AccessLevel::Editor);
        let mut want = expected;
        got.sort();
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn observer_matrix() {
        let mut got = allowed(AccessLevel::Observer);
        let mut want = vec![Get, List, Attach, Detach, Subscribe, Unsubscribe];
        got.sort();
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn approver_matrix() {
        let mut got = allowed(AccessLevel::Approver);
        let mut want = vec![
            Get,
            List,
            Attach,
            Detach,
            Subscribe,
            Unsubscribe,
            ResolveApproval,
        ];
        got.sort();
        want.sort();
        assert_eq!(got, want);
    }

    #[test]
    fn only_owner_may_destroy() {
        for level in AccessLevel::ALL {
            for op in [Delete, Terminate, Create] {
                assert_eq!(
                    level.allows(op),
                    level == AccessLevel::Owner,
                    "{level:?} {op}"
                );
            }
        }
    }

    #[test]
    fn read_only_ops_are_open_to_every_level() {
        for level in AccessLevel::ALL {
            for op in Operation::ALL.iter().copied().filter(|o| o.is_read_only()) {
                assert!(level.allows(op), "{level:?} should allow {op}");
            }
        }
    }

    #[test]
    fn approval_is_separable_from_steering() {
        assert!(AccessLevel::Approver.can_approve());
        assert!(!AccessLevel::Approver.can_steer());
        assert!(AccessLevel::Editor.can_steer());
        assert!(!AccessLevel::Editor.can_approve());
        assert!(!AccessLevel::Observer.can_approve());
    }

    #[test]
    fn authorize_reports_context() {
        let err = AccessLevel::Observer.authorize(Delete).unwrap_err();
        assert_eq!(err.access, AccessLevel::Observer);
        assert_eq!(err.operation, Delete);
        assert!(AccessLevel::Owner.authorize(Delete).is_ok());
    }

    #[test]
    fn names_are_unique_and_dotted() {
        let mut names: Vec<_> = Operation::ALL.iter().map(|o| o.as_str()).collect();
        assert!(names.iter().all(|n| n.starts_with("session.")));
        names.sort();
        names.dedup();
        assert_eq!(names.len(), Operation::ALL.len());
        let json = serde_json::to_string(&SetExecutionMode).unwrap();
        assert_eq!(json, "\"set_execution_mode\"");
    }
}
