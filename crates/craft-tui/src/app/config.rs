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
    /// Mouse reporting (wheel scrolling, click to expand) when the terminal
    /// supports it. Default: on. While it is on, the terminal's own text
    /// selection usually needs Shift held while dragging.
    pub mouse: Option<bool>,
    /// Composer editing: `normal` (default, readline keys) or `vim`
    /// (Claude Code's `editorMode`).
    pub editor_mode: Option<String>,
    /// Ring the terminal bell on warnings and errors.
    pub bell: bool,
    /// Avoid animation.
    pub reduced_motion: bool,
    /// Seconds a toast stays visible (1 to 60).
    pub toast_secs: Option<u32>,
    /// Seconds between background refreshes (1 to 3600).
    pub refresh_secs: Option<u32>,
    /// Status-line segments, in order of priority (see
    /// `layouts::status::Segment`). Default: every segment that has data.
    pub status_line: Option<Vec<String>>,
    /// Render assistant messages as Markdown (default: on).
    pub markdown: Option<bool>,
    /// Highlight fenced code blocks (default: on).
    pub syntax_highlighting: Option<bool>,
    /// Show tool output expanded instead of as a preview (default: off).
    pub expand_tool_output: Option<bool>,
    /// Output lines of a collapsed tool result (1 to 50, default 3).
    pub tool_preview_lines: Option<u16>,
    /// Widest text column of the transcript in cells (40 to 400, default
    /// 100).
    pub text_measure: Option<u16>,
    /// Most rows the composer may take (1 to 50). Default: a third of the
    /// terminal, at least three.
    pub composer_max_rows: Option<u16>,
    /// Pastes with more lines than this are collapsed to a placeholder (1
    /// to 1000, default 8).
    pub paste_collapse_lines: Option<u16>,
    /// Motion: `full` (default), `reduced` or `off`. `reduced_motion` forces
    /// at most `reduced`; terminals without colour or Unicode get `reduced`
    /// instead of `full`.
    pub animations: Option<String>,
    /// Use the alternate screen (default: when the terminal has one).
    pub alternate_screen: Option<bool>,
    /// Ask the terminal to report modified keys distinctly, which makes
    /// Shift+Enter a new line (default: when the terminal supports it).
    pub keyboard_enhancement: Option<bool>,
    /// Initial private state of extensions, keyed by extension id.
    pub extensions: BTreeMap<String, serde_json::Value>,
    /// `Left` twice on an empty composer opens the agent hub (default: on).
    pub left_opens_hub: Option<bool>,
    /// Seconds between two polls of the agent hub while it is visible (1 to
    /// 60, default 2; 10 while the terminal is unfocused).
    pub hub_refresh_secs: Option<u32>,
    /// Sessions pinned in the agent hub at start-up (session ids). Pins are
    /// client-local until Craft stores per-user preferences; a host can read
    /// the current pins back with `App::hub_pins` to keep them.
    pub hub_pins: Vec<String>,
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
