//! Errors of tool bodies and of the registry.

use craft_application::ports::ToolOutcomeStatus;
use craft_execution::ExecutionError;
use craft_git::GitError;

/// Why a tool body did not produce a normal result.
///
/// Every variant maps to a **model-visible** outcome (see
/// [`ToolError::status`], [`ToolError::code`]); nothing here is a host failure.
/// Messages must not contain secrets: the runtime redacts them again before
/// they reach the model, but tools should not put them there in the first
/// place.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ToolError {
    /// The arguments are well-formed JSON of the right shape but not usable
    /// (for example an empty `old_string`, a path that escapes the workspace).
    #[error("invalid arguments: {0}")]
    InvalidArguments(String),
    /// The executor refused or failed the operation (path policy, missing
    /// capability, I/O).
    #[error("{0}")]
    Execution(#[from] ExecutionError),
    /// A git operation failed.
    #[error("git: {0}")]
    Git(#[from] GitError),
    /// The call was cancelled.
    #[error("cancelled")]
    Cancelled,
    /// The call exceeded its time limit.
    #[error("timed out")]
    TimedOut,
    /// The tool ran and failed for a tool-specific reason.
    #[error("{message}")]
    Failed {
        /// Stable machine-readable code (`http.blocked_target`, ...).
        code: String,
        /// Message for the model.
        message: String,
    },
}

impl ToolError {
    /// A tool-specific failure.
    #[must_use]
    pub fn failed(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self::Failed {
            code: code.into(),
            message: message.into(),
        }
    }

    /// Shorthand for [`ToolError::InvalidArguments`].
    #[must_use]
    pub fn invalid(message: impl Into<String>) -> Self {
        Self::InvalidArguments(message.into())
    }

    /// Outcome status this error maps to.
    #[must_use]
    pub fn status(&self) -> ToolOutcomeStatus {
        match self {
            Self::Cancelled | Self::Execution(ExecutionError::Cancelled) => {
                ToolOutcomeStatus::Cancelled
            }
            Self::TimedOut | Self::Execution(ExecutionError::TimedOut) => {
                ToolOutcomeStatus::TimedOut
            }
            Self::Git(GitError::Cancelled) => ToolOutcomeStatus::Cancelled,
            Self::Git(GitError::Timeout(_)) => ToolOutcomeStatus::TimedOut,
            _ => ToolOutcomeStatus::Failed,
        }
    }

    /// Stable machine-readable code.
    #[must_use]
    pub fn code(&self) -> String {
        match self {
            Self::InvalidArguments(_) => "tool.invalid_arguments".to_owned(),
            Self::Execution(e) => match e {
                ExecutionError::PathDenied { .. } => "execution.path_denied".to_owned(),
                ExecutionError::CommandRejected(_) => "execution.command_rejected".to_owned(),
                ExecutionError::NotFound { .. } => "execution.not_found".to_owned(),
                ExecutionError::AlreadyExists { .. } => "execution.already_exists".to_owned(),
                ExecutionError::TooLarge { .. } => "execution.too_large".to_owned(),
                ExecutionError::LimitExceeded { .. } => "execution.limit_exceeded".to_owned(),
                ExecutionError::Unsupported { .. } => "execution.unsupported".to_owned(),
                _ => "execution.error".to_owned(),
            },
            Self::Git(_) => "git.error".to_owned(),
            Self::Cancelled => "tool.cancelled".to_owned(),
            Self::TimedOut => "tool.timed_out".to_owned(),
            Self::Failed { code, .. } => code.clone(),
        }
    }
}

/// Why a tool could not be registered.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum RegistryError {
    /// A tool with the same name or id is already registered.
    #[error("a tool named `{0}` is already registered")]
    Duplicate(String),
    /// The tool's metadata is invalid.
    #[error("invalid tool `{tool}`: {reason}")]
    InvalidTool {
        /// Tool name.
        tool: String,
        /// What is wrong.
        reason: String,
    },
}
