//! Construction of tmux argument vectors.
//!
//! Every function here is pure: it validates its inputs and returns the
//! arguments of one tmux command. Nothing is executed, so each operation's
//! exact command line is unit-tested, including against hostile input.
//!
//! Rules applied throughout:
//!
//! * Targets are typed identifiers ([`SessionId`], [`WindowId`], [`PaneId`]),
//!   never names. A name can therefore never select an object.
//! * Positional free text (window names, literal keys, option values, the
//!   program to run) always follows `--`, so text starting with `-` is never
//!   read as a flag.
//! * Text that tmux expands as a *format* is either rejected (`#` in names)
//!   or escaped (`#` becomes `##` in start directories).
//! * Format strings come from [`Separators`], never from input.
//! * A program is passed as separate arguments. tmux runs two or more
//!   arguments directly (`execvp`); a **single** argument is handed to the
//!   user's shell with `-c`. A one-element program is therefore wrapped as
//!   `/bin/sh -c 'exec "$0" "$@"' <program>`, whose script is a constant and
//!   whose only variable part is an argument, so no shell ever interprets
//!   Craft-supplied text. Only [`PaneCommand::ShellLine`], which carries
//!   shell text the *user* typed, is interpreted by a shell.
//!
//! The trailing-`;` rule of tmux's own command parser is handled once, for
//! all arguments, in [`super::exec::TmuxInvocation::argv`].

use std::path::{Path, PathBuf};
use std::str::FromStr;

use super::detect::TmuxCapabilities;
use super::error::TmuxError;
use super::format::Separators;
use super::ids::{
    PaneId, SessionId, WindowId, brief, start_directory_argument, validate_session_name,
    validate_window_name,
};

/// Largest window dimension accepted when creating a session.
pub const MAX_DIMENSION: u16 = 2000;
/// Most history lines one capture may ask for.
pub const MAX_CAPTURE_LINES: u32 = 50_000;
/// Longest literal text accepted by one `send-keys` (bytes).
pub const MAX_SEND_BYTES: usize = 64 * 1024;
/// Most elements in a program's argument vector.
pub const MAX_PROGRAM_ARGS: usize = 256;

/// The constant script that runs a one-element program without a shell
/// interpreting its name.
pub const EXEC_WRAPPER: [&str; 3] = ["/bin/sh", "-c", "exec \"$0\" \"$@\""];

fn strings<const N: usize>(items: [&str; N]) -> Vec<String> {
    items.iter().map(ToString::to_string).collect()
}

/// Whether an operation may move the user's focus.
///
/// Craft never changes the active window or pane silently: creating commands
/// use `-d` unless the caller passes [`FocusPolicy::Switch`], which is only
/// appropriate when the user asked to go there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FocusPolicy {
    /// Leave the active window and pane as they are (`-d`).
    #[default]
    Preserve,
    /// Make the new object current. Only on an explicit user request.
    Switch,
}

/// What a new pane runs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum PaneCommand {
    /// tmux's default (the user's shell).
    #[default]
    DefaultShell,
    /// A program and its arguments, started without a shell.
    Program(Vec<String>),
    /// Shell text **typed by the user**, passed verbatim as one argument for
    /// the user's shell to interpret. Never build this from other data.
    ShellLine(String),
}

impl PaneCommand {
    /// A program from its argument vector.
    #[must_use]
    pub fn program<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::Program(argv.into_iter().map(Into::into).collect())
    }

    /// The arguments that follow `--` (empty for the default shell).
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] for an empty program or shell line, a
    /// NUL byte, or too many arguments.
    pub fn arguments(&self) -> Result<Vec<String>, TmuxError> {
        match self {
            Self::DefaultShell => Ok(Vec::new()),
            Self::Program(argv) => {
                let Some(program) = argv.first() else {
                    return Err(TmuxError::invalid("command", "it is empty"));
                };
                if program.is_empty() {
                    return Err(TmuxError::invalid("command", "the program name is empty"));
                }
                if argv.len() > MAX_PROGRAM_ARGS {
                    return Err(TmuxError::invalid("command", "it has too many arguments"));
                }
                if argv.iter().any(|arg| arg.contains('\0')) {
                    return Err(TmuxError::invalid("command", "it contains a NUL byte"));
                }
                if argv.len() == 1 {
                    let mut wrapped = strings(EXEC_WRAPPER);
                    wrapped.push(program.clone());
                    Ok(wrapped)
                } else {
                    Ok(argv.clone())
                }
            }
            Self::ShellLine(line) => {
                if line.trim().is_empty() {
                    return Err(TmuxError::invalid("shell command", "it is empty"));
                }
                if line.contains('\0') {
                    return Err(TmuxError::invalid(
                        "shell command",
                        "it contains a NUL byte",
                    ));
                }
                Ok(vec![line.clone()])
            }
        }
    }

    /// Whether this starts the default shell.
    #[must_use]
    pub const fn is_default_shell(&self) -> bool {
        matches!(self, Self::DefaultShell)
    }
}

fn push_command(args: &mut Vec<String>, command: &PaneCommand) -> Result<(), TmuxError> {
    let tail = command.arguments()?;
    if !tail.is_empty() {
        args.push("--".to_owned());
        args.extend(tail);
    }
    Ok(())
}

/// A detached session to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewSession {
    /// Session name (validated; see [`validate_session_name`]).
    pub name: String,
    /// Name of the first window.
    pub window_name: Option<String>,
    /// Working directory of the first pane. Always explicit: without it tmux
    /// would use the directory of whichever process ran the command.
    pub start_dir: PathBuf,
    /// Size of the detached session's window (columns, rows).
    pub size: Option<(u16, u16)>,
    /// What the first pane runs.
    pub command: PaneCommand,
}

/// A window to create.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewWindow {
    /// Session to create it in.
    pub session: SessionId,
    /// Window name.
    pub name: Option<String>,
    /// Working directory.
    pub start_dir: PathBuf,
    /// What the pane runs.
    pub command: PaneCommand,
    /// Whether the new window becomes current.
    pub focus: FocusPolicy,
}

/// How a pane is divided.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitDirection {
    /// Side by side: the new pane is to the right (`-h`).
    Horizontal,
    /// Stacked: the new pane is below (`-v`).
    Vertical,
}

/// Size of a new pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitSize {
    /// Columns (horizontal split) or rows (vertical split).
    Cells(u16),
    /// Percentage of the pane being split (1 to 99).
    Percent(u8),
}

/// A pane to create by splitting another.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitPane {
    /// Pane to split.
    pub target: PaneId,
    /// Direction.
    pub direction: SplitDirection,
    /// Size of the new pane; `None` halves the target.
    pub size: Option<SplitSize>,
    /// Working directory.
    pub start_dir: PathBuf,
    /// What the pane runs.
    pub command: PaneCommand,
    /// Whether the new pane becomes active.
    pub focus: FocusPolicy,
}

/// A direction for relative resizing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Direction {
    /// Towards the left.
    Left,
    /// Towards the right.
    Right,
    /// Upwards.
    Up,
    /// Downwards.
    Down,
}

/// How to resize a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Resize {
    /// Set an absolute width and/or height in cells.
    To {
        /// New width.
        width: Option<u16>,
        /// New height.
        height: Option<u16>,
    },
    /// Move the pane's border by a number of cells.
    By {
        /// Direction the border moves.
        direction: Direction,
        /// Number of cells.
        cells: u16,
    },
}

/// A named key for `send-keys` (never free text: tmux sends an unknown key
/// name as literal characters, so names are a closed set).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Key {
    /// Return.
    Enter,
    /// Escape.
    Escape,
    /// Tab.
    Tab,
    /// Shift+Tab.
    BackTab,
    /// Space.
    Space,
    /// Backspace.
    Backspace,
    /// Delete.
    Delete,
    /// Cursor up.
    Up,
    /// Cursor down.
    Down,
    /// Cursor left.
    Left,
    /// Cursor right.
    Right,
    /// Home.
    Home,
    /// End.
    End,
    /// Page up.
    PageUp,
    /// Page down.
    PageDown,
    /// Function key 1 to 12.
    Function(u8),
    /// Control plus an ASCII lowercase letter.
    Ctrl(char),
    /// Alt plus an ASCII letter or digit.
    Alt(char),
}

impl Key {
    /// The tmux key name.
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] for an out-of-range function key or a
    /// modifier applied to an unsupported character.
    pub fn tmux_name(self) -> Result<String, TmuxError> {
        Ok(match self {
            Self::Enter => "Enter".to_owned(),
            Self::Escape => "Escape".to_owned(),
            Self::Tab => "Tab".to_owned(),
            Self::BackTab => "BTab".to_owned(),
            Self::Space => "Space".to_owned(),
            Self::Backspace => "BSpace".to_owned(),
            Self::Delete => "DC".to_owned(),
            Self::Up => "Up".to_owned(),
            Self::Down => "Down".to_owned(),
            Self::Left => "Left".to_owned(),
            Self::Right => "Right".to_owned(),
            Self::Home => "Home".to_owned(),
            Self::End => "End".to_owned(),
            Self::PageUp => "PPage".to_owned(),
            Self::PageDown => "NPage".to_owned(),
            Self::Function(n) if (1..=12).contains(&n) => format!("F{n}"),
            Self::Ctrl(c) if c.is_ascii_lowercase() => format!("C-{c}"),
            Self::Alt(c) if c.is_ascii_alphanumeric() => format!("M-{c}"),
            other => {
                return Err(TmuxError::invalid(
                    "key",
                    format!("{other:?} is not supported"),
                ));
            }
        })
    }
}

impl FromStr for Key {
    type Err = TmuxError;

    /// Parses the names a user would type: `Enter`, `Esc`, `Tab`, `C-c`,
    /// `M-x`, `F5`, `PageUp`, … (case-insensitive for the named keys).
    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let bad = || TmuxError::invalid("key", format!("`{}` is not a known key", brief(text)));
        let single = |rest: &str| {
            let mut chars = rest.chars();
            match (chars.next(), chars.next()) {
                (Some(c), None) => Some(c),
                _ => None,
            }
        };
        if let Some(rest) = text.strip_prefix("C-") {
            return single(rest)
                .map(|c| c.to_ascii_lowercase())
                .filter(char::is_ascii_lowercase)
                .map(Self::Ctrl)
                .ok_or_else(bad);
        }
        if let Some(rest) = text.strip_prefix("M-") {
            return single(rest)
                .filter(char::is_ascii_alphanumeric)
                .map(Self::Alt)
                .ok_or_else(bad);
        }
        let lower = text.to_ascii_lowercase();
        if let Some(digits) = lower.strip_prefix('f')
            && let Ok(n) = digits.parse::<u8>()
        {
            return if (1..=12).contains(&n) && digits.len() <= 2 {
                Ok(Self::Function(n))
            } else {
                Err(bad())
            };
        }
        Ok(match lower.as_str() {
            "enter" | "return" => Self::Enter,
            "escape" | "esc" => Self::Escape,
            "tab" => Self::Tab,
            "btab" | "backtab" => Self::BackTab,
            "space" => Self::Space,
            "bspace" | "backspace" => Self::Backspace,
            "dc" | "delete" => Self::Delete,
            "up" => Self::Up,
            "down" => Self::Down,
            "left" => Self::Left,
            "right" => Self::Right,
            "home" => Self::Home,
            "end" => Self::End,
            "ppage" | "pageup" => Self::PageUp,
            "npage" | "pagedown" => Self::PageDown,
            _ => return Err(bad()),
        })
    }
}

/// Which part of a pane to capture.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CaptureRange {
    /// The visible screen.
    #[default]
    Visible,
    /// The visible screen plus this many lines of history above it.
    History(u32),
    /// The visible screen and all history.
    Everything,
}

/// A capture request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capture {
    /// Which lines.
    pub range: CaptureRange,
    /// Keep colour and attribute escape sequences (`-e`). The result must
    /// then be parsed, never written to the terminal as is.
    pub escapes: bool,
    /// Join lines that tmux wrapped (`-J`).
    pub join_wrapped: bool,
    /// Bound on the captured text in bytes; more is cut and flagged.
    pub max_bytes: usize,
}

impl Default for Capture {
    fn default() -> Self {
        Self {
            range: CaptureRange::Visible,
            escapes: false,
            join_wrapped: true,
            max_bytes: 256 * 1024,
        }
    }
}

/// Where an option lives.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum OptionScope {
    /// A session option.
    Session(SessionId),
    /// A window option (`-w`).
    Window(WindowId),
    /// A pane option (`-p`).
    Pane(PaneId),
}

impl OptionScope {
    fn flags(self) -> Vec<String> {
        match self {
            Self::Session(id) => vec!["-t".to_owned(), id.to_string()],
            Self::Window(id) => vec!["-w".to_owned(), "-t".to_owned(), id.to_string()],
            Self::Pane(id) => vec!["-p".to_owned(), "-t".to_owned(), id.to_string()],
        }
    }
}

/// A validated option name: lowercase letters, digits and `-`, optionally
/// prefixed with `@` for a user option.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct OptionName(String);

impl OptionName {
    /// Validates an option name.
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`].
    pub fn new(name: impl Into<String>) -> Result<Self, TmuxError> {
        let name = name.into();
        let body = name.strip_prefix('@').unwrap_or(&name);
        let valid = !body.is_empty()
            && body.len() <= 64
            && body
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            && !body.starts_with('-');
        if valid {
            Ok(Self(name))
        } else {
            Err(TmuxError::invalid(
                "option name",
                format!("`{}` is not a tmux option name", brief(&name)),
            ))
        }
    }

    /// The name.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Whether this is a user option (`@name`).
    #[must_use]
    pub fn is_user_option(&self) -> bool {
        self.0.starts_with('@')
    }
}

/// A named tmux layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayoutPreset {
    /// Panes side by side with equal widths.
    EvenHorizontal,
    /// Panes stacked with equal heights.
    EvenVertical,
    /// One large pane on top, the rest below.
    MainHorizontal,
    /// One large pane on the left, the rest to the right.
    MainVertical,
    /// A grid.
    Tiled,
}

impl LayoutPreset {
    /// The tmux layout name.
    #[must_use]
    pub const fn tmux_name(self) -> &'static str {
        match self {
            Self::EvenHorizontal => "even-horizontal",
            Self::EvenVertical => "even-vertical",
            Self::MainHorizontal => "main-horizontal",
            Self::MainVertical => "main-vertical",
            Self::Tiled => "tiled",
        }
    }
}

/// `-V`.
#[must_use]
pub fn version() -> Vec<String> {
    strings(["-V"])
}

/// `list-sessions -F <format>`.
#[must_use]
pub fn list_sessions(separators: &Separators) -> Vec<String> {
    vec![
        "list-sessions".to_owned(),
        "-F".to_owned(),
        separators.session_format(),
    ]
}

/// `list-windows -a` or `list-windows -t <session>`.
#[must_use]
pub fn list_windows(session: Option<SessionId>, separators: &Separators) -> Vec<String> {
    let mut args = strings(["list-windows"]);
    match session {
        Some(id) => args.extend(["-t".to_owned(), id.to_string()]),
        None => args.push("-a".to_owned()),
    }
    args.extend(["-F".to_owned(), separators.window_format()]);
    args
}

/// Which panes to list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PaneScope {
    /// Every pane in the server (`-a`).
    All,
    /// Every pane in one session (`-s -t`).
    Session(SessionId),
    /// The panes of one window (`-t`).
    Window(WindowId),
}

/// `list-panes` for a scope.
#[must_use]
pub fn list_panes(scope: PaneScope, separators: &Separators) -> Vec<String> {
    let mut args = strings(["list-panes"]);
    match scope {
        PaneScope::All => args.push("-a".to_owned()),
        PaneScope::Session(id) => args.extend(["-s".to_owned(), "-t".to_owned(), id.to_string()]),
        PaneScope::Window(id) => args.extend(["-t".to_owned(), id.to_string()]),
    }
    args.extend(["-F".to_owned(), separators.pane_format()]);
    args
}

/// The three listing commands of a whole-server snapshot, to be run in one
/// invocation.
#[must_use]
pub fn snapshot(separators: &Separators) -> [Vec<String>; 3] {
    [
        list_sessions(separators),
        list_windows(None, separators),
        list_panes(PaneScope::All, separators),
    ]
}

fn dimension(value: u16, what: &str) -> Result<String, TmuxError> {
    if value == 0 || value > MAX_DIMENSION {
        return Err(TmuxError::invalid(
            what,
            format!("it must be between 1 and {MAX_DIMENSION}"),
        ));
    }
    Ok(value.to_string())
}

/// `new-session -d -s <name> [-n <window>] [-x W -y H] -c <dir> -P -F <format> [-- command…]`.
///
/// # Errors
/// [`TmuxError::InvalidArgument`] for a bad name, size, directory or command.
pub fn new_session(spec: &NewSession, separators: &Separators) -> Result<Vec<String>, TmuxError> {
    validate_session_name(&spec.name)?;
    let mut args = strings(["new-session", "-d", "-s"]);
    args.push(spec.name.clone());
    if let Some(name) = &spec.window_name {
        validate_window_name(name)?;
        args.extend(["-n".to_owned(), name.clone()]);
    }
    if let Some((width, height)) = spec.size {
        args.extend(["-x".to_owned(), dimension(width, "width")?]);
        args.extend(["-y".to_owned(), dimension(height, "height")?]);
    }
    args.extend(["-c".to_owned(), start_directory_argument(&spec.start_dir)?]);
    args.extend([
        "-P".to_owned(),
        "-F".to_owned(),
        separators.created_format(),
    ]);
    push_command(&mut args, &spec.command)?;
    Ok(args)
}

/// `new-window [-d] -t <session>: [-n <name>] -c <dir> -P -F <format> [-- command…]`.
///
/// The target `$n:` means "the next free index in session `$n`".
///
/// # Errors
/// [`TmuxError::InvalidArgument`].
pub fn new_window(spec: &NewWindow, separators: &Separators) -> Result<Vec<String>, TmuxError> {
    let mut args = strings(["new-window"]);
    if spec.focus == FocusPolicy::Preserve {
        args.push("-d".to_owned());
    }
    args.extend(["-t".to_owned(), format!("{}:", spec.session)]);
    if let Some(name) = &spec.name {
        validate_window_name(name)?;
        args.extend(["-n".to_owned(), name.clone()]);
    }
    args.extend(["-c".to_owned(), start_directory_argument(&spec.start_dir)?]);
    args.extend([
        "-P".to_owned(),
        "-F".to_owned(),
        separators.created_format(),
    ]);
    push_command(&mut args, &spec.command)?;
    Ok(args)
}

/// `split-window [-d] -h|-v -t <pane> [-l <size>] -c <dir> -P -F <format> [-- command…]`.
///
/// # Errors
/// [`TmuxError::InvalidArgument`].
pub fn split_window(
    spec: &SplitPane,
    capabilities: TmuxCapabilities,
    separators: &Separators,
) -> Result<Vec<String>, TmuxError> {
    let mut args = strings(["split-window"]);
    if spec.focus == FocusPolicy::Preserve {
        args.push("-d".to_owned());
    }
    args.push(
        match spec.direction {
            SplitDirection::Horizontal => "-h",
            SplitDirection::Vertical => "-v",
        }
        .to_owned(),
    );
    args.extend(["-t".to_owned(), spec.target.to_string()]);
    match spec.size {
        None => {}
        Some(SplitSize::Cells(cells)) => {
            args.extend(["-l".to_owned(), dimension(cells, "pane size")?]);
        }
        Some(SplitSize::Percent(percent)) => {
            if !(1..=99).contains(&percent) {
                return Err(TmuxError::invalid(
                    "pane size",
                    "a percentage must be between 1 and 99",
                ));
            }
            if capabilities.split_size_percent {
                args.extend(["-l".to_owned(), format!("{percent}%")]);
            } else {
                args.extend(["-p".to_owned(), percent.to_string()]);
            }
        }
    }
    args.extend(["-c".to_owned(), start_directory_argument(&spec.start_dir)?]);
    args.extend([
        "-P".to_owned(),
        "-F".to_owned(),
        separators.created_format(),
    ]);
    push_command(&mut args, &spec.command)?;
    Ok(args)
}

/// `respawn-pane -k -t <pane> -c <dir> -- command…`.
///
/// # Errors
/// [`TmuxError::InvalidArgument`]; the default shell is not accepted because
/// a respawn is only used to start a specific program.
pub fn respawn_pane(
    pane: PaneId,
    start_dir: &Path,
    command: &PaneCommand,
) -> Result<Vec<String>, TmuxError> {
    if command.is_default_shell() {
        return Err(TmuxError::invalid("command", "a program is required"));
    }
    let mut args = strings(["respawn-pane", "-k", "-t"]);
    args.push(pane.to_string());
    args.extend(["-c".to_owned(), start_directory_argument(start_dir)?]);
    push_command(&mut args, command)?;
    Ok(args)
}

/// `rename-window -t <window> -- <name>`.
///
/// # Errors
/// [`TmuxError::InvalidArgument`] for a name tmux would expand or rewrite.
pub fn rename_window(window: WindowId, name: &str) -> Result<Vec<String>, TmuxError> {
    validate_window_name(name)?;
    let mut args = strings(["rename-window", "-t"]);
    args.extend([window.to_string(), "--".to_owned(), name.to_owned()]);
    Ok(args)
}

/// `select-window -t <window>`.
#[must_use]
pub fn select_window(window: WindowId) -> Vec<String> {
    vec![
        "select-window".to_owned(),
        "-t".to_owned(),
        window.to_string(),
    ]
}

/// `select-pane -t <pane>`.
#[must_use]
pub fn select_pane(pane: PaneId) -> Vec<String> {
    vec!["select-pane".to_owned(), "-t".to_owned(), pane.to_string()]
}

/// `select-layout -t <window> <layout>`.
#[must_use]
pub fn select_layout(window: WindowId, layout: LayoutPreset) -> Vec<String> {
    vec![
        "select-layout".to_owned(),
        "-t".to_owned(),
        window.to_string(),
        layout.tmux_name().to_owned(),
    ]
}

/// `resize-pane -t <pane> -x W -y H` or `resize-pane -t <pane> -L|-R|-U|-D N`.
///
/// # Errors
/// [`TmuxError::InvalidArgument`] when no dimension is given or a value is
/// out of range.
pub fn resize_pane(pane: PaneId, resize: Resize) -> Result<Vec<String>, TmuxError> {
    let mut args = strings(["resize-pane", "-t"]);
    args.push(pane.to_string());
    match resize {
        Resize::To {
            width: None,
            height: None,
        } => {
            return Err(TmuxError::invalid("resize", "no width or height was given"));
        }
        Resize::To { width, height } => {
            if let Some(width) = width {
                args.extend(["-x".to_owned(), dimension(width, "width")?]);
            }
            if let Some(height) = height {
                args.extend(["-y".to_owned(), dimension(height, "height")?]);
            }
        }
        Resize::By { direction, cells } => {
            let flag = match direction {
                Direction::Left => "-L",
                Direction::Right => "-R",
                Direction::Up => "-U",
                Direction::Down => "-D",
            };
            args.extend([flag.to_owned(), dimension(cells, "cell count")?]);
        }
    }
    Ok(args)
}

/// `send-keys -t <pane> -l -- <text>`: types `text` literally (`-l` disables
/// key-name lookup, so `Enter` is five letters, not Return).
///
/// # Errors
/// [`TmuxError::InvalidArgument`] for empty or oversized text, or text
/// containing a line break or NUL: line breaks are a separate, explicit
/// decision (see [`super::client::SendText`]).
pub fn send_literal(pane: PaneId, text: &str) -> Result<Vec<String>, TmuxError> {
    if text.is_empty() {
        return Err(TmuxError::invalid("text", "it is empty"));
    }
    if text.len() > MAX_SEND_BYTES {
        return Err(TmuxError::invalid("text", "it is too long"));
    }
    if text.contains(['\n', '\r', '\0']) {
        return Err(TmuxError::invalid(
            "text",
            "it contains a line break or NUL byte",
        ));
    }
    let mut args = strings(["send-keys", "-t"]);
    args.extend([
        pane.to_string(),
        "-l".to_owned(),
        "--".to_owned(),
        text.to_owned(),
    ]);
    Ok(args)
}

/// `send-keys -t <pane> -- <key>…` for named keys.
///
/// # Errors
/// [`TmuxError::InvalidArgument`] for no keys or an unsupported key.
pub fn send_named_keys(pane: PaneId, keys: &[Key]) -> Result<Vec<String>, TmuxError> {
    if keys.is_empty() || keys.len() > 64 {
        return Err(TmuxError::invalid(
            "keys",
            "between 1 and 64 keys are needed",
        ));
    }
    let mut args = strings(["send-keys", "-t"]);
    args.extend([pane.to_string(), "--".to_owned()]);
    for key in keys {
        args.push(key.tmux_name()?);
    }
    Ok(args)
}

/// `capture-pane -p [-e] [-J] -t <pane> [-S <start>]`.
///
/// # Errors
/// [`TmuxError::InvalidArgument`] for an oversized history request.
pub fn capture_pane(pane: PaneId, capture: &Capture) -> Result<Vec<String>, TmuxError> {
    let mut args = strings(["capture-pane", "-p"]);
    if capture.escapes {
        args.push("-e".to_owned());
    }
    if capture.join_wrapped {
        args.push("-J".to_owned());
    }
    args.extend(["-t".to_owned(), pane.to_string()]);
    match capture.range {
        CaptureRange::Visible => {}
        CaptureRange::History(lines) => {
            if lines > MAX_CAPTURE_LINES {
                return Err(TmuxError::invalid(
                    "capture range",
                    format!("at most {MAX_CAPTURE_LINES} history lines"),
                ));
            }
            args.extend(["-S".to_owned(), format!("-{lines}")]);
        }
        CaptureRange::Everything => args.extend(["-S".to_owned(), "-".to_owned()]),
    }
    Ok(args)
}

/// `kill-pane -t <pane>`. Only the ownership layer may run this.
#[must_use]
pub(super) fn kill_pane(pane: PaneId) -> Vec<String> {
    vec!["kill-pane".to_owned(), "-t".to_owned(), pane.to_string()]
}

/// `kill-window -t <window>`. Only the ownership layer may run this.
#[must_use]
pub(super) fn kill_window(window: WindowId) -> Vec<String> {
    vec![
        "kill-window".to_owned(),
        "-t".to_owned(),
        window.to_string(),
    ]
}

/// `kill-session -t <session>`. Only the ownership layer may run this.
#[must_use]
pub(super) fn kill_session(session: SessionId) -> Vec<String> {
    vec![
        "kill-session".to_owned(),
        "-t".to_owned(),
        session.to_string(),
    ]
}

fn option_value(value: &str) -> Result<(), TmuxError> {
    if value.len() > 1024 || value.chars().any(char::is_control) {
        return Err(TmuxError::invalid(
            "option value",
            "it is too long or contains control characters",
        ));
    }
    Ok(())
}

/// `set-option [-w|-p] -t <target> -- <name> <value>`. Never `-g`.
///
/// # Errors
/// [`TmuxError::InvalidArgument`] for a value with control characters.
pub fn set_option(
    scope: OptionScope,
    name: &OptionName,
    value: &str,
) -> Result<Vec<String>, TmuxError> {
    option_value(value)?;
    let mut args = strings(["set-option"]);
    args.extend(scope.flags());
    args.extend(["--".to_owned(), name.as_str().to_owned(), value.to_owned()]);
    Ok(args)
}

/// `set-option [-w|-p] -u -t <target> -- <name>`: removes the local value.
#[must_use]
pub fn unset_option(scope: OptionScope, name: &OptionName) -> Vec<String> {
    let mut args = strings(["set-option", "-u"]);
    args.extend(scope.flags());
    args.extend(["--".to_owned(), name.as_str().to_owned()]);
    args
}

/// `show-options [-w|-p] [-A] -v -t <target> -- <name>`.
///
/// Without `-A` only a value set on the object itself is printed; with it the
/// inherited value is printed.
#[must_use]
pub fn show_option(scope: OptionScope, name: &OptionName, inherited: bool) -> Vec<String> {
    let mut args = strings(["show-options"]);
    if inherited {
        args.push("-A".to_owned());
    }
    args.push("-v".to_owned());
    args.extend(scope.flags());
    args.extend(["--".to_owned(), name.as_str().to_owned()]);
    args
}

/// `list-clients -t <session> -F '#{client_pid}'`.
#[must_use]
pub fn list_clients(session: SessionId) -> Vec<String> {
    vec![
        "list-clients".to_owned(),
        "-t".to_owned(),
        session.to_string(),
        "-F".to_owned(),
        "#{client_pid}".to_owned(),
    ]
}

/// `detach-client -s <session>`: detaches every client of the session.
#[must_use]
pub fn detach_clients(session: SessionId) -> Vec<String> {
    vec![
        "detach-client".to_owned(),
        "-s".to_owned(),
        session.to_string(),
    ]
}

/// `attach-session -t <session>`.
#[must_use]
pub fn attach_session(session: SessionId) -> Vec<String> {
    vec![
        "attach-session".to_owned(),
        "-t".to_owned(),
        session.to_string(),
    ]
}

/// `switch-client -t <session>`.
#[must_use]
pub fn switch_client(session: SessionId) -> Vec<String> {
    vec![
        "switch-client".to_owned(),
        "-t".to_owned(),
        session.to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sep() -> Separators {
        Separators::with_nonce("n")
    }

    const CREATED: &str = "C~Fn~#{session_id}~Fn~#{window_id}~Fn~#{pane_id}~Rn~";

    fn caps() -> TmuxCapabilities {
        TmuxCapabilities {
            scoped_user_options: true,
            pane_remain_on_exit: true,
            split_size_percent: true,
            dead_signal: true,
        }
    }

    /// Text an attacker (or an unlucky user) might supply.
    const HOSTILE: [&str; 12] = [
        "-t $0",
        "--",
        "; kill-server",
        "kill-server;",
        "a\nb",
        "#{pid}",
        "#(touch /tmp/pwned)",
        "$(id)",
        "`id`",
        "'quoted' \"double\"",
        "\\;",
        "a\0b",
    ];

    #[test]
    fn listing_commands() {
        let s = sep();
        assert_eq!(version(), ["-V"]);
        assert_eq!(
            list_sessions(&s),
            ["list-sessions", "-F", s.session_format().as_str()]
        );
        assert_eq!(
            list_windows(Some(SessionId::new(3)), &s),
            ["list-windows", "-t", "$3", "-F", s.window_format().as_str()]
        );
        assert_eq!(list_windows(None, &s)[..2], ["list-windows", "-a"]);
        assert_eq!(list_panes(PaneScope::All, &s)[..2], ["list-panes", "-a"]);
        assert_eq!(
            list_panes(PaneScope::Session(SessionId::new(1)), &s)[..4],
            ["list-panes", "-s", "-t", "$1"]
        );
        assert_eq!(
            list_panes(PaneScope::Window(WindowId::new(2)), &s)[..3],
            ["list-panes", "-t", "@2"]
        );
        let [a, b, c] = snapshot(&s);
        assert_eq!(
            (a[0].as_str(), b[0].as_str(), c[0].as_str()),
            ("list-sessions", "list-windows", "list-panes")
        );
    }

    #[test]
    fn new_session_argv() {
        let spec = NewSession {
            name: "craft-0123".into(),
            window_name: Some("shell".into()),
            start_dir: "/work/my project".into(),
            size: Some((200, 50)),
            command: PaneCommand::DefaultShell,
        };
        assert_eq!(
            new_session(&spec, &sep()).unwrap(),
            [
                "new-session",
                "-d",
                "-s",
                "craft-0123",
                "-n",
                "shell",
                "-x",
                "200",
                "-y",
                "50",
                "-c",
                "/work/my project",
                "-P",
                "-F",
                CREATED
            ]
        );
        let with_program = NewSession {
            command: PaneCommand::program(["tail", "-f", "/var/log/x;"]),
            window_name: None,
            size: None,
            ..spec.clone()
        };
        assert_eq!(
            new_session(&with_program, &sep()).unwrap(),
            [
                "new-session",
                "-d",
                "-s",
                "craft-0123",
                "-c",
                "/work/my project",
                "-P",
                "-F",
                CREATED,
                "--",
                "tail",
                "-f",
                "/var/log/x;"
            ]
        );
        for size in [(0, 10), (10, 0), (MAX_DIMENSION + 1, 10)] {
            let bad = NewSession {
                size: Some(size),
                ..spec.clone()
            };
            assert!(new_session(&bad, &sep()).is_err(), "{size:?}");
        }
    }

    #[test]
    fn hostile_names_never_reach_tmux_as_formats_or_flags() {
        for name in HOSTILE {
            let session = NewSession {
                name: name.into(),
                window_name: None,
                start_dir: "/tmp".into(),
                size: None,
                command: PaneCommand::DefaultShell,
            };
            match new_session(&session, &sep()) {
                // Accepted names are passed as the value of `-s`, so a
                // leading dash is data, and contain no format characters.
                Ok(args) => {
                    assert_eq!(args[2], "-s");
                    assert_eq!(args[3], name);
                    assert!(!name.contains('#') && !name.contains('\n'));
                }
                Err(error) => assert!(matches!(error, TmuxError::InvalidArgument { .. })),
            }
            match rename_window(WindowId::new(1), name) {
                Ok(args) => {
                    assert_eq!(args[..4], ["rename-window", "-t", "@1", "--"]);
                    assert_eq!(args[4], name);
                    assert_eq!(args.len(), 5);
                }
                Err(error) => assert!(matches!(error, TmuxError::InvalidArgument { .. })),
            }
        }
        assert!(rename_window(WindowId::new(1), "#{pid}").is_err());
        assert!(rename_window(WindowId::new(1), "#(touch /tmp/pwned)").is_err());
        assert!(rename_window(WindowId::new(1), "a\nb").is_err());
    }

    #[test]
    fn new_window_and_split_argv() {
        let window = NewWindow {
            session: SessionId::new(2),
            name: Some("logs".into()),
            start_dir: "/srv/#1 app".into(),
            command: PaneCommand::program(["journalctl", "-f"]),
            focus: FocusPolicy::Preserve,
        };
        assert_eq!(
            new_window(&window, &sep()).unwrap(),
            [
                "new-window",
                "-d",
                "-t",
                "$2:",
                "-n",
                "logs",
                "-c",
                "/srv/##1 app",
                "-P",
                "-F",
                CREATED,
                "--",
                "journalctl",
                "-f"
            ]
        );
        let focused = NewWindow {
            focus: FocusPolicy::Switch,
            ..window.clone()
        };
        assert!(
            !new_window(&focused, &sep())
                .unwrap()
                .contains(&"-d".to_owned())
        );

        let split = SplitPane {
            target: PaneId::new(5),
            direction: SplitDirection::Horizontal,
            size: Some(SplitSize::Percent(30)),
            start_dir: "/tmp".into(),
            command: PaneCommand::DefaultShell,
            focus: FocusPolicy::Preserve,
        };
        assert_eq!(
            split_window(&split, caps(), &sep()).unwrap(),
            [
                "split-window",
                "-d",
                "-h",
                "-t",
                "%5",
                "-l",
                "30%",
                "-c",
                "/tmp",
                "-P",
                "-F",
                CREATED
            ]
        );
        let old = TmuxCapabilities {
            split_size_percent: false,
            ..caps()
        };
        assert_eq!(
            split_window(&split, old, &sep()).unwrap()[5..7],
            ["-p", "30"]
        );
        let cells = SplitPane {
            direction: SplitDirection::Vertical,
            size: Some(SplitSize::Cells(12)),
            focus: FocusPolicy::Switch,
            ..split.clone()
        };
        assert_eq!(
            split_window(&cells, caps(), &sep()).unwrap()[..6],
            ["split-window", "-v", "-t", "%5", "-l", "12"]
        );
        for percent in [0, 100, 255] {
            let bad = SplitPane {
                size: Some(SplitSize::Percent(percent)),
                ..split.clone()
            };
            assert!(split_window(&bad, caps(), &sep()).is_err());
        }
        let relative = SplitPane {
            start_dir: "relative".into(),
            ..split
        };
        assert!(split_window(&relative, caps(), &sep()).is_err());
    }

    #[test]
    fn programs_are_argument_vectors_and_single_programs_are_wrapped() {
        assert!(PaneCommand::DefaultShell.arguments().unwrap().is_empty());
        // Two or more elements: tmux executes them directly.
        let direct = PaneCommand::program(["printf", "%s", "$(id); `id` | x"]);
        assert_eq!(
            direct.arguments().unwrap(),
            ["printf", "%s", "$(id); `id` | x"]
        );
        // One element would be given to `sh -c` by tmux: wrap it so that the
        // program name is an argument, never shell text.
        let single = PaneCommand::program(["my prog; rm -rf $HOME"]);
        assert_eq!(
            single.arguments().unwrap(),
            [
                "/bin/sh",
                "-c",
                "exec \"$0\" \"$@\"",
                "my prog; rm -rf $HOME"
            ]
        );
        // Only the explicit user shell line is a single argument.
        let line = PaneCommand::ShellLine("npm test | tee log".into());
        assert_eq!(line.arguments().unwrap(), ["npm test | tee log"]);

        for bad in [
            PaneCommand::Program(vec![]),
            PaneCommand::program([""]),
            PaneCommand::program(["a", "b\0c"]),
            PaneCommand::ShellLine("  ".into()),
            PaneCommand::ShellLine("a\0".into()),
            PaneCommand::Program(vec!["x".into(); MAX_PROGRAM_ARGS + 1]),
        ] {
            assert!(bad.arguments().is_err(), "{bad:?}");
        }

        // The program always follows `--`, whatever it looks like.
        for hostile in HOSTILE {
            let spec = NewWindow {
                session: SessionId::new(0),
                name: None,
                start_dir: "/tmp".into(),
                command: PaneCommand::program([hostile, "arg"]),
                focus: FocusPolicy::Preserve,
            };
            match new_window(&spec, &sep()) {
                Ok(args) => {
                    let dashes = args.iter().position(|arg| arg == "--").unwrap();
                    assert_eq!(args[dashes + 1..], [hostile, "arg"]);
                    assert_eq!(args[dashes - 1], CREATED, "format precedes the program");
                }
                Err(error) => {
                    assert!(hostile.contains('\0'), "{hostile:?}: {error:?}");
                }
            }
        }
    }

    #[test]
    fn respawn_requires_a_program() {
        assert_eq!(
            respawn_pane(
                PaneId::new(3),
                Path::new("/w"),
                &PaneCommand::program(["make", "test"])
            )
            .unwrap(),
            [
                "respawn-pane",
                "-k",
                "-t",
                "%3",
                "-c",
                "/w",
                "--",
                "make",
                "test"
            ]
        );
        assert!(respawn_pane(PaneId::new(3), Path::new("/w"), &PaneCommand::DefaultShell).is_err());
        assert!(
            respawn_pane(
                PaneId::new(3),
                Path::new("w"),
                &PaneCommand::program(["a", "b"])
            )
            .is_err()
        );
    }

    #[test]
    fn selection_resize_and_layout_argv() {
        assert_eq!(
            select_window(WindowId::new(4)),
            ["select-window", "-t", "@4"]
        );
        assert_eq!(select_pane(PaneId::new(9)), ["select-pane", "-t", "%9"]);
        assert_eq!(
            select_layout(WindowId::new(4), LayoutPreset::MainVertical),
            ["select-layout", "-t", "@4", "main-vertical"]
        );
        assert_eq!(
            resize_pane(
                PaneId::new(1),
                Resize::To {
                    width: Some(50),
                    height: None
                }
            )
            .unwrap(),
            ["resize-pane", "-t", "%1", "-x", "50"]
        );
        assert_eq!(
            resize_pane(
                PaneId::new(1),
                Resize::To {
                    width: Some(50),
                    height: Some(10)
                }
            )
            .unwrap(),
            ["resize-pane", "-t", "%1", "-x", "50", "-y", "10"]
        );
        assert_eq!(
            resize_pane(
                PaneId::new(1),
                Resize::By {
                    direction: Direction::Right,
                    cells: 5
                }
            )
            .unwrap(),
            ["resize-pane", "-t", "%1", "-R", "5"]
        );
        assert!(
            resize_pane(
                PaneId::new(1),
                Resize::To {
                    width: None,
                    height: None
                }
            )
            .is_err()
        );
        assert!(
            resize_pane(
                PaneId::new(1),
                Resize::By {
                    direction: Direction::Up,
                    cells: 0
                }
            )
            .is_err()
        );
    }

    #[test]
    fn literal_text_and_named_keys_are_separate() {
        // Literal: key names are just letters, flags are just text.
        for text in [
            "Enter",
            "C-c",
            "-l",
            "--",
            "#{pid}",
            "rm -rf /;",
            "ünï 日本",
        ] {
            assert_eq!(
                send_literal(PaneId::new(2), text).unwrap(),
                ["send-keys", "-t", "%2", "-l", "--", text]
            );
        }
        for bad in ["", "a\nb", "a\rb", "a\0b"] {
            assert!(send_literal(PaneId::new(2), bad).is_err(), "{bad:?}");
        }
        assert!(send_literal(PaneId::new(2), &"x".repeat(MAX_SEND_BYTES + 1)).is_err());

        assert_eq!(
            send_named_keys(
                PaneId::new(2),
                &[Key::Ctrl('c'), Key::Enter, Key::Function(5)]
            )
            .unwrap(),
            ["send-keys", "-t", "%2", "--", "C-c", "Enter", "F5"]
        );
        assert!(send_named_keys(PaneId::new(2), &[]).is_err());
        assert!(send_named_keys(PaneId::new(2), &[Key::Function(13)]).is_err());
        assert!(send_named_keys(PaneId::new(2), &[Key::Ctrl(';')]).is_err());
        assert!(send_named_keys(PaneId::new(2), &[Key::Alt(' ')]).is_err());
    }

    #[test]
    fn key_names_are_a_closed_set() {
        let ok = [
            ("Enter", Key::Enter),
            ("enter", Key::Enter),
            ("Esc", Key::Escape),
            ("C-c", Key::Ctrl('c')),
            ("C-C", Key::Ctrl('c')),
            ("M-x", Key::Alt('x')),
            ("F12", Key::Function(12)),
            ("PageUp", Key::PageUp),
            ("BSpace", Key::Backspace),
        ];
        for (text, key) in ok {
            assert_eq!(text.parse::<Key>().unwrap(), key, "{text}");
            // Every parsed key has a tmux name made of safe characters.
            let name = key.tmux_name().unwrap();
            assert!(name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'));
        }
        for bad in [
            "",
            "NotAKey",
            "C-",
            "C-cc",
            "C-;",
            "M- ",
            "F0",
            "F13",
            "F123",
            "Enter;",
            "-l",
            "kill-server",
            "#{pid}",
            "C-c Enter",
        ] {
            assert!(bad.parse::<Key>().is_err(), "{bad:?}");
        }
    }

    #[test]
    fn capture_argv() {
        let pane = PaneId::new(6);
        assert_eq!(
            capture_pane(pane, &Capture::default()).unwrap(),
            ["capture-pane", "-p", "-J", "-t", "%6"]
        );
        let history = Capture {
            range: CaptureRange::History(200),
            escapes: true,
            join_wrapped: false,
            max_bytes: 10,
        };
        assert_eq!(
            capture_pane(pane, &history).unwrap(),
            ["capture-pane", "-p", "-e", "-t", "%6", "-S", "-200"]
        );
        let all = Capture {
            range: CaptureRange::Everything,
            ..Capture::default()
        };
        assert_eq!(capture_pane(pane, &all).unwrap()[5..], ["-S", "-"]);
        let too_much = Capture {
            range: CaptureRange::History(MAX_CAPTURE_LINES + 1),
            ..Capture::default()
        };
        assert!(capture_pane(pane, &too_much).is_err());
    }

    #[test]
    fn destructive_argv_addresses_identifiers_only() {
        assert_eq!(kill_pane(PaneId::new(1)), ["kill-pane", "-t", "%1"]);
        assert_eq!(kill_window(WindowId::new(2)), ["kill-window", "-t", "@2"]);
        assert_eq!(
            kill_session(SessionId::new(3)),
            ["kill-session", "-t", "$3"]
        );
    }

    #[test]
    fn option_argv_is_scoped_and_never_global() {
        let name = OptionName::new("@craft-pane-id").unwrap();
        assert!(name.is_user_option());
        assert_eq!(
            set_option(OptionScope::Pane(PaneId::new(4)), &name, "%4").unwrap(),
            ["set-option", "-p", "-t", "%4", "--", "@craft-pane-id", "%4"]
        );
        assert_eq!(
            set_option(OptionScope::Window(WindowId::new(4)), &name, "-v;").unwrap(),
            [
                "set-option",
                "-w",
                "-t",
                "@4",
                "--",
                "@craft-pane-id",
                "-v;"
            ]
        );
        let history = OptionName::new("history-limit").unwrap();
        assert_eq!(
            set_option(OptionScope::Session(SessionId::new(0)), &history, "50000").unwrap(),
            ["set-option", "-t", "$0", "--", "history-limit", "50000"]
        );
        assert_eq!(
            unset_option(OptionScope::Session(SessionId::new(0)), &history),
            ["set-option", "-u", "-t", "$0", "--", "history-limit"]
        );
        assert_eq!(
            show_option(OptionScope::Session(SessionId::new(0)), &history, false),
            ["show-options", "-v", "-t", "$0", "--", "history-limit"]
        );
        assert_eq!(
            show_option(OptionScope::Pane(PaneId::new(1)), &name, true),
            [
                "show-options",
                "-A",
                "-v",
                "-p",
                "-t",
                "%1",
                "--",
                "@craft-pane-id"
            ]
        );
        assert!(set_option(OptionScope::Session(SessionId::new(0)), &history, "a\nb").is_err());
        for bad in [
            "", "@", "-g", "a b", "status;", "A", "@x y", "#{pid}", "@-x",
        ] {
            assert!(OptionName::new(bad).is_err(), "{bad:?}");
        }
        // No builder can produce a global flag.
        let all = [
            set_option(OptionScope::Session(SessionId::new(0)), &history, "1").unwrap(),
            unset_option(OptionScope::Window(WindowId::new(0)), &history),
            show_option(OptionScope::Pane(PaneId::new(0)), &history, true),
        ];
        for args in all {
            assert!(
                !args.iter().any(|arg| arg == "-g" || arg == "-s"),
                "{args:?}"
            );
        }
    }

    #[test]
    fn client_commands_argv() {
        let session = SessionId::new(7);
        assert_eq!(attach_session(session), ["attach-session", "-t", "$7"]);
        assert_eq!(switch_client(session), ["switch-client", "-t", "$7"]);
        assert_eq!(detach_clients(session), ["detach-client", "-s", "$7"]);
        assert_eq!(
            list_clients(session),
            ["list-clients", "-t", "$7", "-F", "#{client_pid}"]
        );
    }
}
