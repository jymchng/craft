//! TUI configuration (PRD 06 §18).
//!
//! [`TuiConfig`] is a plain data struct handed to the TUI through
//! [`TuiOptions`](crate::TuiOptions). The TUI does not read configuration
//! files and does not depend on `craft-config`: the host (the CLI) owns
//! loading and maps its configuration into this struct.
//!
//! Configuration is validated when it is applied. An invalid value never
//! aborts start-up: it produces a [`ConfigIssue`] with an actionable message,
//! the safe default is used instead, and the issues are shown to the user as
//! notifications.

use std::collections::BTreeMap;

use crate::commands::keybindings::KeybindingOverride;
use crate::themes::ThemeSpec;

/// Presentation and interaction preferences of one TUI instance.
#[derive(Debug, Clone, PartialEq, Default)]
#[non_exhaustive]
pub struct TuiConfig {
    /// Theme id (built-in or one of `custom_themes`). Default: `dark`, or
    /// `monochrome` when the terminal has no colour.
    pub theme: Option<String>,
    /// User-defined themes.
    pub custom_themes: Vec<ThemeSpec>,
    /// Keybinding overrides, applied on top of the defaults.
    pub keybindings: Vec<KeybindingOverride>,
    /// Route to show at start-up when no session is opened.
    pub default_screen: Option<String>,
    /// Force ASCII (`Some(true)`) or Unicode (`Some(false)`) glyphs instead
    /// of detecting.
    pub ascii: Option<bool>,
    /// Force colour off (`Some(false)`) or on instead of detecting.
    pub color: Option<bool>,
    /// Enable mouse reporting when the terminal supports it.
    pub mouse: bool,
    /// Ring the terminal bell on warnings and errors.
    pub bell: bool,
    /// Avoid animation.
    pub reduced_motion: bool,
    /// Seconds a toast stays visible (1 to 60).
    pub toast_secs: Option<u32>,
    /// Seconds between background refreshes (1 to 3600).
    pub refresh_secs: Option<u32>,
    /// Initial private state of extensions, keyed by extension id.
    pub extensions: BTreeMap<String, serde_json::Value>,
}

/// One problem found while applying a [`TuiConfig`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigIssue {
    /// The configuration field, for example `keybindings[2].chord`.
    pub field: String,
    /// What is wrong, what is accepted, and what is used instead.
    pub problem: String,
}

impl ConfigIssue {
    /// A new issue.
    #[must_use]
    pub fn new(field: impl Into<String>, problem: impl Into<String>) -> Self {
        Self {
            field: field.into(),
            problem: problem.into(),
        }
    }
}

impl std::fmt::Display for ConfigIssue {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "config `{}`: {}", self.field, self.problem)
    }
}
