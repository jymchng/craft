//! The local registry of tmux objects Craft created (PRD 07 §8.6 rule 7).
//!
//! A JSON file, versioned, written atomically with mode `0600`. Its path is
//! supplied by the host: this module does not decide where state lives.
//!
//! Entries are keyed by the identity of the server that issued the
//! identifiers (socket path, process id, start time), because tmux restarts
//! identifiers from zero in a new server. An identifier recorded under one
//! server identity says nothing about another.
//!
//! The registry is one of two independent witnesses of ownership (the other
//! is the tag on the object itself, see [`super::ownership`]). Every failure
//! mode therefore errs towards "not owned":
//!
//! * a missing file is an empty registry;
//! * an unreadable or malformed file is moved aside (never deleted) and
//!   replaced by an empty registry;
//! * a file written by a newer version of Craft is left untouched and the
//!   registry refuses to load.
//!
//! Losing an entry can only make Craft *leave something alone*.
//!
//! # Concurrency
//!
//! Each change re-reads the file, applies the change and replaces the file
//! with a rename, so two TUI instances sharing a registry see each other's
//! entries. There is no cross-process lock: two changes within the same few
//! milliseconds can lose one entry. That is the safe direction described
//! above, and it is listed as a limitation in `docs/tui/tmux.md`.

use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;

use super::error::TmuxError;
use super::format::ServerIdentity;
use super::ids::{ObjectId, PaneId, SessionId, WindowId, WorkspaceId};

/// Version of the registry file format written by this build.
pub const REGISTRY_VERSION: u32 = 1;
/// Largest registry file that is read.
const MAX_REGISTRY_BYTES: u64 = 4 * 1024 * 1024;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A random token that marks objects created through one registry.
///
/// It is not a secret (tmux shows it to anyone who can read the option). It
/// only distinguishes this Craft installation's objects from another's.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OwnerToken(String);

impl OwnerToken {
    /// A fresh random token (32 hexadecimal digits).
    #[must_use]
    pub fn generate() -> Self {
        let a = RandomState::new().build_hasher().finish();
        let b = RandomState::new().build_hasher().finish();
        Self(format!("{a:016x}{b:016x}"))
    }

    /// The token text.
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn is_well_formed(&self) -> bool {
        self.0.len() == 32 && self.0.bytes().all(|b| b.is_ascii_hexdigit())
    }
}

/// An option Craft set on a managed session, with what it replaced.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppliedOption {
    /// Option name.
    pub name: String,
    /// The value Craft set.
    pub value: String,
    /// The session-local value before, `None` when the option was inherited.
    pub previous: Option<String>,
}

/// A session Craft created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionRecord {
    /// tmux session identifier.
    pub id: SessionId,
    /// The name it was created with.
    pub name: String,
    /// The Craft workspace it belongs to, if any.
    pub workspace: Option<WorkspaceId>,
    /// Managed configuration applied to it (see [`super::config`]).
    #[serde(default)]
    pub config: Vec<AppliedOption>,
}

/// A window Craft created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WindowRecord {
    /// tmux window identifier.
    pub id: WindowId,
    /// The session it was created in (possibly a user's session).
    pub session: SessionId,
    /// What Craft uses it for (`shell`, `logs`, …), if anything.
    pub kind: Option<String>,
}

/// A pane Craft created.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaneRecord {
    /// tmux pane identifier.
    pub id: PaneId,
    /// The window it was created in.
    pub window: WindowId,
}

/// Everything Craft created in one server instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerRecord {
    /// Which server instance.
    pub server: ServerIdentity,
    /// How the server was addressed when the record was made (`default`,
    /// `name:<socket name>` or `path:<socket path>`). It lets records of a
    /// Craft-chosen socket be recognised as stale when no server answers.
    #[serde(default)]
    pub selector: String,
    /// Sessions.
    #[serde(default)]
    pub sessions: Vec<SessionRecord>,
    /// Windows.
    #[serde(default)]
    pub windows: Vec<WindowRecord>,
    /// Panes.
    #[serde(default)]
    pub panes: Vec<PaneRecord>,
}

impl ServerRecord {
    fn new(server: ServerIdentity) -> Self {
        Self {
            server,
            selector: String::new(),
            sessions: Vec::new(),
            windows: Vec::new(),
            panes: Vec::new(),
        }
    }

    /// Whether `object` is recorded.
    #[must_use]
    pub fn contains(&self, object: ObjectId) -> bool {
        match object {
            ObjectId::Session(id) => self.sessions.iter().any(|s| s.id == id),
            ObjectId::Window(id) => self.windows.iter().any(|w| w.id == id),
            ObjectId::Pane(id) => self.panes.iter().any(|p| p.id == id),
        }
    }

    fn is_empty(&self) -> bool {
        self.sessions.is_empty() && self.windows.is_empty() && self.panes.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RegistryFile {
    version: u32,
    owner: OwnerToken,
    #[serde(default)]
    servers: Vec<ServerRecord>,
}

/// How the registry came to be when it was loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadOutcome {
    /// There was no file; the registry is empty and nothing was written.
    Empty,
    /// The file was read.
    Loaded,
    /// The file could not be used. It was moved to `backup` and the registry
    /// starts empty, so nothing that existed before is considered owned.
    Recovered {
        /// Where the unusable file went.
        backup: PathBuf,
        /// Why it was unusable.
        reason: String,
    },
}

/// The registry of Craft-created tmux objects.
#[derive(Debug)]
pub struct Registry {
    path: PathBuf,
    data: RegistryFile,
    outcome: LoadOutcome,
    persisted: bool,
}

enum Read {
    Missing,
    Parsed(RegistryFile),
    Unusable(String),
}

impl Registry {
    /// Loads the registry at `path` (an absolute path chosen by the host).
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] for a relative path,
    /// [`TmuxError::Refused`] for a file from a newer Craft, and
    /// [`TmuxError::Io`] when the file cannot be read or moved aside.
    pub async fn load(path: impl Into<PathBuf>) -> Result<Self, TmuxError> {
        let path = path.into();
        if !path.is_absolute() || path.file_name().is_none() {
            return Err(TmuxError::invalid(
                "registry path",
                "it must be an absolute file path",
            ));
        }
        let empty = || RegistryFile {
            version: REGISTRY_VERSION,
            owner: OwnerToken::generate(),
            servers: Vec::new(),
        };
        match Self::read(&path).await? {
            Read::Missing => Ok(Self {
                path,
                data: empty(),
                outcome: LoadOutcome::Empty,
                persisted: false,
            }),
            Read::Parsed(data) => Ok(Self {
                path,
                data,
                outcome: LoadOutcome::Loaded,
                persisted: true,
            }),
            Read::Unusable(reason) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_secs());
                let mut backup = path.clone().into_os_string();
                backup.push(format!(".corrupt-{stamp}"));
                let backup = PathBuf::from(backup);
                tokio::fs::rename(&path, &backup)
                    .await
                    .map_err(|error| TmuxError::io("moving an unusable registry aside", &error))?;
                tracing::warn!(reason, backup = %backup.display(), "tmux registry was unusable");
                Ok(Self {
                    path,
                    data: empty(),
                    outcome: LoadOutcome::Recovered { backup, reason },
                    persisted: false,
                })
            }
        }
    }

    async fn read(path: &Path) -> Result<Read, TmuxError> {
        let metadata = match tokio::fs::metadata(path).await {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Read::Missing),
            Err(error) => return Err(TmuxError::io("reading the tmux registry", &error)),
        };
        if !metadata.is_file() {
            return Err(TmuxError::invalid(
                "registry path",
                "it exists and is not a regular file",
            ));
        }
        if metadata.len() > MAX_REGISTRY_BYTES {
            return Ok(Read::Unusable("the file is implausibly large".to_owned()));
        }
        let bytes = match tokio::fs::read(path).await {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Read::Missing),
            Err(error) => return Err(TmuxError::io("reading the tmux registry", &error)),
        };
        // Look at the version before the full shape, so that a newer format
        // is recognised as such instead of being called corrupt.
        let value: serde_json::Value = match serde_json::from_slice(&bytes) {
            Ok(value) => value,
            Err(error) => return Ok(Read::Unusable(format!("it is not JSON: {error}"))),
        };
        match value.get("version").and_then(serde_json::Value::as_u64) {
            Some(version) if version > u64::from(REGISTRY_VERSION) => {
                return Err(TmuxError::refused(format!(
                    "the tmux registry {} has format version {version}, newer than this Craft \
                     understands ({REGISTRY_VERSION}); it was left untouched",
                    path.display()
                )));
            }
            Some(version) if version == u64::from(REGISTRY_VERSION) => {}
            _ => return Ok(Read::Unusable("it has no valid format version".to_owned())),
        }
        match serde_json::from_value::<RegistryFile>(value) {
            Ok(data) if data.owner.is_well_formed() => Ok(Read::Parsed(data)),
            Ok(_) => Ok(Read::Unusable("the owner token is malformed".to_owned())),
            Err(error) => Ok(Read::Unusable(format!("unexpected contents: {error}"))),
        }
    }

    /// The file path.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// How the registry was obtained.
    #[must_use]
    pub const fn outcome(&self) -> &LoadOutcome {
        &self.outcome
    }

    /// The owner token of this registry.
    #[must_use]
    pub const fn owner(&self) -> &OwnerToken {
        &self.data.owner
    }

    /// All recorded server instances.
    #[must_use]
    pub fn servers(&self) -> &[ServerRecord] {
        &self.data.servers
    }

    /// The record for one server instance.
    #[must_use]
    pub fn server(&self, server: &ServerIdentity) -> Option<&ServerRecord> {
        self.data
            .servers
            .iter()
            .find(|record| record.server == *server)
    }

    /// Whether `object` is recorded for exactly this server instance.
    #[must_use]
    pub fn contains(&self, server: &ServerIdentity, object: ObjectId) -> bool {
        self.server(server)
            .is_some_and(|record| record.contains(object))
    }

    /// The recorded session of `workspace` in this server instance.
    #[must_use]
    pub fn session_of(
        &self,
        server: &ServerIdentity,
        workspace: &WorkspaceId,
    ) -> Option<&SessionRecord> {
        self.server(server)?
            .sessions
            .iter()
            .find(|session| session.workspace.as_ref() == Some(workspace))
    }

    /// Makes sure the file exists so that the owner token is stable before
    /// any object is tagged with it. If another process created the file in
    /// the meantime, its contents (and owner token) are adopted.
    ///
    /// # Errors
    /// [`TmuxError::Io`] and the errors of [`Registry::load`].
    pub async fn ensure_persisted(&mut self) -> Result<(), TmuxError> {
        if self.persisted {
            return Ok(());
        }
        match Self::read(&self.path).await? {
            Read::Parsed(data) => {
                self.data = data;
                self.persisted = true;
                Ok(())
            }
            Read::Missing | Read::Unusable(_) => self.save().await,
        }
    }

    /// Applies `change` to the newest state on disk and writes the result.
    ///
    /// # Errors
    /// [`TmuxError::Io`] when the file cannot be written; the in-memory
    /// state then still contains the change.
    pub async fn update<F>(&mut self, change: F) -> Result<(), TmuxError>
    where
        F: FnOnce(&mut RegistryEditor<'_>),
    {
        self.refresh().await;
        change(&mut RegistryEditor {
            data: &mut self.data,
        });
        self.data.servers.retain(|record| !record.is_empty());
        self.save().await
    }

    /// Re-reads the file if another process changed it. Failures keep the
    /// in-memory state.
    pub async fn refresh(&mut self) {
        if !self.persisted {
            return;
        }
        match Self::read(&self.path).await {
            Ok(Read::Parsed(data)) if data.owner == self.data.owner => self.data = data,
            Ok(Read::Parsed(_)) => {
                tracing::warn!("tmux registry owner changed on disk; keeping the loaded state");
            }
            Ok(Read::Missing | Read::Unusable(_)) | Err(_) => {}
        }
    }

    /// Writes the registry atomically: a new `0600` file beside the target,
    /// flushed to disk, then renamed over it.
    ///
    /// # Errors
    /// [`TmuxError::Io`].
    pub async fn save(&mut self) -> Result<(), TmuxError> {
        let io = |context: &str, error: &std::io::Error| TmuxError::io(context, error);
        let directory = self
            .path
            .parent()
            .ok_or_else(|| TmuxError::invalid("registry path", "it has no directory"))?;
        let mut builder = tokio::fs::DirBuilder::new();
        builder.recursive(true);
        #[cfg(unix)]
        builder.mode(0o700);
        builder
            .create(directory)
            .await
            .map_err(|error| io("creating the registry directory", &error))?;

        let mut bytes = serde_json::to_vec_pretty(&self.data)
            .map_err(|error| TmuxError::parse("tmux registry", error.to_string()))?;
        bytes.push(b'\n');
        let file_name = self.path.file_name().unwrap_or_default().to_string_lossy();
        let temp = directory.join(format!(
            ".{file_name}.tmp-{}-{}",
            std::process::id(),
            TEMP_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let written = async {
            let mut file = options.open(&temp).await?;
            file.write_all(&bytes).await?;
            file.sync_all().await?;
            drop(file);
            tokio::fs::rename(&temp, &self.path).await
        }
        .await;
        if let Err(error) = written {
            // Best effort: do not leave the temporary file behind.
            let _ = tokio::fs::remove_file(&temp).await;
            return Err(io("writing the tmux registry", &error));
        }
        self.persisted = true;
        Ok(())
    }
}

/// Mutable view handed to [`Registry::update`].
#[derive(Debug)]
pub struct RegistryEditor<'a> {
    data: &'a mut RegistryFile,
}

impl RegistryEditor<'_> {
    fn server_mut(&mut self, server: &ServerIdentity) -> &mut ServerRecord {
        let position = self
            .data
            .servers
            .iter()
            .position(|record| record.server == *server);
        let index = position.unwrap_or_else(|| {
            self.data.servers.push(ServerRecord::new(server.clone()));
            self.data.servers.len() - 1
        });
        &mut self.data.servers[index]
    }

    /// Records a session.
    pub fn record_session(&mut self, server: &ServerIdentity, session: SessionRecord) {
        let record = self.server_mut(server);
        record.sessions.retain(|existing| existing.id != session.id);
        record.sessions.push(session);
    }

    /// Records a window.
    pub fn record_window(&mut self, server: &ServerIdentity, window: WindowRecord) {
        let record = self.server_mut(server);
        record.windows.retain(|existing| existing.id != window.id);
        record.windows.push(window);
    }

    /// Records a pane.
    pub fn record_pane(&mut self, server: &ServerIdentity, pane: PaneRecord) {
        let record = self.server_mut(server);
        record.panes.retain(|existing| existing.id != pane.id);
        record.panes.push(pane);
    }

    /// Forgets one object. Forgetting a window also forgets its panes;
    /// forgetting a session also forgets its windows and their panes.
    pub fn forget(&mut self, server: &ServerIdentity, object: ObjectId) {
        let Some(record) = self
            .data
            .servers
            .iter_mut()
            .find(|record| record.server == *server)
        else {
            return;
        };
        match object {
            ObjectId::Pane(id) => record.panes.retain(|pane| pane.id != id),
            ObjectId::Window(id) => {
                record.windows.retain(|window| window.id != id);
                record.panes.retain(|pane| pane.window != id);
            }
            ObjectId::Session(id) => {
                let windows: Vec<WindowId> = record
                    .windows
                    .iter()
                    .filter(|window| window.session == id)
                    .map(|window| window.id)
                    .collect();
                record.sessions.retain(|session| session.id != id);
                record.windows.retain(|window| window.session != id);
                record.panes.retain(|pane| !windows.contains(&pane.window));
            }
        }
    }

    /// Makes sure a record exists for `server` and notes how it was
    /// addressed.
    pub fn touch_server(&mut self, server: &ServerIdentity, selector: &str) {
        self.server_mut(server).selector = selector.to_owned();
    }

    /// Forgets exactly one object, without cascading to what it contains.
    pub fn forget_exactly(&mut self, server: &ServerIdentity, object: ObjectId) {
        let Some(record) = self
            .data
            .servers
            .iter_mut()
            .find(|record| record.server == *server)
        else {
            return;
        };
        match object {
            ObjectId::Pane(id) => record.panes.retain(|pane| pane.id != id),
            ObjectId::Window(id) => record.windows.retain(|window| window.id != id),
            ObjectId::Session(id) => record.sessions.retain(|session| session.id != id),
        }
    }

    /// Drops the complete records of these server instances (their
    /// identifiers are meaningless once the server is gone).
    pub fn drop_servers(&mut self, servers: &[ServerIdentity]) {
        self.data
            .servers
            .retain(|record| !servers.contains(&record.server));
    }

    /// Replaces the managed-configuration record of a session.
    pub fn set_session_config(
        &mut self,
        server: &ServerIdentity,
        session: SessionId,
        config: Vec<AppliedOption>,
    ) {
        if let Some(record) = self
            .data
            .servers
            .iter_mut()
            .find(|record| record.server == *server)
            && let Some(session) = record.sessions.iter_mut().find(|s| s.id == session)
        {
            session.config = config;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(pid: u32) -> ServerIdentity {
        ServerIdentity {
            socket_path: "/tmp/tmux-1/craft-x".into(),
            pid,
            start_time: 1_796_000_000,
        }
    }

    fn session(id: u32) -> SessionRecord {
        SessionRecord {
            id: SessionId::new(id),
            name: "craft-x".into(),
            workspace: Some(WorkspaceId::new("ws").unwrap()),
            config: Vec::new(),
        }
    }

    #[tokio::test]
    async fn round_trip_is_atomic_private_and_versioned() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state/tmux/registry.json");
        let mut registry = Registry::load(&path).await.unwrap();
        assert_eq!(*registry.outcome(), LoadOutcome::Empty);
        assert!(!path.exists(), "loading must not create the file");
        let owner = registry.owner().clone();

        let live = server(10);
        registry
            .update(|edit| {
                edit.record_session(&live, session(0));
                edit.record_window(
                    &live,
                    WindowRecord {
                        id: WindowId::new(0),
                        session: SessionId::new(0),
                        kind: Some("shell".into()),
                    },
                );
                edit.record_pane(
                    &live,
                    PaneRecord {
                        id: PaneId::new(0),
                        window: WindowId::new(0),
                    },
                );
            })
            .await
            .unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
            let dir_mode = std::fs::metadata(path.parent().unwrap())
                .unwrap()
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(dir_mode, 0o700);
        }
        let leftovers: Vec<_> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(leftovers, ["registry.json"], "no temporary file remains");

        let text = std::fs::read_to_string(&path).unwrap();
        let json: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(json["version"], 1);
        assert_eq!(json["servers"][0]["sessions"][0]["id"], "$0");
        assert_eq!(json["servers"][0]["panes"][0]["id"], "%0");

        let reloaded = Registry::load(&path).await.unwrap();
        assert_eq!(*reloaded.outcome(), LoadOutcome::Loaded);
        assert_eq!(*reloaded.owner(), owner);
        assert!(reloaded.contains(&live, PaneId::new(0).into()));
        assert!(reloaded.contains(&live, WindowId::new(0).into()));
        assert!(reloaded.contains(&live, SessionId::new(0).into()));
        assert!(!reloaded.contains(&live, PaneId::new(1).into()));
        assert!(
            !reloaded.contains(&server(11), PaneId::new(0).into()),
            "same ids under another server identity are not owned"
        );
        assert!(
            reloaded
                .session_of(&live, &WorkspaceId::new("ws").unwrap())
                .is_some()
        );
    }

    #[tokio::test]
    async fn forgetting_cascades_and_empty_servers_disappear() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path().join("r.json")).await.unwrap();
        let live = server(10);
        registry
            .update(|edit| {
                edit.record_session(&live, session(0));
                for window in 0..2 {
                    edit.record_window(
                        &live,
                        WindowRecord {
                            id: WindowId::new(window),
                            session: SessionId::new(0),
                            kind: None,
                        },
                    );
                    edit.record_pane(
                        &live,
                        PaneRecord {
                            id: PaneId::new(window),
                            window: WindowId::new(window),
                        },
                    );
                }
            })
            .await
            .unwrap();
        registry
            .update(|edit| edit.forget(&live, WindowId::new(1).into()))
            .await
            .unwrap();
        assert!(!registry.contains(&live, PaneId::new(1).into()));
        assert!(registry.contains(&live, PaneId::new(0).into()));
        registry
            .update(|edit| edit.forget(&live, SessionId::new(0).into()))
            .await
            .unwrap();
        assert!(registry.servers().is_empty());
    }

    #[tokio::test]
    async fn server_records_can_be_dropped_and_objects_forgotten_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path().join("r.json")).await.unwrap();
        let (old, new) = (server(10), server(11));
        registry
            .update(|edit| {
                edit.touch_server(&old, "name:craft-x");
                edit.record_session(&old, session(0));
                edit.record_session(&new, session(0));
                edit.record_window(
                    &new,
                    WindowRecord {
                        id: WindowId::new(0),
                        session: SessionId::new(0),
                        kind: None,
                    },
                );
                edit.record_pane(
                    &new,
                    PaneRecord {
                        id: PaneId::new(0),
                        window: WindowId::new(0),
                    },
                );
            })
            .await
            .unwrap();
        assert_eq!(registry.server(&old).unwrap().selector, "name:craft-x");
        registry
            .update(|edit| {
                edit.drop_servers(std::slice::from_ref(&old));
                edit.forget_exactly(&new, WindowId::new(0).into());
            })
            .await
            .unwrap();
        assert!(registry.server(&old).is_none());
        assert!(!registry.contains(&new, WindowId::new(0).into()));
        assert!(
            registry.contains(&new, PaneId::new(0).into()),
            "forgetting exactly one object does not cascade"
        );
        let reloaded = Registry::load(registry.path()).await.unwrap();
        assert_eq!(reloaded.servers().len(), 1);
    }

    #[tokio::test]
    async fn corrupt_files_are_moved_aside_and_nothing_is_owned() {
        let cases = [
            "",
            "{",
            "not json at all",
            "[]",
            "{\"version\":1}",
            "{\"version\":\"1\",\"owner\":\"x\"}",
            "{\"version\":1,\"owner\":\"short\",\"servers\":[]}",
            "{\"version\":0,\"owner\":\"0123456789abcdef0123456789abcdef\"}",
            "{\"version\":1,\"owner\":\"0123456789abcdef0123456789abcdef\",\"servers\":[{\"server\":{\"socket_path\":\"/s\",\"pid\":1,\"start_time\":2},\"panes\":[{\"id\":\"$1\",\"window\":\"@1\"}]}]}",
        ];
        for text in cases {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("r.json");
            std::fs::write(&path, text).unwrap();
            let registry = Registry::load(&path).await.unwrap();
            let LoadOutcome::Recovered { backup, .. } = registry.outcome().clone() else {
                panic!("{text:?} should have been recovered");
            };
            assert!(registry.servers().is_empty());
            assert_eq!(
                std::fs::read_to_string(&backup).unwrap(),
                text,
                "nothing is lost"
            );
            assert!(!path.exists());
        }
    }

    #[tokio::test]
    async fn a_newer_format_is_refused_and_left_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.json");
        let text = "{\"version\":2,\"owner\":\"x\",\"future\":true}";
        std::fs::write(&path, text).unwrap();
        let error = Registry::load(&path).await.unwrap_err();
        assert!(matches!(error, TmuxError::Refused { .. }), "{error:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        assert!(Registry::load("relative.json").await.is_err());
        assert!(Registry::load(dir.path()).await.is_err(), "a directory");
    }

    #[tokio::test]
    async fn two_instances_see_each_other_and_share_the_owner_token() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("r.json");
        let mut first = Registry::load(&path).await.unwrap();
        let mut second = Registry::load(&path).await.unwrap();
        assert_ne!(first.owner(), second.owner(), "both started empty");
        first.ensure_persisted().await.unwrap();
        second.ensure_persisted().await.unwrap();
        assert_eq!(first.owner(), second.owner(), "the file decides");

        let live = server(10);
        first
            .update(|edit| edit.record_session(&live, session(0)))
            .await
            .unwrap();
        second
            .update(|edit| {
                edit.record_pane(
                    &live,
                    PaneRecord {
                        id: PaneId::new(5),
                        window: WindowId::new(5),
                    },
                );
            })
            .await
            .unwrap();
        first.refresh().await;
        assert!(first.contains(&live, PaneId::new(5).into()));
        assert!(second.contains(&live, SessionId::new(0).into()));
    }

    #[tokio::test]
    async fn applied_configuration_is_recorded_per_session() {
        let dir = tempfile::tempdir().unwrap();
        let mut registry = Registry::load(dir.path().join("r.json")).await.unwrap();
        let live = server(10);
        let applied = vec![AppliedOption {
            name: "history-limit".into(),
            value: "50000".into(),
            previous: None,
        }];
        registry
            .update(|edit| {
                edit.record_session(&live, session(0));
                edit.set_session_config(&live, SessionId::new(0), applied.clone());
            })
            .await
            .unwrap();
        let reloaded = Registry::load(registry.path()).await.unwrap();
        assert_eq!(reloaded.server(&live).unwrap().sessions[0].config, applied);
    }
}
