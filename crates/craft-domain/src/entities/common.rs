//! Small value types shared by several entities.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::errors::ValidationError;

/// Free-form, forward-compatible key/value metadata attached to an entity.
///
/// Never store secrets here.
pub type Metadata = BTreeMap<String, serde_json::Value>;

/// Structured error information recorded on turns, items, runtimes, ...
///
/// `message` must already be safe to show to clients (no secrets, no private
/// model reasoning).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorInfo {
    /// Stable machine-readable code, e.g. `"provider.rate_limited"`.
    pub code: String,
    /// Human-readable message.
    pub message: String,
    /// Whether retrying the failed operation may succeed.
    #[serde(default)]
    pub retryable: bool,
}

impl ErrorInfo {
    /// Create a non-retryable error.
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            retryable: false,
        }
    }

    /// Mark the error as retryable.
    #[must_use]
    pub fn retryable(mut self) -> Self {
        self.retryable = true;
        self
    }
}

/// Token accounting for a model interaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    /// Prompt tokens billed.
    #[serde(default)]
    pub input_tokens: u64,
    /// Completion tokens billed.
    #[serde(default)]
    pub output_tokens: u64,
    /// Prompt tokens served from cache.
    #[serde(default)]
    pub cached_input_tokens: u64,
    /// Tokens spent on reasoning (a count only; content is never recorded).
    #[serde(default)]
    pub reasoning_tokens: u64,
}

impl TokenUsage {
    /// Total billed tokens (input + output), saturating.
    #[must_use]
    pub const fn total(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }

    /// Component-wise saturating sum.
    #[must_use]
    pub const fn saturating_add(self, other: Self) -> Self {
        Self {
            input_tokens: self.input_tokens.saturating_add(other.input_tokens),
            output_tokens: self.output_tokens.saturating_add(other.output_tokens),
            cached_input_tokens: self
                .cached_input_tokens
                .saturating_add(other.cached_input_tokens),
            reasoning_tokens: self.reasoning_tokens.saturating_add(other.reasoning_tokens),
        }
    }
}

/// Point-in-time resource consumption reported by a worker or runtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ResourceUsage {
    /// Resident memory in bytes.
    #[serde(default)]
    pub memory_bytes: Option<u64>,
    /// Cumulative CPU time in milliseconds.
    #[serde(default)]
    pub cpu_millis: Option<u64>,
    /// Number of live child processes.
    #[serde(default)]
    pub process_count: Option<u32>,
}

/// Require a non-blank string of at most `max` characters with no control
/// characters (other than none: newlines are rejected too).
pub(crate) fn validate_label(
    field: &'static str,
    value: &str,
    max: usize,
) -> Result<(), ValidationError> {
    if value.trim().is_empty() {
        return Err(ValidationError::new(field, "must not be blank"));
    }
    if value.chars().count() > max {
        return Err(ValidationError::new(
            field,
            format!("must be at most {max} characters"),
        ));
    }
    if value.chars().any(char::is_control) {
        return Err(ValidationError::new(
            field,
            "must not contain control characters",
        ));
    }
    Ok(())
}

/// Validate a path-like string: non-empty, no NUL.
pub(crate) fn validate_path(field: &'static str, value: &str) -> Result<(), ValidationError> {
    if value.is_empty() {
        return Err(ValidationError::new(field, "must not be empty"));
    }
    if value.contains('\0') {
        return Err(ValidationError::new(field, "must not contain NUL"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_usage_adds_and_saturates() {
        let a = TokenUsage {
            input_tokens: u64::MAX,
            output_tokens: 2,
            ..Default::default()
        };
        let b = TokenUsage {
            input_tokens: 5,
            output_tokens: 3,
            cached_input_tokens: 1,
            reasoning_tokens: 4,
        };
        let s = a.saturating_add(b);
        assert_eq!(s.input_tokens, u64::MAX);
        assert_eq!(s.output_tokens, 5);
        assert_eq!(s.total(), u64::MAX);
    }

    #[test]
    fn label_validation() {
        assert!(validate_label("t", "ok", 10).is_ok());
        assert!(validate_label("t", "  ", 10).is_err());
        assert!(validate_label("t", "a\nb", 10).is_err());
        assert!(validate_label("t", "abcdefghijk", 10).is_err());
    }

    #[test]
    fn path_validation() {
        assert!(validate_path("p", "/a/b").is_ok());
        assert!(validate_path("p", "").is_err());
        assert!(validate_path("p", "a\0b").is_err());
    }

    #[test]
    fn error_info_defaults() {
        let e: ErrorInfo = serde_json::from_str(r#"{"code":"x","message":"y"}"#).unwrap();
        assert!(!e.retryable);
        assert!(ErrorInfo::new("a", "b").retryable().retryable);
    }
}
