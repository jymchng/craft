//! The facade the TUI uses.
//!
//! [`TmuxService`] is a cheap-to-clone handle. It owns:
//!
//! * the detection result (cached; [`TmuxService::redetect`] refreshes it);
//! * the shared registry and the two guards: one for the server the TUI is
//!   in (the **user's**), one for the managed socket;
//! * a **bounded** set of background tasks under one cancellation token
//!   ([`TmuxService::spawn`], [`TmuxService::shutdown`]).
//!
//! Every method is asynchronous and returns typed data for an overlay to
//! render; nothing here draws, blocks the render loop or writes to the
//! terminal. There is no background polling: state is read when the user
//! asks ([`TmuxService::status`], [`TmuxService::refresh`]).
//!
//! # Wiring (for the integrator)
//!
//! The `/tmux` slash command is described by [`command_specs`] and parsed by
//! [`parse_command`] into a [`TmuxCommand`]. The dispatcher turns that into
//! an effect; the effect handler calls [`TmuxService::spawn`], which runs
//! [`TmuxService::execute`] on the service's task set and delivers a
//! [`TmuxOutcome`] on a bounded channel; the event loop feeds the outcome
//! back as an event that updates the overlay. A destructive command first
//! comes back as [`TmuxReply::NeedsConfirmation`]; when the user confirms,
//! the same command is executed again with
//! [`ConfirmationRequest::confirm`]. See `docs/tui/tmux.md`.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::sync::{Mutex, Semaphore, mpsc};
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use super::client::{AttachCommand, CapturedPane, ClientConfig, LineBreaks, SendText, TmuxClient};
use super::command::{
    Capture, CaptureRange, FocusPolicy, Key, PaneCommand, SplitDirection, SplitPane,
};
use super::config::{ConfigOptIn, ConfigPlan, ConfigReport, ManagedConfig};
use super::detect::{
    Availability, Detection, EnvSource, TmuxCapabilities, TmuxEnvironment, detect,
};
use super::error::TmuxError;
use super::exec::{DEFAULT_TIMEOUT, SocketSelector, TmuxExec};
use super::ids::{ObjectId, PaneId, SessionId, WindowId, WorkspaceId, brief};
use super::ownership::{
    Authority, CleanupReport, ConfirmScope, Confirmation, ExplicitRequest, LeftAlone,
    OperatingMode, Reconciliation, SharedRegistry, TmuxGuard,
};
use super::registry::Registry;
use super::workspace::{
    ManagedWorkspace, RunIn, SessionView, WindowKind, WorkspaceConfig, managed_socket_name, views,
};

/// Settings of the tmux integration. The host maps its configuration into
/// this; the module reads no configuration files and chooses no directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxServiceConfig {
    /// The tmux executable; `None` looks up `tmux` on `PATH`.
    pub binary: Option<PathBuf>,
    /// Where the registry of Craft-created objects is stored (absolute).
    pub registry_path: PathBuf,
    /// The managed workspace. `Some` **is** the user's opt-in to managed
    /// mode; `None` means Craft never creates a tmux session.
    pub managed: Option<WorkspaceConfig>,
    /// Socket of the managed server; `None` uses the dedicated socket
    /// `craft-<workspace hash>`.
    pub managed_socket: Option<SocketSelector>,
    /// `-f` file for the managed server; `None` lets tmux load the user's
    /// own `tmux.conf` there (read by tmux, never written by Craft).
    pub managed_config_file: Option<PathBuf>,
    /// Time limit of one tmux command.
    pub timeout: Duration,
    /// How many tmux operations may run at once.
    pub max_concurrent: usize,
    /// How many spawned operations may be waiting or running before new
    /// ones are refused.
    pub max_pending: usize,
}

impl TmuxServiceConfig {
    /// Settings with managed mode off.
    #[must_use]
    pub fn new(registry_path: impl Into<PathBuf>) -> Self {
        Self {
            binary: None,
            registry_path: registry_path.into(),
            managed: None,
            managed_socket: None,
            managed_config_file: None,
            timeout: DEFAULT_TIMEOUT,
            max_concurrent: 4,
            max_pending: 32,
        }
    }

    /// Enables the managed workspace.
    #[must_use]
    pub fn with_managed(mut self, workspace: WorkspaceConfig) -> Self {
        self.managed = Some(workspace);
        self
    }
}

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

/// Where the TUI itself is, when it runs inside tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CurrentLocation {
    /// The user's session.
    pub session: SessionId,
    /// Its name.
    pub session_name: String,
    /// The TUI's window.
    pub window: WindowId,
    /// Its name.
    pub window_name: String,
    /// The TUI's pane.
    pub pane: PaneId,
}

/// State of the managed session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagedState {
    /// It does not exist (never created, torn down, or vanished).
    NotRunning,
    /// It exists.
    Running {
        /// The tmux session.
        session: SessionId,
        /// Number of windows.
        windows: usize,
        /// Number of panes.
        panes: usize,
        /// Windows and panes in it that Craft did not create.
        foreign: usize,
        /// Attached clients.
        attached: u32,
    },
    /// It could not be inspected.
    Unknown(String),
}

/// Summary of the managed workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedSummary {
    /// The Craft workspace.
    pub workspace: WorkspaceId,
    /// The managed socket, in words.
    pub socket: String,
    /// The managed session's name.
    pub session_name: String,
    /// Its state.
    pub state: ManagedState,
}

/// Everything a `/tmux status` view shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxStatus {
    /// Whether tmux can be used, and if not, why.
    pub availability: Availability,
    /// The executable.
    pub binary: PathBuf,
    /// Detected version.
    pub version: Option<String>,
    /// Version-dependent features.
    pub capabilities: TmuxCapabilities,
    /// The operating mode.
    pub mode: OperatingMode,
    /// Whether the TUI is inside tmux.
    pub environment: TmuxEnvironment,
    /// Where the TUI is, when inside tmux and the server answered.
    pub location: Option<CurrentLocation>,
    /// The managed workspace, when managed mode is on.
    pub managed: Option<ManagedSummary>,
    /// Non-fatal remarks (an unreadable registry, a failed lookup).
    pub notes: Vec<String>,
}

/// A change noticed by [`TmuxService::refresh`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxEvent {
    /// tmux became available or unavailable.
    AvailabilityChanged(Availability),
    /// The managed session exists now.
    ManagedSessionAppeared(SessionId),
    /// The managed session is gone (killed by the user, server exited).
    ManagedSessionLost,
    /// A window appeared in the managed session.
    WindowOpened {
        /// The window.
        window: WindowId,
        /// Its name.
        name: String,
    },
    /// A window of the managed session closed.
    WindowClosed(WindowId),
    /// A pane appeared in the managed session.
    PaneOpened {
        /// The pane.
        pane: PaneId,
        /// Its window.
        window: WindowId,
    },
    /// A pane of the managed session closed.
    PaneClosed(PaneId),
    /// The program of a pane exited (the pane was kept).
    PaneExited {
        /// The pane.
        pane: PaneId,
        /// Exit status.
        status: Option<i32>,
        /// Terminating signal.
        signal: Option<i32>,
    },
    /// Registry records were dropped because their objects or server are
    /// gone.
    RecordsDropped(Reconciliation),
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
    /// [`Confirmation`].
    #[must_use]
    pub const fn is_destructive(&self) -> bool {
        matches!(self, Self::Close { .. })
    }
}

/// What a destructive command would do, to show in a confirmation dialog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfirmationRequest {
    /// What is being confirmed.
    pub scope: ConfirmScope,
    /// One sentence for the dialog.
    pub summary: String,
    /// Objects that would be closed.
    pub will_close: Vec<ObjectId>,
    /// Objects that would be left alone, with reasons.
    pub will_leave: Vec<LeftAlone>,
}

impl ConfirmationRequest {
    /// The user confirmed this request. Call only from the affirmative
    /// branch of the dialog.
    #[must_use]
    pub fn confirm(&self) -> Confirmation {
        Confirmation::by_user(self.scope.clone())
    }
}

/// The result of a command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxReply {
    /// Status.
    Status(Box<TmuxStatus>),
    /// A listing.
    Tree(Vec<SessionView>),
    /// Something was opened (or already existed).
    Opened {
        /// Its session.
        session: SessionId,
        /// Its window.
        window: WindowId,
        /// Its pane.
        pane: PaneId,
    },
    /// The command the user (or the TUI, on their request) runs to attach.
    Attach(AttachCommand),
    /// Text or keys were sent.
    Sent(PaneId),
    /// Captured text.
    Captured(CapturedPane),
    /// Nothing was changed: the user has to confirm first.
    NeedsConfirmation(ConfirmationRequest),
    /// The result of closing.
    Closed(CleanupReport),
    /// The configuration plan.
    ConfigPlan(ConfigPlan),
    /// The result of applying or reverting the configuration.
    ConfigChanged(ConfigReport),
}

/// A finished background command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxOutcome {
    /// The caller's correlation number.
    pub id: u64,
    /// The result.
    pub result: Result<TmuxReply, TmuxError>,
}

/// Result of [`TmuxService::shutdown`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShutdownSummary {
    /// Tasks that ended within the deadline.
    pub finished: usize,
    /// Tasks that had to be aborted.
    pub aborted: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct Observed {
    session: Option<SessionId>,
    windows: Vec<(WindowId, String)>,
    panes: Vec<(PaneId, WindowId, bool)>,
}

#[derive(Debug, Default)]
struct State {
    detection: Option<Detection>,
    registry: Option<SharedRegistry>,
    observed: Option<Observed>,
}

#[derive(Debug)]
struct Inner<E> {
    exec: Arc<E>,
    config: TmuxServiceConfig,
    env: Box<dyn EnvSource>,
    cancel: CancellationToken,
    permits: Semaphore,
    pending: AtomicUsize,
    tasks: std::sync::Mutex<JoinSet<()>>,
    state: Mutex<State>,
}

/// The tmux integration, as the TUI sees it.
#[derive(Debug)]
pub struct TmuxService<E> {
    inner: Arc<Inner<E>>,
}

impl<E> Clone for TmuxService<E> {
    fn clone(&self) -> Self {
        Self {
            inner: Arc::clone(&self.inner),
        }
    }
}

struct PendingGuard<'a>(&'a AtomicUsize);

impl Drop for PendingGuard<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl<E: TmuxExec> TmuxService<E> {
    /// A service that runs tmux through `exec` and reads the environment
    /// from `env`. Nothing is started and tmux is not contacted yet.
    #[must_use]
    pub fn new(exec: E, config: TmuxServiceConfig, env: impl EnvSource + 'static) -> Self {
        let permits = config.max_concurrent.max(1);
        Self {
            inner: Arc::new(Inner {
                exec: Arc::new(exec),
                config,
                env: Box::new(env),
                cancel: CancellationToken::new(),
                permits: Semaphore::new(permits),
                pending: AtomicUsize::new(0),
                tasks: std::sync::Mutex::new(JoinSet::new()),
                state: Mutex::new(State::default()),
            }),
        }
    }

    /// The settings.
    #[must_use]
    pub fn config(&self) -> &TmuxServiceConfig {
        &self.inner.config
    }

    /// The detection result (cached after the first call).
    pub async fn detection(&self) -> Detection {
        let mut state = self.inner.state.lock().await;
        if let Some(detection) = &state.detection {
            return detection.clone();
        }
        let detection = self.detect_now().await;
        state.detection = Some(detection.clone());
        detection
    }

    async fn detect_now(&self) -> Detection {
        detect(
            self.inner.exec.as_ref(),
            self.inner.config.binary.as_deref(),
            self.inner.env.as_ref(),
            self.inner.config.timeout,
            &self.inner.cancel,
        )
        .await
    }

    /// Detects tmux again (the user installed or upgraded it).
    pub async fn redetect(&self) -> Detection {
        let detection = self.detect_now().await;
        self.inner.state.lock().await.detection = Some(detection.clone());
        detection
    }

    /// The operating mode.
    pub async fn mode(&self) -> OperatingMode {
        let detection = self.detection().await;
        OperatingMode::determine(
            detection.availability.is_available(),
            &detection.environment,
            self.inner.config.managed.is_some(),
        )
    }

    async fn available(&self) -> Result<Detection, TmuxError> {
        let detection = self.detection().await;
        match detection.availability.as_error() {
            Some(error) => Err(error),
            None => Ok(detection),
        }
    }

    async fn registry(&self) -> Result<SharedRegistry, TmuxError> {
        let mut state = self.inner.state.lock().await;
        if let Some(registry) = &state.registry {
            return Ok(Arc::clone(registry));
        }
        let registry = Arc::new(Mutex::new(
            Registry::load(self.inner.config.registry_path.clone()).await?,
        ));
        state.registry = Some(Arc::clone(&registry));
        Ok(registry)
    }

    fn client(&self, detection: &Detection, socket: SocketSelector) -> TmuxClient<E> {
        let mut config = ClientConfig::new(detection.binary.clone(), socket);
        config.timeout = self.inner.config.timeout;
        config.capabilities = detection.capabilities;
        if let Some(version) = &detection.version {
            config.version = version.to_string();
        }
        if !config.socket.is_default() {
            config
                .config_file
                .clone_from(&self.inner.config.managed_config_file);
        }
        TmuxClient::new(Arc::clone(&self.inner.exec), config)
            .with_cancellation(self.inner.cancel.clone())
    }

    fn managed_socket(&self, workspace: &WorkspaceConfig) -> SocketSelector {
        self.inner
            .config
            .managed_socket
            .clone()
            .unwrap_or_else(|| SocketSelector::Named(managed_socket_name(&workspace.id)))
    }

    /// The managed workspace.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when managed mode is off, and the errors of
    /// detection and of loading the registry.
    pub async fn workspace(&self) -> Result<ManagedWorkspace<E>, TmuxError> {
        let detection = self.available().await?;
        let Some(workspace) = &self.inner.config.managed else {
            return Err(TmuxError::refused(
                "the managed tmux workspace is not enabled; enable it in the configuration first",
            ));
        };
        let client = self.client(&detection, self.managed_socket(workspace));
        let guard = TmuxGuard::new(client, self.registry().await?);
        Ok(ManagedWorkspace::new(guard, workspace.clone()))
    }

    /// The guard for the server the TUI is running in.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when the TUI is not inside tmux.
    pub async fn current_guard(&self) -> Result<TmuxGuard<E>, TmuxError> {
        let detection = self.available().await?;
        if !detection.environment.is_inside() {
            return Err(TmuxError::refused("Craft is not running inside tmux"));
        }
        let client = self.client(&detection, SocketSelector::Default);
        Ok(TmuxGuard::new(client, self.registry().await?))
    }

    async fn guard_for(&self, scope: ServerScope) -> Result<TmuxGuard<E>, TmuxError> {
        match scope {
            ServerScope::Managed => Ok(self.workspace().await?.guard().clone()),
            ServerScope::Current => self.current_guard().await,
            ServerScope::Auto => {
                if self.inner.config.managed.is_some() {
                    Ok(self.workspace().await?.guard().clone())
                } else {
                    self.current_guard().await
                }
            }
        }
    }

    fn is_managed_scope(&self, scope: ServerScope) -> bool {
        match scope {
            ServerScope::Managed => true,
            ServerScope::Current => false,
            ServerScope::Auto => self.inner.config.managed.is_some(),
        }
    }

    /// Availability, version, mode, location and the managed workspace.
    /// Never fails: problems become [`TmuxStatus::notes`].
    pub async fn status(&self) -> TmuxStatus {
        let detection = self.detection().await;
        let mode = OperatingMode::determine(
            detection.availability.is_available(),
            &detection.environment,
            self.inner.config.managed.is_some(),
        );
        let mut status = TmuxStatus {
            availability: detection.availability.clone(),
            binary: detection.binary.clone(),
            version: detection.version.as_ref().map(ToString::to_string),
            capabilities: detection.capabilities,
            mode,
            environment: detection.environment.clone(),
            location: None,
            managed: None,
            notes: Vec::new(),
        };
        if !detection.availability.is_available() {
            status.notes.push(detection.availability.describe());
            return status;
        }
        if let TmuxEnvironment::InsideTmux {
            pane_id: Some(pane),
            ..
        } = &detection.environment
        {
            let client = self.client(&detection, SocketSelector::Default);
            match client.locate(*pane).await {
                Ok(location) => {
                    status.location = Some(CurrentLocation {
                        session: location.session.id,
                        session_name: location.session.name,
                        window: location.window.id,
                        window_name: location.window.name,
                        pane: location.pane.id,
                    });
                    if let TmuxEnvironment::InsideTmux { window_id, .. } = &mut status.environment {
                        *window_id = Some(location.window.id);
                    }
                }
                Err(error) => status
                    .notes
                    .push(format!("could not locate Craft's own pane: {error}")),
            }
        }
        if let Some(workspace) = &self.inner.config.managed {
            let state = match self.workspace().await {
                Ok(managed) => match managed.summary().await {
                    Ok(Some(view)) => ManagedState::Running {
                        session: view.info.id,
                        windows: view.windows.len(),
                        panes: view.windows.iter().map(|w| w.panes.len()).sum(),
                        foreign: view.foreign_objects(),
                        attached: view.info.attached,
                    },
                    Ok(None) => ManagedState::NotRunning,
                    Err(error) => ManagedState::Unknown(error.to_string()),
                },
                Err(error) => ManagedState::Unknown(error.to_string()),
            };
            if let ManagedState::Unknown(reason) = &state {
                status.notes.push(format!("managed workspace: {reason}"));
            }
            status.managed = Some(ManagedSummary {
                workspace: workspace.id.clone(),
                socket: self.managed_socket(workspace).to_string(),
                session_name: workspace.session_name.clone(),
                state,
            });
        }
        status
    }

    /// Re-reads the managed session and reports what changed since the last
    /// call. The first call establishes the baseline. This is the only way
    /// state is refreshed: nothing polls in the background.
    ///
    /// # Errors
    /// Execution, parse and registry errors. Missing tmux and a missing
    /// managed session are not errors.
    pub async fn refresh(&self) -> Result<Vec<TmuxEvent>, TmuxError> {
        let mut events = Vec::new();
        let before = self.inner.state.lock().await.detection.clone();
        let detection = self.redetect().await;
        if let Some(before) = before
            && before.availability != detection.availability
        {
            events.push(TmuxEvent::AvailabilityChanged(
                detection.availability.clone(),
            ));
        }
        if !detection.availability.is_available() || self.inner.config.managed.is_none() {
            return Ok(events);
        }
        let workspace = self.workspace().await?;
        let reconciliation = workspace.guard().reconcile().await?;
        if reconciliation.lost_anything() {
            events.push(TmuxEvent::RecordsDropped(reconciliation));
        }
        let view = workspace.summary().await?;
        let exits: Vec<(PaneId, Option<i32>, Option<i32>)> = view
            .iter()
            .flat_map(|view| &view.windows)
            .flat_map(|window| &window.panes)
            .filter(|pane| pane.info.dead)
            .map(|pane| (pane.info.id, pane.info.dead_status, pane.info.dead_signal))
            .collect();
        let now = match &view {
            None => Observed::default(),
            Some(view) => Observed {
                session: Some(view.info.id),
                windows: view
                    .windows
                    .iter()
                    .map(|w| (w.info.id, w.info.name.clone()))
                    .collect(),
                panes: view
                    .windows
                    .iter()
                    .flat_map(|w| w.panes.iter().map(|p| (p.info.id, w.info.id, p.info.dead)))
                    .collect(),
            },
        };
        let mut state = self.inner.state.lock().await;
        if let Some(previous) = &state.observed {
            match (previous.session, now.session) {
                (None, Some(session)) => events.push(TmuxEvent::ManagedSessionAppeared(session)),
                (Some(_), None) => events.push(TmuxEvent::ManagedSessionLost),
                (Some(old), Some(new)) if old != new => {
                    events.push(TmuxEvent::ManagedSessionLost);
                    events.push(TmuxEvent::ManagedSessionAppeared(new));
                }
                _ => {}
            }
            if previous.session == now.session {
                for (window, name) in &now.windows {
                    if !previous.windows.iter().any(|(id, _)| id == window) {
                        events.push(TmuxEvent::WindowOpened {
                            window: *window,
                            name: name.clone(),
                        });
                    }
                }
                for (window, _) in &previous.windows {
                    if !now.windows.iter().any(|(id, _)| id == window) {
                        events.push(TmuxEvent::WindowClosed(*window));
                    }
                }
                for (pane, window, dead) in &now.panes {
                    let seen = previous.panes.iter().find(|(id, _, _)| id == pane);
                    if seen.is_none() {
                        events.push(TmuxEvent::PaneOpened {
                            pane: *pane,
                            window: *window,
                        });
                    }
                    // A program that finished before this refresh first saw
                    // its pane is reported as opened and exited.
                    let was_dead = seen.is_some_and(|(_, _, was_dead)| *was_dead);
                    if *dead && !was_dead {
                        let (status, signal) = exits
                            .iter()
                            .find(|(id, _, _)| id == pane)
                            .map_or((None, None), |(_, status, signal)| (*status, *signal));
                        events.push(TmuxEvent::PaneExited {
                            pane: *pane,
                            status,
                            signal,
                        });
                    }
                }
                for (pane, _, _) in &previous.panes {
                    if !now.panes.iter().any(|(id, _, _)| id == pane) {
                        events.push(TmuxEvent::PaneClosed(*pane));
                    }
                }
            }
        }
        state.observed = Some(now);
        Ok(events)
    }

    /// Executes a command and returns data to render.
    ///
    /// A destructive command without `confirmation` changes nothing and
    /// returns [`TmuxReply::NeedsConfirmation`]; pass
    /// [`ConfirmationRequest::confirm`] to carry it out.
    ///
    /// # Errors
    /// Typed [`TmuxError`]s: tmux missing or unsupported, refusals, and
    /// execution failures.
    pub async fn execute(
        &self,
        command: TmuxCommand,
        confirmation: Option<Confirmation>,
    ) -> Result<TmuxReply, TmuxError> {
        let _permit = self
            .inner
            .permits
            .acquire()
            .await
            .map_err(|_| TmuxError::Cancelled {
                operation: "tmux".to_owned(),
            })?;
        if self.inner.cancel.is_cancelled() {
            return Err(TmuxError::Cancelled {
                operation: "tmux".to_owned(),
            });
        }
        match command {
            TmuxCommand::Status => Ok(TmuxReply::Status(Box::new(self.status().await))),
            TmuxCommand::Sessions(scope) => {
                let guard = self.guard_for(scope).await?;
                let tree = match guard.survey_if_running().await? {
                    Some(survey) => views(&survey),
                    None => Vec::new(),
                };
                Ok(TmuxReply::Tree(tree))
            }
            TmuxCommand::Windows(scope, session) => {
                let guard = self.guard_for(scope).await?;
                let Some(survey) = guard.survey_if_running().await? else {
                    return Ok(TmuxReply::Tree(Vec::new()));
                };
                if let Some(session) = session
                    && survey.snapshot.session(session).is_none()
                {
                    return Err(TmuxError::SessionNotFound {
                        target: session.to_string(),
                    });
                }
                let mut tree = views(&survey);
                if let Some(session) = session {
                    tree.retain(|view| view.info.id == session);
                }
                Ok(TmuxReply::Tree(tree))
            }
            TmuxCommand::Panes(scope, window) => {
                let guard = self.guard_for(scope).await?;
                let Some(survey) = guard.survey_if_running().await? else {
                    return Ok(TmuxReply::Tree(Vec::new()));
                };
                if let Some(window) = window
                    && survey.snapshot.window(window).is_none()
                {
                    return Err(TmuxError::WindowNotFound {
                        target: window.to_string(),
                    });
                }
                let mut tree = views(&survey);
                if let Some(window) = window {
                    for view in &mut tree {
                        view.windows.retain(|w| w.info.id == window);
                    }
                    tree.retain(|view| !view.windows.is_empty());
                }
                Ok(TmuxReply::Tree(tree))
            }
            TmuxCommand::New(kind) => {
                let created = self.workspace().await?.open_window(&kind).await?;
                Ok(TmuxReply::Opened {
                    session: created.session,
                    window: created.window,
                    pane: created.pane,
                })
            }
            TmuxCommand::Attach => {
                let workspace = self.workspace().await?;
                let Some(session) = workspace.find().await? else {
                    return Err(TmuxError::refused(
                        "the managed tmux session does not exist yet; create it with `/tmux new`",
                    ));
                };
                let environment = self.detection().await.environment;
                workspace
                    .guard()
                    .client()
                    .attach_command(session, &environment)
                    .map(TmuxReply::Attach)
            }
            TmuxCommand::Split {
                scope,
                target,
                direction,
                command,
            } => self.split(scope, target, direction, command).await,
            TmuxCommand::Run { command, name } => {
                let created = self
                    .workspace()
                    .await?
                    .run(command, RunIn::NewWindow { name })
                    .await?;
                Ok(TmuxReply::Opened {
                    session: created.session,
                    window: created.window,
                    pane: created.pane,
                })
            }
            TmuxCommand::Send { scope, pane, input } => {
                // The user named this pane in the command they typed.
                let authority = Authority::UserRequest(ExplicitRequest::by_user());
                let guard = self.guard_for(scope).await?;
                match &input {
                    SendInput::Text(text) => guard.send_text(pane, text, authority).await?,
                    SendInput::Keys(keys) => guard.send_keys(pane, keys, authority).await?,
                }
                Ok(TmuxReply::Sent(pane))
            }
            TmuxCommand::Capture {
                scope,
                pane,
                history,
            } => {
                let capture = Capture {
                    range: history.map_or(CaptureRange::Visible, CaptureRange::History),
                    ..Capture::default()
                };
                self.guard_for(scope)
                    .await?
                    .client()
                    .capture_pane(pane, &capture)
                    .await
                    .map(TmuxReply::Captured)
            }
            TmuxCommand::Close { scope, target } => self.close(scope, target, confirmation).await,
            TmuxCommand::ConfigPlan => {
                let (config, session) = self.managed_config().await?;
                config.plan(session).await.map(TmuxReply::ConfigPlan)
            }
            TmuxCommand::ConfigApply => {
                let (config, session) = self.managed_config().await?;
                config
                    .apply(session, ConfigOptIn::by_user())
                    .await
                    .map(TmuxReply::ConfigChanged)
            }
            TmuxCommand::ConfigRevert => {
                let (config, session) = self.managed_config().await?;
                config.revert(session).await.map(TmuxReply::ConfigChanged)
            }
        }
    }

    async fn managed_config(&self) -> Result<(ManagedConfig<E>, SessionId), TmuxError> {
        let workspace = self.workspace().await?;
        let Some(session) = workspace.find().await? else {
            return Err(TmuxError::refused(
                "the managed tmux session does not exist yet; create it with `/tmux new`",
            ));
        };
        Ok((ManagedConfig::new(workspace.guard().clone()), session))
    }

    async fn split(
        &self,
        scope: ServerScope,
        target: Option<PaneId>,
        direction: SplitDirection,
        command: PaneCommand,
    ) -> Result<TmuxReply, TmuxError> {
        let opened = |created: super::format::Created| TmuxReply::Opened {
            session: created.session,
            window: created.window,
            pane: created.pane,
        };
        let managed = self.is_managed_scope(scope);
        if managed && target.is_none() {
            // No pane named: split Craft's own shell window.
            let workspace = self.workspace().await?;
            let shell = workspace.open_window(&WindowKind::Shell).await?;
            let proof = workspace.guard().prove(shell.pane).await?;
            let created = workspace
                .guard()
                .split_pane(
                    &SplitPane {
                        target: shell.pane,
                        direction,
                        size: None,
                        start_dir: workspace.config().start_dir.clone(),
                        command,
                        focus: FocusPolicy::Preserve,
                    },
                    Authority::Owned(&proof),
                )
                .await?;
            return Ok(opened(created));
        }
        let guard = self.guard_for(scope).await?;
        let (target, start_dir) = if managed {
            let workspace = self.workspace().await?;
            let Some(target) = target else {
                return Err(TmuxError::invalid("pane", "a pane is required"));
            };
            (target, workspace.config().start_dir.clone())
        } else {
            let detection = self.detection().await;
            let own = match &detection.environment {
                TmuxEnvironment::InsideTmux { pane_id, .. } => *pane_id,
                TmuxEnvironment::Standalone(_) => None,
            };
            let Some(target) = target.or(own) else {
                return Err(TmuxError::refused(
                    "Craft does not know which pane it is in; name the pane to split",
                ));
            };
            // A new pane next to the user's starts where that pane is.
            let location = guard.client().locate(target).await?;
            (target, PathBuf::from(location.pane.current_path))
        };
        // The user asked to split this pane (theirs or Craft's).
        let created = guard
            .split_pane(
                &SplitPane {
                    target,
                    direction,
                    size: None,
                    start_dir,
                    command,
                    focus: FocusPolicy::Preserve,
                },
                Authority::UserRequest(ExplicitRequest::by_user()),
            )
            .await?;
        Ok(opened(created))
    }

    async fn close(
        &self,
        scope: ServerScope,
        target: CloseTarget,
        confirmation: Option<Confirmation>,
    ) -> Result<TmuxReply, TmuxError> {
        match target {
            CloseTarget::Workspace => {
                let workspace = self.workspace().await?;
                let Some(confirmation) = confirmation else {
                    let preview = workspace.teardown_preview().await?;
                    let summary = if preview.left.is_empty() {
                        format!(
                            "Close the managed tmux session `{}` and everything in it ({} objects)?",
                            workspace.config().session_name,
                            preview.closed.len()
                        )
                    } else {
                        format!(
                            "Close the {} tmux objects Craft created in `{}`? {} objects Craft did \
                             not create will be left, and the session will keep running.",
                            preview.closed.len(),
                            workspace.config().session_name,
                            preview.left.len()
                        )
                    };
                    return Ok(TmuxReply::NeedsConfirmation(ConfirmationRequest {
                        scope: ConfirmScope::Workspace(workspace.config().id.clone()),
                        summary,
                        will_close: preview.closed,
                        will_leave: preview.left,
                    }));
                };
                workspace
                    .teardown(&confirmation)
                    .await
                    .map(TmuxReply::Closed)
            }
            CloseTarget::Object(object) => {
                let guard = self.guard_for(scope).await?;
                // Refuse before asking: there is no point confirming
                // something Craft will not do.
                let proof = guard.prove(object).await?;
                let Some(confirmation) = confirmation else {
                    let what = match object {
                        ObjectId::Pane(_) => "pane",
                        ObjectId::Window(_) => "window",
                        ObjectId::Session(_) => "session",
                    };
                    return Ok(TmuxReply::NeedsConfirmation(ConfirmationRequest {
                        scope: ConfirmScope::Object(object),
                        summary: format!(
                            "Close the tmux {what} {object} that Craft created? Any program \
                             running in it will be terminated."
                        ),
                        will_close: vec![object],
                        will_leave: Vec::new(),
                    }));
                };
                match object {
                    ObjectId::Pane(_) => guard.kill_pane(proof, &confirmation).await?,
                    ObjectId::Window(_) => guard.kill_window(proof, &confirmation).await?,
                    ObjectId::Session(_) => guard.kill_session(proof, &confirmation).await?,
                }
                Ok(TmuxReply::Closed(CleanupReport {
                    closed: vec![object],
                    left: Vec::new(),
                }))
            }
        }
    }

    /// Runs `command` on the service's bounded task set and delivers the
    /// outcome on `outcomes` (a bounded channel: a slow consumer slows the
    /// task, nothing is dropped). The task is cancelled by
    /// [`TmuxService::shutdown`]; a task cancelled that way delivers no
    /// outcome.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when too many operations are already pending,
    /// and [`TmuxError::Cancelled`] after shutdown. Nothing is started in
    /// either case.
    pub fn spawn(
        &self,
        id: u64,
        command: TmuxCommand,
        confirmation: Option<Confirmation>,
        outcomes: mpsc::Sender<TmuxOutcome>,
    ) -> Result<(), TmuxError> {
        if self.inner.cancel.is_cancelled() {
            return Err(TmuxError::Cancelled {
                operation: "tmux".to_owned(),
            });
        }
        let pending = self.inner.pending.fetch_add(1, Ordering::AcqRel);
        if pending >= self.inner.config.max_pending.max(1) {
            self.inner.pending.fetch_sub(1, Ordering::AcqRel);
            return Err(TmuxError::refused(
                "too many tmux operations are already in progress; try again in a moment",
            ));
        }
        let service = self.clone();
        let cancel = self.inner.cancel.clone();
        let task = async move {
            let _pending = PendingGuard(&service.inner.pending);
            let result = tokio::select! {
                biased;
                () = cancel.cancelled() => Err(TmuxError::Cancelled { operation: "tmux".to_owned() }),
                result = service.execute(command, confirmation) => result,
            };
            // After shutdown nobody is listening: a cancelled task reports
            // nothing rather than racing the closing channel.
            tokio::select! {
                biased;
                () = cancel.cancelled() => {}
                sent = outcomes.send(TmuxOutcome { id, result }) => {
                    if sent.is_err() {
                        tracing::debug!(id, "the receiver of a tmux outcome is gone");
                    }
                }
            }
        };
        let Ok(mut tasks) = self.inner.tasks.lock() else {
            self.inner.pending.fetch_sub(1, Ordering::AcqRel);
            return Err(TmuxError::refused("the tmux task set is unusable"));
        };
        // Reap what has finished so that the set does not grow.
        while tasks.try_join_next().is_some() {}
        tasks.spawn(task);
        Ok(())
    }

    /// Number of spawned operations that have not finished.
    #[must_use]
    pub fn pending(&self) -> usize {
        self.inner.pending.load(Ordering::Acquire)
    }

    /// Stops the service: no new work is accepted, running tmux commands
    /// are cancelled (their processes are killed), and tasks that have not
    /// ended by `deadline` are aborted. tmux sessions are **not** closed:
    /// quitting the TUI never ends the managed session.
    pub async fn shutdown(&self, deadline: Duration) -> ShutdownSummary {
        self.inner.cancel.cancel();
        self.inner.permits.close();
        let mut tasks = match self.inner.tasks.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(_) => JoinSet::new(),
        };
        let mut finished = 0;
        let drained = tokio::time::timeout(deadline, async {
            while tasks.join_next().await.is_some() {
                finished += 1;
            }
        })
        .await;
        let aborted = if drained.is_err() {
            let remaining = tasks.len();
            tasks.shutdown().await;
            remaining
        } else {
            0
        };
        ShutdownSummary { finished, aborted }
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
