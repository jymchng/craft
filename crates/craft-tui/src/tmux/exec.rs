//! Controlled process execution for tmux (PRD 07 §8.5).
//!
//! Every interaction with tmux goes through [`TmuxExec`]. The production
//! implementation, [`ProcessTmuxExec`], starts the `tmux` binary once per
//! operation:
//!
//! * **No shell.** The program is started directly with an argument vector.
//!   Nothing is ever joined into a command line.
//! * **tmux's own command separator is neutralised.** tmux treats a
//!   command-line argument that *ends* in `;` as the end of a command and
//!   parses the following arguments as a new command (`printf 'a;' kill-server`
//!   would run `kill-server`). [`TmuxInvocation::argv`] rewrites a trailing
//!   `;` as `\;`, which tmux turns back into a literal `;`. This happens in
//!   one place for every argument, so no caller can forget it.
//! * **Timeout and cancellation** kill the child process. A killed client
//!   does not undo what the server already did: after [`TmuxError::Timeout`]
//!   or [`TmuxError::Cancelled`] the outcome is unknown and callers re-read
//!   state.
//! * **Bounded capture** of standard output and standard error. Output past
//!   the limit is drained and discarded, and the result says so.
//! * **Exit status is checked.** A process that started is not a command that
//!   succeeded: any non-zero exit becomes a typed [`TmuxError`].
//! * **Minimal environment.** The child gets an allow-list of variables, not
//!   the TUI's environment, so credentials held by the TUI never reach a
//!   long-lived tmux server (whose global environment every pane inherits).
//! * **Non-blocking.** Everything is asynchronous on the Tokio runtime; the
//!   render loop never waits for a process.
//!
//! # `TMUX` and `TMUX_PANE`
//!
//! Inside tmux, those variables tell a tmux client which server and pane it
//! was started from. They are forwarded only for [`SocketSelector::Default`]
//! (so "the current server" means the user's server) and are **never**
//! forwarded for a named or explicit socket, so a command addressed to the
//! managed server can never resolve "current" against the user's server.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::error::{TmuxError, classify_failure};

/// Default time limit of one tmux command.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
/// Default bound on captured standard output (bytes).
pub const DEFAULT_MAX_STDOUT: usize = 4 * 1024 * 1024;
/// Bound on captured standard error (bytes).
pub const MAX_STDERR: usize = 64 * 1024;
/// How long a killed child is waited for before it is left to `kill_on_drop`.
const REAP_DEADLINE: Duration = Duration::from_secs(2);

/// Environment variables forwarded to tmux by default.
///
/// Locale and terminal variables keep tmux's behaviour predictable,
/// `TMUX_TMPDIR`/`XDG_RUNTIME_DIR` select the socket directory, `HOME` and
/// `XDG_CONFIG_HOME` locate the user's `tmux.conf`, and `PATH`/`SHELL` are
/// what a new pane's shell needs to start at all.
pub const DEFAULT_ENV_ALLOW_LIST: [&str; 16] = [
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "TERM",
    "COLORTERM",
    "TMPDIR",
    "TMUX_TMPDIR",
    "XDG_RUNTIME_DIR",
    "XDG_CONFIG_HOME",
    "TZ",
];

/// Which tmux server a command addresses.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SocketSelector {
    /// tmux's default: the server named by `$TMUX` when inside tmux,
    /// otherwise the user's default socket. This is the **user's** server.
    Default,
    /// `-L name`: a named socket in tmux's per-user socket directory.
    Named(String),
    /// `-S path`: a socket at an explicit absolute path.
    Path(PathBuf),
}

impl SocketSelector {
    /// The global tmux flags for this selector.
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] for a socket name that is not a plain
    /// file name or a socket path that is not absolute UTF-8.
    pub fn flags(&self) -> Result<Vec<String>, TmuxError> {
        match self {
            Self::Default => Ok(Vec::new()),
            Self::Named(name) => {
                let plain = !name.is_empty()
                    && name.len() <= 128
                    && !name.starts_with(['-', '.'])
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
                if !plain {
                    return Err(TmuxError::invalid(
                        "socket name",
                        "only letters, digits, `-`, `_` and `.` are allowed",
                    ));
                }
                Ok(vec!["-L".to_owned(), name.clone()])
            }
            Self::Path(path) => {
                let text = path
                    .to_str()
                    .filter(|text| path.is_absolute() && !text.contains('\0'))
                    .ok_or_else(|| {
                        TmuxError::invalid("socket path", "it must be an absolute UTF-8 path")
                    })?;
                Ok(vec!["-S".to_owned(), text.to_owned()])
            }
        }
    }

    /// Whether this is the user's own server rather than a socket Craft
    /// chose.
    #[must_use]
    pub const fn is_default(&self) -> bool {
        matches!(self, Self::Default)
    }
}

impl fmt::Display for SocketSelector {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Default => f.write_str("default socket"),
            Self::Named(name) => write!(f, "socket `{name}`"),
            Self::Path(path) => write!(f, "socket {}", path.display()),
        }
    }
}

/// One tmux command to run.
#[derive(Debug, Clone)]
pub struct TmuxInvocation {
    /// The tmux executable.
    pub binary: PathBuf,
    /// Which server to address.
    pub socket: SocketSelector,
    /// Configuration file for a server this command may start (`-f`). `None`
    /// lets tmux load the user's own configuration, which is the default for
    /// a managed server; tests pass `/dev/null`.
    pub config_file: Option<PathBuf>,
    /// The tmux command and its arguments, one element per argument. Never a
    /// shell string.
    pub args: Vec<String>,
    /// Further tmux commands to run in the same invocation, after `args`
    /// (tmux stops at the first one that fails). Used for read-only
    /// snapshots that must come from one moment. The separator between
    /// commands is added by [`TmuxInvocation::argv`]; it can never come from
    /// argument content.
    pub then: Vec<Vec<String>>,
    /// Bytes for the command's standard input; `None` connects it to nothing.
    pub stdin: Option<Vec<u8>>,
    /// Time limit; the process is killed when it elapses.
    pub timeout: Duration,
    /// Cancels the command and kills the process.
    pub cancel: CancellationToken,
    /// Bound on captured standard output.
    pub max_stdout: usize,
}

impl TmuxInvocation {
    /// A command on `socket` with the default limits.
    #[must_use]
    pub fn new(binary: impl Into<PathBuf>, socket: SocketSelector, args: Vec<String>) -> Self {
        Self {
            binary: binary.into(),
            socket,
            config_file: None,
            args,
            then: Vec::new(),
            stdin: None,
            timeout: DEFAULT_TIMEOUT,
            cancel: CancellationToken::new(),
            max_stdout: DEFAULT_MAX_STDOUT,
        }
    }

    /// The tmux command name (first argument), for diagnostics.
    #[must_use]
    pub fn operation(&self) -> &str {
        self.args.first().map_or("tmux", String::as_str)
    }

    /// The complete argument vector after the program name: global flags
    /// (`-u`, `-f`, `-L`/`-S`) followed by the command, with tmux's trailing
    /// `;` separator neutralised in every argument.
    ///
    /// `-u` makes tmux treat the client as UTF-8 regardless of the locale;
    /// without it non-ASCII names are printed as underscores.
    ///
    /// # Errors
    /// [`TmuxError::InvalidArgument`] for an invalid socket, a non-UTF-8
    /// configuration path, an empty command or an argument containing NUL.
    pub fn argv(&self) -> Result<Vec<String>, TmuxError> {
        fn push_command(argv: &mut Vec<String>, command: &[String]) -> Result<(), TmuxError> {
            if command.is_empty() {
                return Err(TmuxError::invalid("tmux command", "it is empty"));
            }
            for arg in command {
                if arg.contains('\0') {
                    return Err(TmuxError::invalid("argument", "it contains a NUL byte"));
                }
                argv.push(escape_argument(arg));
            }
            Ok(())
        }

        let mut argv = vec!["-u".to_owned()];
        if let Some(config) = &self.config_file {
            let text = config
                .to_str()
                .filter(|text| !text.contains('\0'))
                .ok_or_else(|| TmuxError::invalid("configuration file", "it is not UTF-8"))?;
            argv.push("-f".to_owned());
            argv.push(text.to_owned());
        }
        argv.extend(self.socket.flags()?);
        push_command(&mut argv, &self.args)?;
        for command in &self.then {
            // The only place a bare `;` (tmux's command separator) is ever
            // produced; argument content can never create one.
            argv.push(";".to_owned());
            push_command(&mut argv, command)?;
        }
        Ok(argv)
    }
}

/// Neutralises tmux's command separator in one argument.
///
/// tmux's command-line parser strips a trailing `;` from an argument and ends
/// the command there, unless the `;` is preceded by a backslash, in which
/// case the backslash is removed and the `;` is kept. Verified on tmux 3.6:
/// `a\;` arrives as `a;`, `a\\;` as `a\;`, and `;x`, `a;b` and `a\` are not
/// special.
#[must_use]
pub fn escape_argument(arg: &str) -> String {
    match arg.strip_suffix(';') {
        Some(head) => format!("{head}\\;"),
        None => arg.to_owned(),
    }
}

/// What a successful tmux command printed.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TmuxOutput {
    /// Exit status. Always `Some(0)` for a result produced by
    /// [`ProcessTmuxExec`], because any other status is an error.
    pub status: Option<i32>,
    /// Standard output, lossily decoded as UTF-8.
    pub stdout: String,
    /// Standard error, lossily decoded as UTF-8.
    pub stderr: String,
    /// Standard output exceeded the bound and was cut.
    pub stdout_truncated: bool,
}

impl TmuxOutput {
    /// A successful result with this standard output.
    #[must_use]
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self {
            status: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
            stdout_truncated: false,
        }
    }

    /// Applies the rule every executor must follow: only exit status 0 is
    /// success; anything else is classified from standard error.
    ///
    /// # Errors
    /// The classified [`TmuxError`].
    pub fn into_result(self, operation: &str) -> Result<Self, TmuxError> {
        if self.status == Some(0) {
            Ok(self)
        } else {
            Err(classify_failure(operation, self.status, &self.stderr))
        }
    }
}

/// Runs tmux commands.
///
/// This is the seam between Craft and tmux. `Ok` means **the tmux command
/// succeeded**, not merely that something was started; every failure is a
/// typed [`TmuxError`]. Implementations must honour the invocation's timeout
/// and cancellation token and must never interpret the arguments through a
/// shell.
///
/// The plain command-line implementation is [`ProcessTmuxExec`]. A
/// control-mode implementation (one long-lived `tmux -C` client) can be added
/// behind this trait without touching callers; see `docs/tui/tmux.md`.
pub trait TmuxExec: Send + Sync + fmt::Debug + 'static {
    /// Runs one command to completion.
    fn run(
        &self,
        invocation: TmuxInvocation,
    ) -> impl Future<Output = Result<TmuxOutput, TmuxError>> + Send;
}

/// Runs the real `tmux` binary with `tokio::process`.
#[derive(Debug, Clone)]
pub struct ProcessTmuxExec {
    allow: Vec<String>,
    fixed: BTreeMap<String, String>,
    parent: Option<BTreeMap<String, String>>,
}

impl Default for ProcessTmuxExec {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessTmuxExec {
    /// An executor that forwards [`DEFAULT_ENV_ALLOW_LIST`] from the TUI's
    /// environment.
    #[must_use]
    pub fn new() -> Self {
        Self {
            allow: DEFAULT_ENV_ALLOW_LIST
                .iter()
                .map(ToString::to_string)
                .collect(),
            fixed: BTreeMap::new(),
            parent: None,
        }
    }

    /// Also forwards the variable `name` from the TUI's environment (for
    /// example `SSH_AUTH_SOCK`, when the user wants it in managed shells).
    #[must_use]
    pub fn allow_env(mut self, name: impl Into<String>) -> Self {
        self.allow.push(name.into());
        self
    }

    /// Sets `name` to `value` for every command, regardless of the TUI's
    /// environment. Tests use this to point `TMUX_TMPDIR` at a temporary
    /// directory without touching the process environment.
    #[must_use]
    pub fn set_env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.fixed.insert(name.into(), value.into());
        self
    }

    /// Uses `variables` instead of the TUI's real environment as the source
    /// for the allow-list (for tests).
    #[must_use]
    pub fn with_parent_env<I, K, V>(mut self, variables: I) -> Self
    where
        I: IntoIterator<Item = (K, V)>,
        K: Into<String>,
        V: Into<String>,
    {
        self.parent = Some(
            variables
                .into_iter()
                .map(|(k, v)| (k.into(), v.into()))
                .collect(),
        );
        self
    }

    /// The exact environment a command addressed to `socket` receives.
    #[must_use]
    pub fn environment(&self, socket: &SocketSelector) -> BTreeMap<String, String> {
        let lookup = |name: &str| -> Option<String> {
            match &self.parent {
                Some(parent) => parent.get(name).cloned(),
                None => std::env::var(name).ok(),
            }
        };
        let mut env = BTreeMap::new();
        for name in &self.allow {
            // The nesting variables are governed by the socket rule below,
            // never by the allow-list.
            if name == "TMUX" || name == "TMUX_PANE" {
                continue;
            }
            if let Some(value) = lookup(name) {
                env.insert(name.clone(), value);
            }
        }
        if socket.is_default() {
            for name in ["TMUX", "TMUX_PANE"] {
                if let Some(value) = lookup(name) {
                    env.insert(name.to_owned(), value);
                }
            }
        }
        for (name, value) in &self.fixed {
            if (name == "TMUX" || name == "TMUX_PANE") && !socket.is_default() {
                continue;
            }
            env.insert(name.clone(), value.clone());
        }
        env
    }
}

enum Outcome {
    Cancelled,
    TimedOut,
    Finished(std::io::Result<(std::process::ExitStatus, Captured, Captured)>),
}

struct Captured {
    bytes: Vec<u8>,
    truncated: bool,
}

async fn read_bounded<R>(reader: Option<R>, limit: usize) -> std::io::Result<Captured>
where
    R: AsyncRead + Unpin,
{
    let mut captured = Captured {
        bytes: Vec::new(),
        truncated: false,
    };
    let Some(mut reader) = reader else {
        return Ok(captured);
    };
    // On the heap: a buffer inside the future would make every future that
    // awaits a tmux command kilobytes larger.
    let mut buffer = vec![0_u8; 8192];
    loop {
        let read = reader.read(&mut buffer).await?;
        if read == 0 {
            return Ok(captured);
        }
        let room = limit.saturating_sub(captured.bytes.len());
        if read > room {
            captured.truncated = true;
        }
        // Past the limit the pipe is still drained so that the child cannot
        // block on a full pipe; the bytes are discarded.
        captured.bytes.extend_from_slice(&buffer[..read.min(room)]);
    }
}

impl TmuxExec for ProcessTmuxExec {
    async fn run(&self, invocation: TmuxInvocation) -> Result<TmuxOutput, TmuxError> {
        let argv = invocation.argv()?;
        let operation = invocation.operation().to_owned();
        if invocation.cancel.is_cancelled() {
            return Err(TmuxError::Cancelled { operation });
        }

        let mut command = Command::new(&invocation.binary);
        command
            .args(&argv)
            .env_clear()
            .envs(self.environment(&invocation.socket))
            .stdin(if invocation.stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = command.spawn().map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                TmuxError::NotInstalled {
                    binary: invocation.binary.display().to_string(),
                }
            } else {
                TmuxError::io(format!("starting {}", invocation.binary.display()), &error)
            }
        })?;

        let stdin = child.stdin.take();
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let input = invocation.stdin.as_deref();
        let outcome = {
            let finished = async {
                let feed = async {
                    if let (Some(mut pipe), Some(bytes)) = (stdin, input) {
                        // A command that does not read its input closes the
                        // pipe early; that is not a failure of the command.
                        let _ = pipe.write_all(bytes).await;
                        let _ = pipe.shutdown().await;
                    }
                };
                let ((), out, err, status) = tokio::join!(
                    feed,
                    read_bounded(stdout, invocation.max_stdout),
                    read_bounded(stderr, MAX_STDERR),
                    child.wait(),
                );
                Ok((status?, out?, err?))
            };
            tokio::pin!(finished);
            tokio::select! {
                biased;
                () = invocation.cancel.cancelled() => Outcome::Cancelled,
                () = tokio::time::sleep(invocation.timeout) => Outcome::TimedOut,
                result = &mut finished => Outcome::Finished(result),
            }
        };

        match outcome {
            Outcome::Finished(Ok((status, out, err))) => TmuxOutput {
                status: status.code(),
                stdout: String::from_utf8_lossy(&out.bytes).into_owned(),
                stderr: String::from_utf8_lossy(&err.bytes).into_owned(),
                stdout_truncated: out.truncated,
            }
            .into_result(&operation),
            Outcome::Finished(Err(error)) => {
                reap(&mut child).await;
                Err(TmuxError::io(format!("running tmux {operation}"), &error))
            }
            Outcome::Cancelled => {
                reap(&mut child).await;
                Err(TmuxError::Cancelled { operation })
            }
            Outcome::TimedOut => {
                reap(&mut child).await;
                Err(TmuxError::Timeout {
                    operation,
                    after: invocation.timeout,
                })
            }
        }
    }
}

/// Kills the child and waits (bounded) for it, so that no zombie is left.
async fn reap(child: &mut tokio::process::Child) {
    if let Err(error) = child.start_kill() {
        tracing::debug!(%error, "tmux child was already gone");
    }
    if tokio::time::timeout(REAP_DEADLINE, child.wait())
        .await
        .is_err()
    {
        tracing::warn!("tmux child did not exit after being killed; leaving it to kill_on_drop");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invocation(socket: SocketSelector, args: &[&str]) -> TmuxInvocation {
        TmuxInvocation::new(
            "/usr/bin/tmux",
            socket,
            args.iter().map(ToString::to_string).collect(),
        )
    }

    #[test]
    fn global_flags_precede_the_command() {
        let default = invocation(SocketSelector::Default, &["list-sessions"]);
        assert_eq!(default.argv().unwrap(), ["-u", "list-sessions"]);
        assert_eq!(default.operation(), "list-sessions");

        let mut named = invocation(SocketSelector::Named("craft-0a1b".into()), &["-V"]);
        named.config_file = Some(PathBuf::from("/dev/null"));
        assert_eq!(
            named.argv().unwrap(),
            ["-u", "-f", "/dev/null", "-L", "craft-0a1b", "-V"]
        );

        let path = invocation(
            SocketSelector::Path(PathBuf::from("/run/user/1/craft sock")),
            &["kill-pane", "-t", "%1"],
        );
        assert_eq!(
            path.argv().unwrap(),
            [
                "-u",
                "-S",
                "/run/user/1/craft sock",
                "kill-pane",
                "-t",
                "%1"
            ]
        );
    }

    #[test]
    fn hostile_sockets_and_arguments_are_rejected_before_spawning() {
        for name in ["", "-Sx", "a/b", "../x", "a b", "a;b", ".hidden", "ü"] {
            let inv = invocation(SocketSelector::Named(name.into()), &["list-sessions"]);
            assert!(
                matches!(inv.argv(), Err(TmuxError::InvalidArgument { .. })),
                "{name:?}"
            );
        }
        let relative = invocation(SocketSelector::Path("relative/sock".into()), &["x"]);
        assert!(relative.argv().is_err());
        let nul = invocation(SocketSelector::Default, &["send-keys", "a\0b"]);
        assert!(nul.argv().is_err());
        let empty = invocation(SocketSelector::Default, &[]);
        assert!(empty.argv().is_err());
    }

    #[test]
    fn a_trailing_semicolon_can_never_start_a_second_command() {
        // (argument as intended, argument as passed to tmux)
        let cases = [
            ("a;", "a\\;"),
            (";", "\\;"),
            ("a\\;", "a\\\\;"),
            ("kill-server;", "kill-server\\;"),
            ("a;b", "a;b"),
            (";x", ";x"),
            ("a\\", "a\\"),
            ("", ""),
            ("plain", "plain"),
        ];
        for (intended, passed) in cases {
            assert_eq!(escape_argument(intended), passed, "{intended:?}");
        }
        let inv = invocation(
            SocketSelector::Default,
            &["send-keys", "-t", "%1", "-l", "--", "echo;", "kill-server"],
        );
        let argv = inv.argv().unwrap();
        assert!(
            argv.iter()
                .all(|arg| !arg.ends_with(';') || arg.ends_with("\\;")),
            "{argv:?}"
        );
    }

    #[test]
    fn the_environment_is_an_allow_list() {
        let exec = ProcessTmuxExec::new()
            .with_parent_env([
                ("PATH", "/usr/bin"),
                ("HOME", "/home/dev"),
                ("LANG", "en_US.UTF-8"),
                ("SOME_SERVICE_TOKEN", "do-not-forward"),
                ("SSH_AUTH_SOCK", "/tmp/agent"),
                ("TMUX", "/tmp/tmux-1000/default,4242,3"),
                ("TMUX_PANE", "%7"),
            ])
            .set_env("TMUX_TMPDIR", "/tmp/private");

        let managed = exec.environment(&SocketSelector::Named("craft-1".into()));
        assert_eq!(managed.get("PATH").map(String::as_str), Some("/usr/bin"));
        assert_eq!(
            managed.get("TMUX_TMPDIR").map(String::as_str),
            Some("/tmp/private")
        );
        assert!(!managed.contains_key("SOME_SERVICE_TOKEN"));
        assert!(!managed.contains_key("SSH_AUTH_SOCK"));
        assert!(
            !managed.contains_key("TMUX"),
            "managed socket must not see $TMUX"
        );
        assert!(!managed.contains_key("TMUX_PANE"));

        let user = exec.environment(&SocketSelector::Default);
        assert_eq!(
            user.get("TMUX").map(String::as_str),
            Some("/tmp/tmux-1000/default,4242,3")
        );
        assert_eq!(user.get("TMUX_PANE").map(String::as_str), Some("%7"));

        // Even an explicit request cannot leak the nesting variables to a
        // managed socket.
        let forced = exec.clone().allow_env("TMUX").allow_env("SSH_AUTH_SOCK");
        let managed = forced.environment(&SocketSelector::Path("/tmp/s".into()));
        assert!(!managed.contains_key("TMUX"));
        assert_eq!(
            managed.get("SSH_AUTH_SOCK").map(String::as_str),
            Some("/tmp/agent")
        );
    }

    #[test]
    fn only_exit_status_zero_is_success() {
        assert!(TmuxOutput::ok("x").into_result("op").is_ok());
        let failed = TmuxOutput {
            status: Some(1),
            stdout: "looks fine".into(),
            stderr: "can't find pane: %9".into(),
            stdout_truncated: false,
        };
        assert!(matches!(
            failed.into_result("kill-pane"),
            Err(TmuxError::PaneNotFound { .. })
        ));
        let signalled = TmuxOutput {
            status: None,
            ..TmuxOutput::default()
        };
        assert!(matches!(
            signalled.into_result("list-panes"),
            Err(TmuxError::CommandFailed { status: None, .. })
        ));
    }

    #[tokio::test]
    async fn a_missing_binary_is_not_installed() {
        let exec = ProcessTmuxExec::new();
        let inv = TmuxInvocation::new(
            "/nonexistent/craft-test/tmux",
            SocketSelector::Default,
            vec!["-V".into()],
        );
        assert!(matches!(
            exec.run(inv).await,
            Err(TmuxError::NotInstalled { .. })
        ));
    }

    #[tokio::test]
    async fn an_already_cancelled_invocation_starts_nothing() {
        let exec = ProcessTmuxExec::new();
        let inv = TmuxInvocation::new(
            "/nonexistent/craft-test/tmux",
            SocketSelector::Default,
            vec!["-V".into()],
        );
        inv.cancel.cancel();
        assert!(matches!(
            exec.run(inv).await,
            Err(TmuxError::Cancelled { .. })
        ));
    }
}
