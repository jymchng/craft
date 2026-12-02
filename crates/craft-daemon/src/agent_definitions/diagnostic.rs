//! Problems found while loading agent definitions.

use std::path::{Path, PathBuf};

use serde::Serialize;

/// How serious a problem is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// Informational: a documented field Craft does not apply.
    Note,
    /// The definition loads, something in it was ignored or adjusted.
    Warning,
    /// The definition is unavailable.
    Error,
}

/// One problem with one definition file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct AgentDiagnostic {
    /// Severity.
    pub severity: Severity,
    /// Stable machine-readable code (`invalid_yaml`, `unknown_tool`, ...).
    pub code: String,
    /// The file.
    pub path: PathBuf,
    /// Human-readable message (never quotes the file's body).
    pub message: String,
    /// How to fix it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hint: Option<String>,
}

impl AgentDiagnostic {
    fn new(severity: Severity, code: &str, path: &Path, message: impl Into<String>) -> Self {
        Self {
            severity,
            code: code.to_owned(),
            path: path.to_path_buf(),
            message: message.into(),
            hint: None,
        }
    }

    /// An error.
    #[must_use]
    pub fn error(code: &str, path: &Path, message: impl Into<String>) -> Self {
        Self::new(Severity::Error, code, path, message)
    }

    /// A warning.
    #[must_use]
    pub fn warning(code: &str, path: &Path, message: impl Into<String>) -> Self {
        Self::new(Severity::Warning, code, path, message)
    }

    /// A note.
    #[must_use]
    pub fn note(code: &str, path: &Path, message: impl Into<String>) -> Self {
        Self::new(Severity::Note, code, path, message)
    }

    /// Attach a hint.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}
