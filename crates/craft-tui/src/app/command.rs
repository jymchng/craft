//! Slash commands typed into the composer (`/help`, `/fork my title`, ...).
//!
//! Parsing is pure: [`parse`] turns a line into a [`SlashCommand`] or a
//! [`CommandError`] that the UI shows as a toast. [`complete`] powers Tab
//! completion and [`COMMANDS`] is the single table that the parser, the
//! completion and the help overlay share.

use craft_protocol::dto::ExecutionMode;

/// Which debug view to open (PRD 04 §12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DebugTab {
    /// Chronological execution timeline with filters.
    Timeline,
    /// Provider invocations and their retry chains.
    Providers,
    /// Tool invocations.
    Tools,
    /// Trace span tree.
    Trace,
    /// Replay manifest and original-versus-replayed timeline.
    Replay,
}

impl DebugTab {
    /// Tab order.
    pub const ALL: [Self; 5] = [
        Self::Timeline,
        Self::Providers,
        Self::Tools,
        Self::Trace,
        Self::Replay,
    ];

    /// Short label.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Timeline => "timeline",
            Self::Providers => "providers",
            Self::Tools => "tools",
            Self::Trace => "trace",
            Self::Replay => "replay",
        }
    }

    fn from_label(label: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|t| t.label() == label)
    }
}

/// A parsed slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlashCommand {
    /// `/help`: keyboard and command reference.
    Help,
    /// `/new [title]`: open the new-session wizard.
    New(Option<String>),
    /// `/open <session id>`: open another session.
    Open(String),
    /// `/fork [title]`: fork the current session.
    Fork(Option<String>),
    /// `/archive`: archive the current session (confirmation).
    Archive,
    /// `/interrupt`: interrupt the active turn.
    Interrupt,
    /// `/cancel`: cancel the active and queued turns (confirmation).
    Cancel,
    /// `/resume`: resume an interrupted or recovering session.
    Resume,
    /// `/mode <foreground|background>`: change the execution mode.
    Mode(ExecutionMode),
    /// `/attach`: attach this client to the session.
    Attach,
    /// `/detach`: detach and return to the dashboard.
    Detach,
    /// `/steer <text>`: send guidance to the active turn.
    Steer(String),
    /// `/unqueue`: drop every queued input.
    Unqueue,
    /// `/history`: load older conversation history.
    History,
    /// `/tree`: child agent browser.
    Tree,
    /// `/process`: process view.
    Process,
    /// `/diff`: file changes view.
    Diff,
    /// `/runtime`: runtime inspection view.
    Runtime,
    /// `/activity`: activity timeline.
    Activity,
    /// `/approvals`: pending approvals of every session.
    Approvals,
    /// `/debug [tab]`: debug views.
    Debug(Option<DebugTab>),
    /// `/replay [replay id]`: replay timeline of a replay manifest.
    Replay(Option<String>),
    /// `/dashboard`: back to the dashboard.
    Dashboard,
    /// `/refresh`: reload the current view.
    Refresh,
    /// `/quit`: leave the TUI.
    Quit,
}

/// Why a line is not a valid slash command.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CommandError {
    /// The line does not start with `/`.
    #[error("not a command")]
    NotACommand,
    /// No command with that name.
    #[error("unknown command `/{0}` (try /help)")]
    Unknown(String),
    /// A required argument is missing.
    #[error("usage: /{name} {usage}")]
    MissingArgument {
        /// Command name.
        name: &'static str,
        /// Argument synopsis.
        usage: &'static str,
    },
    /// An argument has an unsupported value.
    #[error("`{value}` is not valid for /{name} (expected {expected})")]
    InvalidArgument {
        /// Command name.
        name: &'static str,
        /// What was typed.
        value: String,
        /// What is accepted.
        expected: &'static str,
    },
}

/// One row of the command reference.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    /// Name without the slash.
    pub name: &'static str,
    /// Argument synopsis (empty when there is none).
    pub usage: &'static str,
    /// One-line description.
    pub help: &'static str,
}

/// Every slash command, in help order.
pub const COMMANDS: &[CommandSpec] = &[
    spec("help", "", "show keys and commands"),
    spec("new", "[title]", "create a session (wizard)"),
    spec("open", "<session id>", "open another session"),
    spec("fork", "[title]", "fork this session"),
    spec("archive", "", "archive this session"),
    spec("interrupt", "", "interrupt the active turn"),
    spec("cancel", "", "cancel active and queued turns"),
    spec("resume", "", "resume the session"),
    spec("mode", "<foreground|background>", "change execution mode"),
    spec("attach", "", "attach this client to the session"),
    spec("detach", "", "detach and return to the dashboard"),
    spec("steer", "<text>", "send guidance to the active turn"),
    spec("unqueue", "", "drop queued inputs"),
    spec("history", "", "load older conversation history"),
    spec("tree", "", "child agent browser"),
    spec("process", "", "processes and logs"),
    spec("diff", "", "file changes"),
    spec("runtime", "", "runtime inspection"),
    spec("activity", "", "activity timeline"),
    spec("approvals", "", "pending approvals"),
    spec("debug", "[timeline|providers|tools|trace|replay]", "debug views"),
    spec("replay", "[replay id]", "replay timeline"),
    spec("dashboard", "", "back to the dashboard"),
    spec("refresh", "", "reload the current view"),
    spec("quit", "", "leave the TUI (sessions keep running)"),
];

const fn spec(name: &'static str, usage: &'static str, help: &'static str) -> CommandSpec {
    CommandSpec { name, usage, help }
}

/// True when `line` should be treated as a slash command rather than a
/// message: a single line starting with `/` followed by a letter.
#[must_use]
pub fn is_command_line(line: &str) -> bool {
    let mut chars = line.chars();
    chars.next() == Some('/')
        && chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && !line.contains('\n')
}

fn optional(arg: &str) -> Option<String> {
    (!arg.is_empty()).then(|| arg.to_owned())
}

/// Parses one line.
///
/// # Errors
///
/// [`CommandError`] when the line is not a command, the name is unknown or an
/// argument is missing or invalid.
pub fn parse(line: &str) -> Result<SlashCommand, CommandError> {
    let line = line.trim();
    let Some(body) = line.strip_prefix('/') else {
        return Err(CommandError::NotACommand);
    };
    let (name, arg) = match body.split_once(char::is_whitespace) {
        Some((name, arg)) => (name, arg.trim()),
        None => (body, ""),
    };
    let name = name.to_ascii_lowercase();
    Ok(match name.as_str() {
        "help" | "?" => SlashCommand::Help,
        "new" => SlashCommand::New(optional(arg)),
        "open" => {
            if arg.is_empty() {
                return Err(CommandError::MissingArgument {
                    name: "open",
                    usage: "<session id>",
                });
            }
            SlashCommand::Open(arg.to_owned())
        }
        "fork" => SlashCommand::Fork(optional(arg)),
        "archive" => SlashCommand::Archive,
        "interrupt" => SlashCommand::Interrupt,
        "cancel" => SlashCommand::Cancel,
        "resume" => SlashCommand::Resume,
        "mode" => match arg {
            "" => {
                return Err(CommandError::MissingArgument {
                    name: "mode",
                    usage: "<foreground|background>",
                });
            }
            "foreground" | "fg" => SlashCommand::Mode(ExecutionMode::Foreground),
            "background" | "bg" => SlashCommand::Mode(ExecutionMode::Background),
            other => {
                return Err(CommandError::InvalidArgument {
                    name: "mode",
                    value: other.to_owned(),
                    expected: "foreground or background",
                });
            }
        },
        "attach" => SlashCommand::Attach,
        "detach" => SlashCommand::Detach,
        "steer" => {
            if arg.is_empty() {
                return Err(CommandError::MissingArgument {
                    name: "steer",
                    usage: "<text>",
                });
            }
            SlashCommand::Steer(arg.to_owned())
        }
        "unqueue" => SlashCommand::Unqueue,
        "history" => SlashCommand::History,
        "tree" => SlashCommand::Tree,
        "process" | "processes" => SlashCommand::Process,
        "diff" => SlashCommand::Diff,
        "runtime" => SlashCommand::Runtime,
        "activity" | "timeline" => SlashCommand::Activity,
        "approvals" => SlashCommand::Approvals,
        "debug" => match arg {
            "" => SlashCommand::Debug(None),
            label => match DebugTab::from_label(label) {
                Some(tab) => SlashCommand::Debug(Some(tab)),
                None => {
                    return Err(CommandError::InvalidArgument {
                        name: "debug",
                        value: label.to_owned(),
                        expected: "timeline, providers, tools, trace or replay",
                    });
                }
            },
        },
        "replay" => SlashCommand::Replay(optional(arg)),
        "dashboard" | "back" => SlashCommand::Dashboard,
        "refresh" => SlashCommand::Refresh,
        "quit" | "exit" | "q" => SlashCommand::Quit,
        other => return Err(CommandError::Unknown(other.to_owned())),
    })
}

/// Command names (with the slash) that start with `prefix`. `prefix` may or
/// may not include the slash; an argument part disables completion.
#[must_use]
pub fn complete(prefix: &str) -> Vec<String> {
    let Some(body) = prefix.strip_prefix('/') else {
        return Vec::new();
    };
    if body.contains(char::is_whitespace) {
        return Vec::new();
    }
    let body = body.to_ascii_lowercase();
    COMMANDS
        .iter()
        .filter(|c| c.name.starts_with(&body))
        .map(|c| format!("/{}", c.name))
        .collect()
}

/// The longest common prefix of the completions of `prefix`, if it extends
/// what was typed. A unique match gets a trailing space.
#[must_use]
pub fn complete_common(prefix: &str) -> Option<String> {
    let candidates = complete(prefix);
    let first = candidates.first()?;
    if candidates.len() == 1 {
        return Some(format!("{first} "));
    }
    let mut common = first.len();
    for candidate in &candidates[1..] {
        common = first
            .bytes()
            .zip(candidate.bytes())
            .take(common)
            .take_while(|(a, b)| a == b)
            .count();
    }
    (common > prefix.len()).then(|| first[..common].to_owned())
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    #[test]
    fn every_listed_command_parses() {
        for spec in COMMANDS {
            let line = match spec.name {
                "open" => "/open ses_1".to_owned(),
                "mode" => "/mode background".to_owned(),
                "steer" => "/steer use the cache".to_owned(),
                name => format!("/{name}"),
            };
            assert!(parse(&line).is_ok(), "{line}");
        }
    }

    #[test]
    fn arguments_are_parsed() {
        assert_eq!(parse("/new"), Ok(SlashCommand::New(None)));
        assert_eq!(
            parse("/fork  try another approach "),
            Ok(SlashCommand::Fork(Some("try another approach".into())))
        );
        assert_eq!(
            parse("/mode bg"),
            Ok(SlashCommand::Mode(ExecutionMode::Background))
        );
        assert_eq!(
            parse("/MODE foreground"),
            Ok(SlashCommand::Mode(ExecutionMode::Foreground))
        );
        assert_eq!(
            parse("/debug tools"),
            Ok(SlashCommand::Debug(Some(DebugTab::Tools)))
        );
        assert_eq!(
            parse("/replay rpl_1"),
            Ok(SlashCommand::Replay(Some("rpl_1".into())))
        );
        assert_eq!(
            parse("/steer focus on tests"),
            Ok(SlashCommand::Steer("focus on tests".into()))
        );
        assert_eq!(parse("/q"), Ok(SlashCommand::Quit));
    }

    #[test]
    fn errors_are_structured() {
        assert_eq!(parse("hello"), Err(CommandError::NotACommand));
        assert_eq!(
            parse("/frobnicate now"),
            Err(CommandError::Unknown("frobnicate".into()))
        );
        assert!(matches!(
            parse("/mode"),
            Err(CommandError::MissingArgument { name: "mode", .. })
        ));
        assert!(matches!(
            parse("/mode sideways"),
            Err(CommandError::InvalidArgument { name: "mode", .. })
        ));
        assert!(matches!(
            parse("/steer"),
            Err(CommandError::MissingArgument { name: "steer", .. })
        ));
        assert!(matches!(
            parse("/open"),
            Err(CommandError::MissingArgument { name: "open", .. })
        ));
        assert!(matches!(
            parse("/debug nope"),
            Err(CommandError::InvalidArgument { name: "debug", .. })
        ));
        assert!(
            parse("/mode sideways")
                .err()
                .is_some_and(|e| e.to_string().contains("foreground or background"))
        );
    }

    #[test]
    fn command_lines_are_single_lines_starting_with_a_letter() {
        assert!(is_command_line("/help"));
        assert!(is_command_line("/fork a b"));
        assert!(!is_command_line("/ not a command"));
        assert!(!is_command_line("/usr/bin\nis a path"));
        assert!(!is_command_line("hello /help"));
        assert!(!is_command_line("/"));
        assert!(!is_command_line("//comment"));
    }

    #[test]
    fn completion() {
        assert_eq!(complete("/he"), vec!["/help"]);
        assert_eq!(complete("/re"), vec!["/resume", "/replay", "/refresh"]);
        assert!(complete("/mode b").is_empty());
        assert!(complete("he").is_empty());
        assert_eq!(complete("/").len(), COMMANDS.len());
        assert_eq!(complete_common("/he").as_deref(), Some("/help "));
        assert_eq!(complete_common("/d").as_deref(), None);
        assert_eq!(complete_common("/da").as_deref(), Some("/dashboard "));
        assert_eq!(complete_common("/ru").as_deref(), Some("/runtime "));
        assert_eq!(complete_common("/zzz"), None);
        assert_eq!(complete_common("/a").as_deref(), None);
        assert_eq!(complete_common("/ar").as_deref(), Some("/archive "));
        assert_eq!(complete_common("/r").as_deref(), None);
        assert_eq!(complete_common("/res").as_deref(), Some("/resume "));
    }

    proptest! {
        #[test]
        fn parser_never_panics(line in ".{0,80}") {
            let _ = parse(&line);
            let _ = complete(&line);
            let _ = complete_common(&line);
            let _ = is_command_line(&line);
        }

        #[test]
        fn completions_always_parse_or_need_an_argument(prefix in "/[a-z]{0,4}") {
            for candidate in complete(&prefix) {
                match parse(&candidate) {
                    Ok(_) | Err(CommandError::MissingArgument { .. }) => {}
                    Err(other) => prop_assert!(false, "{candidate}: {other}"),
                }
            }
        }
    }
}
