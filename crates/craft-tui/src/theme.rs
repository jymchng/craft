//! Colours and text styles. Render functions never hard-code a colour: they
//! ask the [`Theme`], so a monochrome terminal (or a test) can swap it.

use craft_protocol::dto::{RiskLevel, SessionStatus};
use ratatui::style::{Color, Modifier, Style};

/// The palette used by every widget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theme {
    /// Default text.
    pub base: Style,
    /// Secondary text (ids, timestamps, hints).
    pub dim: Style,
    /// Titles and highlighted labels.
    pub accent: Style,
    /// Success.
    pub ok: Style,
    /// Attention needed.
    pub warn: Style,
    /// Failure.
    pub error: Style,
    /// The selected row of a list.
    pub selection: Style,
    /// Borders of panels and dialogs.
    pub border: Style,
    /// User messages.
    pub user: Style,
    /// Assistant messages.
    pub assistant: Style,
    /// Tool calls, tool results and command output.
    pub tool: Style,
    /// Added diff lines.
    pub diff_add: Style,
    /// Removed diff lines.
    pub diff_del: Style,
    /// Diff hunk headers.
    pub diff_hunk: Style,
}

impl Default for Theme {
    fn default() -> Self {
        Self {
            base: Style::default(),
            dim: Style::default().fg(Color::DarkGray),
            accent: Style::default()
                .fg(Color::Cyan)
                .add_modifier(Modifier::BOLD),
            ok: Style::default().fg(Color::Green),
            warn: Style::default().fg(Color::Yellow),
            error: Style::default().fg(Color::Red).add_modifier(Modifier::BOLD),
            selection: Style::default().add_modifier(Modifier::REVERSED),
            border: Style::default().fg(Color::DarkGray),
            user: Style::default()
                .fg(Color::Blue)
                .add_modifier(Modifier::BOLD),
            assistant: Style::default()
                .fg(Color::Magenta)
                .add_modifier(Modifier::BOLD),
            tool: Style::default().fg(Color::Yellow),
            diff_add: Style::default().fg(Color::Green),
            diff_del: Style::default().fg(Color::Red),
            diff_hunk: Style::default().fg(Color::Cyan),
        }
    }
}

impl Theme {
    /// A theme without colours (attributes only), for `NO_COLOR` terminals.
    #[must_use]
    pub fn monochrome() -> Self {
        let plain = Style::default();
        let bold = plain.add_modifier(Modifier::BOLD);
        Self {
            base: plain,
            dim: plain.add_modifier(Modifier::DIM),
            accent: bold,
            ok: plain,
            warn: bold,
            error: bold,
            selection: plain.add_modifier(Modifier::REVERSED),
            border: plain,
            user: bold,
            assistant: bold,
            tool: plain,
            diff_add: plain,
            diff_del: plain.add_modifier(Modifier::DIM),
            diff_hunk: bold,
        }
    }

    /// Style of a session execution status.
    #[must_use]
    pub fn status(&self, status: SessionStatus) -> Style {
        match status {
            SessionStatus::Running | SessionStatus::Completed => self.ok,
            SessionStatus::WaitingForApproval
            | SessionStatus::WaitingForInput
            | SessionStatus::Recovering
            | SessionStatus::Interrupted => self.warn,
            SessionStatus::Failed => self.error,
            SessionStatus::Created
            | SessionStatus::Queued
            | SessionStatus::Archived
            | SessionStatus::Unknown => self.dim,
        }
    }

    /// Style of an approval risk level.
    #[must_use]
    pub fn risk(&self, risk: RiskLevel) -> Style {
        match risk {
            RiskLevel::Low => self.ok,
            RiskLevel::Medium | RiskLevel::Unknown => self.warn,
            RiskLevel::High | RiskLevel::Critical => self.error,
        }
    }
}
