//! Types for managed long-running processes.

use std::collections::BTreeMap;
use std::fmt;
use std::path::PathBuf;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncRead;

use super::Invocation;
use crate::error::Result;

/// A signal that can be delivered to a managed process (tree).
///
/// On Windows only [`Signal::Terminate`] and [`Signal::Kill`] are meaningful
/// and both are forceful (`taskkill /T /F`); others return `Unsupported`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Signal {
    /// `SIGINT`.
    Interrupt,
    /// `SIGTERM`: polite termination request.
    Terminate,
    /// `SIGKILL`: cannot be caught.
    Kill,
    /// `SIGHUP` (conventionally "reload").
    Hangup,
    /// `SIGUSR1`.
    User1,
    /// `SIGUSR2`.
    User2,
}

/// How a process ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProcessExit {
    /// Exit code, when it exited normally.
    pub code: Option<i32>,
    /// Terminating signal number, when killed by a signal.
    pub signal: Option<i32>,
}

/// A long-running process to start.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProcessSpec {
    /// What to run.
    pub invocation: Invocation,
    /// Working directory (policy-checked). `None` means the policy base dir.
    #[serde(default)]
    pub cwd: Option<PathBuf>,
    /// Extra environment, subject to the environment policy.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

impl ProcessSpec {
    /// An argv process.
    #[must_use]
    pub fn argv<I, S>(argv: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Self {
            invocation: Invocation::Argv {
                argv: argv.into_iter().map(Into::into).collect(),
            },
            cwd: None,
            env: BTreeMap::new(),
        }
    }

    /// An explicit shell process.
    #[must_use]
    pub fn shell(script: impl Into<String>) -> Self {
        Self {
            invocation: Invocation::Shell {
                script: script.into(),
            },
            cwd: None,
            env: BTreeMap::new(),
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
}

impl fmt::Debug for ProcessSpec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessSpec")
            .field("invocation", &self.invocation)
            .field("cwd", &self.cwd)
            .field("env_names", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Boxed async byte stream of a process output pipe.
pub type OutputReader = Box<dyn AsyncRead + Send + Unpin>;

/// The output pipes of a started process. Taken once by the supervisor.
#[derive(Default)]
pub struct ProcessOutput {
    /// Standard output.
    pub stdout: Option<OutputReader>,
    /// Standard error.
    pub stderr: Option<OutputReader>,
}

impl fmt::Debug for ProcessOutput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessOutput")
            .field("stdout", &self.stdout.is_some())
            .field("stderr", &self.stderr.is_some())
            .finish()
    }
}

/// Handle to one started process, owned by exactly one supervisor.
///
/// Dropping the handle does **not** kill the process; call
/// [`ProcessHandle::terminate`] for that, or [`ProcessHandle::detach`] to
/// state explicitly that supervision is being abandoned.
#[async_trait]
pub trait ProcessHandle: Send + fmt::Debug {
    /// OS process id (or backend-specific numeric id) when known.
    fn pid(&self) -> Option<u32>;

    /// Take the output pipes. Returns empty pipes on later calls.
    fn take_output(&mut self) -> ProcessOutput;

    /// Non-blocking status check: `None` while running.
    ///
    /// # Errors
    /// Backend failure.
    fn try_status(&mut self) -> Result<Option<ProcessExit>>;

    /// Wait for the process to exit. Cancel-safe.
    ///
    /// # Errors
    /// Backend failure.
    async fn wait(&mut self) -> Result<ProcessExit>;

    /// Deliver a signal to the process tree.
    ///
    /// # Errors
    /// `Unsupported` for signals the platform cannot deliver; I/O errors.
    async fn signal(&mut self, signal: Signal) -> Result<()>;

    /// Gracefully terminate the process tree: `SIGTERM`, wait up to `grace`,
    /// then `SIGKILL`; reaps the child and returns how it ended.
    ///
    /// # Errors
    /// Backend failure.
    async fn terminate(&mut self, grace: Duration) -> Result<ProcessExit>;

    /// Abandon supervision without killing. The process keeps running but its
    /// output pipes are closed (writers may receive `SIGPIPE`).
    fn detach(self: Box<Self>);
}

/// What the OS says about a pid recorded earlier.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessLiveness {
    /// A live process with this pid exists and its start time matches.
    Alive,
    /// No such process (or only a zombie).
    Gone,
    /// A process with this pid exists but started at a different time: the
    /// pid was reused by an unrelated process.
    PidReused,
    /// A process with the pid exists but identity could not be verified on
    /// this platform.
    AliveUnverified,
    /// The backend cannot tell.
    Unknown,
}

/// Information about a started process used for reconciliation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PidIdentity {
    /// OS pid.
    pub pid: u32,
    /// When the supervisor recorded the process as started.
    pub started_at: Option<DateTime<Utc>>,
}
