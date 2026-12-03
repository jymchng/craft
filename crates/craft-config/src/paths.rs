//! Platform directories for craft (PRD 7.7, 26.4).
//!
//! Resolution is a pure function of the platform, an environment lookup and
//! explicit overrides, so tests never touch the real home directory. No uid
//! lookups are performed: the runtime directory never embeds a numeric uid.
//!
//! | Platform | config | data | state / logs | runtime |
//! |---|---|---|---|---|
//! | Linux/Unix | `$XDG_CONFIG_HOME/craft` or `~/.config/craft` | `$XDG_DATA_HOME/craft` or `~/.local/share/craft` | `$XDG_STATE_HOME/craft` or `~/.local/state/craft` | `$XDG_RUNTIME_DIR/craft` or `<state>/run` |
//! | macOS | `~/Library/Preferences/craft` | `~/Library/Application Support/craft` | `~/Library/Logs/craft` | `$TMPDIR/craft` or `<data>/run` |
//! | Windows | `%APPDATA%\craft` | `%LOCALAPPDATA%\craft\data` | `%LOCALAPPDATA%\craft\state` | `%LOCALAPPDATA%\craft\run` |
//!
//! On macOS an explicitly set `XDG_*` variable wins over the Library defaults.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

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
    /// Runtime directory (socket, pid and lock files).
    pub runtime_dir: Option<PathBuf>,
}

/// Resolved craft directories.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CraftPaths {
    config_dir: PathBuf,
    data_dir: PathBuf,
    state_dir: PathBuf,
    runtime_dir: PathBuf,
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
    /// `CRAFT_RUNTIME_DIR` act as overrides).
    pub fn detect() -> Result<Self, PathsError> {
        let lookup = |k: &str| std::env::var_os(k);
        Self::resolve(Platform::current(), &lookup, &PathOverrides::default())
    }

    /// Resolves paths with explicit overrides (which beat `CRAFT_*_DIR`).
    pub fn detect_with(overrides: &PathOverrides) -> Result<Self, PathsError> {
        let lookup = |k: &str| std::env::var_os(k);
        Self::resolve(Platform::current(), &lookup, overrides)
    }

    /// Places every directory under `root`. Intended for tests and portable installs.
    pub fn rooted(root: impl AsRef<Path>) -> Self {
        let root = root.as_ref();
        Self {
            config_dir: root.join("config"),
            data_dir: root.join("data"),
            state_dir: root.join("state"),
            runtime_dir: root.join("run"),
            system_config_file: root.join("system").join("config.toml"),
        }
    }

    /// Pure resolution for any platform.
    pub fn resolve(
        platform: Platform,
        env: EnvLookup<'_>,
        overrides: &PathOverrides,
    ) -> Result<Self, PathsError> {
        let pick = |explicit: &Option<PathBuf>, var: &str| -> Option<PathBuf> {
            explicit.clone().or_else(|| non_empty(env(var)))
        };
        let home = |var: &'static str| -> Result<PathBuf, PathsError> {
            non_empty(env(var)).ok_or(PathsError::NoHome { var })
        };
        let xdg = |var: &str| absolute(env(var));

        let (config, data, state, runtime_base, system) = match platform {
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
                let runtime = xdg("XDG_RUNTIME_DIR").map(|x| x.join(APP));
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
                let runtime = absolute(env("TMPDIR")).map(|t| t.join(APP));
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
                let runtime = non_empty(env("LOCALAPPDATA")).map(|l| l.join(APP).join("run"));
                let system = non_empty(env("PROGRAMDATA"))
                    .unwrap_or_else(|| PathBuf::from("C:\\ProgramData"))
                    .join(APP)
                    .join("config.toml");
                (config, data, state, runtime, system)
            }
        };

        let runtime_dir = pick(&overrides.runtime_dir, "CRAFT_RUNTIME_DIR")
            .or(runtime_base)
            .unwrap_or_else(|| {
                // No per-user runtime directory is available: fall back to a
                // subdirectory of the state directory rather than guessing a
                // shared location such as /tmp keyed by uid.
                state.join("run")
            });

        Ok(Self {
            config_dir: config,
            data_dir: data,
            state_dir: state,
            runtime_dir,
            system_config_file: system,
        })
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
    /// Root of the per-session scratch workspaces (`<state>/scratch`, ADR
    /// 0030). The content survives restarts but is disposable.
    pub fn scratch_root(&self) -> PathBuf {
        self.state_dir.join("scratch")
    }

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

    /// Creates the runtime directory (owner-only on unix) and verifies it is a
    /// real, private directory. Ownership against the current user is left to the
    /// daemon, which holds the lock file.
    pub fn ensure_runtime_dir(&self) -> Result<(), PathsError> {
        ensure_private_dir(&self.runtime_dir)
    }
}

/// Creates `path` (and parents) if needed and verifies that it is a plain
/// directory, not a symlink, and (on unix) not accessible to group or others.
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
        assert_eq!(p.scratch_root(), p.state_dir().join("scratch"));
        assert!(p.scratch_root().starts_with("/tmp/t"));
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
