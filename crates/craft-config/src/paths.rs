//! Platform directories for craft (PRD 7.7, 26.4).
//!
//! Resolution is a pure function of the platform, an environment lookup,
//! explicit overrides and (for the per-user temporary runtime directory) a uid
//! the caller passes in, so tests never touch the real home directory.
//!
//! The runtime directory is the one path that is not taken on faith: `resolve`
//! only lists its **candidates**, and [`CraftPaths::detect`] then vets them on
//! the file system (see [`crate::runtime_dir`]) and uses the first acceptable
//! one. The table shows the candidates in order.
//!
//! | Platform | config | data | state / logs | runtime |
//! |---|---|---|---|---|
//! | Linux/Unix | `$XDG_CONFIG_HOME/craft` or `~/.config/craft` | `$XDG_DATA_HOME/craft` or `~/.local/share/craft` | `$XDG_STATE_HOME/craft` or `~/.local/state/craft` | `$XDG_RUNTIME_DIR/craft`, `<tmp>/craft-<uid>`, `<state>/run` |
//! | macOS | `~/Library/Preferences/craft` | `~/Library/Application Support/craft` | `~/Library/Logs/craft` | `$XDG_RUNTIME_DIR/craft`, `$TMPDIR/craft`, `<state>/run` |
//! | Windows | `%APPDATA%\craft` | `%LOCALAPPDATA%\craft\data` | `%LOCALAPPDATA%\craft\state` | `%LOCALAPPDATA%\craft\run` |
//!
//! On macOS an explicitly set `XDG_*` variable wins over the Library defaults.
//! An explicit override ([`PathOverrides::runtime_dir`]) and
//! `CRAFT_RUNTIME_DIR` come first on every platform and are explicit: when
//! they name an unusable directory nothing else is tried.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

use crate::runtime_dir::{
    self, Identity, RuntimeDirCandidate, RuntimeDirError, RuntimeDirSelection, RuntimeDirSource,
    VetMode,
};

/// Application directory name.
const APP: &str = "craft";

/// Operating-system family used for path conventions.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    /// Linux and other Unix systems following XDG.
    Unix,
    /// macOS.
    MacOs,
    /// Windows.
    Windows,
}

impl Platform {
    /// The platform this binary was compiled for.
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else if cfg!(windows) {
            Platform::Windows
        } else {
            Platform::Unix
        }
    }
}

/// Errors resolving platform paths.
#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum PathsError {
    /// No home directory could be determined and no override covers the path.
    #[error("cannot determine the home directory (set {var} or provide an explicit override)")]
    NoHome {
        /// The environment variable consulted.
        var: &'static str,
    },
    /// A directory exists but is not private enough.
    #[error("directory {path} is not private (mode {mode:o}); expected owner-only access")]
    InsecurePermissions {
        /// The offending directory.
        path: PathBuf,
        /// Its unix permission bits.
        mode: u32,
    },
    /// The path exists but is not a real directory (e.g. a symlink or file).
    #[error("{path} exists but is not a plain directory")]
    NotADirectory {
        /// The offending path.
        path: PathBuf,
    },
    /// I/O failure.
    #[error("i/o error on {path}: {message}")]
    Io {
        /// Path involved.
        path: PathBuf,
        /// Error text.
        message: String,
    },
}

/// Explicit directory overrides. Each takes precedence over the environment.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PathOverrides {
    /// Configuration directory.
    pub config_dir: Option<PathBuf>,
    /// Data directory.
    pub data_dir: Option<PathBuf>,
    /// State / log directory.
    pub state_dir: Option<PathBuf>,
    /// Runtime directory (socket, pid and lock files). Explicit, like
    /// `CRAFT_RUNTIME_DIR` (which it beats): never replaced by a fallback.
    pub runtime_dir: Option<PathBuf>,
}

/// Resolved craft directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CraftPaths {
    config_dir: PathBuf,
    data_dir: PathBuf,
    state_dir: PathBuf,
    runtime_dir: PathBuf,
    runtime_source: RuntimeDirSource,
    runtime_candidates: Vec<RuntimeDirCandidate>,
    runtime_outcome: Option<Result<RuntimeDirSelection, RuntimeDirError>>,
    system_config_file: PathBuf,
}

/// Environment lookup function, injectable for tests.
pub type EnvLookup<'a> = &'a dyn Fn(&str) -> Option<OsString>;

fn non_empty(v: Option<OsString>) -> Option<PathBuf> {
    v.filter(|s| !s.is_empty()).map(PathBuf::from)
}

fn absolute(v: Option<OsString>) -> Option<PathBuf> {
    non_empty(v).filter(|p| p.is_absolute())
}

impl CraftPaths {
    /// Resolves paths for the running platform using the process environment
    /// (`CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR`,
    /// `CRAFT_RUNTIME_DIR` act as overrides), then probes the runtime
    /// directory candidates without changing the file system (see
    /// [`probe_runtime_dir`](Self::probe_runtime_dir)).
    ///
    /// An unusable runtime directory is not an error here: commands that
    /// never touch the daemon still work, and
    /// [`runtime_dir_outcome`](Self::runtime_dir_outcome) says what is wrong.
    pub fn detect() -> Result<Self, PathsError> {
        Self::detect_with(&PathOverrides::default())
    }

    /// Resolves paths with explicit overrides (which beat `CRAFT_*_DIR`), then
    /// probes the runtime directory like [`detect`](Self::detect).
    pub fn detect_with(overrides: &PathOverrides) -> Result<Self, PathsError> {
        let lookup = |k: &str| std::env::var_os(k);
        let identity = Identity::current();
        let mut paths =
            Self::resolve_for(Platform::current(), &lookup, overrides, Some(identity.uid))?;
        paths.select_runtime_dir(identity, VetMode::Probe);
        Ok(paths)
    }

    /// Places every directory under `root`. Intended for tests and portable installs.
    pub fn rooted(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            state_dir: root.join("state"),
            runtime_dir: root.join("run"),
            runtime_source: RuntimeDirSource::Override,
            runtime_candidates: vec![RuntimeDirCandidate::new(
                RuntimeDirSource::Override,
                root.join("run"),
            )],
            runtime_outcome: None,
            system_config_file: root.join("system").join("config.toml"),
        }
    }

    /// Pure resolution for any platform, without a per-user temporary
    /// runtime-directory candidate (no uid is known). See
    /// [`resolve_for`](Self::resolve_for).
    pub fn resolve(
        platform: Platform,
        env: EnvLookup<'_>,
        overrides: &PathOverrides,
    ) -> Result<Self, PathsError> {
        Self::resolve_for(platform, env, overrides, None)
    }

    /// Pure resolution for any platform. `uid` adds the per-user temporary
    /// candidate `<tmp>/craft-<uid>` on unix.
    ///
    /// The runtime directory of the result is the **first candidate**; nothing
    /// was checked on the file system. Use
    /// [`probe_runtime_dir`](Self::probe_runtime_dir) or
    /// [`establish_runtime_dir`](Self::establish_runtime_dir) to choose among
    /// [`runtime_candidates`](Self::runtime_candidates).
    pub fn resolve_for(
        platform: Platform,
        env: EnvLookup<'_>,
        overrides: &PathOverrides,
        uid: Option<u32>,
    ) -> Result<Self, PathsError> {
        let pick = |explicit: &Option<PathBuf>, var: &str| -> Option<PathBuf> {
            explicit.clone().or_else(|| non_empty(env(var)))
        };
        let home = |var: &'static str| -> Result<PathBuf, PathsError> {
            non_empty(env(var)).ok_or(PathsError::NoHome { var })
        };
        let xdg = |var: &str| absolute(env(var));

        let (config, data, state, automatic, system) = match platform {
            Platform::Unix => {
                let lazy_home = || home("HOME");
                let config = match (
                    pick(&overrides.config_dir, "CRAFT_CONFIG_DIR"),
                    xdg("XDG_CONFIG_HOME"),
                ) {
                    (Some(p), _) => p,
                    (None, Some(x)) => x.join(APP),
                    (None, None) => lazy_home()?.join(".config").join(APP),
                };
                let data = match (
                    pick(&overrides.data_dir, "CRAFT_DATA_DIR"),
                    xdg("XDG_DATA_HOME"),
                ) {
                    (Some(p), _) => p,
                    (None, Some(x)) => x.join(APP),
                    (None, None) => lazy_home()?.join(".local").join("share").join(APP),
                };
                let state = match (
                    pick(&overrides.state_dir, "CRAFT_STATE_DIR"),
                    xdg("XDG_STATE_HOME"),
                ) {
                    (Some(p), _) => p,
                    (None, Some(x)) => x.join(APP),
                    (None, None) => lazy_home()?.join(".local").join("state").join(APP),
                };
                let mut runtime = Vec::new();
                if let Some(x) = xdg("XDG_RUNTIME_DIR") {
                    runtime.push(RuntimeDirCandidate::new(
                        RuntimeDirSource::XdgRuntimeDir,
                        x.join(APP),
                    ));
                }
                if let Some(uid) = uid {
                    let tmp = absolute(env("TMPDIR")).unwrap_or_else(|| PathBuf::from("/tmp"));
                    runtime.push(RuntimeDirCandidate::new(
                        RuntimeDirSource::TempDir,
                        tmp.join(format!("{APP}-{uid}")),
                    ));
                }
                (
                    config,
                    data,
                    state,
                    runtime,
                    PathBuf::from("/etc").join(APP).join("config.toml"),
                )
            }
            Platform::MacOs => {
                let lib = || home("HOME").map(|h| h.join("Library"));
                let config = match (
                    pick(&overrides.config_dir, "CRAFT_CONFIG_DIR"),
                    xdg("XDG_CONFIG_HOME"),
                ) {
                    (Some(p), _) => p,
                    (None, Some(x)) => x.join(APP),
                    (None, None) => lib()?.join("Preferences").join(APP),
                };
                let data = match (
                    pick(&overrides.data_dir, "CRAFT_DATA_DIR"),
                    xdg("XDG_DATA_HOME"),
                ) {
                    (Some(p), _) => p,
                    (None, Some(x)) => x.join(APP),
                    (None, None) => lib()?.join("Application Support").join(APP),
                };
                let state = match (
                    pick(&overrides.state_dir, "CRAFT_STATE_DIR"),
                    xdg("XDG_STATE_HOME"),
                ) {
                    (Some(p), _) => p,
                    (None, Some(x)) => x.join(APP),
                    (None, None) => lib()?.join("Logs").join(APP),
                };
                let mut runtime = Vec::new();
                if let Some(x) = xdg("XDG_RUNTIME_DIR") {
                    runtime.push(RuntimeDirCandidate::new(
                        RuntimeDirSource::XdgRuntimeDir,
                        x.join(APP),
                    ));
                }
                // macOS gives every user a private TMPDIR.
                if let Some(t) = absolute(env("TMPDIR")) {
                    runtime.push(RuntimeDirCandidate::new(
                        RuntimeDirSource::TempDir,
                        t.join(APP),
                    ));
                }
                (
                    config,
                    data,
                    state,
                    runtime,
                    PathBuf::from("/Library")
                        .join("Application Support")
                        .join(APP)
                        .join("config.toml"),
                )
            }
            Platform::Windows => {
                let roaming = || home("APPDATA");
                let local = || home("LOCALAPPDATA");
                let config = match pick(&overrides.config_dir, "CRAFT_CONFIG_DIR") {
                    Some(p) => p,
                    None => roaming()?.join(APP),
                };
                let data = match pick(&overrides.data_dir, "CRAFT_DATA_DIR") {
                    Some(p) => p,
                    None => local()?.join(APP).join("data"),
                };
                let state = match pick(&overrides.state_dir, "CRAFT_STATE_DIR") {
                    Some(p) => p,
                    None => local()?.join(APP).join("state"),
                };
                let runtime: Vec<RuntimeDirCandidate> = non_empty(env("LOCALAPPDATA"))
                    .map(|l| {
                        RuntimeDirCandidate::new(
                            RuntimeDirSource::Platform,
                            l.join(APP).join("run"),
                        )
                    })
                    .into_iter()
                    .collect();
                let system = non_empty(env("PROGRAMDATA"))
                    .unwrap_or_else(|| PathBuf::from("C:\\ProgramData"))
                    .join(APP)
                    .join("config.toml");
                (config, data, state, runtime, system)
            }
        };

        // Explicit directories come first and stand alone: when one is
        // refused nothing else is tried, so the automatic candidates are not
        // even listed behind it.
        let explicit = overrides
            .runtime_dir
            .clone()
            .map(|p| RuntimeDirCandidate::new(RuntimeDirSource::Override, p))
            .or_else(|| {
                non_empty(env(runtime_dir::RUNTIME_DIR_ENV))
                    .map(|p| RuntimeDirCandidate::new(RuntimeDirSource::Env, p))
            });
        let runtime_candidates = match explicit {
            Some(candidate) => vec![candidate],
            None => {
                let mut all = automatic;
                // Last resort: inside the state directory, which is the
                // user's own.
                all.push(RuntimeDirCandidate::new(
                    RuntimeDirSource::StateDir,
                    state.join("run"),
                ));
                all
            }
        };
        let (runtime_dir, runtime_source) = {
            let first = &runtime_candidates[0];
            (first.path.clone(), first.source)
        };

        Ok(Self {
            config_dir: config,
            data_dir: data,
            state_dir: state,
            runtime_dir,
            runtime_source,
            runtime_candidates,
            runtime_outcome: None,
            system_config_file: system,
        })
    }

    /// The runtime-directory candidates, in the order they are tried.
    pub fn runtime_candidates(&self) -> &[RuntimeDirCandidate] {
        &self.runtime_candidates
    }

    /// Where the runtime directory in use comes from.
    pub fn runtime_dir_source(&self) -> RuntimeDirSource {
        self.runtime_source
    }

    /// The result of the last probe or establishment: the selection with the
    /// candidates refused before it, or why no directory is usable. `None`
    /// when the candidates were never vetted (pure resolution, `rooted`).
    pub fn runtime_dir_outcome(&self) -> Option<&Result<RuntimeDirSelection, RuntimeDirError>> {
        self.runtime_outcome.as_ref()
    }

    fn select_runtime_dir(
        &mut self,
        identity: Identity,
        mode: VetMode,
    ) -> &Result<RuntimeDirSelection, RuntimeDirError> {
        let outcome = runtime_dir::select(&self.runtime_candidates, identity, mode);
        match &outcome {
            Ok(selection) => {
                self.runtime_dir.clone_from(&selection.dir);
                self.runtime_source = selection.source;
            }
            Err(error) => {
                // Keep pointing at the directory the user would have to fix:
                // the refused explicit one, else the last resort.
                if let Some(last) = error
                    .refused
                    .last()
                    .filter(|r| !r.dir.as_os_str().is_empty())
                {
                    self.runtime_dir.clone_from(&last.dir);
                    self.runtime_source = last.source;
                }
            }
        }
        self.runtime_outcome.insert(outcome)
    }

    /// Chooses the runtime directory **without changing the file system**: the
    /// first candidate that [`establish_runtime_dir`](Self::establish_runtime_dir)
    /// would accept, or the one in which a daemon is running. This is what
    /// clients use, so they look where the daemon listens.
    ///
    /// On failure the runtime directory keeps naming the refused directory, so
    /// messages point at what has to be fixed.
    pub fn probe_runtime_dir(
        &mut self,
        identity: Identity,
    ) -> &Result<RuntimeDirSelection, RuntimeDirError> {
        self.select_runtime_dir(identity, VetMode::Probe)
    }

    /// Chooses **and creates** the runtime directory as the current user:
    /// missing levels are made with mode `0700`, a directory the user owns is
    /// tightened to `0700`, and nothing another user owns is ever used or
    /// changed. The daemon calls this before taking its lock; the CLI calls it
    /// before starting a daemon.
    ///
    /// # Errors
    ///
    /// [`RuntimeDirError`] when the explicit directory is refused or no
    /// candidate is usable. Its message names each refusal and the remedy.
    pub fn establish_runtime_dir(&mut self) -> Result<RuntimeDirSelection, RuntimeDirError> {
        self.establish_runtime_dir_as(Identity::current())
    }

    /// [`establish_runtime_dir`](Self::establish_runtime_dir) for a given
    /// identity (tests).
    pub fn establish_runtime_dir_as(
        &mut self,
        identity: Identity,
    ) -> Result<RuntimeDirSelection, RuntimeDirError> {
        self.select_runtime_dir(identity, VetMode::Establish)
            .clone()
    }

    /// Directory holding the user configuration file.
    pub fn config_dir(&self) -> &Path {
        &self.config_dir
    }
    /// Directory holding durable data (database, artifacts).
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
    /// Directory holding logs and other machine-local state.
    pub fn log_dir(&self) -> PathBuf {
        self.state_dir.join("logs")
    }
    /// State directory.
    pub fn state_dir(&self) -> &Path {
        &self.state_dir
    }
    /// Directory for the socket, pid file and lock file.
    pub fn runtime_dir(&self) -> &Path {
        &self.runtime_dir
    }
    /// User configuration file.
    pub fn user_config_file(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }
    /// System-wide configuration file.
    pub fn system_config_file(&self) -> &Path {
        &self.system_config_file
    }
    /// Default SQLite database file.
    pub fn database_file(&self) -> PathBuf {
        self.data_dir.join("craft.db")
    }
    /// Default daemon unix socket.
    pub fn socket_path(&self) -> PathBuf {
        self.runtime_dir.join("craft.sock")
    }
    /// Daemon pid file.
    pub fn pid_file(&self) -> PathBuf {
        self.runtime_dir.join("craftd.pid")
    }
    /// Daemon lock file.
    pub fn lock_file(&self) -> PathBuf {
        self.runtime_dir.join("craftd.lock")
    }
}

/// Creates `path` (and parents) if needed and verifies that it is a plain
/// directory, not a symlink, and (on unix) not accessible to group or others.
///
/// This does not check who owns the directory. The runtime directory goes
/// through [`CraftPaths::establish_runtime_dir`], which does.
pub fn ensure_private_dir(path: &Path) -> Result<(), PathsError> {
    let io_err = |e: std::io::Error| PathsError::Io {
        path: path.to_path_buf(),
        message: e.to_string(),
    };

    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(io_err)?;
    }
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            create_private(path).map_err(io_err)?;
        }
        Err(e) => return Err(io_err(e)),
    }
    let meta = std::fs::symlink_metadata(path).map_err(io_err)?;
    if !meta.file_type().is_dir() {
        return Err(PathsError::NotADirectory {
            path: path.to_path_buf(),
        });
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            return Err(PathsError::InsecurePermissions {
                path: path.to_path_buf(),
                mode,
            });
        }
    }
    Ok(())
}

#[cfg(unix)]
fn create_private(path: &Path) -> std::io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new().mode(0o700).create(path)
}

#[cfg(not(unix))]
fn create_private(path: &Path) -> std::io::Result<()> {
    std::fs::create_dir(path)
}

/// Expands a leading `~` or `~/` using `HOME` / `USERPROFILE` from `env`.
/// Other `~user` forms are returned unchanged.
pub fn expand_tilde(path: &Path, env: EnvLookup<'_>) -> PathBuf {
    let mut comps = path.components();
    match comps.next() {
        Some(std::path::Component::Normal(first)) if first == "~" => {
            match non_empty(env("HOME")).or_else(|| non_empty(env("USERPROFILE"))) {
                Some(home) => home.join(comps.as_path()),
                None => path.to_path_buf(),
            }
        }
        _ => path.to_path_buf(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let m: HashMap<String, OsString> = pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), OsString::from(v)))
            .collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn linux_defaults_from_home() {
        let env = env_of(&[("HOME", "/home/u")]);
        let p = CraftPaths::resolve(Platform::Unix, &env, &PathOverrides::default()).unwrap();
        assert_eq!(p.config_dir(), Path::new("/home/u/.config/craft"));
        assert_eq!(p.data_dir(), Path::new("/home/u/.local/share/craft"));
        assert_eq!(p.log_dir(), Path::new("/home/u/.local/state/craft/logs"));
        assert_eq!(p.runtime_dir(), Path::new("/home/u/.local/state/craft/run"));
        assert_eq!(
            p.user_config_file(),
            Path::new("/home/u/.config/craft/config.toml")
        );
        assert_eq!(p.system_config_file(), Path::new("/etc/craft/config.toml"));
    }

    #[test]
    fn linux_honors_xdg_and_runtime_dir() {
        let env = env_of(&[
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", "/x/cfg"),
            ("XDG_DATA_HOME", "/x/data"),
            ("XDG_STATE_HOME", "/x/state"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
        ]);
        let p = CraftPaths::resolve(Platform::Unix, &env, &PathOverrides::default()).unwrap();
        assert_eq!(p.user_config_file(), Path::new("/x/cfg/craft/config.toml"));
        assert_eq!(p.database_file(), Path::new("/x/data/craft/craft.db"));
        assert_eq!(
            p.socket_path(),
            Path::new("/run/user/1000/craft/craft.sock")
        );
        assert_eq!(p.pid_file(), Path::new("/run/user/1000/craft/craftd.pid"));
        assert_eq!(p.lock_file(), Path::new("/run/user/1000/craft/craftd.lock"));
    }

    fn candidates(p: &CraftPaths) -> Vec<(RuntimeDirSource, &Path)> {
        p.runtime_candidates()
            .iter()
            .map(|c| (c.source, c.path.as_path()))
            .collect()
    }

    #[test]
    fn linux_runtime_candidates_in_order() {
        let env = env_of(&[
            ("HOME", "/home/u"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("TMPDIR", "/var/tmp"),
        ]);
        let none = PathOverrides::default();
        let p = CraftPaths::resolve_for(Platform::Unix, &env, &none, Some(1000)).unwrap();
        assert_eq!(
            candidates(&p),
            [
                (
                    RuntimeDirSource::XdgRuntimeDir,
                    Path::new("/run/user/1000/craft")
                ),
                (RuntimeDirSource::TempDir, Path::new("/var/tmp/craft-1000")),
                (
                    RuntimeDirSource::StateDir,
                    Path::new("/home/u/.local/state/craft/run")
                ),
            ]
        );
        assert_eq!(p.runtime_dir(), Path::new("/run/user/1000/craft"));
        assert_eq!(p.runtime_dir_source(), RuntimeDirSource::XdgRuntimeDir);
        assert!(p.runtime_dir_outcome().is_none(), "nothing was vetted");

        // No XDG_RUNTIME_DIR, no TMPDIR: /tmp/craft-<uid>, then the state dir.
        let env = env_of(&[("HOME", "/home/u"), ("TMPDIR", "relative")]);
        let p = CraftPaths::resolve_for(Platform::Unix, &env, &none, Some(7)).unwrap();
        assert_eq!(
            candidates(&p),
            [
                (RuntimeDirSource::TempDir, Path::new("/tmp/craft-7")),
                (
                    RuntimeDirSource::StateDir,
                    Path::new("/home/u/.local/state/craft/run")
                ),
            ]
        );
    }

    #[test]
    fn an_explicit_runtime_dir_stands_alone() {
        let env = env_of(&[
            ("HOME", "/home/u"),
            ("XDG_RUNTIME_DIR", "/run/user/1000"),
            ("CRAFT_RUNTIME_DIR", "/env/run"),
        ]);
        let p =
            CraftPaths::resolve_for(Platform::Unix, &env, &PathOverrides::default(), Some(1000))
                .unwrap();
        assert_eq!(
            candidates(&p),
            [(RuntimeDirSource::Env, Path::new("/env/run"))]
        );
        assert!(p.runtime_dir_source().is_explicit());

        // The flag beats the variable.
        let ov = PathOverrides {
            runtime_dir: Some("/flag/run".into()),
            ..Default::default()
        };
        let p = CraftPaths::resolve_for(Platform::Unix, &env, &ov, Some(1000)).unwrap();
        assert_eq!(
            candidates(&p),
            [(RuntimeDirSource::Override, Path::new("/flag/run"))]
        );
    }

    #[cfg(unix)]
    mod selection {
        use std::os::unix::fs::PermissionsExt;

        use super::*;
        use crate::runtime_dir::RefusalKind;

        fn private_root() -> tempfile::TempDir {
            let tmp = tempfile::tempdir().unwrap();
            std::fs::set_permissions(tmp.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
            tmp
        }

        fn mode_of(path: &Path) -> u32 {
            std::fs::metadata(path).unwrap().permissions().mode() & 0o7777
        }

        /// The environment of the reported failure: `XDG_RUNTIME_DIR` is
        /// somebody else's (here: a regular file, which no user can use).
        fn env_with_bad_xdg(root: &Path) -> impl Fn(&str) -> Option<OsString> + use<> {
            let xdg = root.join("xdg");
            std::fs::write(&xdg, b"").unwrap();
            let tmp = root.join("tmp");
            std::fs::create_dir(&tmp).unwrap();
            std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o1777)).unwrap();
            let pairs = [
                ("HOME".to_owned(), root.join("home").into_os_string()),
                ("XDG_RUNTIME_DIR".to_owned(), xdg.into_os_string()),
                ("TMPDIR".to_owned(), tmp.into_os_string()),
            ];
            move |k| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone())
        }

        #[test]
        fn daemon_and_client_resolve_the_same_directory() {
            let root = private_root();
            let env = env_with_bad_xdg(root.path());
            let me = Identity::current();
            let none = PathOverrides::default();
            let resolve =
                || CraftPaths::resolve_for(Platform::Unix, &env, &none, Some(me.uid)).unwrap();
            let fallback = root.path().join("tmp").join(format!("craft-{}", me.uid));

            // A client that runs before any daemon: nothing is created.
            let mut early_client = resolve();
            let probed = early_client.probe_runtime_dir(me).clone().unwrap();
            assert_eq!(probed.dir, fallback);
            assert!(!fallback.exists());

            // The daemon.
            let mut daemon = resolve();
            let chosen = daemon.establish_runtime_dir_as(me).unwrap();
            assert_eq!(chosen.dir, fallback);
            assert_eq!(chosen.source, RuntimeDirSource::TempDir);
            assert_eq!(chosen.refused.len(), 1);
            assert_eq!(chosen.refused[0].source, RuntimeDirSource::XdgRuntimeDir);
            assert_eq!(chosen.refused[0].kind, RefusalKind::NotDirectory);
            assert_eq!(mode_of(&fallback), 0o700);

            // A client that runs afterwards.
            let mut client = resolve();
            client.probe_runtime_dir(me);
            for paths in [&early_client, &daemon, &client] {
                assert_eq!(paths.runtime_dir(), fallback);
                assert_eq!(paths.socket_path(), fallback.join("craft.sock"));
                assert_eq!(paths.pid_file(), fallback.join("craftd.pid"));
                assert_eq!(paths.lock_file(), fallback.join("craftd.lock"));
                assert_eq!(paths.runtime_dir_source(), RuntimeDirSource::TempDir);
            }
            assert!(
                !root.path().join("home").exists(),
                "the last resort was never created"
            );
        }

        #[test]
        fn clients_follow_a_daemon_that_runs_in_a_lower_priority_directory() {
            let root = private_root();
            let me = Identity::current();
            let none = PathOverrides::default();
            let tmp = root.path().join("tmp");
            std::fs::create_dir(&tmp).unwrap();
            let home = root.path().join("home");
            let pairs = [
                ("HOME".to_owned(), home.clone().into_os_string()),
                ("TMPDIR".to_owned(), tmp.clone().into_os_string()),
            ];
            let env = move |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            let state_run = home.join(".local").join("state").join("craft").join("run");

            // A daemon of an earlier craft version runs in <state>/run.
            std::fs::create_dir_all(&state_run).unwrap();
            for dir in state_run.ancestors().take_while(|d| *d != root.path()) {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            let lock = std::fs::File::create(state_run.join("craftd.lock")).unwrap();
            lock.lock().unwrap();

            let mut client =
                CraftPaths::resolve_for(Platform::Unix, &env, &none, Some(me.uid)).unwrap();
            let selection = client.probe_runtime_dir(me).clone().unwrap();
            assert!(selection.live_daemon);
            assert_eq!(client.runtime_dir(), state_run);
            assert_eq!(client.runtime_dir_source(), RuntimeDirSource::StateDir);

            // A second daemon lands on the same lock instead of a new directory.
            let mut second =
                CraftPaths::resolve_for(Platform::Unix, &env, &none, Some(me.uid)).unwrap();
            second.establish_runtime_dir_as(me).unwrap();
            assert_eq!(second.lock_file(), state_run.join("craftd.lock"));

            drop(lock);
            client.probe_runtime_dir(me);
            assert_eq!(
                client.runtime_dir(),
                tmp.join(format!("craft-{}", me.uid)),
                "with no daemon running the first usable candidate wins"
            );
        }

        #[test]
        fn an_invalid_explicit_directory_is_an_error_without_fallback() {
            let root = private_root();
            let explicit = root.path().join("explicit");
            std::fs::create_dir(&explicit).unwrap();
            std::fs::set_permissions(&explicit, std::fs::Permissions::from_mode(0o755)).unwrap();
            let pairs = [
                ("HOME".to_owned(), root.path().join("home").into_os_string()),
                (
                    "CRAFT_RUNTIME_DIR".to_owned(),
                    explicit.clone().into_os_string(),
                ),
            ];
            let env = move |k: &str| pairs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            let me = Identity::current();
            let mut paths = CraftPaths::resolve_for(
                Platform::Unix,
                &env,
                &PathOverrides::default(),
                Some(me.uid),
            )
            .unwrap();
            for establish in [false, true] {
                let error = if establish {
                    paths.establish_runtime_dir_as(me).unwrap_err()
                } else {
                    paths.probe_runtime_dir(me).clone().unwrap_err()
                };
                assert!(error.explicit());
                assert_eq!(error.refused[0].kind, RefusalKind::InsecureMode);
                // Still names the directory to fix, and it was not touched.
                assert_eq!(paths.runtime_dir(), explicit);
                assert_eq!(mode_of(&explicit), 0o755);
            }
            assert!(!root.path().join("home").exists());
        }
    }

    #[test]
    fn relative_xdg_values_are_ignored_per_spec() {
        let env = env_of(&[("HOME", "/home/u"), ("XDG_CONFIG_HOME", "relative/dir")]);
        let p = CraftPaths::resolve(Platform::Unix, &env, &PathOverrides::default()).unwrap();
        assert_eq!(p.config_dir(), Path::new("/home/u/.config/craft"));
    }

    #[test]
    fn explicit_override_beats_env_and_xdg() {
        let env = env_of(&[
            ("HOME", "/h"),
            ("XDG_DATA_HOME", "/x"),
            ("CRAFT_DATA_DIR", "/env/data"),
        ]);
        let ov = PathOverrides {
            data_dir: Some("/explicit".into()),
            ..Default::default()
        };
        let p = CraftPaths::resolve(Platform::Unix, &env, &ov).unwrap();
        assert_eq!(p.data_dir(), Path::new("/explicit"));
        let p = CraftPaths::resolve(Platform::Unix, &env, &PathOverrides::default()).unwrap();
        assert_eq!(p.data_dir(), Path::new("/env/data"));
    }

    #[test]
    fn missing_home_is_an_error_unless_fully_overridden() {
        let env = env_of(&[]);
        assert_eq!(
            CraftPaths::resolve(Platform::Unix, &env, &PathOverrides::default()),
            Err(PathsError::NoHome { var: "HOME" })
        );
        let ov = PathOverrides {
            config_dir: Some("/c".into()),
            data_dir: Some("/d".into()),
            state_dir: Some("/s".into()),
            runtime_dir: Some("/r".into()),
        };
        let p = CraftPaths::resolve(Platform::Unix, &env, &ov).unwrap();
        assert_eq!(p.runtime_dir(), Path::new("/r"));
    }

    #[test]
    fn macos_uses_library() {
        let env = env_of(&[("HOME", "/Users/u"), ("TMPDIR", "/var/folders/ab/T/")]);
        let p = CraftPaths::resolve(Platform::MacOs, &env, &PathOverrides::default()).unwrap();
        assert_eq!(
            p.config_dir(),
            Path::new("/Users/u/Library/Preferences/craft")
        );
        assert_eq!(
            p.data_dir(),
            Path::new("/Users/u/Library/Application Support/craft")
        );
        assert_eq!(p.log_dir(), Path::new("/Users/u/Library/Logs/craft/logs"));
        assert_eq!(p.runtime_dir(), Path::new("/var/folders/ab/T/craft"));
        assert_eq!(
            candidates(&p),
            [
                (
                    RuntimeDirSource::TempDir,
                    Path::new("/var/folders/ab/T/craft")
                ),
                (
                    RuntimeDirSource::StateDir,
                    Path::new("/Users/u/Library/Logs/craft/run")
                ),
            ]
        );
    }

    #[test]
    fn macos_xdg_wins_when_explicitly_set() {
        let env = env_of(&[
            ("HOME", "/Users/u"),
            ("XDG_CONFIG_HOME", "/Users/u/.config"),
        ]);
        let p = CraftPaths::resolve(Platform::MacOs, &env, &PathOverrides::default()).unwrap();
        assert_eq!(
            p.user_config_file(),
            Path::new("/Users/u/.config/craft/config.toml")
        );
    }

    #[test]
    fn windows_uses_appdata() {
        let env = env_of(&[
            ("APPDATA", "C:\\R"),
            ("LOCALAPPDATA", "C:\\L"),
            ("PROGRAMDATA", "C:\\PD"),
        ]);
        let p = CraftPaths::resolve(Platform::Windows, &env, &PathOverrides::default()).unwrap();
        assert_eq!(p.config_dir(), Path::new("C:\\R").join("craft"));
        assert_eq!(p.data_dir(), Path::new("C:\\L").join("craft").join("data"));
        assert_eq!(
            p.runtime_dir(),
            Path::new("C:\\L").join("craft").join("run")
        );
        assert_eq!(
            p.system_config_file(),
            Path::new("C:\\PD").join("craft").join("config.toml")
        );
    }

    #[test]
    fn rooted_places_everything_under_root() {
        let p = CraftPaths::rooted("/tmp/t");
        assert!(p.config_dir().starts_with("/tmp/t"));
        assert!(p.socket_path().starts_with("/tmp/t"));
    }

    #[test]
    fn tilde_expansion() {
        let env = env_of(&[("HOME", "/home/u")]);
        assert_eq!(
            expand_tilde(Path::new("~/a/b"), &env),
            Path::new("/home/u/a/b")
        );
        assert_eq!(expand_tilde(Path::new("~"), &env), Path::new("/home/u"));
        assert_eq!(expand_tilde(Path::new("/abs/~"), &env), Path::new("/abs/~"));
        assert_eq!(
            expand_tilde(Path::new("~other/x"), &env),
            Path::new("~other/x")
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_creates_0700_and_rejects_loose_modes() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("run");
        ensure_private_dir(&dir).unwrap();
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);

        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(
            ensure_private_dir(&dir),
            Err(PathsError::InsecurePermissions { .. })
        ));
    }

    #[cfg(unix)]
    #[test]
    fn ensure_private_dir_rejects_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(matches!(
            ensure_private_dir(&link),
            Err(PathsError::NotADirectory { .. })
        ));
    }
}
