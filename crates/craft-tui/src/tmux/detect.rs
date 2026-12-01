//! Detection: is tmux installed, which version, and is the TUI inside tmux?
//!
//! Detection never fails. A missing binary, an unreadable version or an
//! unsupported version all produce a [`Detection`] whose
//! [`Availability`] says why tmux cannot be used, and Craft carries on in
//! standalone mode (PRD 07 §8: tmux is optional).
//!
//! The environment is injected through [`EnvSource`] so that the logic is
//! testable without touching the process environment.

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::error::TmuxError;
use super::exec::{SocketSelector, TmuxExec, TmuxInvocation};
use super::ids::{PaneId, SessionId, WindowId, brief};

/// Oldest tmux this module supports: 3.0 introduced pane-scoped options,
/// which ownership tagging needs.
pub const MIN_SUPPORTED: (u32, u32) = (3, 0);

/// Where environment variables come from.
pub trait EnvSource: Send + Sync + fmt::Debug {
    /// The value of `name`, if set and valid Unicode.
    fn var(&self, name: &str) -> Option<String>;
}

/// The real process environment.
#[derive(Debug, Clone, Copy, Default)]
pub struct ProcessEnv;

impl EnvSource for ProcessEnv {
    fn var(&self, name: &str) -> Option<String> {
        std::env::var(name).ok()
    }
}

/// A fixed set of variables (tests, or a host that already captured them).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MapEnv(HashMap<String, String>);

impl MapEnv {
    /// An environment with these variables.
    #[must_use]
    pub fn new<I, K, V>(variables: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        Self(
            variables
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        )
    }
}

impl EnvSource for MapEnv {
    fn var(&self, name: &str) -> Option<String> {
        self.0.get(name).cloned()
    }
}

/// A tmux version as printed by `tmux -V`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TmuxVersion {
    raw: String,
    release: Option<(u32, u32)>,
    suffix: String,
    development: bool,
}

impl TmuxVersion {
    /// Parses the output of `tmux -V`.
    ///
    /// Understood forms: `tmux 3.6`, `tmux 3.3a` (patch letter), `tmux
    /// 3.4-rc2`, `tmux next-3.5` (development build towards 3.5), `tmux
    /// master` and `tmux openbsd-7.4` (builds without a release number,
    /// treated as newer than every release).
    ///
    /// # Errors
    /// [`TmuxError::Parse`] when the text is not a tmux version line.
    pub fn parse(output: &str) -> Result<Self, TmuxError> {
        let bad = || TmuxError::parse("tmux -V", format!("`{}`", brief(output.trim())));
        let mut lines = output
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty());
        let (Some(line), None) = (lines.next(), lines.next()) else {
            return Err(bad());
        };
        let version = line.strip_prefix("tmux ").ok_or_else(bad)?.trim();
        if version.is_empty()
            || version.len() > 40
            || !version
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
        {
            return Err(bad());
        }
        let (development, numeric) = match version.strip_prefix("next-") {
            Some(rest) => (true, rest),
            None => (false, version),
        };
        let digits_end = |text: &str| {
            text.bytes()
                .position(|b| !b.is_ascii_digit())
                .unwrap_or(text.len())
        };
        let major_end = digits_end(numeric);
        if major_end == 0 {
            // `master`, `openbsd-7.4`: no release number to compare.
            return Ok(Self {
                raw: version.to_owned(),
                release: None,
                suffix: String::new(),
                development: true,
            });
        }
        let major: u32 = numeric[..major_end].parse().map_err(|_| bad())?;
        let rest = &numeric[major_end..];
        let (minor, suffix) = match rest.strip_prefix('.') {
            Some(after_dot) => {
                let minor_end = digits_end(after_dot);
                if minor_end == 0 {
                    return Err(bad());
                }
                let minor: u32 = after_dot[..minor_end].parse().map_err(|_| bad())?;
                (minor, &after_dot[minor_end..])
            }
            None => (0, rest),
        };
        Ok(Self {
            raw: version.to_owned(),
            release: Some((major, minor)),
            suffix: suffix.to_owned(),
            development,
        })
    }

    /// The version text without the `tmux ` prefix (`3.3a`, `next-3.5`).
    #[must_use]
    pub fn as_str(&self) -> &str {
        &self.raw
    }

    /// `(major, minor)`; `None` for builds without a release number.
    #[must_use]
    pub const fn release(&self) -> Option<(u32, u32)> {
        self.release
    }

    /// Patch letter or pre-release suffix (`a`, `-rc2`), possibly empty.
    #[must_use]
    pub fn suffix(&self) -> &str {
        &self.suffix
    }

    /// A development build (`next-…`, `master`, `openbsd-…`).
    #[must_use]
    pub const fn is_development(&self) -> bool {
        self.development
    }

    /// Whether this version is at least `major.minor`. Builds without a
    /// release number are assumed to be newer than every release.
    #[must_use]
    pub fn at_least(&self, major: u32, minor: u32) -> bool {
        self.release.is_none_or(|release| release >= (major, minor))
    }
}

impl fmt::Display for TmuxVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.raw)
    }
}

/// Features that depend on the tmux version.
///
/// Only features this module actually relies on are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TmuxCapabilities {
    /// Session-, window- and pane-scoped user options (`@name`), needed for
    /// ownership tags (3.0).
    pub scoped_user_options: bool,
    /// `remain-on-exit` can be set on a single pane (3.2). Without it a
    /// program can only be run in a dedicated window.
    pub pane_remain_on_exit: bool,
    /// `split-window -l N%` (3.1). Older versions use `-p N`.
    pub split_size_percent: bool,
    /// `pane_dead_signal` is reported (3.3). Without it a program killed by
    /// a signal shows as exited with unknown status.
    pub dead_signal: bool,
}

impl TmuxCapabilities {
    /// Capabilities of `version`.
    #[must_use]
    pub fn for_version(version: &TmuxVersion) -> Self {
        Self {
            scoped_user_options: version.at_least(3, 0),
            pane_remain_on_exit: version.at_least(3, 2),
            split_size_percent: version.at_least(3, 1),
            dead_signal: version.at_least(3, 3),
        }
    }
}

/// Why Craft is not inside tmux.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StandaloneReason {
    /// `$TMUX` is not set.
    NotInsideTmux,
    /// `$TMUX` is set but is not `socket,pid,session`.
    MalformedEnvironment(String),
    /// tmux cannot be used at all (missing or unsupported).
    TmuxUnavailable,
}

/// Where the TUI itself is running.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TmuxEnvironment {
    /// Directly in a terminal (or tmux is unusable).
    Standalone(StandaloneReason),
    /// Inside a pane of a tmux server. The session is the **user's**: Craft
    /// did not create it and never assumes ownership of it.
    InsideTmux {
        /// Socket of the surrounding server (first field of `$TMUX`).
        socket_path: PathBuf,
        /// Process id of the surrounding server (second field of `$TMUX`).
        server_pid: u32,
        /// The session the TUI's client was started in (third field).
        session_id: SessionId,
        /// The TUI's window. The environment does not carry it; it is filled
        /// in by [`super::client::TmuxClient::locate`] when tmux answers.
        window_id: Option<WindowId>,
        /// The TUI's own pane (`$TMUX_PANE`), when set.
        pane_id: Option<PaneId>,
    },
}

impl TmuxEnvironment {
    /// Reads `$TMUX` and `$TMUX_PANE`.
    #[must_use]
    pub fn from_env(env: &dyn EnvSource) -> Self {
        let Some(tmux) = env.var("TMUX").filter(|value| !value.is_empty()) else {
            return Self::Standalone(StandaloneReason::NotInsideTmux);
        };
        let malformed = || Self::Standalone(StandaloneReason::MalformedEnvironment(brief(&tmux)));
        // The socket path may itself contain commas: split from the right.
        let mut parts = tmux.rsplitn(3, ',');
        let (Some(session), Some(pid), Some(socket)) = (parts.next(), parts.next(), parts.next())
        else {
            return malformed();
        };
        let (Ok(session), Ok(server_pid)) = (
            format!("${session}").parse::<SessionId>(),
            pid.parse::<u32>(),
        ) else {
            return malformed();
        };
        if !Path::new(socket).is_absolute() {
            return malformed();
        }
        Self::InsideTmux {
            socket_path: PathBuf::from(socket),
            server_pid,
            session_id: session,
            window_id: None,
            pane_id: env.var("TMUX_PANE").and_then(|pane| pane.parse().ok()),
        }
    }

    /// Whether the TUI is inside tmux.
    #[must_use]
    pub const fn is_inside(&self) -> bool {
        matches!(self, Self::InsideTmux { .. })
    }
}

/// Whether tmux can be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Availability {
    /// Installed and supported.
    Available,
    /// No executable was found.
    Missing {
        /// What was looked for.
        looked_for: String,
    },
    /// Installed but older than [`MIN_SUPPORTED`].
    Unsupported {
        /// Detected version.
        found: String,
        /// Required version.
        required: String,
    },
    /// Installed but `tmux -V` failed or printed something unexpected.
    Unusable {
        /// What went wrong.
        reason: String,
    },
}

impl Availability {
    /// Whether tmux operations may be attempted.
    #[must_use]
    pub const fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    /// One line for the user.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Available => "tmux is available".to_owned(),
            Self::Missing { looked_for } => {
                format!("tmux is not installed (looked for `{looked_for}`); Craft works without it")
            }
            Self::Unsupported { found, required } => format!(
                "tmux {found} is too old; tmux {required} or newer is needed for the tmux features"
            ),
            Self::Unusable { reason } => format!("tmux cannot be used: {reason}"),
        }
    }

    /// The error an operation should return when tmux is unavailable.
    #[must_use]
    pub fn as_error(&self) -> Option<TmuxError> {
        match self {
            Self::Available => None,
            Self::Missing { looked_for } => Some(TmuxError::NotInstalled {
                binary: looked_for.clone(),
            }),
            Self::Unsupported { found, required } => Some(TmuxError::UnsupportedVersion {
                found: found.clone(),
                required: required.clone(),
            }),
            Self::Unusable { reason } => {
                Some(TmuxError::refused(format!("tmux cannot be used: {reason}")))
            }
        }
    }
}

/// Result of [`detect`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Detection {
    /// The executable that was (or would have been) used.
    pub binary: PathBuf,
    /// Whether tmux can be used.
    pub availability: Availability,
    /// Detected version, when `tmux -V` could be parsed.
    pub version: Option<TmuxVersion>,
    /// Version-dependent features (all `false` when unavailable).
    pub capabilities: TmuxCapabilities,
    /// Where the TUI is running.
    pub environment: TmuxEnvironment,
}

impl Detection {
    /// The detection result for "tmux cannot be used".
    fn unavailable(
        binary: PathBuf,
        availability: Availability,
        version: Option<TmuxVersion>,
    ) -> Self {
        Self {
            binary,
            availability,
            version,
            capabilities: TmuxCapabilities::default(),
            environment: TmuxEnvironment::Standalone(StandaloneReason::TmuxUnavailable),
        }
    }
}

/// Finds an executable named `name` in the directories of `path_var`.
///
/// Only the file system is consulted (no process is started). A `name`
/// containing a path separator is checked as given.
pub async fn find_binary(name: &Path, path_var: Option<&str>) -> Option<PathBuf> {
    async fn is_executable(candidate: &Path) -> bool {
        match tokio::fs::metadata(candidate).await {
            Ok(metadata) if metadata.is_file() => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    metadata.permissions().mode() & 0o111 != 0
                }
                #[cfg(not(unix))]
                {
                    true
                }
            }
            _ => false,
        }
    }
    if name.components().count() > 1 {
        return is_executable(name).await.then(|| name.to_path_buf());
    }
    for dir in std::env::split_paths(path_var?) {
        if !dir.is_absolute() {
            // A relative `PATH` entry would make the lookup depend on the
            // current directory; ignore it.
            continue;
        }
        let candidate = dir.join(name);
        if is_executable(&candidate).await {
            return Some(candidate);
        }
    }
    None
}

/// Detects tmux.
///
/// `binary` is the configured executable (`None` means `tmux` on `PATH`).
/// The version is read with `tmux -V`, which does not contact any server.
pub async fn detect<E: TmuxExec>(
    exec: &E,
    binary: Option<&Path>,
    env: &dyn EnvSource,
    timeout: Duration,
    cancel: &CancellationToken,
) -> Detection {
    let requested = binary.unwrap_or_else(|| Path::new("tmux"));
    let Some(resolved) = find_binary(requested, env.var("PATH").as_deref()).await else {
        return Detection::unavailable(
            requested.to_path_buf(),
            Availability::Missing {
                looked_for: requested.display().to_string(),
            },
            None,
        );
    };

    let mut invocation = TmuxInvocation::new(
        resolved.clone(),
        SocketSelector::Default,
        vec!["-V".to_owned()],
    );
    invocation.timeout = timeout;
    invocation.cancel = cancel.clone();
    let output = match exec.run(invocation).await {
        Ok(output) => output,
        Err(TmuxError::NotInstalled { binary }) => {
            return Detection::unavailable(
                resolved,
                Availability::Missing { looked_for: binary },
                None,
            );
        }
        Err(error) => {
            return Detection::unavailable(
                resolved,
                Availability::Unusable {
                    reason: error.to_string(),
                },
                None,
            );
        }
    };
    let version = match TmuxVersion::parse(&output.stdout) {
        Ok(version) => version,
        Err(error) => {
            return Detection::unavailable(
                resolved,
                Availability::Unusable {
                    reason: error.to_string(),
                },
                None,
            );
        }
    };
    if !version.at_least(MIN_SUPPORTED.0, MIN_SUPPORTED.1) {
        let availability = Availability::Unsupported {
            found: version.to_string(),
            required: format!("{}.{}", MIN_SUPPORTED.0, MIN_SUPPORTED.1),
        };
        return Detection::unavailable(resolved, availability, Some(version));
    }
    Detection {
        binary: resolved,
        availability: Availability::Available,
        capabilities: TmuxCapabilities::for_version(&version),
        version: Some(version),
        environment: TmuxEnvironment::from_env(env),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_parsing_matrix() {
        // (output, release, suffix, development)
        type Case = (&'static str, Option<(u32, u32)>, &'static str, bool);
        let cases: [Case; 12] = [
            ("tmux 3.6\n", Some((3, 6)), "", false),
            ("tmux 3.3a\n", Some((3, 3)), "a", false),
            ("tmux 3.0\n", Some((3, 0)), "", false),
            ("tmux 2.9a", Some((2, 9)), "a", false),
            ("tmux 1.8\n", Some((1, 8)), "", false),
            ("tmux 3.4-rc2\n", Some((3, 4)), "-rc2", false),
            ("tmux next-3.5\n", Some((3, 5)), "", true),
            ("tmux next-3.4a\n", Some((3, 4)), "a", true),
            ("tmux master\n", None, "", true),
            ("tmux openbsd-7.4\n", None, "", true),
            ("  tmux 3.10  \n\n", Some((3, 10)), "", false),
            ("tmux 4\n", Some((4, 0)), "", false),
        ];
        for (output, release, suffix, development) in cases {
            let version = TmuxVersion::parse(output).unwrap_or_else(|e| panic!("{output:?}: {e}"));
            assert_eq!(version.release(), release, "{output:?}");
            assert_eq!(version.suffix(), suffix, "{output:?}");
            assert_eq!(version.is_development(), development, "{output:?}");
        }
        for bad in [
            "",
            "\n",
            "tmux",
            "tmux ",
            "screen 4.0",
            "tmux 3.",
            "tmux 3.6\ntmux 3.7\n",
            "tmux 3.6; rm -rf /",
            "tmux \u{1b}[31m3.6",
            "usage: tmux [-2CDlNuVv] [-c shell-command]",
            "tmux 99999999999.1",
        ] {
            assert!(TmuxVersion::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn version_comparison_and_capabilities() {
        let v = |text: &str| TmuxVersion::parse(text).unwrap();
        assert!(v("tmux 3.6").at_least(3, 0));
        assert!(
            v("tmux 3.10").at_least(3, 9),
            "minor is numeric, not lexical"
        );
        assert!(!v("tmux 2.9a").at_least(3, 0));
        assert!(v("tmux 4").at_least(3, 6));
        assert!(v("tmux master").at_least(99, 0));
        assert!(v("tmux next-3.5").at_least(3, 5));
        assert_eq!(v("tmux 3.3a").to_string(), "3.3a");

        let old = TmuxCapabilities::for_version(&v("tmux 3.0"));
        assert!(old.scoped_user_options);
        assert!(!old.pane_remain_on_exit && !old.split_size_percent && !old.dead_signal);
        let mid = TmuxCapabilities::for_version(&v("tmux 3.2a"));
        assert!(mid.pane_remain_on_exit && mid.split_size_percent && !mid.dead_signal);
        let new = TmuxCapabilities::for_version(&v("tmux 3.6"));
        assert!(new.dead_signal && new.pane_remain_on_exit);
        assert!(!TmuxCapabilities::for_version(&v("tmux 2.9")).scoped_user_options);
    }

    #[test]
    fn environment_detection_with_injected_variables() {
        let inside = MapEnv::new([
            ("TMUX", "/tmp/tmux-1000/default,4242,3"),
            ("TMUX_PANE", "%7"),
        ]);
        assert_eq!(
            TmuxEnvironment::from_env(&inside),
            TmuxEnvironment::InsideTmux {
                socket_path: PathBuf::from("/tmp/tmux-1000/default"),
                server_pid: 4242,
                session_id: SessionId::new(3),
                window_id: None,
                pane_id: Some(PaneId::new(7)),
            }
        );

        let comma = MapEnv::new([("TMUX", "/tmp/odd,dir/sock,1,0")]);
        let TmuxEnvironment::InsideTmux {
            socket_path,
            pane_id,
            ..
        } = TmuxEnvironment::from_env(&comma)
        else {
            panic!("expected inside");
        };
        assert_eq!(socket_path, PathBuf::from("/tmp/odd,dir/sock"));
        assert_eq!(pane_id, None, "TMUX_PANE unset");

        assert_eq!(
            TmuxEnvironment::from_env(&MapEnv::default()),
            TmuxEnvironment::Standalone(StandaloneReason::NotInsideTmux)
        );
        assert_eq!(
            TmuxEnvironment::from_env(&MapEnv::new([("TMUX", "")])),
            TmuxEnvironment::Standalone(StandaloneReason::NotInsideTmux)
        );
        for bad in [
            "garbage",
            "/tmp/sock,notapid,0",
            "/tmp/sock,1,x",
            "relative/sock,1,0",
            ",1,0",
            "/tmp/sock,1,-1",
            "/tmp/sock,1,0; kill-server",
        ] {
            assert!(
                matches!(
                    TmuxEnvironment::from_env(&MapEnv::new([("TMUX", bad)])),
                    TmuxEnvironment::Standalone(StandaloneReason::MalformedEnvironment(_))
                ),
                "{bad:?}"
            );
        }
        // A hostile TMUX_PANE is ignored rather than trusted.
        let hostile = MapEnv::new([("TMUX", "/tmp/s,1,0"), ("TMUX_PANE", "%1; kill-server")]);
        let TmuxEnvironment::InsideTmux { pane_id, .. } = TmuxEnvironment::from_env(&hostile)
        else {
            panic!("expected inside");
        };
        assert_eq!(pane_id, None);
    }

    #[test]
    fn availability_messages_are_non_fatal_and_clear() {
        let missing = Availability::Missing {
            looked_for: "tmux".into(),
        };
        assert!(!missing.is_available());
        assert!(missing.describe().contains("works without it"));
        assert!(matches!(
            missing.as_error(),
            Some(TmuxError::NotInstalled { .. })
        ));
        let old = Availability::Unsupported {
            found: "2.9a".into(),
            required: "3.0".into(),
        };
        assert!(matches!(
            old.as_error(),
            Some(TmuxError::UnsupportedVersion { found, required }) if found == "2.9a" && required == "3.0"
        ));
        assert!(Availability::Available.as_error().is_none());
    }

    #[tokio::test]
    async fn lookup_ignores_relative_path_entries_and_non_executables() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("tmux");
        std::fs::write(&plain, "not executable").unwrap();
        let path_var = format!("relative:{}", dir.path().display());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(find_binary(Path::new("tmux"), Some(&path_var)).await, None);
            std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        assert_eq!(
            find_binary(Path::new("tmux"), Some(&path_var)).await,
            Some(plain.clone())
        );
        assert_eq!(find_binary(&plain, None).await, Some(plain));
        assert_eq!(find_binary(Path::new("tmux"), None).await, None);
        assert_eq!(find_binary(Path::new("tmux"), Some("")).await, None);
    }
}
