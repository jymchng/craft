//! The `/tmux` slash command: its typed model, its table and its parser.
//!
//! Everything here is pure data and text handling. The dispatcher of the TUI
//! can therefore call [`parse_command`] synchronously and carry the
//! resulting [`TmuxCommand`] in an action; executing it is the job of
//! [`super::service::TmuxService`].
//!
//! Targets are always tmux identifiers (`$1`, `@2`, `%3`) as shown by the
//! listings. Names are never accepted as targets, so a session or window
//! name can never select an object.

use super::client::{LineBreaks, SendText};
use super::command::{Key, PaneCommand, SplitDirection};
use super::error::TmuxError;
use super::ids::{ObjectId, PaneId, SessionId, WindowId, brief};
use super::workspace::WindowKind;

/// Which server a command addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ServerScope {
    /// The managed server when managed mode is on, otherwise the server the
    /// TUI is running in.
    #[default]
    Auto,
    /// The managed server.
    Managed,
    /// The server the TUI is running in (the user's).
    Current,
}

/// What to type into a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendInput {
    /// Literal text.
    Text(SendText),
    /// Named keys.
    Keys(Vec<Key>),
}

/// What to close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseTarget {
    /// One pane, window or session.
    Object(ObjectId),
    /// The whole managed workspace.
    Workspace,
}

/// A `/tmux` command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxCommand {
    /// Availability, version, mode, location, managed workspace.
    Status,
    /// List sessions with ownership.
    Sessions(ServerScope),
    /// List windows (of one session, or all) with ownership.
    Windows(ServerScope, Option<SessionId>),
    /// List panes (of one window, or all) with ownership.
    Panes(ServerScope, Option<WindowId>),
    /// Create the managed workspace if needed and open a window in it.
    New(WindowKind),
    /// How to attach to the managed session.
    Attach,
    /// Split a pane.
    Split {
        /// Which server.
        scope: ServerScope,
        /// The pane to split; `None` picks the TUI's own pane (current
        /// server) or the managed shell window.
        target: Option<PaneId>,
        /// Direction.
        direction: SplitDirection,
        /// What the new pane runs.
        command: PaneCommand,
    },
    /// Run a program in a new managed window and keep its exit status.
    Run {
        /// The program.
        command: PaneCommand,
        /// Window name.
        name: Option<String>,
    },
    /// Type into a pane.
    Send {
        /// Which server.
        scope: ServerScope,
        /// The pane.
        pane: PaneId,
        /// What to type.
        input: SendInput,
    },
    /// Capture the contents of a pane.
    Capture {
        /// Which server.
        scope: ServerScope,
        /// The pane.
        pane: PaneId,
        /// History lines to include above the visible screen.
        history: Option<u32>,
    },
    /// Close something Craft created.
    Close {
        /// Which server.
        scope: ServerScope,
        /// What.
        target: CloseTarget,
    },
    /// Show what the managed configuration would change.
    ConfigPlan,
    /// Apply the managed configuration (this command is the opt-in).
    ConfigApply,
    /// Revert the managed configuration.
    ConfigRevert,
}

impl TmuxCommand {
    /// Whether the command closes or kills something and therefore needs a
    /// [`super::ownership::Confirmation`].
    #[must_use]
    pub const fn is_destructive(&self) -> bool {
        matches!(self, Self::Close { .. })
    }
}

/// What a `/tmux` subcommand needs in order to work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Requirement {
    /// Always available (it reports the absence of tmux).
    Nothing,
    /// tmux installed and either managed mode on or Craft inside tmux.
    Tmux,
    /// Managed mode enabled.
    Managed,
}

/// One `/tmux` subcommand, for the command registry, help and completion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandSpec {
    /// Subcommand name (`status`, `split`, …).
    pub name: &'static str,
    /// Argument synopsis.
    pub usage: &'static str,
    /// One-line description.
    pub summary: &'static str,
    /// Whether it closes something (the TUI must show a confirmation).
    pub destructive: bool,
    /// What it needs.
    pub requires: Requirement,
}

const SPECS: [CommandSpec; 12] = [
    CommandSpec {
        name: "status",
        usage: "",
        summary: "Show whether tmux is available, its version, the mode and the managed workspace",
        destructive: false,
        requires: Requirement::Nothing,
    },
    CommandSpec {
        name: "sessions",
        usage: "[--here]",
        summary: "List tmux sessions and whether Craft created them",
        destructive: false,
        requires: Requirement::Tmux,
    },
    CommandSpec {
        name: "windows",
        usage: "[--here] [$session]",
        summary: "List windows and whether Craft created them",
        destructive: false,
        requires: Requirement::Tmux,
    },
    CommandSpec {
        name: "panes",
        usage: "[--here] [@window]",
        summary: "List panes, what they run and whether Craft created them",
        destructive: false,
        requires: Requirement::Tmux,
    },
    CommandSpec {
        name: "new",
        usage: "[shell|logs|<name>]",
        summary: "Create the managed tmux workspace if needed and open a window in it",
        destructive: false,
        requires: Requirement::Managed,
    },
    CommandSpec {
        name: "attach",
        usage: "",
        summary: "Show the command that attaches to the managed session",
        destructive: false,
        requires: Requirement::Managed,
    },
    CommandSpec {
        name: "split",
        usage: "[--here] [h|v] [%pane] [-- <program> [args…]]",
        summary: "Split a pane; the new pane is marked as created by Craft",
        destructive: false,
        requires: Requirement::Tmux,
    },
    CommandSpec {
        name: "run",
        usage: "[--name <window>] <program> [args…]",
        summary: "Run a program in a new managed window and keep its exit status",
        destructive: false,
        requires: Requirement::Managed,
    },
    CommandSpec {
        name: "send",
        usage: "[--here] %pane [--enter] <text…>  |  [--here] %pane --keys <key>…",
        summary: "Type literal text, or send named keys such as Enter or C-c, to a pane",
        destructive: false,
        requires: Requirement::Tmux,
    },
    CommandSpec {
        name: "capture",
        usage: "[--here] %pane [<history lines>]",
        summary: "Show the contents of a pane",
        destructive: false,
        requires: Requirement::Tmux,
    },
    CommandSpec {
        name: "close",
        usage: "[--here] %pane|@window|$session  |  workspace",
        summary: "Close a pane, window or session Craft created, or the whole managed workspace",
        destructive: true,
        requires: Requirement::Tmux,
    },
    CommandSpec {
        name: "config",
        usage: "[show|apply|revert]",
        summary: "Show, apply or revert the optional settings of the managed session",
        destructive: false,
        requires: Requirement::Managed,
    },
];

/// The `/tmux` subcommands, in display order.
#[must_use]
pub const fn command_specs() -> &'static [CommandSpec] {
    &SPECS
}

/// Splits a command line into words. Double and single quotes group words;
/// inside double quotes `\"` and `\\` are escapes. Nothing is expanded: this
/// is not a shell.
fn words(text: &str) -> Result<Vec<(String, usize)>, String> {
    let mut out = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some(&(start, ch)) = chars.peek() {
        if ch.is_whitespace() {
            chars.next();
            continue;
        }
        let mut word = String::new();
        let mut quote: Option<char> = None;
        while let Some(&(_, ch)) = chars.peek() {
            match quote {
                None if ch.is_whitespace() => break,
                None if ch == '"' || ch == '\'' => quote = Some(ch),
                None => word.push(ch),
                Some(q) if ch == q => quote = None,
                Some('"') if ch == '\\' => {
                    chars.next();
                    match chars.peek() {
                        Some(&(_, escaped)) if escaped == '"' || escaped == '\\' => {
                            word.push(escaped);
                        }
                        Some(&(_, other)) => {
                            word.push('\\');
                            word.push(other);
                        }
                        None => return Err("unterminated quote".to_owned()),
                    }
                }
                Some(_) => word.push(ch),
            }
            chars.next();
        }
        if quote.is_some() {
            return Err("unterminated quote".to_owned());
        }
        out.push((word, start));
    }
    Ok(out)
}

fn usage(name: &str) -> String {
    SPECS
        .iter()
        .find(|spec| spec.name == name)
        .map_or_else(String::new, |spec| {
            format!("usage: /tmux {} {}", spec.name, spec.usage)
        })
}

fn parse_id<T: std::str::FromStr<Err = TmuxError>>(text: &str, what: &str) -> Result<T, String> {
    text.parse()
        .map_err(|_| format!("`{}` is not a {what}", brief(text)))
}

/// Parses the arguments of `/tmux` into a typed command.
///
/// Identifiers are tmux identifiers (`$1`, `@2`, `%3`) as shown by the
/// listings; names are never accepted as targets. `--here` addresses the
/// tmux server Craft is running in instead of the managed one.
///
/// # Errors
/// A message for the user (with the usage line) when the arguments are not
/// understood.
#[allow(clippy::too_many_lines)]
pub fn parse_command(args: &str) -> Result<TmuxCommand, String> {
    let tokens = words(args)?;
    let mut rest: &[(String, usize)] = &tokens;
    let Some(((name, _), tail)) = rest.split_first() else {
        return Ok(TmuxCommand::Status);
    };
    let name = name.as_str();
    rest = tail;
    let mut scope = ServerScope::Auto;
    if let Some(((flag, _), tail)) = rest.split_first()
        && flag == "--here"
    {
        scope = ServerScope::Current;
        rest = tail;
    }
    let no_more = |rest: &[(String, usize)]| -> Result<(), String> {
        match rest.first() {
            None => Ok(()),
            Some((extra, _)) => Err(format!("unexpected `{}`; {}", brief(extra), usage(name))),
        }
    };
    let program = |rest: &[(String, usize)]| -> PaneCommand {
        if rest.is_empty() {
            PaneCommand::DefaultShell
        } else {
            PaneCommand::Program(rest.iter().map(|(word, _)| word.clone()).collect())
        }
    };
    match name {
        "status" => no_more(rest).map(|()| TmuxCommand::Status),
        "sessions" => no_more(rest).map(|()| TmuxCommand::Sessions(scope)),
        "windows" => match rest {
            [] => Ok(TmuxCommand::Windows(scope, None)),
            [(session, _)] => Ok(TmuxCommand::Windows(
                scope,
                Some(parse_id(session, "session id such as $1")?),
            )),
            _ => Err(usage(name)),
        },
        "panes" => match rest {
            [] => Ok(TmuxCommand::Panes(scope, None)),
            [(window, _)] => Ok(TmuxCommand::Panes(
                scope,
                Some(parse_id(window, "window id such as @2")?),
            )),
            _ => Err(usage(name)),
        },
        "new" => match rest {
            [] => Ok(TmuxCommand::New(WindowKind::Shell)),
            [(kind, _)] => WindowKind::parse(kind)
                .map(TmuxCommand::New)
                .map_err(|error| error.to_string()),
            _ => Err(usage(name)),
        },
        "attach" => no_more(rest).map(|()| TmuxCommand::Attach),
        "split" => {
            let mut direction = SplitDirection::Horizontal;
            let mut target = None;
            let mut command = PaneCommand::DefaultShell;
            let mut index = 0;
            while let Some((word, _)) = rest.get(index) {
                match word.as_str() {
                    "h" => direction = SplitDirection::Horizontal,
                    "v" => direction = SplitDirection::Vertical,
                    "--" => {
                        command = program(&rest[index + 1..]);
                        if command.is_default_shell() {
                            return Err(format!(
                                "a program is expected after `--`; {}",
                                usage(name)
                            ));
                        }
                        break;
                    }
                    pane if pane.starts_with('%') => {
                        target = Some(parse_id(pane, "pane id such as %3")?);
                    }
                    other => {
                        return Err(format!("unexpected `{}`; {}", brief(other), usage(name)));
                    }
                }
                index += 1;
            }
            Ok(TmuxCommand::Split {
                scope,
                target,
                direction,
                command,
            })
        }
        "run" => {
            let mut window = None;
            if let [(flag, _), (value, _), tail @ ..] = rest
                && flag == "--name"
            {
                window = Some(value.clone());
                rest = tail;
            }
            if let Some(((dashes, _), tail)) = rest.split_first()
                && dashes == "--"
            {
                rest = tail;
            }
            if rest.is_empty() {
                return Err(format!("a program is required; {}", usage(name)));
            }
            Ok(TmuxCommand::Run {
                command: program(rest),
                name: window,
            })
        }
        "send" => {
            let Some(((pane, _), tail)) = rest.split_first() else {
                return Err(usage(name));
            };
            let pane = parse_id(pane, "pane id such as %3")?;
            match tail.split_first() {
                Some(((flag, _), keys)) if flag == "--keys" => {
                    if keys.is_empty() {
                        return Err(format!("at least one key is required; {}", usage(name)));
                    }
                    let keys = keys
                        .iter()
                        .map(|(key, _)| key.parse::<Key>().map_err(|error| error.to_string()))
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(TmuxCommand::Send {
                        scope,
                        pane,
                        input: SendInput::Keys(keys),
                    })
                }
                other => {
                    let (submit, text_tokens) = match other {
                        Some(((flag, _), text)) if flag == "--enter" => (true, text),
                        _ => (false, tail),
                    };
                    // The text is taken verbatim from the command line, not
                    // re-joined from words, so spacing and quotes survive.
                    let text = text_tokens
                        .first()
                        .map_or("", |(_, start)| args[*start..].trim_end());
                    if text.is_empty() && !submit {
                        return Err(format!("nothing to send; {}", usage(name)));
                    }
                    Ok(TmuxCommand::Send {
                        scope,
                        pane,
                        input: if text.is_empty() {
                            SendInput::Keys(vec![Key::Enter])
                        } else {
                            SendInput::Text(SendText {
                                text: text.to_owned(),
                                line_breaks: LineBreaks::Reject,
                                submit,
                            })
                        },
                    })
                }
            }
        }
        "capture" => match rest {
            [(pane, _)] => Ok(TmuxCommand::Capture {
                scope,
                pane: parse_id(pane, "pane id such as %3")?,
                history: None,
            }),
            [(pane, _), (lines, _)] => Ok(TmuxCommand::Capture {
                scope,
                pane: parse_id(pane, "pane id such as %3")?,
                history: Some(
                    lines
                        .parse()
                        .map_err(|_| format!("`{}` is not a number of lines", brief(lines)))?,
                ),
            }),
            _ => Err(usage(name)),
        },
        "close" => match rest {
            [(target, _)] if target == "workspace" => Ok(TmuxCommand::Close {
                scope: ServerScope::Managed,
                target: CloseTarget::Workspace,
            }),
            [(target, _)] => Ok(TmuxCommand::Close {
                scope,
                target: CloseTarget::Object(target.parse().map_err(|_| {
                    format!("`{}` is not %pane, @window or $session", brief(target))
                })?),
            }),
            _ => Err(usage(name)),
        },
        "config" => match rest {
            [] => Ok(TmuxCommand::ConfigPlan),
            [(action, _)] => match action.as_str() {
                "show" | "plan" => Ok(TmuxCommand::ConfigPlan),
                "apply" => Ok(TmuxCommand::ConfigApply),
                "revert" => Ok(TmuxCommand::ConfigRevert),
                _ => Err(usage(name)),
            },
            _ => Err(usage(name)),
        },
        other => Err(format!(
            "unknown tmux command `{}`; available: {}",
            brief(other),
            SPECS
                .iter()
                .map(|spec| spec.name)
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

#[cfg(test)]
mod tests;
