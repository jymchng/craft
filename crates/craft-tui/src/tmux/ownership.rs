//! Resource ownership and safety (PRD 07 §8.6).
//!
//! Craft shares tmux servers with the user. This module is the only path to
//! anything that changes or destroys an existing tmux object, and it applies
//! one rule: **Craft touches what it can prove it created, and nothing
//! else, unless the user explicitly asked for that exact thing.**
//!
//! # How ownership is established
//!
//! An object is Craft's only if *all* of the following hold, re-checked
//! against the live server immediately before every destructive command:
//!
//! 1. **Registry.** The object's identifier is recorded in the local
//!    registry ([`super::registry`]) under the identity of the server that
//!    is answering now (socket path, process id, start time). Identifiers
//!    restart from zero in a new server, so a record from a previous server
//!    instance never matches.
//! 2. **Tag.** The object carries a user option whose value is *its own
//!    identifier*: `@craft-session-id = $n` on a session, `@craft-window-id
//!    = @n` on a window, `@craft-pane-id = %n` on a pane. tmux user options
//!    inherit from session to window to pane, so a boolean "owned" flag
//!    would make every pane a user opens inside a Craft session look owned.
//!    Comparing the value with the object's own identifier defeats that.
//! 3. **Owner.** `@craft-owner` on the object equals the owner token of
//!    this registry (this Craft installation).
//!
//! [`judge`] is that decision as a pure function. A value of
//! [`OwnershipProof`] can only be produced by [`TmuxGuard::prove`] after the
//! check passed.
//!
//! # What follows from it
//!
//! | Rule (PRD 07 §8.6) | Enforcement |
//! |---|---|
//! | 1. Never terminate a user-owned session automatically | `kill_session` needs a proof for the session and refuses if any window or pane in it is not Craft's; `kill_window`/`kill_pane` refuse when they would empty a session Craft does not own |
//! | 2. Never terminate user-created panes automatically | `kill_pane` needs a proof for the pane; `kill_window` refuses when the window holds a pane Craft did not create |
//! | 3. Never silently overwrite the user's tmux configuration | this module never passes `-g`; see [`super::config`] |
//! | 4. Never silently change the active window or pane | creation uses `-d` unless [`FocusPolicy::Switch`]; `select_*` take an [`ExplicitRequest`] |
//! | 5. Do not delete resources whose ownership cannot be established | every failure of the check is "not owned"; there is no override |
//! | 6. Explicit confirmation for destructive operations | every destructive method takes a [`Confirmation`] whose scope must cover the object |
//! | 7. Track Craft-managed resource identifiers | registry plus tags, written when the object is created |
//! | 8. Clean up only what Craft can prove it owns | [`TmuxGuard::cleanup`] closes proven objects and reports the rest with reasons |
//! | 9. Recover when a managed session disappears | [`TmuxGuard::reconcile`] drops stale records and reports what vanished |
//!
//! Renaming, resizing, re-laying-out and typing into an object need an
//! [`Authority`]: a proof that the object is Craft's, or an
//! [`ExplicitRequest`] recording that the user asked for it.

use std::collections::HashMap;
use std::sync::Arc;

use tokio::sync::Mutex;

use super::client::{RunSpec, SendText, TmuxClient};
use super::command::{
    Key, LayoutPreset, NewSession, NewWindow, OptionName, OptionScope, PaneCommand, Resize,
    SplitPane,
};
use super::detect::TmuxEnvironment;
use super::error::TmuxError;
use super::exec::TmuxExec;
use super::format::{
    Created, ServerIdentity, ServerSnapshot, TAG_OWNER, TAG_PANE, TAG_SESSION, TAG_WINDOW,
    TAG_WORKSPACE, Tags,
};
use super::ids::{ObjectId, PaneId, SessionId, WindowId, WorkspaceId};
use super::registry::{PaneRecord, Registry, SessionRecord, WindowRecord};

/// A registry shared by the guards of one TUI.
pub type SharedRegistry = Arc<Mutex<Registry>>;

/// How Craft relates to tmux right now (PRD 07 §8.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperatingMode {
    /// Craft runs directly in a terminal; tmux is not involved.
    Standalone,
    /// Craft runs inside a tmux session the **user** created. Craft may
    /// inspect it and acts on it only on explicit request; it never assumes
    /// ownership of that session.
    ExistingSession,
    /// The user enabled the managed workspace: Craft creates and manages a
    /// dedicated session, by default on a dedicated socket.
    Managed,
}

impl OperatingMode {
    /// The mode for an environment and the user's opt-in.
    #[must_use]
    pub const fn determine(
        tmux_available: bool,
        environment: &TmuxEnvironment,
        managed_enabled: bool,
    ) -> Self {
        if !tmux_available {
            Self::Standalone
        } else if managed_enabled {
            Self::Managed
        } else if environment.is_inside() {
            Self::ExistingSession
        } else {
            Self::Standalone
        }
    }

    /// Display name.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Standalone => "standalone",
            Self::ExistingSession => "existing tmux session",
            Self::Managed => "managed tmux workspace",
        }
    }
}

/// Evidence that the user explicitly asked for an operation on an object
/// Craft does not own (or for a focus change).
///
/// Construct it only in the code path of a direct user command such as
/// `/tmux send %3 …`; never to make an automatic action pass.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExplicitRequest {
    _private: (),
}

impl ExplicitRequest {
    /// The user asked for this, just now, for this object.
    #[must_use]
    pub const fn by_user() -> Self {
        Self { _private: () }
    }
}

/// What a [`Confirmation`] covers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfirmScope {
    /// Exactly one object.
    Object(ObjectId),
    /// Everything Craft owns in the session of one workspace.
    Workspace(WorkspaceId),
    /// Everything Craft owns in the addressed server.
    EverythingOwned,
}

/// The user's confirmation of a destructive operation.
///
/// It names what was confirmed; a confirmation for one object does not
/// authorise closing another. Create it only from an affirmative user
/// gesture (a confirmed dialog).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Confirmation {
    scope: ConfirmScope,
}

impl Confirmation {
    /// The user confirmed a destructive operation on `scope`.
    #[must_use]
    pub const fn by_user(scope: ConfirmScope) -> Self {
        Self { scope }
    }

    /// What was confirmed.
    #[must_use]
    pub const fn scope(&self) -> &ConfirmScope {
        &self.scope
    }
}

/// Proof that an object was Craft's when it was checked.
///
/// There is no public constructor and the type is not `Clone`: the only
/// source is [`TmuxGuard::prove`]. Destructive methods take it by value and
/// re-check against the live server before acting, so a proof that has gone
/// stale (the server restarted, the tag was removed) is refused, not
/// trusted.
#[derive(Debug, PartialEq, Eq)]
pub struct OwnershipProof {
    object: ObjectId,
    server: ServerIdentity,
}

impl OwnershipProof {
    /// The proven object.
    #[must_use]
    pub const fn object(&self) -> ObjectId {
        self.object
    }

    /// The server instance the proof is about.
    #[must_use]
    pub const fn server(&self) -> &ServerIdentity {
        &self.server
    }
}

/// Why an operation on an existing object is allowed.
#[derive(Debug)]
pub enum Authority<'a> {
    /// The object is Craft's.
    Owned(&'a OwnershipProof),
    /// The user explicitly asked for this operation on this object.
    UserRequest(ExplicitRequest),
}

/// Why an object is not Craft's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NotOwned {
    /// The object does not exist in the server.
    Missing,
    /// The registry has no record of it for the server that is running now
    /// (it was never Craft's, or the record belongs to an earlier server
    /// instance).
    NotRegistered,
    /// It does not carry its own-identifier tag.
    NotTagged,
    /// It sees a tag whose value is another object's identifier: an
    /// inherited or copied tag.
    TagMismatch {
        /// The value found.
        found: String,
    },
    /// The owner token is missing or belongs to another installation.
    OwnerMismatch,
}

impl NotOwned {
    /// The reason in words.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Missing => "it no longer exists".to_owned(),
            Self::NotRegistered => "Craft has no record of creating it in this server".to_owned(),
            Self::NotTagged => "it is not marked as created by Craft".to_owned(),
            Self::TagMismatch { found } => format!(
                "its Craft mark belongs to another object ({}), so it was inherited or copied",
                super::ids::brief(found)
            ),
            Self::OwnerMismatch => "it was created by a different Craft installation".to_owned(),
        }
    }
}

/// Whether an object is Craft's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ownership {
    /// Registry, tag, owner and server identity all agree.
    Craft,
    /// Anything else. Treated as the user's.
    NotCraft(NotOwned),
}

impl Ownership {
    /// Whether the object is Craft's.
    #[must_use]
    pub const fn is_craft(&self) -> bool {
        matches!(self, Self::Craft)
    }
}

/// The ownership decision, as a pure function of the live snapshot and the
/// registry.
#[must_use]
pub fn judge(snapshot: &ServerSnapshot, registry: &Registry, object: ObjectId) -> Ownership {
    let tags: Option<&Tags> = match object {
        ObjectId::Session(id) => snapshot.session(id).map(|session| &session.tags),
        ObjectId::Window(id) => snapshot.window(id).map(|window| &window.tags),
        ObjectId::Pane(id) => snapshot.pane(id).map(|pane| &pane.tags),
    };
    let Some(tags) = tags else {
        return Ownership::NotCraft(NotOwned::Missing);
    };
    if !registry.contains(&snapshot.server, object) {
        return Ownership::NotCraft(NotOwned::NotRegistered);
    }
    match tags.own_id.as_deref() {
        None => return Ownership::NotCraft(NotOwned::NotTagged),
        Some(found) if found != object.to_string() => {
            return Ownership::NotCraft(NotOwned::TagMismatch {
                found: found.to_owned(),
            });
        }
        Some(_) => {}
    }
    if tags.owner.as_deref() != Some(registry.owner().as_str()) {
        return Ownership::NotCraft(NotOwned::OwnerMismatch);
    }
    Ownership::Craft
}

/// A snapshot of one server with the ownership of every object in it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Survey {
    /// The server contents.
    pub snapshot: ServerSnapshot,
    verdicts: HashMap<ObjectId, Ownership>,
    kinds: HashMap<WindowId, String>,
    workspaces: HashMap<SessionId, WorkspaceId>,
}

impl Survey {
    fn new(snapshot: ServerSnapshot, registry: &Registry) -> Self {
        let mut verdicts = HashMap::new();
        for session in &snapshot.sessions {
            let id = ObjectId::Session(session.id);
            verdicts.insert(id, judge(&snapshot, registry, id));
        }
        for window in &snapshot.windows {
            let id = ObjectId::Window(window.id);
            verdicts.insert(id, judge(&snapshot, registry, id));
        }
        for pane in &snapshot.panes {
            let id = ObjectId::Pane(pane.id);
            verdicts.insert(id, judge(&snapshot, registry, id));
        }
        let record = registry.server(&snapshot.server);
        let kinds = record
            .into_iter()
            .flat_map(|record| &record.windows)
            .filter_map(|window| Some((window.id, window.kind.clone()?)))
            .collect();
        let workspaces = record
            .into_iter()
            .flat_map(|record| &record.sessions)
            .filter_map(|session| Some((session.id, session.workspace.clone()?)))
            .collect();
        Self {
            snapshot,
            verdicts,
            kinds,
            workspaces,
        }
    }

    /// Ownership of `object`.
    #[must_use]
    pub fn ownership(&self, object: impl Into<ObjectId>) -> Ownership {
        self.verdicts
            .get(&object.into())
            .cloned()
            .unwrap_or(Ownership::NotCraft(NotOwned::Missing))
    }

    /// Whether `object` is Craft's.
    #[must_use]
    pub fn is_craft(&self, object: impl Into<ObjectId>) -> bool {
        self.ownership(object).is_craft()
    }

    /// What Craft uses an owned window for (`shell`, `logs`, …).
    #[must_use]
    pub fn window_kind(&self, window: WindowId) -> Option<&str> {
        self.is_craft(window)
            .then(|| self.kinds.get(&window).map(String::as_str))
            .flatten()
    }

    /// The workspace an owned session belongs to.
    #[must_use]
    pub fn workspace_of(&self, session: SessionId) -> Option<&WorkspaceId> {
        self.is_craft(session)
            .then(|| self.workspaces.get(&session))
            .flatten()
    }

    /// The owned session of `workspace`, if it exists.
    #[must_use]
    pub fn session_of(&self, workspace: &WorkspaceId) -> Option<SessionId> {
        self.snapshot
            .sessions
            .iter()
            .map(|session| session.id)
            .find(|id| self.workspace_of(*id) == Some(workspace))
    }

    /// The session containing `object` (a session contains itself).
    #[must_use]
    pub fn session_containing(&self, object: ObjectId) -> Option<SessionId> {
        match object {
            ObjectId::Session(id) => self.snapshot.session(id).map(|session| session.id),
            ObjectId::Window(id) => self.snapshot.window(id).map(|window| window.session),
            ObjectId::Pane(id) => self.snapshot.pane(id).map(|pane| pane.session),
        }
    }

    /// Every object in `session` (windows and panes) that is not Craft's.
    #[must_use]
    pub fn foreign_in_session(&self, session: SessionId) -> Vec<ObjectId> {
        let mut foreign = Vec::new();
        for window in self.snapshot.windows_of(session) {
            if !self.is_craft(window.id) {
                foreign.push(ObjectId::Window(window.id));
            }
            for pane in self.snapshot.panes_of(window.id) {
                if !self.is_craft(pane.id) {
                    foreign.push(ObjectId::Pane(pane.id));
                }
            }
        }
        foreign
    }

    /// Panes of `window` that are not Craft's.
    #[must_use]
    pub fn foreign_panes(&self, window: WindowId) -> Vec<PaneId> {
        self.snapshot
            .panes_of(window)
            .filter(|pane| !self.is_craft(pane.id))
            .map(|pane| pane.id)
            .collect()
    }
}

/// What [`TmuxGuard::reconcile`] found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Reconciliation {
    /// Whether a server is running.
    pub server_running: bool,
    /// Records of earlier server instances on this socket that were dropped.
    pub stale_servers: Vec<ServerIdentity>,
    /// Recorded objects that no longer exist (closed by the user, or their
    /// program exited).
    pub vanished: Vec<ObjectId>,
    /// Recorded objects that still exist but no longer verify as Craft's
    /// (for example the user removed the tag). Craft stops tracking them and
    /// will not touch them.
    pub disowned: Vec<(ObjectId, NotOwned)>,
}

impl Reconciliation {
    /// Whether anything Craft had recorded is gone.
    #[must_use]
    pub fn lost_anything(&self) -> bool {
        !self.stale_servers.is_empty() || !self.vanished.is_empty() || !self.disowned.is_empty()
    }
}

/// Something cleanup did not close.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftAlone {
    /// The object.
    pub object: ObjectId,
    /// Why it was left.
    pub reason: String,
}

/// The result of a cleanup.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CleanupReport {
    /// Objects that were closed (all proven to be Craft's).
    pub closed: Vec<ObjectId>,
    /// Objects that were deliberately left, with the reason.
    pub left: Vec<LeftAlone>,
}

/// Which part of a server a cleanup covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CleanupScope {
    /// One session.
    Session(SessionId),
    /// The whole server.
    Server,
}

/// The ownership-checked gateway to one tmux server.
#[derive(Debug)]
pub struct TmuxGuard<E> {
    client: TmuxClient<E>,
    registry: SharedRegistry,
}

impl<E> Clone for TmuxGuard<E> {
    fn clone(&self) -> Self {
        Self {
            client: self.client.clone(),
            registry: Arc::clone(&self.registry),
        }
    }
}

fn option(name: &str) -> Result<OptionName, TmuxError> {
    OptionName::new(name)
}

impl<E: TmuxExec> TmuxGuard<E> {
    /// A guard for the server `client` addresses, recording in `registry`.
    #[must_use]
    pub fn new(client: TmuxClient<E>, registry: SharedRegistry) -> Self {
        Self { client, registry }
    }

    /// Loads the registry at `path` and builds a guard.
    ///
    /// # Errors
    /// The errors of [`Registry::load`].
    pub async fn open(
        client: TmuxClient<E>,
        registry_path: impl Into<std::path::PathBuf>,
    ) -> Result<Self, TmuxError> {
        let registry = Registry::load(registry_path).await?;
        Ok(Self::new(client, Arc::new(Mutex::new(registry))))
    }

    /// The underlying client, for inspection and creation-free reads.
    #[must_use]
    pub fn client(&self) -> &TmuxClient<E> {
        &self.client
    }

    /// The registry.
    #[must_use]
    pub fn registry(&self) -> &SharedRegistry {
        &self.registry
    }

    /// Snapshot of the server with ownership of every object.
    ///
    /// # Errors
    /// [`TmuxError::NoServer`] and the errors of
    /// [`TmuxClient::snapshot`].
    pub async fn survey(&self) -> Result<Survey, TmuxError> {
        let snapshot = self.client.snapshot().await?;
        let mut registry = self.registry.lock().await;
        registry.refresh().await;
        Ok(Survey::new(snapshot, &registry))
    }

    /// Like [`TmuxGuard::survey`], `None` when no server is running.
    ///
    /// # Errors
    /// Every error other than [`TmuxError::NoServer`].
    pub async fn survey_if_running(&self) -> Result<Option<Survey>, TmuxError> {
        match self.survey().await {
            Ok(survey) => Ok(Some(survey)),
            Err(TmuxError::NoServer { .. }) => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Ownership of one object, checked now.
    ///
    /// # Errors
    /// The errors of [`TmuxGuard::survey`].
    pub async fn ownership(&self, object: impl Into<ObjectId>) -> Result<Ownership, TmuxError> {
        Ok(self.survey().await?.ownership(object))
    }

    fn mint(survey: &Survey, object: ObjectId) -> Result<OwnershipProof, TmuxError> {
        match survey.ownership(object) {
            Ownership::Craft => Ok(OwnershipProof {
                object,
                server: survey.snapshot.server.clone(),
            }),
            Ownership::NotCraft(reason) => Err(TmuxError::refused(format!(
                "{object} is not a Craft-managed tmux object: {}",
                reason.describe()
            ))),
        }
    }

    /// Proves that `object` is Craft's, or refuses.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] with the reason when it is not, and the errors
    /// of [`TmuxGuard::survey`].
    pub async fn prove(&self, object: impl Into<ObjectId>) -> Result<OwnershipProof, TmuxError> {
        let survey = self.survey().await?;
        Self::mint(&survey, object.into())
    }

    /// Brings the registry in line with the live server.
    ///
    /// Records of earlier server instances on the same socket are dropped
    /// (their identifiers mean nothing now), as are records of objects that
    /// no longer exist or no longer verify. When no server is running, the
    /// records of a Craft-chosen socket are dropped; records for the user's
    /// default server are kept until a server answers there again. Nothing
    /// in tmux is changed.
    ///
    /// # Errors
    /// Execution, parse and registry I/O errors. A missing server is not an
    /// error.
    pub async fn reconcile(&self) -> Result<Reconciliation, TmuxError> {
        let snapshot = self.client.snapshot_if_running().await?;
        let selector = self.selector();
        let mut registry = self.registry.lock().await;
        registry.refresh().await;
        let mut report = Reconciliation {
            server_running: snapshot.is_some(),
            ..Reconciliation::default()
        };
        let Some(snapshot) = snapshot else {
            // Without a server every recorded identifier of this socket is
            // meaningless. For the user's default server we cannot tell which
            // socket "default" meant when the record was made, so those
            // records wait until a server answers.
            if !self.client.socket().is_default() {
                let stale: Vec<ServerIdentity> = registry
                    .servers()
                    .iter()
                    .filter(|record| record.selector == selector)
                    .map(|record| record.server.clone())
                    .collect();
                if !stale.is_empty() {
                    registry.update(|edit| edit.drop_servers(&stale)).await?;
                }
                report.stale_servers = stale;
            }
            return Ok(report);
        };

        let live = snapshot.server.clone();
        let stale: Vec<ServerIdentity> = registry
            .servers()
            .iter()
            .filter(|record| {
                record.server != live
                    && (record.server.socket_path == live.socket_path
                        || (record.selector == selector && !self.client.socket().is_default()))
            })
            .map(|record| record.server.clone())
            .collect();
        let mut recorded: Vec<ObjectId> = Vec::new();
        if let Some(record) = registry.server(&live) {
            recorded.extend(record.sessions.iter().map(|s| ObjectId::Session(s.id)));
            recorded.extend(record.windows.iter().map(|w| ObjectId::Window(w.id)));
            recorded.extend(record.panes.iter().map(|p| ObjectId::Pane(p.id)));
        }
        for object in recorded {
            match judge(&snapshot, &registry, object) {
                Ownership::Craft => {}
                Ownership::NotCraft(NotOwned::Missing) => report.vanished.push(object),
                Ownership::NotCraft(reason) => report.disowned.push((object, reason)),
            }
        }
        report.stale_servers = stale;
        if report.lost_anything() {
            let forget: Vec<ObjectId> = report
                .vanished
                .iter()
                .copied()
                .chain(report.disowned.iter().map(|(object, _)| *object))
                .collect();
            let stale = report.stale_servers.clone();
            registry
                .update(|edit| {
                    edit.drop_servers(&stale);
                    for object in forget {
                        edit.forget_exactly(&live, object);
                    }
                })
                .await?;
        }
        Ok(report)
    }

    fn selector(&self) -> String {
        selector_key(self.client.socket())
    }

    /// Tags the objects of `created` and records them. `session`/`window`
    /// say which levels this call created (a split creates only the pane).
    async fn adopt(
        &self,
        created: Created,
        session: Option<(&NewSession, Option<&WorkspaceId>)>,
        window: Option<Option<&str>>,
    ) -> Result<Created, TmuxError> {
        let adopted = self.adopt_inner(created, session, window).await;
        adopted.map_err(|error| {
            // Without both witnesses Craft cannot prove ownership later, so
            // it must not close the object now either. Say so plainly.
            TmuxError::refused(format!(
                "{} was created but could not be recorded as Craft's ({error}); it was left in \
                 place and Craft will not close it",
                created.pane
            ))
        })
    }

    async fn adopt_inner(
        &self,
        created: Created,
        session: Option<(&NewSession, Option<&WorkspaceId>)>,
        window: Option<Option<&str>>,
    ) -> Result<Created, TmuxError> {
        let owner = self.registry.lock().await.owner().clone();
        let owner_name = option(TAG_OWNER)?;
        let mut tags: Vec<(OptionScope, OptionName, String)> = Vec::new();
        if let Some((_, workspace)) = session {
            let scope = OptionScope::Session(created.session);
            tags.push((scope, option(TAG_SESSION)?, created.session.to_string()));
            tags.push((scope, owner_name.clone(), owner.as_str().to_owned()));
            if let Some(workspace) = workspace {
                tags.push((scope, option(TAG_WORKSPACE)?, workspace.stable_hash()));
            }
        }
        if window.is_some() {
            let scope = OptionScope::Window(created.window);
            tags.push((scope, option(TAG_WINDOW)?, created.window.to_string()));
            tags.push((scope, owner_name.clone(), owner.as_str().to_owned()));
        }
        let scope = OptionScope::Pane(created.pane);
        tags.push((scope, option(TAG_PANE)?, created.pane.to_string()));
        tags.push((scope, owner_name, owner.as_str().to_owned()));
        self.client.set_options(&tags).await?;

        let server = self.client.server_identity().await?;
        let selector = self.selector();
        let mut registry = self.registry.lock().await;
        registry
            .update(|edit| {
                edit.touch_server(&server, &selector);
                if let Some((spec, workspace)) = session {
                    edit.record_session(
                        &server,
                        SessionRecord {
                            id: created.session,
                            name: spec.name.clone(),
                            workspace: workspace.cloned(),
                            config: Vec::new(),
                        },
                    );
                }
                if let Some(kind) = window {
                    edit.record_window(
                        &server,
                        WindowRecord {
                            id: created.window,
                            session: created.session,
                            kind: kind.map(ToOwned::to_owned),
                        },
                    );
                }
                edit.record_pane(
                    &server,
                    PaneRecord {
                        id: created.pane,
                        window: created.window,
                    },
                );
            })
            .await?;
        Ok(created)
    }

    async fn prepare_to_create(&self) -> Result<(), TmuxError> {
        // The owner token must be on disk before any object carries it.
        self.registry.lock().await.ensure_persisted().await
    }

    /// Creates a detached session and marks it, its first window and its
    /// first pane as Craft's.
    ///
    /// # Errors
    /// [`TmuxError::DuplicateSession`], [`TmuxError::Refused`] when the
    /// session was created but could not be recorded, and the errors of
    /// [`TmuxClient::new_session`].
    pub async fn create_session(
        &self,
        spec: &NewSession,
        workspace: Option<&WorkspaceId>,
        window_kind: Option<&str>,
    ) -> Result<Created, TmuxError> {
        self.prepare_to_create().await?;
        let created = self.client.new_session(spec).await?;
        self.adopt(created, Some((spec, workspace)), Some(window_kind))
            .await
    }

    async fn check_authority(
        &self,
        authority: &Authority<'_>,
        target: ObjectId,
    ) -> Result<(), TmuxError> {
        match authority {
            Authority::UserRequest(_) => Ok(()),
            Authority::Owned(proof) => {
                if proof.object != target {
                    return Err(TmuxError::refused(format!(
                        "the proof is for {}, not for {target}",
                        proof.object
                    )));
                }
                // Identifiers are reused by a restarted server, so the proof
                // is checked against the live server every time.
                let survey = self.survey().await?;
                if survey.snapshot.server != proof.server {
                    return Err(TmuxError::refused(format!(
                        "the tmux server restarted since {target} was verified"
                    )));
                }
                Self::mint(&survey, target).map(drop)
            }
        }
    }

    /// Creates a window in an existing session and marks it as Craft's.
    ///
    /// `authority` covers the *session*: a proof that it is Craft's, or the
    /// user's explicit request to open a window in their own session.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] and the errors of [`TmuxClient::new_window`].
    pub async fn create_window(
        &self,
        spec: &NewWindow,
        kind: Option<&str>,
        authority: Authority<'_>,
    ) -> Result<Created, TmuxError> {
        self.check_authority(&authority, spec.session.into())
            .await?;
        self.prepare_to_create().await?;
        let created = self.client.new_window(spec).await?;
        self.adopt(created, None, Some(kind)).await
    }

    /// Splits a pane and marks the new pane as Craft's.
    ///
    /// `authority` covers the pane being split (splitting shrinks it).
    ///
    /// # Errors
    /// [`TmuxError::Refused`] and the errors of [`TmuxClient::split_pane`].
    pub async fn split_pane(
        &self,
        spec: &SplitPane,
        authority: Authority<'_>,
    ) -> Result<Created, TmuxError> {
        self.check_authority(&authority, spec.target.into()).await?;
        self.prepare_to_create().await?;
        let created = self.client.split_pane(spec).await?;
        self.adopt(created, None, None).await
    }

    /// Runs a program in a new window or pane (see
    /// [`TmuxClient::run_in_pane`]) and marks what was created as Craft's.
    ///
    /// `authority` covers the session (new window) or the pane being split.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] and the errors of
    /// [`TmuxClient::run_in_pane`].
    pub async fn run(
        &self,
        spec: &RunSpec,
        kind: Option<&str>,
        authority: Authority<'_>,
    ) -> Result<Created, TmuxError> {
        let (target, new_window): (ObjectId, bool) = match &spec.placement {
            super::client::RunPlacement::NewWindow { session, .. } => ((*session).into(), true),
            super::client::RunPlacement::Split { target, .. } => ((*target).into(), false),
        };
        self.check_authority(&authority, target).await?;
        self.prepare_to_create().await?;
        let created = self.client.run_in_pane(spec).await?;
        self.adopt(created, None, new_window.then_some(kind)).await
    }

    // ----- changes to existing objects -----

    /// Renames a window.
    ///
    /// # Errors
    /// [`TmuxError::Refused`], [`TmuxError::InvalidArgument`] and execution
    /// errors.
    pub async fn rename_window(
        &self,
        window: WindowId,
        name: &str,
        authority: Authority<'_>,
    ) -> Result<(), TmuxError> {
        self.check_authority(&authority, window.into()).await?;
        self.client.rename_window(window, name).await
    }

    /// Resizes a pane.
    ///
    /// # Errors
    /// [`TmuxError::Refused`], [`TmuxError::InvalidArgument`] and execution
    /// errors.
    pub async fn resize_pane(
        &self,
        pane: PaneId,
        resize: Resize,
        authority: Authority<'_>,
    ) -> Result<(), TmuxError> {
        self.check_authority(&authority, pane.into()).await?;
        self.client.resize_pane(pane, resize).await
    }

    /// Applies a layout to a window (this resizes every pane in it).
    ///
    /// With an ownership proof the window must not contain panes Craft did
    /// not create; rearranging those needs the user's explicit request.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] and execution errors.
    pub async fn select_layout(
        &self,
        window: WindowId,
        layout: LayoutPreset,
        authority: Authority<'_>,
    ) -> Result<(), TmuxError> {
        self.check_authority(&authority, window.into()).await?;
        if matches!(authority, Authority::Owned(_)) {
            let foreign = self.survey().await?.foreign_panes(window);
            if let Some(pane) = foreign.first() {
                return Err(TmuxError::refused(format!(
                    "{window} contains {pane}, which Craft did not create; its layout was not \
                     changed"
                )));
            }
        }
        self.client.select_layout(window, layout).await
    }

    /// Types literal text into a pane.
    ///
    /// # Errors
    /// [`TmuxError::Refused`], [`TmuxError::InvalidArgument`] and execution
    /// errors.
    pub async fn send_text(
        &self,
        pane: PaneId,
        send: &SendText,
        authority: Authority<'_>,
    ) -> Result<(), TmuxError> {
        self.check_authority(&authority, pane.into()).await?;
        self.client.send_text(pane, send).await
    }

    /// Sends named keys to a pane.
    ///
    /// # Errors
    /// [`TmuxError::Refused`], [`TmuxError::InvalidArgument`] and execution
    /// errors.
    pub async fn send_keys(
        &self,
        pane: PaneId,
        keys: &[Key],
        authority: Authority<'_>,
    ) -> Result<(), TmuxError> {
        self.check_authority(&authority, pane.into()).await?;
        self.client.send_keys(pane, keys).await
    }

    /// Detaches every client from a session; returns how many there were.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] and execution errors.
    pub async fn detach_clients(
        &self,
        session: SessionId,
        authority: Authority<'_>,
    ) -> Result<usize, TmuxError> {
        self.check_authority(&authority, session.into()).await?;
        self.client.detach_clients(session).await
    }

    fn option_target(scope: OptionScope) -> ObjectId {
        match scope {
            OptionScope::Session(id) => id.into(),
            OptionScope::Window(id) => id.into(),
            OptionScope::Pane(id) => id.into(),
        }
    }

    fn check_user_option(name: &OptionName) -> Result<(), TmuxError> {
        if !name.is_user_option() {
            return Err(TmuxError::refused(format!(
                "`{}` is a tmux option, not a user option; Craft only sets the documented managed \
                 options",
                name.as_str()
            )));
        }
        if name.as_str().starts_with("@craft-") {
            // The ownership marks are written when an object is created and
            // by nothing else.
            return Err(TmuxError::refused(format!(
                "`{}` is reserved for Craft's ownership marks",
                name.as_str()
            )));
        }
        Ok(())
    }

    /// Sets a user option (`@name`) on a session, window or pane.
    ///
    /// Only user options can be set this way, and never the `@craft-…`
    /// ownership marks.
    ///
    /// # Errors
    /// [`TmuxError::Refused`], [`TmuxError::InvalidArgument`] and execution
    /// errors.
    pub async fn set_user_option(
        &self,
        scope: OptionScope,
        name: &OptionName,
        value: &str,
        authority: Authority<'_>,
    ) -> Result<(), TmuxError> {
        Self::check_user_option(name)?;
        self.check_authority(&authority, Self::option_target(scope))
            .await?;
        self.client.set_option(scope, name, value).await
    }

    /// Removes a user option (`@name`) from a session, window or pane.
    ///
    /// # Errors
    /// As [`TmuxGuard::set_user_option`].
    pub async fn unset_user_option(
        &self,
        scope: OptionScope,
        name: &OptionName,
        authority: Authority<'_>,
    ) -> Result<(), TmuxError> {
        Self::check_user_option(name)?;
        self.check_authority(&authority, Self::option_target(scope))
            .await?;
        self.client.unset_option(scope, name).await
    }

    /// Makes a window current. Always an explicit user request: this is the
    /// one operation whose whole purpose is to move focus.
    ///
    /// # Errors
    /// Execution errors.
    pub async fn select_window(
        &self,
        window: WindowId,
        _request: ExplicitRequest,
    ) -> Result<(), TmuxError> {
        self.client.select_window(window).await
    }

    /// Makes a pane active. Always an explicit user request.
    ///
    /// # Errors
    /// Execution errors.
    pub async fn select_pane(
        &self,
        pane: PaneId,
        _request: ExplicitRequest,
    ) -> Result<(), TmuxError> {
        self.client.select_pane(pane).await
    }

    // ----- destructive operations -----

    fn confirmation_covers(
        confirmation: &Confirmation,
        object: ObjectId,
        survey: &Survey,
    ) -> Result<(), TmuxError> {
        let covered = match confirmation.scope() {
            ConfirmScope::Object(confirmed) => *confirmed == object,
            ConfirmScope::Workspace(workspace) => survey
                .session_containing(object)
                .is_some_and(|session| survey.workspace_of(session) == Some(workspace)),
            ConfirmScope::EverythingOwned => true,
        };
        if covered {
            Ok(())
        } else {
            Err(TmuxError::refused(format!(
                "closing {object} was not confirmed (the confirmation covers something else)"
            )))
        }
    }

    /// Everything a destructive command on `object` must satisfy, checked
    /// against a snapshot taken now.
    fn authorize_destruction(
        survey: &Survey,
        proof: &OwnershipProof,
        confirmation: &Confirmation,
    ) -> Result<(), TmuxError> {
        let object = proof.object;
        if survey.snapshot.server != proof.server {
            return Err(TmuxError::refused(format!(
                "the tmux server restarted since {object} was verified; nothing was closed"
            )));
        }
        // Re-check ownership now: the proof says what was true earlier.
        Self::mint(survey, object)?;
        Self::confirmation_covers(confirmation, object, survey)?;

        let Some(session) = survey.session_containing(object) else {
            return Err(TmuxError::refused(format!("{object} no longer exists")));
        };
        // What would disappear with it?
        let doomed: Vec<PaneId> = match object {
            ObjectId::Pane(pane) => vec![pane],
            ObjectId::Window(window) => survey
                .snapshot
                .panes_of(window)
                .map(|pane| pane.id)
                .collect(),
            ObjectId::Session(session) => survey
                .snapshot
                .windows_of(session)
                .flat_map(|window| survey.snapshot.panes_of(window.id))
                .map(|pane| pane.id)
                .collect(),
        };
        if let Some(foreign) = doomed.iter().find(|pane| !survey.is_craft(**pane)) {
            return Err(TmuxError::refused(format!(
                "closing {object} would also close {foreign}, which Craft did not create"
            )));
        }
        if let ObjectId::Session(session) = object
            && let Some(foreign) = survey.foreign_in_session(session).first()
        {
            return Err(TmuxError::refused(format!(
                "session {session} contains {foreign}, which Craft did not create"
            )));
        }
        // tmux ends a session when its last pane closes. That must not
        // happen to a session Craft does not own.
        let survivors = survey
            .snapshot
            .windows_of(session)
            .flat_map(|window| survey.snapshot.panes_of(window.id))
            .filter(|pane| !doomed.contains(&pane.id))
            .count();
        if survivors == 0 && !survey.is_craft(session) {
            return Err(TmuxError::refused(format!(
                "closing {object} would end session {session}, which Craft does not own"
            )));
        }
        Ok(())
    }

    async fn destroy(
        &self,
        proof: OwnershipProof,
        confirmation: &Confirmation,
    ) -> Result<(), TmuxError> {
        let survey = self.survey().await?;
        Self::authorize_destruction(&survey, &proof, confirmation)?;
        let object = proof.object;
        let killed = match object {
            ObjectId::Pane(pane) => self.client.kill_pane(pane).await,
            ObjectId::Window(window) => self.client.kill_window(window).await,
            ObjectId::Session(session) => self.client.kill_session(session).await,
        };
        match killed {
            Ok(()) => {}
            // Gone between the check and the command: the goal is reached.
            Err(error) if error.is_gone() => {}
            Err(error) => return Err(error),
        }
        tracing::info!(%object, "closed a Craft-managed tmux object");
        let server = proof.server;
        self.registry
            .lock()
            .await
            .update(|edit| edit.forget(&server, object))
            .await
    }

    /// Closes a pane Craft created.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when the proof is not for a pane, has gone
    /// stale, the confirmation does not cover it, or closing it would end a
    /// session Craft does not own; execution errors.
    pub async fn kill_pane(
        &self,
        proof: OwnershipProof,
        confirmation: &Confirmation,
    ) -> Result<(), TmuxError> {
        if !matches!(proof.object, ObjectId::Pane(_)) {
            return Err(TmuxError::refused("the proof is not for a pane"));
        }
        self.destroy(proof, confirmation).await
    }

    /// Closes a window Craft created, provided every pane in it is Craft's.
    ///
    /// # Errors
    /// As [`TmuxGuard::kill_pane`]; also refused when the window holds a
    /// pane Craft did not create.
    pub async fn kill_window(
        &self,
        proof: OwnershipProof,
        confirmation: &Confirmation,
    ) -> Result<(), TmuxError> {
        if !matches!(proof.object, ObjectId::Window(_)) {
            return Err(TmuxError::refused("the proof is not for a window"));
        }
        self.destroy(proof, confirmation).await
    }

    /// Ends a session Craft created, provided everything in it is Craft's.
    ///
    /// # Errors
    /// As [`TmuxGuard::kill_pane`]; also refused when the session holds any
    /// window or pane Craft did not create.
    pub async fn kill_session(
        &self,
        proof: OwnershipProof,
        confirmation: &Confirmation,
    ) -> Result<(), TmuxError> {
        if !matches!(proof.object, ObjectId::Session(_)) {
            return Err(TmuxError::refused("the proof is not for a session"));
        }
        self.destroy(proof, confirmation).await
    }

    /// Replaces the program of a pane Craft created (the running program is
    /// killed).
    ///
    /// # Errors
    /// As [`TmuxGuard::kill_pane`], plus [`TmuxError::InvalidArgument`].
    pub async fn respawn_pane(
        &self,
        proof: OwnershipProof,
        confirmation: &Confirmation,
        start_dir: &std::path::Path,
        program: &PaneCommand,
    ) -> Result<(), TmuxError> {
        let ObjectId::Pane(pane) = proof.object else {
            return Err(TmuxError::refused("the proof is not for a pane"));
        };
        let survey = self.survey().await?;
        if survey.snapshot.server != proof.server {
            return Err(TmuxError::refused(
                "the tmux server restarted since the pane was verified",
            ));
        }
        Self::mint(&survey, proof.object)?;
        Self::confirmation_covers(confirmation, proof.object, &survey)?;
        self.client.respawn_pane(pane, start_dir, program).await
    }

    /// Closes everything in `scope` that Craft can prove it owns, and
    /// reports what it left alone and why.
    ///
    /// A session is ended as a whole only when the session and everything
    /// in it is Craft's. Otherwise fully-owned windows are closed, then
    /// individual owned panes, and anything that would take a foreign
    /// object or a foreign session with it is left.
    ///
    /// # Errors
    /// [`TmuxError::Refused`] when the confirmation does not cover the
    /// scope; execution, parse and registry errors. A missing server is an
    /// empty report.
    pub async fn cleanup(
        &self,
        scope: CleanupScope,
        confirmation: &Confirmation,
    ) -> Result<CleanupReport, TmuxError> {
        let mut report = CleanupReport::default();
        let Some(survey) = self.survey_if_running().await? else {
            return Ok(report);
        };
        let sessions: Vec<SessionId> = match scope {
            CleanupScope::Session(session) => {
                if survey.snapshot.session(session).is_none() {
                    return Ok(report);
                }
                vec![session]
            }
            CleanupScope::Server => survey.snapshot.sessions.iter().map(|s| s.id).collect(),
        };
        let scope_confirmed = match (confirmation.scope(), scope) {
            (ConfirmScope::EverythingOwned, _) => true,
            (
                ConfirmScope::Object(ObjectId::Session(confirmed)),
                CleanupScope::Session(session),
            ) => *confirmed == session,
            (ConfirmScope::Workspace(workspace), CleanupScope::Session(session)) => {
                survey.workspace_of(session) == Some(workspace)
            }
            _ => false,
        };
        if !scope_confirmed {
            return Err(TmuxError::refused(
                "this cleanup was not confirmed (the confirmation covers something else)",
            ));
        }
        // Each kill is authorised individually below; the scope check above
        // is what the user agreed to.
        let everything = Confirmation::by_user(ConfirmScope::EverythingOwned);

        for session in sessions {
            let foreign = survey.foreign_in_session(session);
            if survey.is_craft(session) && foreign.is_empty() {
                let members: Vec<ObjectId> = survey
                    .snapshot
                    .windows_of(session)
                    .flat_map(|window| {
                        std::iter::once(ObjectId::Window(window.id)).chain(
                            survey
                                .snapshot
                                .panes_of(window.id)
                                .map(|pane| ObjectId::Pane(pane.id)),
                        )
                    })
                    .collect();
                match self.close(session.into(), &everything).await {
                    Ok(()) => {
                        report.closed.push(session.into());
                        report.closed.extend(members);
                    }
                    Err(error) => report.left.push(LeftAlone {
                        object: session.into(),
                        reason: error.to_string(),
                    }),
                }
                continue;
            }

            for window in survey.snapshot.windows_of(session) {
                let panes: Vec<PaneId> = survey
                    .snapshot
                    .panes_of(window.id)
                    .map(|pane| pane.id)
                    .collect();
                let foreign_panes = survey.foreign_panes(window.id);
                if survey.is_craft(window.id) && foreign_panes.is_empty() {
                    match self.close(window.id.into(), &everything).await {
                        Ok(()) => {
                            report.closed.push(window.id.into());
                            report
                                .closed
                                .extend(panes.iter().map(|p| ObjectId::Pane(*p)));
                        }
                        Err(error) => report.left.push(LeftAlone {
                            object: window.id.into(),
                            reason: error.to_string(),
                        }),
                    }
                    continue;
                }
                for pane in &panes {
                    if !survey.is_craft(*pane) {
                        // Only worth reporting inside something of Craft's.
                        if survey.is_craft(window.id) || survey.is_craft(session) {
                            let Ownership::NotCraft(reason) = survey.ownership(*pane) else {
                                continue;
                            };
                            report.left.push(LeftAlone {
                                object: (*pane).into(),
                                reason: reason.describe(),
                            });
                        }
                        continue;
                    }
                    match self.close((*pane).into(), &everything).await {
                        Ok(()) => report.closed.push((*pane).into()),
                        Err(error) => report.left.push(LeftAlone {
                            object: (*pane).into(),
                            reason: error.to_string(),
                        }),
                    }
                }
                if survey.is_craft(window.id) {
                    report.left.push(LeftAlone {
                        object: window.id.into(),
                        reason: "it still holds panes Craft did not create".to_owned(),
                    });
                } else if survey.is_craft(session) {
                    let Ownership::NotCraft(reason) = survey.ownership(window.id) else {
                        continue;
                    };
                    report.left.push(LeftAlone {
                        object: window.id.into(),
                        reason: reason.describe(),
                    });
                }
            }
            if survey.is_craft(session) {
                report.left.push(LeftAlone {
                    object: session.into(),
                    reason: "it still contains windows or panes Craft did not create".to_owned(),
                });
            }
        }
        Ok(report)
    }

    /// Proves and closes one object.
    async fn close(&self, object: ObjectId, confirmation: &Confirmation) -> Result<(), TmuxError> {
        let proof = self.prove(object).await?;
        self.destroy(proof, confirmation).await
    }
}

/// The registry key of a socket selector.
#[must_use]
pub fn selector_key(socket: &super::exec::SocketSelector) -> String {
    match socket {
        super::exec::SocketSelector::Default => "default".to_owned(),
        super::exec::SocketSelector::Named(name) => format!("name:{name}"),
        super::exec::SocketSelector::Path(path) => format!("path:{}", path.display()),
    }
}

#[cfg(test)]
mod tests;
