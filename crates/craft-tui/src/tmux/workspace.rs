//! The managed workspace (PRD 07 §8.2).
//!
//! One Craft workspace may own one managed tmux session:
//!
//! ```text
//! Craft workspace (WorkspaceId, chosen by the host)
//!   └─ managed tmux session   craft-<hash>      on socket  craft-<hash>
//!        ├─ window "shell"    interactive shell (created with the session)
//!        ├─ window "logs"     created on demand
//!        └─ window "run"/…    programs started with `run`, one per window
//!                             or as panes split off a window
//! ```
//!
//! The managed session lives on a **dedicated socket** by default
//! ([`managed_socket_name`]), so the user's own tmux server is never
//! addressed. The primary Craft TUI is not inside the managed session: it
//! stays wherever the user started it, and attaching is something the user
//! does on purpose ([`super::client::TmuxClient::attach_command`]).
//!
//! # What this is not
//!
//! A [`WorkspaceId`] is not a tmux session identifier and neither is a Craft
//! conversation session. A conversation session lives in the daemon, is
//! durable and has its own lifecycle; the managed tmux session is a
//! terminal convenience that can vanish at any time (the user can kill it,
//! the machine can reboot). Nothing in Craft's runtime depends on it, and
//! closing a conversation never closes tmux objects or the reverse.
//!
//! The user may attach to the managed session and open their own windows
//! and panes in it. Those remain theirs: [`ManagedWorkspace::teardown`]
//! closes only what Craft created and reports the rest.

use std::path::PathBuf;
use std::sync::Arc;

use super::client::{CapturedPane, RunPlacement, RunSpec};
use super::command::{
    Capture, FocusPolicy, LayoutPreset, NewSession, NewWindow, PaneCommand, SplitDirection,
    SplitSize,
};
use super::error::TmuxError;
use super::exec::TmuxExec;
use super::format::{Created, PaneInfo, SessionInfo, WindowInfo};
use super::ids::{ObjectId, PaneId, SessionId, WindowId, WorkspaceId, validate_window_name};
use super::ownership::{
    Authority, CleanupReport, CleanupScope, Confirmation, Ownership, Reconciliation, Survey,
    TmuxGuard,
};

/// Default size of the detached managed session (columns, rows). A client
/// that attaches resizes it to its own terminal.
pub const DEFAULT_SIZE: (u16, u16) = (200, 50);

/// The socket name of a workspace's dedicated tmux server:
/// `craft-<stable hash of the workspace id>`.
#[must_use]
pub fn managed_socket_name(workspace: &WorkspaceId) -> String {
    format!("craft-{}", workspace.stable_hash())
}

/// The name of a workspace's managed session: `craft-<first 8 hash digits>`.
#[must_use]
pub fn managed_session_name(workspace: &WorkspaceId) -> String {
    format!("craft-{}", &workspace.stable_hash()[..8])
}

/// Settings of a managed workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceConfig {
    /// The Craft workspace.
    pub id: WorkspaceId,
    /// Working directory of new windows and panes (absolute).
    pub start_dir: PathBuf,
    /// Size of the detached session.
    pub size: (u16, u16),
    /// Name of the managed session.
    pub session_name: String,
}

impl WorkspaceConfig {
    /// Settings for `id` rooted at `start_dir`, with the default size and
    /// session name.
    #[must_use]
    pub fn new(id: WorkspaceId, start_dir: impl Into<PathBuf>) -> Self {
        let session_name = managed_session_name(&id);
        Self {
            id,
            start_dir: start_dir.into(),
            size: DEFAULT_SIZE,
            session_name,
        }
    }
}

/// What a managed window is for.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum WindowKind {
    /// The interactive shell (exists from the start).
    Shell,
    /// Logs.
    Logs,
    /// A caller-named window.
    Custom(String),
}

impl WindowKind {
    /// The window name, which is also the kind recorded in the registry.
    #[must_use]
    pub fn name(&self) -> &str {
        match self {
            Self::Shell => "shell",
            Self::Logs => "logs",
            Self::Custom(name) => name,
        }
    }

    /// Parses a kind from user input (`shell`, `logs` or a window name).
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] for an unusable name.
    pub fn parse(text: &str) -> Result<Self, TmuxError> {
        match text {
            "shell" => Ok(Self::Shell),
            "logs" => Ok(Self::Logs),
            other => {
                validate_window_name(other)?;
                Ok(Self::Custom(other.to_owned()))
            }
        }
    }
}

/// A ready-made way to split a pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SplitPreset {
    /// Two equal panes side by side.
    SideBySide,
    /// Two equal panes, one above the other.
    Stacked,
    /// A narrow pane on the right (30 %).
    SidePanel,
    /// A short pane at the bottom (30 %).
    BottomPanel,
}

impl SplitPreset {
    /// Direction and size of the new pane.
    #[must_use]
    pub const fn geometry(self) -> (SplitDirection, Option<SplitSize>) {
        match self {
            Self::SideBySide => (SplitDirection::Horizontal, None),
            Self::Stacked => (SplitDirection::Vertical, None),
            Self::SidePanel => (SplitDirection::Horizontal, Some(SplitSize::Percent(30))),
            Self::BottomPanel => (SplitDirection::Vertical, Some(SplitSize::Percent(30))),
        }
    }
}

/// Where [`ManagedWorkspace::run`] puts a program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunIn {
    /// A new window of its own.
    NewWindow {
        /// Window name (`run` when `None`).
        name: Option<String>,
    },
    /// A new pane split off a managed window.
    PaneOf {
        /// The window (created if missing).
        window: WindowKind,
        /// How to split.
        preset: SplitPreset,
    },
}

/// The managed session after [`ManagedWorkspace::ensure`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceHandle {
    /// The managed tmux session.
    pub session: SessionId,
    /// Whether this call created it (otherwise it already existed).
    pub created: bool,
    /// What reconciliation found on the way (stale records and so on).
    pub reconciliation: Reconciliation,
}

/// A pane with its ownership, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaneView {
    /// The pane.
    pub info: PaneInfo,
    /// Whether it is Craft's.
    pub ownership: Ownership,
}

/// A window with its ownership, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowView {
    /// The window.
    pub info: WindowInfo,
    /// Whether it is Craft's.
    pub ownership: Ownership,
    /// What Craft uses it for, when it is Craft's.
    pub kind: Option<String>,
    /// Its panes.
    pub panes: Vec<PaneView>,
}

/// A session with its ownership, for display.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionView {
    /// The session.
    pub info: SessionInfo,
    /// Whether it is Craft's.
    pub ownership: Ownership,
    /// The Craft workspace it belongs to, when it is Craft's.
    pub workspace: Option<WorkspaceId>,
    /// Its windows.
    pub windows: Vec<WindowView>,
}

impl SessionView {
    /// Number of windows and panes in the session that are not Craft's.
    #[must_use]
    pub fn foreign_objects(&self) -> usize {
        self.windows
            .iter()
            .map(|window| {
                usize::from(!window.ownership.is_craft())
                    + window
                        .panes
                        .iter()
                        .filter(|pane| !pane.ownership.is_craft())
                        .count()
            })
            .sum()
    }
}

/// The whole server as a tree with ownership annotations.
#[must_use]
pub fn views(survey: &Survey) -> Vec<SessionView> {
    survey
        .snapshot
        .sessions
        .iter()
        .map(|session| SessionView {
            info: session.clone(),
            ownership: survey.ownership(session.id),
            workspace: survey.workspace_of(session.id).cloned(),
            windows: survey
                .snapshot
                .windows_of(session.id)
                .map(|window| WindowView {
                    info: window.clone(),
                    ownership: survey.ownership(window.id),
                    kind: survey.window_kind(window.id).map(ToOwned::to_owned),
                    panes: survey
                        .snapshot
                        .panes_of(window.id)
                        .map(|pane| PaneView {
                            info: pane.clone(),
                            ownership: survey.ownership(pane.id),
                        })
                        .collect(),
                })
                .collect(),
        })
        .collect()
}

/// One Craft workspace's managed tmux session.
#[derive(Debug)]
pub struct ManagedWorkspace<E> {
    guard: TmuxGuard<E>,
    config: Arc<WorkspaceConfig>,
}

impl<E> Clone for ManagedWorkspace<E> {
    fn clone(&self) -> Self {
        Self {
            guard: self.guard.clone(),
            config: Arc::clone(&self.config),
        }
    }
}

impl<E: TmuxExec> ManagedWorkspace<E> {
    /// A workspace handled through `guard` (whose client addresses the
    /// managed socket).
    #[must_use]
    pub fn new(guard: TmuxGuard<E>, config: WorkspaceConfig) -> Self {
        Self {
            guard,
            config: Arc::new(config),
        }
    }

    /// The ownership-checked gateway.
    #[must_use]
    pub fn guard(&self) -> &TmuxGuard<E> {
        &self.guard
    }

    /// The settings.
    #[must_use]
    pub fn config(&self) -> &WorkspaceConfig {
        &self.config
    }

    /// The managed session, if it exists and is provably Craft's. Nothing is
    /// created.
    ///
    /// # Errors
    /// Execution, parse and registry errors; a missing server is `None`.
    pub async fn find(&self) -> Result<Option<SessionId>, TmuxError> {
        Ok(self
            .guard
            .survey_if_running()
            .await?
            .and_then(|survey| survey.session_of(&self.config.id)))
    }

    /// Makes sure the managed session exists, creating it (detached, with a
    /// `shell` window) when it does not.
    ///
    /// If the session vanished since the last call (the user killed it, the
    /// server died), the stale records are dropped and a fresh session is
    /// created. A session that merely has the expected *name* but is not
    /// provably Craft's is never adopted.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when a foreign session uses the name, plus
    /// the errors of [`TmuxGuard::create_session`].
    pub async fn ensure(&self) -> Result<WorkspaceHandle, TmuxError> {
        let reconciliation = self.guard.reconcile().await?;
        if let Some(survey) = self.guard.survey_if_running().await? {
            if let Some(session) = survey.session_of(&self.config.id) {
                return Ok(WorkspaceHandle {
                    session,
                    created: false,
                    reconciliation,
                });
            }
            if survey
                .snapshot
                .sessions
                .iter()
                .any(|session| session.name == self.config.session_name)
            {
                return Err(self.name_taken());
            }
        }
        let spec = NewSession {
            name: self.config.session_name.clone(),
            window_name: Some(WindowKind::Shell.name().to_owned()),
            start_dir: self.config.start_dir.clone(),
            size: Some(self.config.size),
            command: PaneCommand::DefaultShell,
        };
        let created = match self
            .guard
            .create_session(&spec, Some(&self.config.id), Some(WindowKind::Shell.name()))
            .await
        {
            Ok(created) => created,
            Err(TmuxError::DuplicateSession { .. }) => return Err(self.name_taken()),
            Err(error) => return Err(error),
        };
        // A new server on this socket makes every older record stale.
        let after = self.guard.reconcile().await?;
        let mut reconciliation = reconciliation;
        reconciliation.server_running = true;
        reconciliation.stale_servers.extend(after.stale_servers);
        Ok(WorkspaceHandle {
            session: created.session,
            created: true,
            reconciliation,
        })
    }

    fn name_taken(&self) -> TmuxError {
        TmuxError::refused(format!(
            "a tmux session named `{}` already exists on {} but was not created by Craft; it was \
             left untouched and not adopted",
            self.config.session_name,
            self.guard.client().socket()
        ))
    }

    /// The managed window of `kind`, created (detached) when missing.
    ///
    /// # Errors
    /// The errors of [`ManagedWorkspace::ensure`] and
    /// [`TmuxGuard::create_window`].
    pub async fn open_window(&self, kind: &WindowKind) -> Result<Created, TmuxError> {
        validate_window_name(kind.name())?;
        let handle = self.ensure().await?;
        let survey = self.guard.survey().await?;
        let existing = survey
            .snapshot
            .windows_of(handle.session)
            .find(|window| survey.window_kind(window.id) == Some(kind.name()));
        if let Some(window) = existing
            && let Some(pane) = Self::craft_pane(&survey, window.id)
        {
            return Ok(Created {
                session: handle.session,
                window: window.id,
                pane,
            });
        }
        let proof = self.guard.prove(handle.session).await?;
        self.guard
            .create_window(
                &NewWindow {
                    session: handle.session,
                    name: Some(kind.name().to_owned()),
                    start_dir: self.config.start_dir.clone(),
                    command: PaneCommand::DefaultShell,
                    focus: FocusPolicy::Preserve,
                },
                Some(kind.name()),
                Authority::Owned(&proof),
            )
            .await
    }

    /// A pane of `window` that is Craft's (the active one when possible).
    fn craft_pane(survey: &Survey, window: WindowId) -> Option<PaneId> {
        let mut owned = survey
            .snapshot
            .panes_of(window)
            .filter(|pane| survey.is_craft(pane.id));
        let first = owned.next()?;
        if first.active {
            return Some(first.id);
        }
        Some(
            owned
                .find(|pane| pane.active)
                .map_or(first.id, |pane| pane.id),
        )
    }

    /// Runs a program as the process of a new managed pane and returns where
    /// it is. Its exit status is available from
    /// [`ManagedWorkspace::run_state`] once it has finished.
    ///
    /// # Errors
    /// The errors of [`ManagedWorkspace::ensure`] and [`TmuxGuard::run`].
    pub async fn run(&self, command: PaneCommand, place: RunIn) -> Result<Created, TmuxError> {
        match place {
            RunIn::NewWindow { name } => {
                let handle = self.ensure().await?;
                let name = name.unwrap_or_else(|| "run".to_owned());
                let proof = self.guard.prove(handle.session).await?;
                self.guard
                    .run(
                        &RunSpec {
                            placement: RunPlacement::NewWindow {
                                session: handle.session,
                                name: Some(name),
                            },
                            start_dir: self.config.start_dir.clone(),
                            command,
                            focus: FocusPolicy::Preserve,
                        },
                        Some("run"),
                        Authority::Owned(&proof),
                    )
                    .await
            }
            RunIn::PaneOf { window, preset } => {
                let target = self.open_window(&window).await?;
                let (direction, size) = preset.geometry();
                let proof = self.guard.prove(target.pane).await?;
                self.guard
                    .run(
                        &RunSpec {
                            placement: RunPlacement::Split {
                                target: target.pane,
                                direction,
                                size,
                            },
                            start_dir: self.config.start_dir.clone(),
                            command,
                            focus: FocusPolicy::Preserve,
                        },
                        None,
                        Authority::Owned(&proof),
                    )
                    .await
            }
        }
    }

    /// The state of a pane, including `dead` and `dead_status` of a program
    /// started with [`ManagedWorkspace::run`].
    ///
    /// # Errors
    /// [`TmuxError::PaneNotFound`] and execution errors.
    pub async fn run_state(&self, pane: PaneId) -> Result<PaneInfo, TmuxError> {
        self.guard.client().pane_state(pane).await
    }

    /// Captures text from a pane of the managed session. Reading is allowed
    /// for any pane in it, whoever created it.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when the pane is not in the managed session,
    /// plus the errors of [`super::client::TmuxClient::capture_pane`].
    pub async fn capture(
        &self,
        pane: PaneId,
        capture: &Capture,
    ) -> Result<CapturedPane, TmuxError> {
        let survey = self.guard.survey().await?;
        let session = survey.session_of(&self.config.id);
        let inside = survey
            .snapshot
            .pane(pane)
            .is_some_and(|info| Some(info.session) == session);
        if !inside {
            return Err(TmuxError::refused(format!(
                "{pane} is not in this workspace's managed session"
            )));
        }
        self.guard.client().capture_pane(pane, capture).await
    }

    /// Arranges the panes of a managed window with a tmux layout.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when the window holds panes Craft did not
    /// create, and execution errors.
    pub async fn arrange(&self, kind: &WindowKind, layout: LayoutPreset) -> Result<(), TmuxError> {
        let target = self.open_window(kind).await?;
        let proof = self.guard.prove(target.window).await?;
        self.guard
            .select_layout(target.window, layout, Authority::Owned(&proof))
            .await
    }

    /// The managed session as a tree with ownership annotations; `None`
    /// when it does not exist.
    ///
    /// # Errors
    /// Execution, parse and registry errors.
    pub async fn summary(&self) -> Result<Option<SessionView>, TmuxError> {
        let Some(survey) = self.guard.survey_if_running().await? else {
            return Ok(None);
        };
        let session = survey.session_of(&self.config.id);
        Ok(views(&survey)
            .into_iter()
            .find(|view| Some(view.info.id) == session))
    }

    /// What [`ManagedWorkspace::teardown`] would close and leave, without
    /// changing anything.
    ///
    /// # Errors
    /// Execution, parse and registry errors.
    pub async fn teardown_preview(&self) -> Result<CleanupReport, TmuxError> {
        let mut report = CleanupReport::default();
        let Some(view) = self.summary().await? else {
            return Ok(report);
        };
        let mut note = |object: ObjectId, ownership: &Ownership| match ownership {
            Ownership::Craft => report.closed.push(object),
            Ownership::NotCraft(reason) => report.left.push(super::ownership::LeftAlone {
                object,
                reason: reason.describe(),
            }),
        };
        for window in &view.windows {
            for pane in &window.panes {
                note(pane.info.id.into(), &pane.ownership);
            }
        }
        if view.foreign_objects() == 0 {
            for window in &view.windows {
                report.closed.push(window.info.id.into());
            }
            report.closed.push(view.info.id.into());
        }
        Ok(report)
    }

    /// Closes the managed session, or as much of it as is provably Craft's.
    ///
    /// The session is ended only if everything in it is Craft's. If the
    /// user created windows or panes inside it, Craft closes its own panes
    /// and windows, leaves the user's, leaves the session running, and says
    /// so in the report. `kill-server` is never used; a tmux server exits by
    /// itself when its last session ends.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when `confirmation` does not cover this
    /// workspace, plus execution, parse and registry errors.
    pub async fn teardown(&self, confirmation: &Confirmation) -> Result<CleanupReport, TmuxError> {
        self.guard.reconcile().await?;
        let Some(session) = self.find().await? else {
            return Ok(CleanupReport::default());
        };
        let report = self
            .guard
            .cleanup(CleanupScope::Session(session), confirmation)
            .await?;
        // Drop the records of a server that exited with its last session.
        self.guard.reconcile().await?;
        Ok(report)
    }
}

#[cfg(test)]
mod tests {
    use tempfile::TempDir;

    use super::*;
    use crate::tmux::fixtures::{FakeTmux, client_for};
    use crate::tmux::ownership::{ConfirmScope, NotOwned};

    fn id() -> WorkspaceId {
        WorkspaceId::new("/work/project").unwrap()
    }

    async fn workspace(fake: &FakeTmux, dir: &TempDir) -> ManagedWorkspace<FakeTmux> {
        let guard = TmuxGuard::open(client_for(fake), dir.path().join("registry.json"))
            .await
            .unwrap();
        ManagedWorkspace::new(guard, WorkspaceConfig::new(id(), std::env::temp_dir()))
    }

    fn confirmation() -> Confirmation {
        Confirmation::by_user(ConfirmScope::Workspace(id()))
    }

    #[test]
    fn names_are_stable_and_valid() {
        let socket = managed_socket_name(&id());
        assert_eq!(socket, format!("craft-{}", id().stable_hash()));
        assert_eq!(socket.len(), "craft-".len() + 16);
        assert!(
            crate::tmux::exec::SocketSelector::Named(socket)
                .flags()
                .is_ok()
        );
        let session = managed_session_name(&id());
        assert_eq!(session.len(), "craft-".len() + 8);
        assert!(crate::tmux::ids::validate_session_name(&session).is_ok());
        // Different workspaces get different sockets and sessions.
        let other = WorkspaceId::new("/work/other").unwrap();
        assert_ne!(managed_socket_name(&other), managed_socket_name(&id()));
        // Hostile workspace ids cannot influence the names' character set.
        let hostile = WorkspaceId::new("../../etc; rm -rf / #{pid}").unwrap();
        assert!(
            managed_socket_name(&hostile)
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        );
        assert_eq!(WindowKind::parse("shell").unwrap(), WindowKind::Shell);
        assert_eq!(WindowKind::parse("logs").unwrap(), WindowKind::Logs);
        assert_eq!(
            WindowKind::parse("build 2").unwrap(),
            WindowKind::Custom("build 2".into())
        );
        assert!(WindowKind::parse("#{pid}").is_err());
        assert!(WindowKind::parse("").is_err());
    }

    #[tokio::test]
    async fn ensure_is_idempotent_and_windows_are_created_on_demand() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let workspace = workspace(&fake, &dir).await;
        assert_eq!(workspace.find().await.unwrap(), None);
        assert_eq!(workspace.summary().await.unwrap(), None);
        assert!(!fake.is_running(), "inspection creates nothing");

        let first = workspace.ensure().await.unwrap();
        assert!(first.created);
        let again = workspace.ensure().await.unwrap();
        assert!(!again.created);
        assert_eq!(again.session, first.session);
        assert_eq!(fake.commands_named("new-session").len(), 1);

        let shell = workspace.open_window(&WindowKind::Shell).await.unwrap();
        assert_eq!(fake.commands_named("new-window").len(), 0, "shell exists");
        let logs = workspace.open_window(&WindowKind::Logs).await.unwrap();
        let logs_again = workspace.open_window(&WindowKind::Logs).await.unwrap();
        assert_eq!(logs.window, logs_again.window);
        assert_ne!(logs.window, shell.window);
        assert_eq!(fake.commands_named("new-window").len(), 1);
        assert_eq!(fake.focus_changes(), 0);

        let view = workspace.summary().await.unwrap().unwrap();
        assert!(view.ownership.is_craft());
        assert_eq!(view.workspace, Some(id()));
        assert_eq!(view.windows.len(), 2);
        assert_eq!(view.windows[0].kind.as_deref(), Some("shell"));
        assert_eq!(view.windows[1].kind.as_deref(), Some("logs"));
        assert_eq!(view.foreign_objects(), 0);
    }

    #[tokio::test]
    async fn a_foreign_session_with_the_expected_name_is_not_adopted() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let workspace = workspace(&fake, &dir).await;
        let (foreign, _, foreign_pane) = fake.user_session(&managed_session_name(&id()));
        let error = workspace.ensure().await.unwrap_err();
        assert!(matches!(&error, TmuxError::Refused { reason } if reason.contains("not adopted")));
        assert_eq!(fake.session_ids(), [foreign]);
        // Teardown has nothing of Craft's to close there.
        let report = workspace.teardown(&confirmation()).await.unwrap();
        assert_eq!(report, CleanupReport::default());
        assert_eq!(fake.pane_ids(), [foreign_pane]);
    }

    #[tokio::test]
    async fn run_places_programs_and_reports_exit_status() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let workspace = workspace(&fake, &dir).await;
        let run = workspace
            .run(
                PaneCommand::program(["cargo", "test"]),
                RunIn::NewWindow { name: None },
            )
            .await
            .unwrap();
        assert_eq!(fake.window_name(run.window), "run");
        assert!(!workspace.run_state(run.pane).await.unwrap().dead);
        fake.exit_pane(run.pane, 3);
        let state = workspace.run_state(run.pane).await.unwrap();
        assert!(state.dead);
        assert_eq!(state.dead_status, Some(3));

        let side = workspace
            .run(
                PaneCommand::program(["tail", "-f", "app.log"]),
                RunIn::PaneOf {
                    window: WindowKind::Logs,
                    preset: SplitPreset::SidePanel,
                },
            )
            .await
            .unwrap();
        let split = fake.commands_named("split-window").pop().unwrap();
        assert!(
            split.windows(2).any(|pair| pair == ["-l", "30%"]),
            "{split:?}"
        );
        assert!(split.contains(&"-h".to_owned()) && split.contains(&"-d".to_owned()));
        let view = workspace.summary().await.unwrap().unwrap();
        let logs = view
            .windows
            .iter()
            .find(|window| window.kind.as_deref() == Some("logs"))
            .unwrap();
        assert_eq!(logs.panes.len(), 2);
        assert!(logs.panes.iter().all(|pane| pane.ownership.is_craft()));
        assert!(logs.panes.iter().any(|pane| pane.info.id == side.pane));
        assert_eq!(fake.focus_changes(), 0);

        // Capturing works for panes of the managed session only.
        fake.set_screen(run.pane, "test result: ok\n");
        let captured = workspace
            .capture(run.pane, &Capture::default())
            .await
            .unwrap();
        assert_eq!(captured.text, "test result: ok\n");
        let (_, _, foreign_pane) = fake.user_session("unrelated");
        assert!(matches!(
            workspace.capture(foreign_pane, &Capture::default()).await,
            Err(TmuxError::Refused { .. })
        ));
    }

    #[tokio::test]
    async fn teardown_ends_a_fully_owned_session() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let workspace = workspace(&fake, &dir).await;
        workspace.open_window(&WindowKind::Logs).await.unwrap();

        // The wrong confirmation changes nothing.
        let wrong =
            Confirmation::by_user(ConfirmScope::Workspace(WorkspaceId::new("/other").unwrap()));
        assert!(matches!(
            workspace.teardown(&wrong).await,
            Err(TmuxError::Refused { .. })
        ));
        assert_eq!(fake.pane_ids().len(), 2);

        let preview = workspace.teardown_preview().await.unwrap();
        assert_eq!(
            preview.closed.len(),
            5,
            "two panes, two windows, the session"
        );
        assert!(preview.left.is_empty());
        assert_eq!(fake.pane_ids().len(), 2, "a preview changes nothing");

        let report = workspace.teardown(&confirmation()).await.unwrap();
        assert_eq!(report.closed.len(), 5);
        assert!(report.left.is_empty());
        assert!(!fake.is_running());
        assert_eq!(fake.commands_named("kill-session").len(), 1);
        assert!(fake.commands_named("kill-server").is_empty());
        assert!(
            workspace
                .guard()
                .registry()
                .lock()
                .await
                .servers()
                .is_empty()
        );
        // Tearing down again is a no-op.
        assert_eq!(
            workspace.teardown(&confirmation()).await.unwrap(),
            CleanupReport::default()
        );
    }

    #[tokio::test]
    async fn teardown_leaves_the_users_objects_and_says_why() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let workspace = workspace(&fake, &dir).await;
        let handle = workspace.ensure().await.unwrap();
        let logs = workspace.open_window(&WindowKind::Logs).await.unwrap();
        let (user_window, user_pane) = fake.user_window(handle.session);

        let view = workspace.summary().await.unwrap().unwrap();
        assert_eq!(view.foreign_objects(), 2);
        let user_view = view
            .windows
            .iter()
            .find(|window| window.info.id == user_window)
            .unwrap();
        assert_eq!(
            user_view.ownership,
            Ownership::NotCraft(NotOwned::NotRegistered)
        );
        assert_eq!(user_view.kind, None);

        let report = workspace.teardown(&confirmation()).await.unwrap();
        assert!(report.closed.contains(&logs.window.into()));
        assert!(!report.closed.contains(&user_pane.into()));
        let left: Vec<ObjectId> = report.left.iter().map(|left| left.object).collect();
        assert!(left.contains(&user_window.into()), "{left:?}");
        assert!(left.contains(&handle.session.into()), "{left:?}");
        assert_eq!(fake.pane_ids(), [user_pane], "only the user's pane remains");
        assert!(fake.commands_named("kill-session").is_empty());
    }

    #[tokio::test]
    async fn a_vanished_session_is_recovered_by_the_next_ensure() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let workspace = workspace(&fake, &dir).await;
        let first = workspace.ensure().await.unwrap();
        workspace.open_window(&WindowKind::Logs).await.unwrap();

        fake.kill_server();
        assert_eq!(workspace.find().await.unwrap(), None);
        assert_eq!(workspace.summary().await.unwrap(), None);

        let second = workspace.ensure().await.unwrap();
        assert!(second.created);
        assert_eq!(second.reconciliation.stale_servers.len(), 1);
        assert_eq!(
            second.session, first.session,
            "identifiers restart from zero"
        );
        let view = workspace.summary().await.unwrap().unwrap();
        assert_eq!(view.windows.len(), 1, "the old logs window is not assumed");
        let registry = workspace.guard().registry().lock().await;
        assert_eq!(registry.servers().len(), 1);
        assert_eq!(registry.servers()[0].windows.len(), 1);
    }

    #[tokio::test]
    async fn arrange_refuses_to_resize_the_users_panes() {
        let fake = FakeTmux::new();
        let dir = tempfile::tempdir().unwrap();
        let workspace = workspace(&fake, &dir).await;
        let shell = workspace.open_window(&WindowKind::Shell).await.unwrap();
        workspace
            .arrange(&WindowKind::Shell, LayoutPreset::EvenHorizontal)
            .await
            .unwrap();
        assert_eq!(fake.commands_named("select-layout").len(), 1);
        fake.user_split(shell.pane);
        assert!(matches!(
            workspace
                .arrange(&WindowKind::Shell, LayoutPreset::Tiled)
                .await,
            Err(TmuxError::Refused { .. })
        ));
        assert_eq!(fake.commands_named("select-layout").len(), 1);
    }
}
