//! Early exits of the loop. Every `?` in the loop that is not a plain value
//! carries a [`Stop`]; the top of `run` turns it into a
//! [`TurnEnd`](crate::seam::TurnEnd).

use craft_application::ports::PortError;
use craft_domain::ids::ApprovalId;

use crate::seam::TurnEnd;

/// Why the loop stopped before (or instead of) completing normally.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Stop {
    /// The gateway rejected a write as stale. The worker must go quiet: no
    /// further writes of any kind.
    Fenced,
    /// The cancellation token fired.
    Interrupted,
    /// The turn failed.
    Failed {
        code: String,
        message: String,
        retryable: bool,
    },
    /// Parked on an approval.
    AwaitingApproval(ApprovalId),
    /// A side-effecting call was interrupted by a crash.
    NeedsIntervention(String),
}

pub(crate) type Flow<T> = Result<T, Stop>;

impl Stop {
    pub(crate) fn failed(
        code: impl Into<String>,
        message: impl Into<String>,
        retryable: bool,
    ) -> Self {
        Self::Failed {
            code: code.into(),
            message: message.into(),
            retryable,
        }
    }

    /// Map a gateway/port error. A `Conflict` from the fenced gateway means the
    /// token is stale (ADR 0004); anything else is a persistence failure.
    pub(crate) fn from_port(error: &PortError, what: &str) -> Self {
        match error {
            PortError::Conflict { .. } => Self::Fenced,
            other => Self::Failed {
                code: "persistence_error".to_owned(),
                message: format!("{what}: {other}"),
                retryable: other.is_transient(),
            },
        }
    }

    pub(crate) fn into_end(self) -> TurnEnd {
        match self {
            Self::Fenced => TurnEnd::Failed {
                code: "fenced".to_owned(),
                message: "the worker was fenced out (stale lease or runtime generation)".to_owned(),
                retryable: false,
            },
            Self::Interrupted => TurnEnd::Interrupted,
            Self::Failed {
                code,
                message,
                retryable,
            } => TurnEnd::Failed {
                code,
                message,
                retryable,
            },
            Self::AwaitingApproval(approval_id) => TurnEnd::AwaitingApproval { approval_id },
            Self::NeedsIntervention(reason) => TurnEnd::NeedsIntervention { reason },
        }
    }
}
