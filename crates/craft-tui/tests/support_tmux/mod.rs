//! Shared helpers for the tmux integration tests.
//!
//! Two kinds of test use this module:
//!
//! * **Fake executable** tests run `fake_tmux.sh`, a scripted stand-in that
//!   never contacts a tmux server.
//! * **Real tmux** tests each start their **own** tmux server on a unique
//!   socket (`-L craft-test-<random>`) inside a temporary `TMUX_TMPDIR`, with
//!   `-f /dev/null`. They never address the default server or any other
//!   socket: [`ScopedExec`] panics if the code under test tries. The server
//!   is killed by a drop guard, and every test ends with
//!   [`TestServer::finish`], which asserts that no server is left. A drop
//!   guard cannot run when the test process is aborted, so each server also
//!   has a watchdog process that removes it (and only it) once the test
//!   process is gone.

#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::missing_panics_doc
)]

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use craft_tui::tmux::{
    ClientConfig, ProcessTmuxExec, SocketSelector, TmuxClient, TmuxError, TmuxExec, TmuxInvocation,
    TmuxOutput,
};

/// The scripted fake tmux.
pub fn fake_tmux() -> PathBuf {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support_tmux/fake_tmux.sh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path)
            .expect("fake_tmux.sh exists")
            .permissions()
            .mode();
        assert!(
            mode & 0o111 != 0,
            "{} must be executable (git mode 100755)",
            path.display()
        );
    }
    path
}

/// The real tmux, if installed.
pub fn real_tmux() -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    std::env::split_paths(&path_var)
        .map(|dir| dir.join("tmux"))
        .find(|candidate| candidate.is_file())
}

/// How long a test waits for tmux to reach a state. Generous, because the
/// tests also have to pass on a heavily loaded machine.
pub const PATIENCE: Duration = Duration::from_secs(45);

static COUNTER: AtomicU32 = AtomicU32::new(0);

fn unique_suffix() -> String {
    use std::hash::{BuildHasher, Hasher};
    let random = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    format!(
        "{}-{}-{:08x}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed),
        random & 0xffff_ffff
    )
}

/// A [`TmuxExec`] that only lets commands through to one test socket (plus
/// `tmux -V`, which contacts no server) and records them.
#[derive(Debug, Clone)]
pub struct ScopedExec {
    inner: ProcessTmuxExec,
    socket: String,
    log: Arc<Mutex<Vec<Vec<String>>>>,
}

impl ScopedExec {
    /// Every argument vector that was executed.
    pub fn log(&self) -> Vec<Vec<String>> {
        self.log.lock().unwrap().clone()
    }

    /// Whether any executed command contains `needle` as an argument.
    pub fn ran(&self, needle: &str) -> bool {
        self.log()
            .iter()
            .any(|argv| argv.iter().any(|arg| arg == needle))
    }
}

impl TmuxExec for ScopedExec {
    async fn run(&self, invocation: TmuxInvocation) -> Result<TmuxOutput, TmuxError> {
        let version_only = invocation.args == ["-V"];
        let scoped =
            matches!(&invocation.socket, SocketSelector::Named(name) if *name == self.socket);
        assert!(
            scoped || version_only,
            "a test addressed a tmux server other than its own: {:?} {:?}",
            invocation.socket,
            invocation.args
        );
        if let Ok(argv) = invocation.argv() {
            self.log.lock().unwrap().push(argv);
        }
        self.inner.run(invocation).await
    }
}

/// One private tmux server for one test.
#[derive(Debug)]
pub struct TestServer {
    /// Holds `TMUX_TMPDIR`, the registry and scratch files.
    pub dir: tempfile::TempDir,
    /// The unique socket name.
    pub socket: String,
    /// The tmux executable.
    pub binary: PathBuf,
    /// The executor handed to the code under test.
    pub exec: ScopedExec,
    finished: bool,
    watchdog: Option<Child>,
}

/// Waits for the process given as `$1` to disappear, then stops the tmux
/// server on socket `$3` using the executable `$2`. The script is a
/// constant: the values are positional parameters, never part of its text.
const WATCHDOG: &str =
    "while kill -0 \"$1\" 2>/dev/null; do sleep 1; done; exec \"$2\" -L \"$3\" kill-server";

impl TestServer {
    /// Prepares a private server environment, or prints why the test is
    /// skipped and returns `None`. No server runs until a session is
    /// created.
    pub fn prepare(test: &str) -> Option<Self> {
        let Some(binary) = real_tmux() else {
            eprintln!("SKIPPED {test}: tmux is not installed");
            return None;
        };
        let dir = tempfile::Builder::new()
            .prefix("craft-tmux-")
            .tempdir()
            .unwrap();
        let socket = format!("craft-test-{}", unique_suffix());
        // Hermetic: the socket directory and the home directory are the
        // temporary directory, and panes start a plain `sh`, so no shell
        // start-up file of the developer runs.
        let scratch = dir.path().to_str().unwrap();
        let inner = ProcessTmuxExec::new()
            .set_env("TMUX_TMPDIR", scratch)
            .set_env("HOME", scratch)
            .set_env("SHELL", "/bin/sh");
        let exec = ScopedExec {
            inner,
            socket: socket.clone(),
            log: Arc::new(Mutex::new(Vec::new())),
        };
        // If this test process dies without running destructors (an abort,
        // a kill), the watchdog still removes this test's server. It is
        // given this test's socket and temporary directory and nothing else.
        let watchdog = Command::new("/bin/sh")
            .args(["-c", WATCHDOG, "craft-test-watchdog"])
            .arg(std::process::id().to_string())
            .arg(&binary)
            .arg(&socket)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("TMUX_TMPDIR", dir.path())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .ok();
        Some(Self {
            dir,
            socket,
            binary,
            exec,
            finished: false,
            watchdog,
        })
    }

    /// The socket selector of this server.
    pub fn selector(&self) -> SocketSelector {
        SocketSelector::Named(self.socket.clone())
    }

    /// A typed client for this server.
    pub fn client(&self) -> TmuxClient<ScopedExec> {
        let mut config = ClientConfig::new(self.binary.clone(), self.selector());
        config.config_file = Some(PathBuf::from("/dev/null"));
        config.timeout = Duration::from_secs(30);
        TmuxClient::new(Arc::new(self.exec.clone()), config)
    }

    /// Where a test keeps its registry.
    pub fn registry_path(&self) -> PathBuf {
        self.dir.path().join("state/tmux-registry.json")
    }

    /// A directory for panes to start in.
    pub fn work_dir(&self) -> PathBuf {
        let dir = self.dir.path().join("work");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Runs tmux directly, as the *user* would: these objects are not
    /// created through Craft. Always on this test's socket.
    pub fn user(&self, args: &[&str]) -> Output {
        Command::new(&self.binary)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("TMUX_TMPDIR", self.dir.path())
            .env("HOME", self.dir.path())
            .args(["-u", "-f", "/dev/null", "-L", &self.socket])
            .args(args)
            .output()
            .expect("tmux can be started")
    }

    /// Like [`TestServer::user`], returning trimmed standard output and
    /// panicking on failure.
    pub fn user_ok(&self, args: &[&str]) -> String {
        let output = self.user(args);
        assert!(
            output.status.success(),
            "tmux {args:?} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8_lossy(&output.stdout).trim().to_owned()
    }

    /// Whether this test's server is running.
    pub fn is_running(&self) -> bool {
        self.user(&["list-sessions"]).status.success()
    }

    /// Process id of this test's server, if it is running.
    pub fn server_pid(&self) -> Option<u32> {
        let output = self.user(&["display-message", "-p", "#{pid}"]);
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().parse().ok())
            .flatten()
    }

    fn wait_until_gone(&self, pid: Option<u32>) -> bool {
        let deadline = Instant::now() + PATIENCE;
        loop {
            let process_gone = pid.is_none_or(|pid| !Path::new(&format!("/proc/{pid}")).exists());
            if !self.is_running() && process_gone {
                return true;
            }
            if Instant::now() > deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Asserts that the server has exited **by itself** (its last session
    /// ended) and ends the test.
    pub fn finish_expecting_exit(mut self, pid: Option<u32>) {
        self.finished = true;
        assert!(
            self.wait_until_gone(pid),
            "the test server {} was expected to exit by itself",
            self.socket
        );
    }

    /// Kills this test's own server (if any) and asserts that nothing is
    /// left. Every real-tmux test ends with this or with
    /// [`TestServer::finish_expecting_exit`].
    pub fn finish(mut self) {
        self.finished = true;
        let pid = self.server_pid();
        let _ = self.user(&["kill-server"]);
        assert!(
            self.wait_until_gone(pid),
            "the test server {} is still running",
            self.socket
        );
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if !self.finished {
            // A failing test: still never leave a server behind.
            let _ = self.user(&["kill-server"]);
        }
        // The destructor ran, so the watchdog is not needed any more.
        if let Some(mut watchdog) = self.watchdog.take() {
            let _ = watchdog.kill();
            let _ = watchdog.wait();
        }
    }
}

/// Polls `check` until it returns `Some`, for at most [`PATIENCE`].
pub async fn eventually<T, F, Fut>(what: &str, mut check: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(value) = check().await {
            return value;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}
