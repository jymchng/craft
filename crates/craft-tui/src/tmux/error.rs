//! Typed tmux failures and the mapping from tmux's diagnostics to them.
//!
//! tmux reports every failure as a line on standard error and exit status 1.
//! [`classify_failure`] turns the lines this module relies on into typed
//! kinds; everything else becomes [`TmuxError::CommandFailed`] with the
//! (bounded, sanitised) diagnostic so that nothing is hidden.

use std::time::Duration;

/// Longest diagnostic kept in an error (bytes of the sanitised text).
const MAX_DIAGNOSTIC: usize = 512;

/// A tmux operation failed.
///
/// The type is `Clone + PartialEq` so that it can travel inside UI events and
/// be asserted in tests; I/O errors are therefore carried as text.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TmuxError {
    /// The tmux executable could not be found or started.
    #[error("tmux is not installed (looked for `{binary}`)")]
    NotInstalled {
        /// The program name or path that was tried.
        binary: String,
    },
    /// No server is listening on the addressed socket.
    #[error("no tmux server is running: {detail}")]
    NoServer {
        /// tmux's own diagnostic.
        detail: String,
    },
    /// The addressed session does not exist.
    #[error("tmux session not found: {target}")]
    SessionNotFound {
        /// The target as tmux reported it.
        target: String,
    },
    /// The addressed window does not exist.
    #[error("tmux window not found: {target}")]
    WindowNotFound {
        /// The target as tmux reported it.
        target: String,
    },
    /// The addressed pane does not exist.
    #[error("tmux pane not found: {target}")]
    PaneNotFound {
        /// The target as tmux reported it.
        target: String,
    },
    /// A session with that name already exists.
    #[error("a tmux session named `{name}` already exists")]
    DuplicateSession {
        /// The clashing name.
        name: String,
    },
    /// The installed tmux is older than the operation needs.
    #[error("tmux {found} is not supported here; tmux {required} or newer is required")]
    UnsupportedVersion {
        /// The version that was detected.
        found: String,
        /// The minimum version that would work.
        required: String,
    },
    /// The command did not finish in time and was killed. The outcome on the
    /// server is unknown: callers must re-read state before retrying.
    #[error("tmux `{operation}` timed out after {after:?}")]
    Timeout {
        /// The tmux command.
        operation: String,
        /// The time limit that elapsed.
        after: Duration,
    },
    /// The command was cancelled and its process killed.
    #[error("tmux `{operation}` was cancelled")]
    Cancelled {
        /// The tmux command.
        operation: String,
    },
    /// tmux printed something this module does not understand.
    #[error("unexpected tmux output ({context}): {detail}")]
    Parse {
        /// What was being parsed.
        context: String,
        /// Why it was rejected.
        detail: String,
    },
    /// Craft refused the operation for ownership or safety reasons. Nothing
    /// was changed.
    #[error("refused: {reason}")]
    Refused {
        /// Why, in words suitable for the user.
        reason: String,
    },
    /// An argument was rejected before any process was started.
    #[error("invalid {what}: {reason}")]
    InvalidArgument {
        /// Which argument.
        what: String,
        /// Why it was rejected.
        reason: String,
    },
    /// tmux exited unsuccessfully with a diagnostic this module does not
    /// classify.
    #[error("tmux `{operation}` failed{}: {stderr}", status_suffix(*.status))]
    CommandFailed {
        /// The tmux command.
        operation: String,
        /// Exit status; `None` when the process was killed by a signal.
        status: Option<i32>,
        /// Bounded, sanitised standard error.
        stderr: String,
    },
    /// Starting the process, talking to it or touching the registry file
    /// failed.
    #[error("i/o error ({context}): {message}")]
    Io {
        /// What was being done.
        context: String,
        /// The operating-system error text.
        message: String,
    },
}

fn status_suffix(status: Option<i32>) -> String {
    match status {
        Some(code) => format!(" (exit {code})"),
        None => " (killed by a signal)".to_owned(),
    }
}

impl TmuxError {
    /// Builds a [`TmuxError::Refused`].
    #[must_use]
    pub fn refused(reason: impl Into<String>) -> Self {
        Self::Refused {
            reason: reason.into(),
        }
    }

    /// Builds a [`TmuxError::InvalidArgument`].
    #[must_use]
    pub fn invalid(what: impl Into<String>, reason: impl Into<String>) -> Self {
        Self::InvalidArgument {
            what: what.into(),
            reason: reason.into(),
        }
    }

    /// Builds a [`TmuxError::Parse`].
    #[must_use]
    pub fn parse(context: impl Into<String>, detail: impl Into<String>) -> Self {
        Self::Parse {
            context: context.into(),
            detail: detail.into(),
        }
    }

    /// Builds a [`TmuxError::Io`] from an operating-system error.
    #[must_use]
    pub fn io(context: impl Into<String>, error: &std::io::Error) -> Self {
        Self::Io {
            context: context.into(),
            message: error.to_string(),
        }
    }

    /// The object the operation addressed no longer exists (or its server is
    /// gone). Used by recovery code: such an object needs no cleanup.
    #[must_use]
    pub const fn is_gone(&self) -> bool {
        matches!(
            self,
            Self::NoServer { .. }
                | Self::SessionNotFound { .. }
                | Self::WindowNotFound { .. }
                | Self::PaneNotFound { .. }
        )
    }
}

/// Makes a tmux diagnostic safe to show: control characters become spaces,
/// surrounding whitespace is dropped and the length is bounded.
#[must_use]
pub fn sanitize_diagnostic(text: &str) -> String {
    let mut out = String::new();
    for ch in text.trim().chars() {
        if out.len() >= MAX_DIAGNOSTIC {
            out.push('…');
            break;
        }
        out.push(if ch.is_control() { ' ' } else { ch });
    }
    out
}

/// Maps an unsuccessful tmux exit to a typed error.
///
/// `stderr` is tmux's standard error; only its first non-empty line is
/// classified. The prefixes below were captured from tmux 3.6 and are stable
/// across the 3.x series.
#[must_use]
pub fn classify_failure(operation: &str, status: Option<i32>, stderr: &str) -> TmuxError {
    let line = stderr
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("");
    let clean = sanitize_diagnostic(line);
    let after = |prefix: &str| -> Option<String> {
        line.strip_prefix(prefix)
            .map(|rest| sanitize_diagnostic(rest.trim_start_matches(':')))
    };

    const NO_SERVER: [&str; 5] = [
        "no server running on",
        "error connecting to",
        "failed to connect to server",
        "server exited unexpectedly",
        "lost server",
    ];
    if NO_SERVER.iter().any(|prefix| line.starts_with(prefix)) {
        return TmuxError::NoServer { detail: clean };
    }
    if let Some(target) = after("can't find session")
        .or_else(|| after("session not found"))
        .or_else(|| after("no such session"))
    {
        return TmuxError::SessionNotFound { target };
    }
    if let Some(target) = after("can't find window")
        .or_else(|| after("window not found"))
        .or_else(|| after("no such window"))
    {
        return TmuxError::WindowNotFound { target };
    }
    if let Some(target) = after("can't find pane").or_else(|| after("no such pane")) {
        return TmuxError::PaneNotFound { target };
    }
    if let Some(name) = after("duplicate session") {
        return TmuxError::DuplicateSession { name };
    }
    TmuxError::CommandFailed {
        operation: operation.to_owned(),
        status,
        stderr: if clean.is_empty() {
            "(no diagnostic)".to_owned()
        } else {
            clean
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Diagnostics captured verbatim from tmux 3.6.
    #[test]
    fn real_stderr_samples_map_to_typed_kinds() {
        let cases: [(&str, TmuxError); 10] = [
            (
                "no such pane: %99\n",
                TmuxError::PaneNotFound {
                    target: "%99".into(),
                },
            ),
            (
                "no server running on /tmp/tmux-0/craft-probe-1\n",
                TmuxError::NoServer {
                    detail: "no server running on /tmp/tmux-0/craft-probe-1".into(),
                },
            ),
            (
                "error connecting to /tmp/tmux-0/nosuch (No such file or directory)\n",
                TmuxError::NoServer {
                    detail: "error connecting to /tmp/tmux-0/nosuch (No such file or directory)"
                        .into(),
                },
            ),
            (
                "can't find session: $9\n",
                TmuxError::SessionNotFound {
                    target: "$9".into(),
                },
            ),
            (
                "can't find window: @9\n",
                TmuxError::WindowNotFound {
                    target: "@9".into(),
                },
            ),
            (
                "can't find pane: %9\n",
                TmuxError::PaneNotFound {
                    target: "%9".into(),
                },
            ),
            (
                "duplicate session: craft main\n",
                TmuxError::DuplicateSession {
                    name: "craft main".into(),
                },
            ),
            (
                "unknown command: bogus-cmd\n",
                TmuxError::CommandFailed {
                    operation: "op".into(),
                    status: Some(1),
                    stderr: "unknown command: bogus-cmd".into(),
                },
            ),
            (
                "command new-window: unknown flag -Z\n",
                TmuxError::CommandFailed {
                    operation: "op".into(),
                    status: Some(1),
                    stderr: "command new-window: unknown flag -Z".into(),
                },
            ),
            (
                "",
                TmuxError::CommandFailed {
                    operation: "op".into(),
                    status: Some(1),
                    stderr: "(no diagnostic)".into(),
                },
            ),
        ];
        for (stderr, expected) in cases {
            assert_eq!(
                classify_failure("op", Some(1), stderr),
                expected,
                "{stderr:?}"
            );
        }
    }

    #[test]
    fn diagnostics_are_bounded_and_free_of_control_characters() {
        let hostile = format!("can't find pane: \u{1b}[31m%1\u{7}{}", "x".repeat(4000));
        let TmuxError::PaneNotFound { target } = classify_failure("kill-pane", Some(1), &hostile)
        else {
            panic!("expected PaneNotFound");
        };
        assert!(!target.chars().any(char::is_control));
        assert!(target.len() <= MAX_DIAGNOSTIC + '…'.len_utf8());
    }

    #[test]
    fn signal_exits_are_reported_as_failures() {
        let error = classify_failure("list-sessions", None, "");
        assert!(error.to_string().contains("killed by a signal"), "{error}");
        assert!(!error.is_gone());
        assert!(classify_failure("x", Some(1), "can't find pane: %1").is_gone());
    }
}
