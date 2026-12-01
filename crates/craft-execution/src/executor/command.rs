//! Command specification and output types.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// How a command is invoked.
///
/// [`Invocation::Argv`] is the default and never goes through a shell: every
/// element is passed to the OS verbatim, so model-generated text cannot be
/// reinterpreted as shell syntax. [`Invocation::Shell`] is an explicit opt-in;
/// callers (the tool layer) must treat it as shell execution for permission
/// purposes and show the full script to the approver.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Invocation {
    /// Program followed by arguments. `argv[0]` is the program.
    Argv {
        /// Program and arguments.
        argv: Vec<String>,
    },
    /// A script interpreted by the platform shell (`sh -c` on Unix,
    /// `cmd /C` on Windows).
    Shell {
        /// The script text. Subject to shell parsing.
        script: String,
    },
}

impl Invocation {
    /// Human-readable one-line rendering used for audit (before redaction).
    #[must_use]
    pub fn display(&self) -> String {
        match self {
            Self::Argv { argv } => argv.join(" "),
            Self::Shell { script } => format!("sh -c {script}"),
        }
    }

    /// Program name (argv[0], or the shell).
    #[must_use]
    pub fn program(&self) -> &str {
        match self {
            Self::Argv { argv } => argv.first().map_or("", String::as_str),
            Self::Shell { .. } => {
                if cfg!(windows) {
                    "cmd"
                } else {
                    "sh"
                }
            }
        }
    }

    /// Whether this is the explicit shell variant.
    #[must_use]
    pub const fn is_shell(&self) -> bool {
        matches!(self, Self::Shell { .. })
    }
}

impl fmt::Debug for Invocation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Argv { argv } => f.debug_struct("Argv").field("argv", argv).finish(),
            Self::Shell { script } => f.debug_struct("Shell").field("script", script).finish(),
        }
    }
}

/// A bounded command to run to completion.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandSpec {
    /// What to run.
    pub invocation: Invocation,
    /// Working directory. `None` means the policy's base directory. Must
    /// resolve inside an allowed workspace root.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Extra environment variables requested by the caller. Subject to the
    /// environment policy: secret-looking names are stripped unless granted.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// Bytes written to the child's stdin, then stdin is closed. `None` gives
    /// the child a closed stdin.
    #[serde(default)]
    pub stdin: Option<Vec<u8>>,
    /// Hard timeout. `None` uses the policy default; the policy maximum
    /// always applies.
    #[serde(default)]
    pub timeout: Option<Duration>,
    /// Per-stream capture cap in bytes. `None` uses the policy default; the
    /// policy maximum always applies.
    #[serde(default)]
    pub max_output_bytes: Option<usize>,
}

impl CommandSpec {
    /// An argv invocation. `argv[0]` is the program.
    #[must_use]
    pub fn argv<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self::new(Invocation::Argv {
            argv: argv.into_iter().map(Into::into).collect(),
        })
    }

    /// An explicit shell invocation. See [`Invocation::Shell`].
    #[must_use]
    pub fn shell(script: impl Into<String>) -> Self {
        Self::new(Invocation::Shell {
            script: script.into(),
        })
    }

    fn new(invocation: Invocation) -> Self {
        Self {
            invocation,
            cwd: None,
            env: BTreeMap::new(),
            stdin: None,
            timeout: None,
            max_output_bytes: None,
        }
    }

    /// Set the working directory.
    #[must_use]
    pub fn cwd(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }

    /// Add an environment variable.
    #[must_use]
    pub fn env(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(name.into(), value.into());
        self
    }

    /// Provide stdin bytes.
    #[must_use]
    pub fn stdin(mut self, data: impl Into<Vec<u8>>) -> Self {
        self.stdin = Some(data.into());
        self
    }

    /// Set the timeout.
    #[must_use]
    pub const fn timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Set the per-stream output cap.
    #[must_use]
    pub const fn max_output_bytes(mut self, max: usize) -> Self {
        self.max_output_bytes = Some(max);
        self
    }
}

// Debug never prints environment values or stdin content.
impl fmt::Debug for CommandSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CommandSpec")
            .field("invocation", &self.invocation)
            .field("cwd", &self.cwd)
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .field("stdin_bytes", &self.stdin.as_ref().map(Vec::len))
            .field("timeout", &self.timeout)
            .field("max_output_bytes", &self.max_output_bytes)
            .finish()
    }
}

/// Which output stream a chunk belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StreamKind {
    /// Standard output.
    Stdout,
    /// Standard error.
    Stderr,
}

/// A chunk of raw output streamed while a command runs. Unredacted: consumers
/// must redact before persisting or forwarding to untrusted sinks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputChunk {
    /// Source stream.
    pub stream: StreamKind,
    /// Raw bytes.
    pub data: Vec<u8>,
}

/// How a command ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Termination {
    /// The process exited on its own (see [`CommandOutput::exit_code`]).
    Exited,
    /// The timeout elapsed and the process tree was killed.
    TimedOut,
    /// The cancellation token fired and the process tree was killed.
    Cancelled,
}

/// Result of [`CommandExecutor::execute_command`](super::CommandExecutor::execute_command).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandOutput {
    /// How it ended.
    pub termination: Termination,
    /// Exit code when the process exited normally.
    pub exit_code: Option<i32>,
    /// Terminating signal number (Unix) when killed by a signal.
    pub signal: Option<i32>,
    /// Captured stdout (lossy UTF-8), bounded by the output cap.
    pub stdout: String,
    /// Captured stderr (lossy UTF-8), bounded by the output cap.
    pub stderr: String,
    /// Whether stdout exceeded the cap; excess bytes were discarded.
    pub stdout_truncated: bool,
    /// Whether stderr exceeded the cap; excess bytes were discarded.
    pub stderr_truncated: bool,
    /// Total stdout bytes produced (including discarded ones).
    pub stdout_total_bytes: u64,
    /// Total stderr bytes produced (including discarded ones).
    pub stderr_total_bytes: u64,
    /// Wall-clock duration.
    pub duration: Duration,
}

impl CommandOutput {
    /// Exited normally with status 0.
    #[must_use]
    pub fn success(&self) -> bool {
        self.termination == Termination::Exited && self.exit_code == Some(0)
    }

    /// Whether either stream was truncated.
    #[must_use]
    pub const fn truncated(&self) -> bool {
        self.stdout_truncated || self.stderr_truncated
    }
}
