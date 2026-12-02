//! Out-of-process workers (`[execution.workers] mode = "process"`, ADR 0018):
//! the daemon-side process supervisor and the private socket workers connect
//! to.
//!
//! # Ownership (CLAUDE.md §8.1)
//!
//! | Task | Owner | Stops when |
//! |---|---|---|
//! | accept loop (+ one handshake task per connection) | [`WorkerPool`] | `shutdown` |
//! | one supervision task per worker slot (spawn, wait, restart with backoff) | [`WorkerPool`] | `shutdown`: waits for the child within the deadline, then kills it |
//!
//! Each `craft-worker` child is spawned argv-only (no shell), with a minimal
//! environment, `kill_on_drop`, and a fresh per-spawn secret written to its
//! stdin (never argv or environment). When a child exits for any reason the
//! slot is **revoked** first (its secret stops working, its turns go to
//! recovery: `RemoteWorkerEndpoint::declare_dead`), then a new child with a
//! new secret is started after the backoff.
//!
//! # Security of the socket
//!
//! `<runtime_dir>/workers.sock`, mode 0600 inside the 0700 runtime directory.
//! Every accepted connection must come from the daemon's own uid
//! (`SO_PEERCRED`) and present the secret of a live slot within the handshake
//! deadline; anything else is refused and closed.

mod spawn;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use craft_config::{CraftConfig, WorkersConfig};
use craft_runtime::worker::remote::{
    ControlServices, EndpointConfig, EndpointRegistry, PeerConfig, Secret, WorkerBinding,
    WorkerSettings, accept,
};
use tokio::net::{UnixListener, UnixStream};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::error::DaemonError;

pub use spawn::{SpawnSpec, worker_environment};

/// File name of the worker socket inside the runtime directory.
pub const WORKER_SOCKET_NAME: &str = "workers.sock";
/// Longest time a connecting worker has to complete the handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);
/// Upper bound of the restart backoff.
const MAX_BACKOFF: Duration = Duration::from_secs(30);
/// A worker that ran this long resets the backoff.
const STABLE_RUN: Duration = Duration::from_secs(60);

/// Everything the pool is built from.
pub struct PoolParams {
    /// `[execution.workers]`.
    pub workers: WorkersConfig,
    /// The daemon's effective configuration (handed to every worker).
    pub config: CraftConfig,
    /// The runtime directory (socket goes here).
    pub runtime_dir: PathBuf,
    /// Where worker logs go.
    pub log_dir: PathBuf,
    /// The `craft-worker` executable.
    pub binary: PathBuf,
    /// What workers call.
    pub services: Arc<ControlServices>,
    /// Where workers become schedulable.
    pub registry: Arc<dyn EndpointRegistry>,
    /// Template of the per-worker settings (`name` is filled per slot).
    pub settings: WorkerSettings,
    /// Endpoint tunables.
    pub endpoint: EndpointConfig,
}

impl std::fmt::Debug for PoolParams {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PoolParams")
            .field("count", &self.workers.count)
            .field("binary", &self.binary)
            .finish_non_exhaustive()
    }
}

/// What a pool shutdown did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PoolShutdownReport {
    /// Worker processes that exited by themselves within the deadline.
    pub exited: usize,
    /// Worker processes killed at the deadline.
    pub killed: usize,
    /// Pool tasks that had to be aborted (must be `0`).
    pub leaked_tasks: usize,
}

struct Slot {
    binding: Arc<WorkerBinding>,
    pid: Option<u32>,
}

struct PoolInner {
    slots: Mutex<HashMap<String, Slot>>,
    params: PoolParams,
    socket_path: PathBuf,
    stop: CancellationToken,
    deadline: Mutex<Duration>,
    report: Mutex<PoolShutdownReport>,
    spawns: std::sync::atomic::AtomicU64,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

struct PoolTasks {
    accept: JoinHandle<()>,
    slots: JoinSet<()>,
}

/// The supervised worker processes. See the module documentation.
pub struct WorkerPool {
    inner: Arc<PoolInner>,
    tasks: Mutex<Option<PoolTasks>>,
}

impl std::fmt::Debug for WorkerPool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WorkerPool")
            .field("socket", &self.inner.socket_path)
            .field("slots", &lock(&self.inner.slots).len())
            .finish_non_exhaustive()
    }
}

impl Drop for WorkerPool {
    /// The abrupt path: abort the tasks; `kill_on_drop` takes the children.
    fn drop(&mut self) {
        self.inner.stop.cancel();
        if let Some(mut t) = lock(&self.tasks).take() {
            t.accept.abort();
            t.slots.abort_all();
        }
    }
}

impl WorkerPool {
    /// Bind the worker socket and start `count` worker processes.
    ///
    /// # Errors
    ///
    /// The socket cannot be bound or secured, or the worker binary is missing.
    pub fn start(params: PoolParams) -> Result<Self, DaemonError> {
        if !params.binary.is_file() {
            return Err(DaemonError::compose(
                "the worker pool",
                format!(
                    "worker executable {} does not exist (set execution.workers.binary)",
                    params.binary.display()
                ),
            ));
        }
        let socket_path = params.runtime_dir.join(WORKER_SOCKET_NAME);
        let listener = bind_private(&socket_path)?;
        let own_uid = socket_owner(&socket_path)?;
        let count = params.workers.count.max(1);
        let inner = Arc::new(PoolInner {
            slots: Mutex::new(HashMap::new()),
            params,
            socket_path,
            stop: CancellationToken::new(),
            deadline: Mutex::new(Duration::from_secs(10)),
            report: Mutex::new(PoolShutdownReport::default()),
            spawns: std::sync::atomic::AtomicU64::new(0),
        });
        let accept = tokio::spawn(accept_loop(Arc::clone(&inner), listener, own_uid));
        let mut slots = JoinSet::new();
        for index in 0..count {
            slots.spawn(slot_loop(Arc::clone(&inner), index));
        }
        tracing::info!(
            component = "worker_pool",
            workers = count,
            socket = %inner.socket_path.display(),
            "worker processes starting"
        );
        Ok(Self {
            inner,
            tasks: Mutex::new(Some(PoolTasks { accept, slots })),
        })
    }

    /// The worker socket.
    #[must_use]
    pub fn socket_path(&self) -> &Path {
        &self.inner.socket_path
    }

    /// Process ids of the worker processes currently running (diagnostics
    /// and tests).
    #[must_use]
    pub fn worker_pids(&self) -> Vec<u32> {
        let mut v: Vec<u32> = lock(&self.inner.slots)
            .values()
            .filter_map(|s| s.pid)
            .collect();
        v.sort_unstable();
        v
    }

    /// Stop the workers: no new connections, no restarts; each worker
    /// process gets until `deadline` to exit (the supervisor has already
    /// asked it to shut down), then it is killed. Bounded. Idempotent.
    pub async fn shutdown(&self, deadline: Duration) -> PoolShutdownReport {
        *lock(&self.inner.deadline) = deadline;
        self.inner.stop.cancel();
        let Some(mut tasks) = lock(&self.tasks).take() else {
            return lock(&self.inner.report).clone();
        };
        let mut leaked = 0;
        let limit = deadline + Duration::from_secs(2);
        let joined = tokio::time::timeout(limit, async {
            while tasks.slots.join_next().await.is_some() {}
        })
        .await;
        if joined.is_err() {
            leaked += tasks.slots.len();
            tasks.slots.abort_all();
            while tasks.slots.join_next().await.is_some() {}
        }
        let abort = tasks.accept.abort_handle();
        if tokio::time::timeout(Duration::from_secs(1), tasks.accept)
            .await
            .is_err()
        {
            abort.abort();
            leaked += 1;
        }
        let _ = std::fs::remove_file(&self.inner.socket_path);
        let mut report = lock(&self.inner.report).clone();
        report.leaked_tasks = leaked;
        tracing::info!(
            component = "worker_pool",
            exited = report.exited,
            killed = report.killed,
            leaked = report.leaked_tasks,
            "worker processes stopped"
        );
        report
    }
}

/// Bind `path` (replacing a stale socket: the caller holds the instance
/// lock) and restrict it to the owner.
fn bind_private(path: &Path) -> Result<UnixListener, DaemonError> {
    let io = |what: &str, e: std::io::Error| {
        DaemonError::compose(
            "the worker socket",
            format!("{what} {}: {e}", path.display()),
        )
    };
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(io("cannot remove", e)),
    }
    let listener = UnixListener::bind(path).map_err(|e| io("cannot bind", e))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
            .map_err(|e| io("cannot restrict", e))?;
    }
    Ok(listener)
}

#[cfg(unix)]
fn socket_owner(path: &Path) -> Result<u32, DaemonError> {
    use std::os::unix::fs::MetadataExt;
    std::fs::metadata(path)
        .map(|m| m.uid())
        .map_err(|e| DaemonError::compose("the worker socket", e))
}

#[cfg(not(unix))]
fn socket_owner(_path: &Path) -> Result<u32, DaemonError> {
    Ok(0)
}

async fn accept_loop(inner: Arc<PoolInner>, listener: UnixListener, own_uid: u32) {
    let mut handshakes: JoinSet<()> = JoinSet::new();
    loop {
        while handshakes.try_join_next().is_some() {}
        let accepted = tokio::select! {
            biased;
            () = inner.stop.cancelled() => break,
            a = listener.accept() => a,
        };
        let stream = match accepted {
            Ok((s, _)) => s,
            Err(e) => {
                tracing::warn!(component = "worker_pool", error = %e, "accept failed");
                tokio::select! {
                    () = inner.stop.cancelled() => break,
                    () = tokio::time::sleep(Duration::from_millis(100)) => continue,
                }
            }
        };
        if !same_user(&stream, own_uid) {
            tracing::warn!(
                component = "worker_pool",
                "refused a worker connection from another user"
            );
            continue;
        }
        // Bounded: a slot accepts one live connection, and each handshake
        // has a deadline.
        if handshakes.len() >= 64 {
            continue;
        }
        let inner = Arc::clone(&inner);
        handshakes.spawn(async move {
            let (reader, writer) = stream.into_split();
            let lookup = |slot: &str| lock(&inner.slots).get(slot).map(|s| Arc::clone(&s.binding));
            let settings = |b: &WorkerBinding| WorkerSettings {
                name: format!("process-{}", b.slot()),
                ..inner.params.settings.clone()
            };
            match accept(
                reader,
                writer,
                lookup,
                settings,
                PeerConfig {
                    call_timeout: inner.params.settings.call_timeout(),
                    ..PeerConfig::default()
                },
                HANDSHAKE_TIMEOUT,
            )
            .await
            {
                Ok((binding, _peer)) => tracing::debug!(
                    component = "worker_pool",
                    slot = %binding.slot(),
                    "worker connected"
                ),
                Err(e) => tracing::warn!(component = "worker_pool", error = %e, "worker connection refused"),
            }
        });
    }
    handshakes.abort_all();
    while handshakes.join_next().await.is_some() {}
}

fn same_user(stream: &UnixStream, own_uid: u32) -> bool {
    match stream.peer_cred() {
        Ok(cred) => cred.uid() == own_uid,
        Err(_) => false,
    }
}

/// Generate a per-spawn secret (256 bits from the OS).
fn new_secret() -> Result<Secret, DaemonError> {
    use std::io::Read;
    let mut bytes = [0u8; 32];
    std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut bytes))
        .map_err(|e| DaemonError::compose("a worker secret", e))?;
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    Ok(Secret::new(hex))
}

async fn slot_loop(inner: Arc<PoolInner>, index: u32) {
    let base = Duration::from_millis(inner.params.workers.restart_backoff_ms.max(10));
    let mut backoff = base;
    while !inner.stop.is_cancelled() {
        let started = Instant::now();
        let requested = run_one(&inner, index).await;
        if inner.stop.is_cancelled() {
            break;
        }
        if requested {
            // The supervisor stopped this worker (daemon shutdown under way):
            // an expected exit, not a crash. Wait for the pool to stop.
            inner.stop.cancelled().await;
            break;
        }
        if started.elapsed() >= STABLE_RUN {
            backoff = base;
        }
        tracing::warn!(
            component = "worker_pool",
            slot = index,
            backoff_ms = u64::try_from(backoff.as_millis()).unwrap_or(u64::MAX),
            "worker process exited; restarting after backoff"
        );
        tokio::select! {
            () = inner.stop.cancelled() => break,
            () = tokio::time::sleep(backoff) => {}
        }
        backoff = (backoff * 2).min(MAX_BACKOFF);
    }
}

/// Spawn one worker process for slot `index`, supervise it until it exits
/// (or the pool stops), then revoke its slot. Returns whether the exit was
/// requested by the control plane (shutdown) rather than a crash.
async fn run_one(inner: &Arc<PoolInner>, index: u32) -> bool {
    let secret = match new_secret() {
        Ok(s) => s,
        Err(e) => {
            tracing::error!(component = "worker_pool", error = %e, "cannot create a worker secret");
            return false;
        }
    };
    let n = inner
        .spawns
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let spec = SpawnSpec {
        binary: inner.params.binary.clone(),
        socket: inner.socket_path.clone(),
        log_file: inner.params.log_dir.join(format!("worker-{index}.log")),
        environment: worker_environment(&inner.params.config),
    };
    let slot = format!("w{index}.{n}");
    // Registered before the child exists, so its first connection finds it.
    let binding = WorkerBinding::new(
        slot.clone(),
        secret.clone(),
        Arc::clone(&inner.params.services),
        Arc::clone(&inner.params.registry),
        inner.params.endpoint.clone(),
    );
    lock(&inner.slots).insert(
        slot.clone(),
        Slot {
            binding: Arc::clone(&binding),
            pid: None,
        },
    );
    let mut child = match spec.spawn(&slot, &secret).await {
        Ok(c) => c,
        Err(e) => {
            tracing::error!(component = "worker_pool", slot = %slot, error = %e, "cannot start a worker process");
            lock(&inner.slots).remove(&slot);
            binding.revoke().await;
            return false;
        }
    };
    if let Some(s) = lock(&inner.slots).get_mut(&slot) {
        s.pid = child.id();
    }

    let reconnect = Duration::from_secs(inner.params.workers.reconnect_window_seconds.max(1))
        + Duration::from_secs(5);
    let mut disconnected_since: Option<Instant> = None;
    let mut ever_connected = false;
    let mut tick = tokio::time::interval(Duration::from_millis(500));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let exited_by_itself = loop {
        tokio::select! {
            status = child.wait() => {
                tracing::info!(component = "worker_pool", slot = %slot, status = ?status.ok(), "worker process exited");
                break true;
            }
            () = inner.stop.cancelled() => {
                let deadline = *lock(&inner.deadline);
                match tokio::time::timeout(deadline, child.wait()).await {
                    Ok(_) => break true,
                    Err(_) => {
                        tracing::warn!(component = "worker_pool", slot = %slot, "worker process did not exit within the deadline; killing it");
                        let _ = child.start_kill();
                        let _ = tokio::time::timeout(Duration::from_secs(1), child.wait()).await;
                        break false;
                    }
                }
            }
            _ = tick.tick() => {
                // Backstop: a live process that cannot (re)connect is killed
                // once its reconnect window is clearly over (also covers a
                // child that never completes its handshake).
                if binding.is_connected() {
                    ever_connected = true;
                    disconnected_since = None;
                } else {
                    let since = *disconnected_since.get_or_insert_with(Instant::now);
                    let limit = if ever_connected { reconnect } else { reconnect + Duration::from_secs(25) };
                    if since.elapsed() > limit {
                        tracing::warn!(component = "worker_pool", slot = %slot, "worker process unreachable; killing it");
                        let _ = child.start_kill();
                    }
                }
            }
        }
    };
    let requested = binding.endpoint().is_some_and(|e| e.is_stopping());
    {
        let mut report = lock(&inner.report);
        if inner.stop.is_cancelled() || requested {
            if exited_by_itself {
                report.exited += 1;
            } else {
                report.killed += 1;
            }
        }
    }
    lock(&inner.slots).remove(&slot);
    binding.revoke().await;
    requested
}
