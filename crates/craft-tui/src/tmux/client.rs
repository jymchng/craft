//! The typed tmux client (PRD 07 §8.3).
//!
//! [`TmuxClient`] turns each capability into one tmux invocation built by
//! [`super::command`], runs it through a [`TmuxExec`] and parses the reply
//! with [`super::format`]. It is mechanism only:
//!
//! * **Public**: inspection (lists, snapshots, capture, option reads) and
//!   creation (sessions, windows, panes, programs). Creating never closes or
//!   renames anything and never moves focus unless asked ([`FocusPolicy`]),
//!   but objects created here are **not** marked as Craft's, and a split
//!   shrinks the pane it splits. Callers that act on the user's server go
//!   through [`super::ownership::TmuxGuard`], which records what it creates
//!   and asks for authority over the object it touches.
//! * **Restricted to this module tree**: everything that changes or destroys
//!   an existing object (rename, resize, select, send keys, set options,
//!   detach, respawn, kill). Those are reachable only through
//!   [`super::ownership::TmuxGuard`], which decides whether the object is
//!   Craft's or the user explicitly asked.
//!
//! The client is cheap to clone and holds no state about the server.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::command::{
    self, Capture, FocusPolicy, Key, LayoutPreset, NewSession, NewWindow, OptionName, OptionScope,
    PaneCommand, PaneScope, Resize, SplitDirection, SplitPane, SplitSize,
};
use super::detect::{TmuxCapabilities, TmuxEnvironment, TmuxVersion};
use super::error::TmuxError;
use super::exec::{DEFAULT_TIMEOUT, SocketSelector, TmuxExec, TmuxInvocation, TmuxOutput};
use super::format::{
    self, Created, PaneInfo, Separators, ServerIdentity, ServerSnapshot, SessionInfo, WindowInfo,
};
use super::ids::{PaneId, SessionId, WindowId};

/// The constant program a pane runs for the instant between its creation and
/// the start of the real program (see [`TmuxClient::run_in_pane`]).
pub const PLACEHOLDER_PROGRAM: [&str; 3] = ["tail", "-f", "/dev/null"];

/// How a [`TmuxClient`] reaches tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    /// The tmux executable.
    pub binary: PathBuf,
    /// The server to address.
    pub socket: SocketSelector,
    /// Configuration file for a server this client may start (`-f`).
    pub config_file: Option<PathBuf>,
    /// Time limit of each command.
    pub timeout: Duration,
    /// Version-dependent features of the detected tmux.
    pub capabilities: TmuxCapabilities,
    /// The detected version, for error messages.
    pub version: String,
}

impl ClientConfig {
    /// Configuration for `binary` on `socket`, assuming a current tmux.
    #[must_use]
    pub fn new(binary: impl Into<PathBuf>, socket: SocketSelector) -> Self {
        Self {
            binary: binary.into(),
            socket,
            config_file: None,
            timeout: DEFAULT_TIMEOUT,
            capabilities: TmuxCapabilities {
                scoped_user_options: true,
                pane_remain_on_exit: true,
                split_size_percent: true,
                dead_signal: true,
            },
            version: "unknown".to_owned(),
        }
    }

    /// Uses the capabilities of a detected version.
    #[must_use]
    pub fn for_version(mut self, version: &TmuxVersion) -> Self {
        self.capabilities = TmuxCapabilities::for_version(version);
        self.version = version.to_string();
        self
    }
}

/// Where a program started by [`TmuxClient::run_in_pane`] goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunPlacement {
    /// A new window in a session.
    NewWindow {
        /// The session.
        session: SessionId,
        /// Window name.
        name: Option<String>,
    },
    /// A new pane made by splitting an existing one.
    Split {
        /// The pane to split.
        target: PaneId,
        /// Direction of the split.
        direction: SplitDirection,
        /// Size of the new pane.
        size: Option<SplitSize>,
    },
}

/// A program to run as a pane's own process.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunSpec {
    /// Where the pane goes.
    pub placement: RunPlacement,
    /// Working directory.
    pub start_dir: PathBuf,
    /// The program (not the default shell).
    pub command: PaneCommand,
    /// Whether the new pane takes focus.
    pub focus: FocusPolicy,
}

/// How line breaks in text to type are treated.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LineBreaks {
    /// Refuse text containing a line break.
    #[default]
    Reject,
    /// Type each line and press Enter between lines.
    AsEnter,
}

/// Literal text to type into a pane.
///
/// Typing is not execution: whether anything runs depends on what the pane's
/// program does with the characters. Line breaks and the final Enter are
/// therefore explicit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendText {
    /// The characters to type, exactly.
    pub text: String,
    /// What to do with line breaks inside `text`.
    pub line_breaks: LineBreaks,
    /// Press Enter after the text.
    pub submit: bool,
}

/// Text captured from a pane.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapturedPane {
    /// The pane.
    pub pane: PaneId,
    /// The captured text. Without [`Capture::escapes`] it contains no control
    /// characters other than line breaks and tabs.
    pub text: String,
    /// The text was longer than the bound and was cut at the end.
    pub truncated: bool,
}

/// Where a pane is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// Its session.
    pub session: SessionInfo,
    /// Its window.
    pub window: WindowInfo,
    /// The pane.
    pub pane: PaneInfo,
}

/// How to attach to a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachMode {
    /// `attach-session`: the terminal becomes a tmux client.
    Attach,
    /// `switch-client`: the surrounding tmux client moves to the session.
    SwitchClient,
}

/// The command a caller runs to show a session to the user.
///
/// This module never takes over the terminal itself. The TUI decides when to
/// leave its screen and start this program (or prints it for the user).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachCommand {
    /// The tmux executable.
    pub program: PathBuf,
    /// Its complete argument vector.
    pub args: Vec<String>,
    /// Whether this attaches or switches.
    pub mode: AttachMode,
    /// The TUI is inside another tmux server, so attaching would nest tmux
    /// inside tmux. tmux refuses that unless `TMUX` is removed from the
    /// environment; opening a new terminal is usually what the user wants.
    pub nested: bool,
}

/// A typed tmux client for one server.
#[derive(Debug)]
pub struct TmuxClient<E> {
    exec: Arc<E>,
    config: Arc<ClientConfig>,
    separators: Arc<Separators>,
    cancel: CancellationToken,
}

impl<E> Clone for TmuxClient<E> {
    fn clone(&self) -> Self {
        Self {
            exec: Arc::clone(&self.exec),
            config: Arc::clone(&self.config),
            separators: Arc::clone(&self.separators),
            cancel: self.cancel.clone(),
        }
    }
}

impl<E: TmuxExec> TmuxClient<E> {
    /// A client that runs commands through `exec`.
    #[must_use]
    pub fn new(exec: Arc<E>, config: ClientConfig) -> Self {
        Self {
            exec,
            config: Arc::new(config),
            separators: Arc::new(Separators::random()),
            cancel: CancellationToken::new(),
        }
    }

    /// Uses fixed separators (reproducible argument vectors in tests).
    #[must_use]
    pub fn with_separators(mut self, separators: Separators) -> Self {
        self.separators = Arc::new(separators);
        self
    }

    /// A client whose commands are cancelled by `cancel`.
    #[must_use]
    pub fn with_cancellation(&self, cancel: CancellationToken) -> Self {
        let mut client = self.clone();
        client.cancel = cancel;
        client
    }

    /// The configuration.
    #[must_use]
    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// The server this client addresses.
    #[must_use]
    pub fn socket(&self) -> &SocketSelector {
        &self.config.socket
    }

    /// The separators used in format strings.
    #[must_use]
    pub fn separators(&self) -> &Separators {
        &self.separators
    }

    /// The invocation this client would run for `args`.
    #[must_use]
    pub fn invocation(&self, args: Vec<String>) -> TmuxInvocation {
        let mut invocation =
            TmuxInvocation::new(self.config.binary.clone(), self.config.socket.clone(), args);
        invocation.config_file.clone_from(&self.config.config_file);
        invocation.timeout = self.config.timeout;
        invocation.cancel = self.cancel.clone();
        invocation
    }

    async fn run(&self, args: Vec<String>) -> Result<TmuxOutput, TmuxError> {
        self.run_invocation(self.invocation(args)).await
    }

    async fn run_invocation(&self, invocation: TmuxInvocation) -> Result<TmuxOutput, TmuxError> {
        let operation = invocation.operation().to_owned();
        // Boxed so that the size of an executor's future (a process, its
        // pipes and buffers) does not propagate into every caller's future
        // and stack frame. One allocation per tmux process is negligible.
        let result = Box::pin(self.exec.run(invocation)).await;
        match &result {
            Ok(_) => tracing::trace!(operation, "tmux command succeeded"),
            Err(error) => tracing::debug!(operation, %error, "tmux command failed"),
        }
        result
    }

    /// The version of the tmux executable (`tmux -V`; no server is needed).
    ///
    /// # Errors
    /// Execution errors, or [`TmuxError::Parse`] for unexpected output.
    pub async fn version(&self) -> Result<TmuxVersion, TmuxError> {
        let output = self.run(command::version()).await?;
        TmuxVersion::parse(&output.stdout)
    }

    /// Everything in the server, read in one invocation.
    ///
    /// # Errors
    /// [`TmuxError::NoServer`] when the server is not running (a tmux server
    /// exits when its last session ends), execution and parse errors.
    pub async fn snapshot(&self) -> Result<ServerSnapshot, TmuxError> {
        let [sessions, windows, panes] = command::snapshot(&self.separators);
        let mut invocation = self.invocation(sessions);
        invocation.then = vec![windows, panes];
        let output = self.run_invocation(invocation).await?;
        if output.stdout_truncated {
            return Err(TmuxError::parse(
                "server snapshot",
                "the listing exceeded the output limit",
            ));
        }
        format::parse_snapshot(&output.stdout, &self.separators)
    }

    /// The snapshot, or `None` when no server is running.
    ///
    /// # Errors
    /// Every error other than [`TmuxError::NoServer`].
    pub async fn snapshot_if_running(&self) -> Result<Option<ServerSnapshot>, TmuxError> {
        match self.snapshot().await {
            Ok(snapshot) => Ok(Some(snapshot)),
            Err(TmuxError::NoServer { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Identity of the running server.
    ///
    /// # Errors
    /// [`TmuxError::NoServer`], execution and parse errors.
    pub async fn server_identity(&self) -> Result<ServerIdentity, TmuxError> {
        let output = self.run(command::list_sessions(&self.separators)).await?;
        format::parse_sessions(&output.stdout, &self.separators)?
            .1
            .ok_or_else(|| TmuxError::NoServer {
                detail: "the server has no sessions".to_owned(),
            })
    }

    /// All sessions of the server.
    ///
    /// # Errors
    /// [`TmuxError::NoServer`], execution and parse errors.
    pub async fn list_sessions(&self) -> Result<Vec<SessionInfo>, TmuxError> {
        let output = self.run(command::list_sessions(&self.separators)).await?;
        Ok(format::parse_sessions(&output.stdout, &self.separators)?.0)
    }

    /// The windows of one session, or of every session.
    ///
    /// # Errors
    /// [`TmuxError::SessionNotFound`], [`TmuxError::NoServer`], execution and
    /// parse errors.
    pub async fn list_windows(
        &self,
        session: Option<SessionId>,
    ) -> Result<Vec<WindowInfo>, TmuxError> {
        let output = self
            .run(command::list_windows(session, &self.separators))
            .await?;
        format::parse_windows(&output.stdout, &self.separators)
    }

    /// The panes in a scope.
    ///
    /// # Errors
    /// Not-found errors for the scope, [`TmuxError::NoServer`], execution and
    /// parse errors.
    pub async fn list_panes(&self, scope: PaneScope) -> Result<Vec<PaneInfo>, TmuxError> {
        let output = self
            .run(command::list_panes(scope, &self.separators))
            .await?;
        format::parse_panes(&output.stdout, &self.separators)
    }

    /// Where `pane` is. Used to find the TUI's own session and window from
    /// `$TMUX_PANE`.
    ///
    /// # Errors
    /// [`TmuxError::PaneNotFound`] when the pane is not in the server.
    pub async fn locate(&self, pane: PaneId) -> Result<Location, TmuxError> {
        let snapshot = self.snapshot().await?;
        let not_found = || TmuxError::PaneNotFound {
            target: pane.to_string(),
        };
        let pane_info = snapshot.pane(pane).ok_or_else(not_found)?.clone();
        let window = snapshot
            .window(pane_info.window)
            .ok_or_else(not_found)?
            .clone();
        let session = snapshot
            .session(pane_info.session)
            .ok_or_else(not_found)?
            .clone();
        Ok(Location {
            session,
            window,
            pane: pane_info,
        })
    }

    /// The state of one pane (including the exit status of a finished
    /// program, see [`TmuxClient::run_in_pane`]).
    ///
    /// # Errors
    /// [`TmuxError::PaneNotFound`].
    pub async fn pane_state(&self, pane: PaneId) -> Result<PaneInfo, TmuxError> {
        self.list_panes(PaneScope::All)
            .await?
            .into_iter()
            .find(|info| info.id == pane)
            .ok_or_else(|| TmuxError::PaneNotFound {
                target: pane.to_string(),
            })
    }

    async fn check_start_dir(dir: &Path) -> Result<(), TmuxError> {
        // tmux silently falls back to another directory when the requested
        // one does not exist; refuse instead of starting somewhere else.
        match tokio::fs::metadata(dir).await {
            Ok(metadata) if metadata.is_dir() => Ok(()),
            _ => Err(TmuxError::invalid(
                "start directory",
                "it does not exist or is not a directory",
            )),
        }
    }

    async fn create(&self, args: Vec<String>) -> Result<Created, TmuxError> {
        let output = self.run(args).await?;
        format::parse_created(&output.stdout, &self.separators)
    }

    /// Creates a detached session.
    ///
    /// # Errors
    /// [`TmuxError::DuplicateSession`], [`TmuxError::InvalidArgument`],
    /// execution and parse errors.
    pub async fn new_session(&self, spec: &NewSession) -> Result<Created, TmuxError> {
        let args = command::new_session(spec, &self.separators)?;
        Self::check_start_dir(&spec.start_dir).await?;
        self.create(args).await
    }

    /// Creates a window.
    ///
    /// # Errors
    /// [`TmuxError::SessionNotFound`], [`TmuxError::InvalidArgument`],
    /// execution and parse errors.
    pub async fn new_window(&self, spec: &NewWindow) -> Result<Created, TmuxError> {
        let args = command::new_window(spec, &self.separators)?;
        Self::check_start_dir(&spec.start_dir).await?;
        self.create(args).await
    }

    /// Creates a pane by splitting another.
    ///
    /// # Errors
    /// [`TmuxError::PaneNotFound`], [`TmuxError::InvalidArgument`], execution
    /// and parse errors.
    pub async fn split_pane(&self, spec: &SplitPane) -> Result<Created, TmuxError> {
        let args = command::split_window(spec, self.config.capabilities, &self.separators)?;
        Self::check_start_dir(&spec.start_dir).await?;
        self.create(args).await
    }

    /// Starts a program as the process of a new pane, so that its exit
    /// status can be read afterwards with [`TmuxClient::pane_state`]
    /// (`dead`, `dead_status`).
    ///
    /// Typing a command into a shell cannot do this reliably: keys sent to a
    /// pane whose shell has not finished starting are lost. Instead:
    ///
    /// 1. the pane is created running a constant placeholder
    ///    ([`PLACEHOLDER_PROGRAM`]);
    /// 2. `remain-on-exit` is switched on for that pane (for the window on
    ///    tmux older than 3.2, which is why a split needs 3.2);
    /// 3. `respawn-pane -k` replaces the placeholder with the program.
    ///
    /// The option is therefore in place before the program starts, however
    /// quickly it exits. If step 2 or 3 fails the placeholder pane, which
    /// this call created a moment earlier, is closed again.
    ///
    /// # Errors
    /// [`TmuxError::UnsupportedVersion`] for a split on tmux older than 3.2,
    /// [`TmuxError::InvalidArgument`], not-found, execution and parse errors.
    pub async fn run_in_pane(&self, spec: &RunSpec) -> Result<Created, TmuxError> {
        // Validate the real program before anything is created.
        let respawn_probe = command::respawn_pane(PaneId::new(0), &spec.start_dir, &spec.command)?;
        drop(respawn_probe);
        let placeholder = PaneCommand::program(PLACEHOLDER_PROGRAM);
        let pane_scoped = self.config.capabilities.pane_remain_on_exit;
        let created = match &spec.placement {
            RunPlacement::NewWindow { session, name } => {
                self.new_window(&NewWindow {
                    session: *session,
                    name: name.clone(),
                    start_dir: spec.start_dir.clone(),
                    command: placeholder,
                    focus: spec.focus,
                })
                .await?
            }
            RunPlacement::Split {
                target,
                direction,
                size,
            } => {
                if !pane_scoped {
                    return Err(TmuxError::UnsupportedVersion {
                        found: self.config.version.clone(),
                        required: "3.2".to_owned(),
                    });
                }
                self.split_pane(&SplitPane {
                    target: *target,
                    direction: *direction,
                    size: *size,
                    start_dir: spec.start_dir.clone(),
                    command: placeholder,
                    focus: spec.focus,
                })
                .await?
            }
        };

        let scope = if pane_scoped {
            OptionScope::Pane(created.pane)
        } else {
            OptionScope::Window(created.window)
        };
        let started = async {
            let remain = OptionName::new("remain-on-exit")?;
            self.set_option(scope, &remain, "on").await?;
            self.respawn_pane(created.pane, &spec.start_dir, &spec.command)
                .await
        }
        .await;
        if let Err(error) = started {
            // Roll back the pane this call created; it still runs only the
            // placeholder.
            if let Err(cleanup) = self.kill_pane(created.pane).await
                && !cleanup.is_gone()
            {
                tracing::warn!(pane = %created.pane, %cleanup, "could not remove a placeholder pane");
            }
            return Err(error);
        }
        Ok(created)
    }

    /// Captures text from a pane.
    ///
    /// # Errors
    /// [`TmuxError::PaneNotFound`], [`TmuxError::InvalidArgument`] and
    /// execution errors.
    pub async fn capture_pane(
        &self,
        pane: PaneId,
        capture: &Capture,
    ) -> Result<CapturedPane, TmuxError> {
        let mut invocation = self.invocation(command::capture_pane(pane, capture)?);
        invocation.max_stdout = capture.max_bytes.max(1);
        let output = self.run_invocation(invocation).await?;
        let text = if capture.escapes {
            output.stdout
        } else {
            output
                .stdout
                .chars()
                .map(|ch| {
                    if ch.is_control() && ch != '\n' && ch != '\t' {
                        '\u{fffd}'
                    } else {
                        ch
                    }
                })
                .collect()
        };
        Ok(CapturedPane {
            pane,
            text,
            truncated: output.stdout_truncated,
        })
    }

    /// The command that shows `session` to the user. Nothing is executed.
    ///
    /// Inside the same server this is `switch-client`; otherwise it is
    /// `attach-session`, flagged as nested when the TUI is inside a
    /// different tmux server.
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] for an invalid socket.
    pub fn attach_command(
        &self,
        session: SessionId,
        environment: &TmuxEnvironment,
    ) -> Result<AttachCommand, TmuxError> {
        let inside = environment.is_inside();
        let same_server = inside && self.config.socket.is_default();
        let (args, mode) = if same_server {
            (command::switch_client(session), AttachMode::SwitchClient)
        } else {
            (command::attach_session(session), AttachMode::Attach)
        };
        Ok(AttachCommand {
            program: self.config.binary.clone(),
            args: self.invocation(args).argv()?,
            mode,
            nested: inside && !same_server,
        })
    }

    /// Reads one option. `inherited` asks for the effective value; otherwise
    /// only a value set on the object itself is returned.
    ///
    /// # Errors
    /// Not-found and execution errors.
    pub async fn show_option(
        &self,
        scope: OptionScope,
        name: &OptionName,
        inherited: bool,
    ) -> Result<Option<String>, TmuxError> {
        match self.run(command::show_option(scope, name, inherited)).await {
            Ok(output) if output.stdout.is_empty() => Ok(None),
            Ok(output) => Ok(Some(
                output
                    .stdout
                    .strip_suffix('\n')
                    .unwrap_or(&output.stdout)
                    .to_owned(),
            )),
            // tmux reports an unset user option as an error.
            Err(TmuxError::CommandFailed { stderr, .. })
                if name.is_user_option()
                    && (stderr.starts_with("invalid option")
                        || stderr.starts_with("unknown option")) =>
            {
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    // ----- restricted: only the ownership layer may call these -----

    pub(super) async fn set_option(
        &self,
        scope: OptionScope,
        name: &OptionName,
        value: &str,
    ) -> Result<(), TmuxError> {
        self.run(command::set_option(scope, name, value)?)
            .await
            .map(drop)
    }

    /// Sets several options in one invocation, in order (tmux stops at the
    /// first failure).
    pub(super) async fn set_options(
        &self,
        items: &[(OptionScope, OptionName, String)],
    ) -> Result<(), TmuxError> {
        let mut commands = items
            .iter()
            .map(|(scope, name, value)| command::set_option(*scope, name, value))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter();
        let Some(first) = commands.next() else {
            return Ok(());
        };
        let mut invocation = self.invocation(first);
        invocation.then = commands.collect();
        self.run_invocation(invocation).await.map(drop)
    }

    pub(super) async fn unset_option(
        &self,
        scope: OptionScope,
        name: &OptionName,
    ) -> Result<(), TmuxError> {
        self.run(command::unset_option(scope, name)).await.map(drop)
    }

    pub(super) async fn rename_window(
        &self,
        window: WindowId,
        name: &str,
    ) -> Result<(), TmuxError> {
        self.run(command::rename_window(window, name)?)
            .await
            .map(drop)
    }

    pub(super) async fn select_window(&self, window: WindowId) -> Result<(), TmuxError> {
        self.run(command::select_window(window)).await.map(drop)
    }

    pub(super) async fn select_pane(&self, pane: PaneId) -> Result<(), TmuxError> {
        self.run(command::select_pane(pane)).await.map(drop)
    }

    pub(super) async fn select_layout(
        &self,
        window: WindowId,
        layout: LayoutPreset,
    ) -> Result<(), TmuxError> {
        self.run(command::select_layout(window, layout))
            .await
            .map(drop)
    }

    pub(super) async fn resize_pane(&self, pane: PaneId, resize: Resize) -> Result<(), TmuxError> {
        self.run(command::resize_pane(pane, resize)?)
            .await
            .map(drop)
    }

    /// Types literal text. With [`LineBreaks::AsEnter`] the lines and the
    /// Enter keys between them are sent in one invocation, in order.
    pub(super) async fn send_text(&self, pane: PaneId, send: &SendText) -> Result<(), TmuxError> {
        let enter = || command::send_named_keys(pane, &[Key::Enter]);
        let mut commands: Vec<Vec<String>> = Vec::new();
        let has_break = send.text.contains(['\n', '\r']);
        if has_break && send.line_breaks == LineBreaks::Reject {
            return Err(TmuxError::invalid(
                "text",
                "it contains a line break; choose how line breaks are sent",
            ));
        }
        let normalized = send.text.replace("\r\n", "\n").replace('\r', "\n");
        let mut lines = normalized.split('\n').peekable();
        while let Some(line) = lines.next() {
            if !line.is_empty() {
                commands.push(command::send_literal(pane, line)?);
            }
            if lines.peek().is_some() {
                commands.push(enter()?);
            }
        }
        if send.submit {
            commands.push(enter()?);
        }
        let mut commands = commands.into_iter();
        let Some(first) = commands.next() else {
            return Err(TmuxError::invalid("text", "there is nothing to send"));
        };
        let mut invocation = self.invocation(first);
        invocation.then = commands.collect();
        self.run_invocation(invocation).await.map(drop)
    }

    pub(super) async fn send_keys(&self, pane: PaneId, keys: &[Key]) -> Result<(), TmuxError> {
        self.run(command::send_named_keys(pane, keys)?)
            .await
            .map(drop)
    }

    /// Detaches every client of `session`; returns how many there were.
    pub(super) async fn detach_clients(&self, session: SessionId) -> Result<usize, TmuxError> {
        let listed = self.run(command::list_clients(session)).await?;
        let clients = listed
            .stdout
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();
        if clients == 0 {
            // `detach-client -s` fails with "no current client" when nothing
            // is attached; there is nothing to do.
            return Ok(0);
        }
        self.run(command::detach_clients(session)).await?;
        Ok(clients)
    }

    pub(super) async fn respawn_pane(
        &self,
        pane: PaneId,
        start_dir: &Path,
        program: &PaneCommand,
    ) -> Result<(), TmuxError> {
        let args = command::respawn_pane(pane, start_dir, program)?;
        Self::check_start_dir(start_dir).await?;
        self.run(args).await.map(drop)
    }

    pub(super) async fn kill_pane(&self, pane: PaneId) -> Result<(), TmuxError> {
        self.run(command::kill_pane(pane)).await.map(drop)
    }

    pub(super) async fn kill_window(&self, window: WindowId) -> Result<(), TmuxError> {
        self.run(command::kill_window(window)).await.map(drop)
    }

    pub(super) async fn kill_session(&self, session: SessionId) -> Result<(), TmuxError> {
        self.run(command::kill_session(session)).await.map(drop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tmux::fixtures::{FakeTmux, client_for};

    fn spec(session: SessionId) -> NewWindow {
        NewWindow {
            session,
            name: Some("shell".into()),
            start_dir: std::env::temp_dir(),
            command: PaneCommand::DefaultShell,
            focus: FocusPolicy::Preserve,
        }
    }

    async fn session(client: &TmuxClient<FakeTmux>, name: &str) -> Created {
        client
            .new_session(&NewSession {
                name: name.into(),
                window_name: None,
                start_dir: std::env::temp_dir(),
                size: Some((120, 40)),
                command: PaneCommand::DefaultShell,
            })
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn create_list_and_locate_through_the_fake() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        assert!(matches!(
            client.snapshot().await,
            Err(TmuxError::NoServer { .. })
        ));
        assert_eq!(client.snapshot_if_running().await.unwrap(), None);

        let first = session(&client, "main").await;
        let window = client.new_window(&spec(first.session)).await.unwrap();
        let pane = client
            .split_pane(&SplitPane {
                target: window.pane,
                direction: SplitDirection::Vertical,
                size: Some(SplitSize::Percent(30)),
                start_dir: std::env::temp_dir(),
                command: PaneCommand::DefaultShell,
                focus: FocusPolicy::Preserve,
            })
            .await
            .unwrap();
        assert_eq!(pane.window, window.window);

        let snapshot = client.snapshot().await.unwrap();
        assert_eq!(snapshot.sessions.len(), 1);
        assert_eq!(snapshot.windows.len(), 2);
        assert_eq!(snapshot.panes.len(), 3);
        assert_eq!(client.server_identity().await.unwrap(), snapshot.server);
        assert_eq!(client.list_sessions().await.unwrap()[0].name, "main");
        assert_eq!(
            client
                .list_windows(Some(first.session))
                .await
                .unwrap()
                .len(),
            2
        );
        assert_eq!(
            client
                .list_panes(PaneScope::Window(window.window))
                .await
                .unwrap()
                .len(),
            2
        );
        let location = client.locate(pane.pane).await.unwrap();
        assert_eq!(location.window.id, window.window);
        assert_eq!(location.session.id, first.session);
        assert!(matches!(
            client.locate(PaneId::new(99)).await,
            Err(TmuxError::PaneNotFound { .. })
        ));
        assert!(matches!(
            client.list_windows(Some(SessionId::new(9))).await,
            Err(TmuxError::SessionNotFound { .. })
        ));
        let duplicate = client
            .new_session(&NewSession {
                name: "main".into(),
                window_name: None,
                start_dir: std::env::temp_dir(),
                size: None,
                command: PaneCommand::DefaultShell,
            })
            .await;
        assert!(matches!(duplicate, Err(TmuxError::DuplicateSession { .. })));
    }

    #[tokio::test]
    async fn creation_never_steals_focus_unless_asked() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        let first = session(&client, "main").await;
        client.new_window(&spec(first.session)).await.unwrap();
        let last = fake.last_command();
        assert!(last.contains(&"-d".to_owned()), "{last:?}");
        let mut focused = spec(first.session);
        focused.focus = FocusPolicy::Switch;
        client.new_window(&focused).await.unwrap();
        assert!(!fake.last_command().contains(&"-d".to_owned()));
        // new-session is always detached.
        assert!(
            fake.commands()
                .iter()
                .any(|c| c.len() >= 2 && c[..2] == ["new-session", "-d"])
        );
    }

    #[tokio::test]
    async fn a_missing_start_directory_is_refused_before_tmux_runs() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        let first = session(&client, "main").await;
        let before = fake.commands().len();
        let mut bad = spec(first.session);
        bad.start_dir = PathBuf::from("/nonexistent/craft-test-dir");
        assert!(matches!(
            client.new_window(&bad).await,
            Err(TmuxError::InvalidArgument { .. })
        ));
        assert_eq!(fake.commands().len(), before, "nothing was executed");
    }

    #[tokio::test]
    async fn run_in_pane_sets_remain_on_exit_before_starting_the_program() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        let first = session(&client, "main").await;
        let run = RunSpec {
            placement: RunPlacement::NewWindow {
                session: first.session,
                name: Some("build".into()),
            },
            start_dir: std::env::temp_dir(),
            command: PaneCommand::program(["make", "test;"]),
            focus: FocusPolicy::Preserve,
        };
        let created = client.run_in_pane(&run).await.unwrap();
        let commands = fake.commands();
        let tail = &commands[commands.len() - 3..];
        assert_eq!(tail[0][0], "new-window");
        assert!(tail[0].ends_with(&["--".into(), "tail".into(), "-f".into(), "/dev/null".into()]));
        assert_eq!(
            tail[1],
            [
                "set-option",
                "-p",
                "-t",
                &created.pane.to_string(),
                "--",
                "remain-on-exit",
                "on"
            ]
        );
        assert_eq!(
            tail[2][..4],
            ["respawn-pane", "-k", "-t", &created.pane.to_string()]
        );
        assert!(tail[2].ends_with(&["--".into(), "make".into(), "test;".into()]));

        fake.exit_pane(created.pane, 7);
        let state = client.pane_state(created.pane).await.unwrap();
        assert!(state.dead);
        assert_eq!(state.dead_status, Some(7));
    }

    #[tokio::test]
    async fn run_in_pane_degrades_on_old_tmux_and_rolls_back_on_failure() {
        let fake = FakeTmux::new();
        let mut config = ClientConfig::new("tmux", SocketSelector::Named("craft-test".into()));
        config.capabilities.pane_remain_on_exit = false;
        config.version = "3.1c".into();
        let client =
            TmuxClient::new(fake.exec(), config).with_separators(Separators::with_nonce("t"));
        let first = session(&client, "main").await;

        // A split needs pane-scoped remain-on-exit.
        let split = RunSpec {
            placement: RunPlacement::Split {
                target: first.pane,
                direction: SplitDirection::Horizontal,
                size: None,
            },
            start_dir: std::env::temp_dir(),
            command: PaneCommand::program(["make", "test"]),
            focus: FocusPolicy::Preserve,
        };
        let panes_before = client.snapshot().await.unwrap().panes.len();
        assert_eq!(
            client.run_in_pane(&split).await,
            Err(TmuxError::UnsupportedVersion {
                found: "3.1c".into(),
                required: "3.2".into()
            })
        );
        assert_eq!(client.snapshot().await.unwrap().panes.len(), panes_before);

        // A new window uses the window scope instead.
        let window = RunSpec {
            placement: RunPlacement::NewWindow {
                session: first.session,
                name: None,
            },
            ..split.clone()
        };
        let created = client.run_in_pane(&window).await.unwrap();
        let window_scoped = [
            "set-option".to_owned(),
            "-w".to_owned(),
            "-t".to_owned(),
            created.window.to_string(),
        ];
        assert!(
            fake.commands()
                .iter()
                .any(|c| c.starts_with(&window_scoped))
        );

        // The default shell is not a program.
        let shell = RunSpec {
            command: PaneCommand::DefaultShell,
            ..window.clone()
        };
        assert!(matches!(
            client.run_in_pane(&shell).await,
            Err(TmuxError::InvalidArgument { .. })
        ));

        // A failing respawn removes the placeholder pane again.
        let panes_before = client.snapshot().await.unwrap().panes.len();
        fake.fail_next("respawn-pane", "create pane failed: pane too small");
        assert!(matches!(
            client.run_in_pane(&window).await,
            Err(TmuxError::CommandFailed { .. })
        ));
        assert_eq!(client.snapshot().await.unwrap().panes.len(), panes_before);
    }

    #[tokio::test]
    async fn capture_is_sanitised_and_bounded() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        let first = session(&client, "main").await;
        fake.set_screen(first.pane, "ok\n\u{1b}[31mred\u{7}\ttab\n");
        let plain = client
            .capture_pane(first.pane, &Capture::default())
            .await
            .unwrap();
        assert_eq!(plain.text, "ok\n\u{fffd}[31mred\u{fffd}\ttab\n");
        assert!(!plain.truncated);
        let raw = client
            .capture_pane(
                first.pane,
                &Capture {
                    escapes: true,
                    ..Capture::default()
                },
            )
            .await
            .unwrap();
        assert!(raw.text.contains('\u{1b}'));
        let small = client
            .capture_pane(
                first.pane,
                &Capture {
                    max_bytes: 4,
                    ..Capture::default()
                },
            )
            .await
            .unwrap();
        assert!(small.truncated);
        assert_eq!(small.text, "ok\n\u{fffd}");
        assert!(matches!(
            client
                .capture_pane(PaneId::new(42), &Capture::default())
                .await,
            Err(TmuxError::PaneNotFound { .. })
        ));
    }

    #[tokio::test]
    async fn sending_text_keeps_literal_text_and_enter_apart() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        let first = session(&client, "main").await;
        let pane = first.pane.to_string();

        let send = SendText {
            text: "echo Enter C-c;".into(),
            line_breaks: LineBreaks::Reject,
            submit: true,
        };
        client.send_text(first.pane, &send).await.unwrap();
        let commands = fake.commands();
        let tail = &commands[commands.len() - 2..];
        assert_eq!(
            tail[0],
            ["send-keys", "-t", &pane, "-l", "--", "echo Enter C-c;"]
        );
        assert_eq!(tail[1], ["send-keys", "-t", &pane, "--", "Enter"]);
        assert_eq!(fake.typed(first.pane), "echo Enter C-c;<Enter>");

        // Line breaks are refused unless the caller decides.
        let multi = SendText {
            text: "one\r\ntwo\n\nfour".into(),
            line_breaks: LineBreaks::Reject,
            submit: false,
        };
        assert!(matches!(
            client.send_text(first.pane, &multi).await,
            Err(TmuxError::InvalidArgument { .. })
        ));
        fake.clear_typed(first.pane);
        let multi = SendText {
            line_breaks: LineBreaks::AsEnter,
            ..multi
        };
        client.send_text(first.pane, &multi).await.unwrap();
        assert_eq!(fake.typed(first.pane), "one<Enter>two<Enter><Enter>four");

        let empty = SendText {
            text: String::new(),
            line_breaks: LineBreaks::Reject,
            submit: false,
        };
        assert!(client.send_text(first.pane, &empty).await.is_err());

        client
            .send_keys(first.pane, &[Key::Ctrl('c')])
            .await
            .unwrap();
        assert!(fake.typed(first.pane).ends_with("<C-c>"));
    }

    #[tokio::test]
    async fn attach_command_is_data_not_an_action() {
        let fake = FakeTmux::new();
        let managed = client_for(&fake);
        let before = fake.commands().len();
        let standalone = TmuxEnvironment::from_env(&crate::tmux::detect::MapEnv::default());
        let attach = managed
            .attach_command(SessionId::new(2), &standalone)
            .unwrap();
        assert_eq!(attach.mode, AttachMode::Attach);
        assert!(!attach.nested);
        assert_eq!(
            attach.args,
            ["-u", "-L", "craft-test", "attach-session", "-t", "$2"]
        );
        let inside = TmuxEnvironment::from_env(&crate::tmux::detect::MapEnv::new([(
            "TMUX",
            "/tmp/tmux-1/default,5,0",
        )]));
        assert!(
            managed
                .attach_command(SessionId::new(2), &inside)
                .unwrap()
                .nested
        );

        let user = TmuxClient::new(
            fake.exec(),
            ClientConfig::new("tmux", SocketSelector::Default),
        );
        let switch = user.attach_command(SessionId::new(2), &inside).unwrap();
        assert_eq!(switch.mode, AttachMode::SwitchClient);
        assert_eq!(switch.args, ["-u", "switch-client", "-t", "$2"]);
        assert!(!switch.nested);
        assert_eq!(fake.commands().len(), before, "nothing was executed");
    }

    #[tokio::test]
    async fn options_distinguish_unset_from_empty() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        let first = session(&client, "main").await;
        let scope = OptionScope::Session(first.session);
        let status = OptionName::new("status-left").unwrap();
        assert_eq!(
            client.show_option(scope, &status, false).await.unwrap(),
            None
        );
        assert_eq!(
            client.show_option(scope, &status, true).await.unwrap(),
            Some("[#{session_name}] ".to_owned())
        );
        client.set_option(scope, &status, "").await.unwrap();
        assert_eq!(
            client.show_option(scope, &status, false).await.unwrap(),
            Some(String::new())
        );
        client.unset_option(scope, &status).await.unwrap();
        assert_eq!(
            client.show_option(scope, &status, false).await.unwrap(),
            None
        );
        let user = OptionName::new("@craft-nothing").unwrap();
        assert_eq!(client.show_option(scope, &user, false).await.unwrap(), None);
    }

    #[tokio::test(start_paused = true)]
    async fn slow_commands_time_out_and_can_be_cancelled() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        session(&client, "main").await;

        fake.hang_on("list-sessions");
        let started = tokio::time::Instant::now();
        let error = client.list_sessions().await.unwrap_err();
        assert_eq!(
            error,
            TmuxError::Timeout {
                operation: "list-sessions".into(),
                after: client.config().timeout
            }
        );
        assert_eq!(started.elapsed(), client.config().timeout);

        let cancel = CancellationToken::new();
        let cancellable = client.with_cancellation(cancel.clone());
        let pending = tokio::spawn(async move { cancellable.list_sessions().await });
        tokio::time::sleep(Duration::from_millis(10)).await;
        cancel.cancel();
        assert_eq!(
            pending.await.unwrap(),
            Err(TmuxError::Cancelled {
                operation: "list-sessions".into()
            })
        );
    }

    #[tokio::test]
    async fn garbage_output_is_a_parse_error_not_a_guess() {
        let fake = FakeTmux::new();
        let client = client_for(&fake);
        session(&client, "main").await;
        for garbage in ["", "%1\n", "$0 @0 %0\n", "\u{0}\u{1}\u{2}", "C~Ft~$0~Rt~\n"] {
            fake.reply_next("new-window", garbage);
            let result = client.new_window(&spec(SessionId::new(0))).await;
            assert!(
                matches!(result, Err(TmuxError::Parse { .. })),
                "{garbage:?}: {result:?}"
            );
        }
        fake.reply_next("list-sessions", "not a listing\n");
        assert!(matches!(
            client.snapshot().await,
            Err(TmuxError::Parse { .. })
        ));
        fake.reply_next("-V", "tmux: unknown option -- V\n");
        assert!(matches!(
            client.version().await,
            Err(TmuxError::Parse { .. })
        ));
        assert_eq!(client.version().await.unwrap().to_string(), "3.6");
    }
}
