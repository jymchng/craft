//! [`McpManager`]: the configured MCP servers, their connections and the
//! tools they contribute to the [`ToolRegistry`].
//!
//! # Lifecycle
//!
//! Each server has a **supervisor task** while it is started:
//!
//! ```text
//! start ──▶ Connecting ──(resolve credentials, spawn/connect, initialize,
//!              ▲          tools/list, register tools)──▶ Ready
//!              │                                          │ connection lost /
//!              │ backoff (bounded restarts)               │ protocol violation
//!              └──────────────── unregister tools ◀───────┘
//!                         restarts exhausted ──▶ Failed{reason}
//! stop / shutdown ──▶ close (stdin, SIGTERM, SIGKILL) ──▶ Disconnected
//! ```
//!
//! * Tools are registered only while the server is `Ready` and follow
//!   `notifications/tools/list_changed` (coalesced, bounded).
//! * **Failure isolation**: every server runs in its own task with its own
//!   connection; registry updates are short synchronous calls; no manager
//!   API waits on a server without a timeout. A crashing, hanging or
//!   misbehaving server never blocks another server, the registry or the
//!   daemon's shutdown.
//! * **Ownership**: all supervisor tasks live in the manager's `JoinSet`
//!   under one root `CancellationToken`; [`McpManager::shutdown`] cancels
//!   them, waits until its deadline, then aborts what is left and kills any
//!   stdio process group still alive.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{Duration, Instant};

use craft_config::{McpConfig, McpTransport};
use craft_observability::Redactor;
use craft_tools::{RegistryError, ToolRegistry};
use tokio::sync::watch;
use tokio::task::JoinSet;
use tokio_util::sync::CancellationToken;

use crate::bridge::{McpTool, Skipped};
use crate::client::{ClientOptions, McpClient, ServerNotice};
use crate::error::McpError;
use crate::limits::McpLimits;
use crate::log::LogRing;
use crate::naming::{assign_names, hashed_name};
use crate::protocol::{
    Implementation, McpPrompt, McpPromptResult, McpResource, McpResourceContents, McpToolInfo,
};
use crate::sanitize::one_line;
use crate::spec::{CredentialSource, ServerSpec};

/// A connection that stayed ready this long resets the restart budget.
const STABLE_AFTER: Duration = Duration::from_secs(60);
/// First reconnect delay; doubles per consecutive failure.
const BACKOFF_BASE: Duration = Duration::from_millis(500);
/// Largest reconnect delay.
const BACKOFF_MAX: Duration = Duration::from_secs(30);

/// Health of one server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpServerState {
    /// Not started (or stopped).
    Disconnected,
    /// Connecting, or waiting to reconnect.
    Connecting,
    /// Initialized; its tools are registered.
    Ready,
    /// Gave up after the restart budget was exhausted.
    Failed {
        /// Why (sanitized, secret-free).
        reason: String,
    },
    /// Disabled in configuration.
    Disabled,
}

impl fmt::Display for McpServerState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disconnected => f.write_str("disconnected"),
            Self::Connecting => f.write_str("connecting"),
            Self::Ready => f.write_str("ready"),
            Self::Failed { reason } => write!(f, "failed: {reason}"),
            Self::Disabled => f.write_str("disabled"),
        }
    }
}

/// A snapshot of one server.
#[derive(Debug, Clone, PartialEq)]
pub struct McpServerStatus {
    /// Name.
    pub name: String,
    /// Transport.
    pub transport: McpTransport,
    /// State.
    pub state: McpServerState,
    /// Registered tool names, ordered.
    pub tools: Vec<String>,
    /// Tools discovered but not offered, with the reason.
    pub skipped_tools: Vec<(String, String)>,
    /// Process id of a running stdio server.
    pub pid: Option<u32>,
    /// Reconnects so far (reset when a connection stays up).
    pub restarts: u32,
    /// The most recent connection error (kept after a successful reconnect).
    pub last_error: Option<String>,
    /// What the server said about itself (untrusted, sanitized).
    pub server_info: Option<Implementation>,
    /// Negotiated protocol revision.
    pub protocol_version: Option<String>,
}

/// A diagnostic finding about a server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpFinding {
    /// Server.
    pub server: String,
    /// Stable code: `mcp.unreachable`, `mcp.tool_skipped`.
    pub code: &'static str,
    /// Human-readable message (sanitized, secret-free).
    pub message: String,
}

/// What [`McpManager::shutdown`] did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpShutdownReport {
    /// Servers that were running.
    pub servers: usize,
    /// Every supervisor finished within the deadline.
    pub graceful: bool,
}

/// What the manager needs from its host.
#[derive(Debug, Clone)]
pub struct McpDeps {
    /// The registry MCP tools are added to.
    pub registry: Arc<ToolRegistry>,
    /// Redacts server logs; resolved credentials are registered with it.
    pub redactor: Arc<Redactor>,
    /// Resolves credential references.
    pub credentials: Arc<dyn CredentialSource>,
    /// Bounds.
    pub limits: McpLimits,
    /// Environment the stdio allow-list draws from (`None`: the daemon's).
    pub parent_env: Option<Vec<(String, String)>>,
}

#[derive(Debug, Default)]
struct SlotInfo {
    restarts: u32,
    last_error: Option<String>,
    server_info: Option<Implementation>,
    protocol_version: Option<String>,
    pid: Option<u32>,
    skipped: Vec<Skipped>,
}

#[derive(Debug)]
struct Run {
    token: CancellationToken,
    finished: CancellationToken,
    task: tokio::task::AbortHandle,
    stopping: bool,
}

/// One configured server: its spec, state, connection and tools.
#[derive(Debug)]
pub(crate) struct ServerSlot {
    pub(crate) spec: ServerSpec,
    pub(crate) limits: McpLimits,
    state: watch::Sender<McpServerState>,
    client: RwLock<Option<Arc<McpClient>>>,
    /// The latest connection, also while it is being closed (kill fallback).
    connection: Mutex<std::sync::Weak<McpClient>>,
    /// Registered name -> (name on the server, fingerprint).
    tools: Mutex<BTreeMap<String, (String, u64)>>,
    logs: Arc<LogRing>,
    info: Mutex<SlotInfo>,
    run: Mutex<Option<Run>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ServerSlot {
    pub(crate) fn client(&self) -> Option<Arc<McpClient>> {
        self.client
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn connection(&self) -> Option<Arc<McpClient>> {
        lock(&self.connection).upgrade()
    }

    fn set_client(&self, client: Option<Arc<McpClient>>) {
        if let Some(c) = &client {
            *lock(&self.connection) = Arc::downgrade(c);
        }
        *self.client.write().unwrap_or_else(PoisonError::into_inner) = client;
    }

    fn take_client(&self) -> Option<Arc<McpClient>> {
        self.client
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    pub(crate) fn state(&self) -> McpServerState {
        self.state.borrow().clone()
    }

    fn set_state(&self, state: McpServerState) {
        self.state.send_replace(state);
    }

    pub(crate) fn unavailable(&self) -> McpError {
        McpError::Unavailable {
            server: self.spec.name().to_owned(),
            state: self.state().to_string(),
        }
    }

    fn unregister_all(&self, registry: &ToolRegistry) {
        let names: Vec<String> = std::mem::take(&mut *lock(&self.tools))
            .into_keys()
            .collect();
        for name in names {
            registry.unregister(&name);
        }
    }
}

/// What supervisor tasks share. Kept apart from [`Inner`] so the tasks do
/// not keep the manager (which owns them) alive: dropping the last
/// [`McpManager`] drops the `JoinSet`, which aborts every task.
#[derive(Debug)]
struct Ctx {
    deps: McpDeps,
    /// Grace for closing connections, lowered during shutdown.
    close_grace_ms: AtomicU64,
}

impl Ctx {
    fn close_grace(&self) -> Duration {
        Duration::from_millis(self.close_grace_ms.load(Ordering::Relaxed))
    }
}

struct Inner {
    slots: BTreeMap<String, Arc<ServerSlot>>,
    ctx: Arc<Ctx>,
    root: CancellationToken,
    tasks: Mutex<JoinSet<()>>,
    shutting_down: AtomicBool,
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.root.cancel();
        // The JoinSet aborts the supervisors; their connections are dropped,
        // which kills stdio process groups. Tools are removed from the
        // registry here because the registry may outlive the manager.
        for slot in self.slots.values() {
            if let Some(c) = slot.take_client() {
                c.kill();
            }
            slot.unregister_all(&self.ctx.deps.registry);
        }
    }
}

impl fmt::Debug for Inner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("McpManager")
            .field("servers", &self.slots.keys().collect::<Vec<_>>())
            .field("shutting_down", &self.shutting_down.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

/// The MCP connection manager. Cheap to clone.
#[derive(Debug, Clone)]
pub struct McpManager {
    inner: Arc<Inner>,
}

impl McpManager {
    /// A manager over the configured servers. Nothing is started.
    ///
    /// # Errors
    ///
    /// [`McpError::Config`] when a server's configuration is unusable.
    pub fn from_config(config: &McpConfig, deps: McpDeps) -> Result<Self, McpError> {
        let specs = config
            .servers
            .iter()
            .map(ServerSpec::from_config)
            .collect::<Result<Vec<_>, _>>()?;
        Self::new(specs, deps)
    }

    /// A manager over `specs`. Nothing is started.
    ///
    /// # Errors
    ///
    /// [`McpError::Config`] for duplicate server names.
    pub fn new(specs: Vec<ServerSpec>, deps: McpDeps) -> Result<Self, McpError> {
        let mut slots = BTreeMap::new();
        for spec in specs {
            let name = spec.name().to_owned();
            let initial = if spec.config.enabled {
                McpServerState::Disconnected
            } else {
                McpServerState::Disabled
            };
            let slot = Arc::new(ServerSlot {
                limits: deps.limits.clone(),
                state: watch::Sender::new(initial),
                client: RwLock::new(None),
                connection: Mutex::new(std::sync::Weak::new()),
                tools: Mutex::new(BTreeMap::new()),
                logs: Arc::new(LogRing::new(
                    deps.limits.log_ring_lines,
                    deps.limits.log_line_bytes,
                    Arc::clone(&deps.redactor),
                )),
                info: Mutex::new(SlotInfo::default()),
                run: Mutex::new(None),
                spec,
            });
            if slots.insert(name.clone(), slot).is_some() {
                return Err(McpError::Config(format!(
                    "duplicate MCP server name `{name}`"
                )));
            }
        }
        let grace = u64::try_from(deps.limits.close_grace.as_millis()).unwrap_or(u64::MAX);
        Ok(Self {
            inner: Arc::new(Inner {
                slots,
                ctx: Arc::new(Ctx {
                    deps,
                    close_grace_ms: AtomicU64::new(grace),
                }),
                root: CancellationToken::new(),
                tasks: Mutex::new(JoinSet::new()),
                shutting_down: AtomicBool::new(false),
            }),
        })
    }

    /// Configured server names, ordered.
    #[must_use]
    pub fn servers(&self) -> Vec<String> {
        self.inner.slots.keys().cloned().collect()
    }

    fn slot(&self, name: &str) -> Result<&Arc<ServerSlot>, McpError> {
        self.inner
            .slots
            .get(name)
            .ok_or_else(|| McpError::UnknownServer(one_line(name, 64)))
    }

    /// Start every enabled server configured with `connect = "eager"`.
    /// Returns immediately; connections are made in the background.
    pub fn start_eager(&self) {
        for (name, slot) in &self.inner.slots {
            if slot.spec.eager()
                && let Err(e) = self.start(name)
            {
                tracing::warn!(server = %name, error = %e, "MCP server not started");
            }
        }
    }

    /// Start a server (idempotent while it runs). Returns immediately.
    ///
    /// # Errors
    ///
    /// Unknown or disabled server; the manager is shutting down.
    pub fn start(&self, name: &str) -> Result<(), McpError> {
        let slot = Arc::clone(self.slot(name)?);
        if !slot.spec.config.enabled {
            return Err(McpError::Disabled(name.to_owned()));
        }
        // Lock order: tasks, then run. The shutdown flag is checked under the
        // tasks lock, which `shutdown` takes after setting it, so no
        // supervisor can be spawned into a set that shutdown never joins.
        let mut tasks = lock(&self.inner.tasks);
        if self.inner.shutting_down.load(Ordering::SeqCst) {
            return Err(McpError::ShuttingDown);
        }
        let mut run = lock(&slot.run);
        if let Some(r) = run.as_ref()
            && !r.finished.is_cancelled()
        {
            // One supervisor per server, ever: a stopping one must finish
            // before a new one may start.
            return if r.stopping {
                Err(McpError::Unavailable {
                    server: name.to_owned(),
                    state: "stopping".to_owned(),
                })
            } else {
                Ok(())
            };
        }
        let token = self.inner.root.child_token();
        let finished = CancellationToken::new();
        lock(&slot.info).restarts = 0;
        slot.set_state(McpServerState::Connecting);
        while tasks.try_join_next().is_some() {}
        let task = {
            let ctx = Arc::clone(&self.inner.ctx);
            let slot = Arc::clone(&slot);
            let token = token.clone();
            let finished = finished.clone();
            tasks.spawn(async move {
                let _finished = finished.drop_guard();
                supervise(ctx, slot, token).await;
            })
        };
        *run = Some(Run {
            token,
            finished,
            task,
            stopping: false,
        });
        Ok(())
    }

    /// Stop a server: close its connection, unregister its tools. Bounded by
    /// the close grace (twice, plus slack).
    ///
    /// # Errors
    ///
    /// Unknown server.
    pub async fn stop(&self, name: &str) -> Result<(), McpError> {
        let slot = self.slot(name)?;
        // The run stays in the slot (marked stopping) until its supervisor
        // has finished, so no second supervisor can start meanwhile.
        let handles = lock(&slot.run).as_mut().map(|r| {
            r.stopping = true;
            (r.token.clone(), r.finished.clone(), r.task.clone())
        });
        if let Some((token, finished, task)) = handles {
            token.cancel();
            let bound = self.close_grace() * 2 + Duration::from_secs(3);
            if tokio::time::timeout(bound, finished.cancelled())
                .await
                .is_err()
            {
                tracing::warn!(server = %name, "MCP server did not stop in time; killing it");
                // Kill through the connection even if the supervisor already
                // detached it from the slot, then abort the supervisor.
                if let Some(c) = slot.connection() {
                    c.kill();
                }
                task.abort();
                let _ = tokio::time::timeout(Duration::from_secs(2), finished.cancelled()).await;
            }
            slot.unregister_all(&self.inner.ctx.deps.registry);
            let mut run = lock(&slot.run);
            if run.as_ref().is_some_and(|r| r.finished.is_cancelled()) {
                *run = None;
            }
        }
        if slot.spec.config.enabled {
            slot.set_state(McpServerState::Disconnected);
        }
        Ok(())
    }

    /// Stop, then start again with a fresh restart budget.
    ///
    /// # Errors
    ///
    /// See [`McpManager::stop`] and [`McpManager::start`].
    pub async fn restart(&self, name: &str) -> Result<(), McpError> {
        self.stop(name).await?;
        self.start(name)
    }

    fn close_grace(&self) -> Duration {
        self.inner.ctx.close_grace()
    }

    /// State of one server.
    ///
    /// # Errors
    ///
    /// Unknown server.
    pub fn state(&self, name: &str) -> Result<McpServerState, McpError> {
        Ok(self.slot(name)?.state())
    }

    /// Wait until the server is `Ready`, `Failed` or `Disabled`, at most
    /// `timeout`. Returns the state reached.
    ///
    /// # Errors
    ///
    /// Unknown server.
    pub async fn wait_settled(
        &self,
        name: &str,
        timeout: Duration,
    ) -> Result<McpServerState, McpError> {
        let slot = self.slot(name)?;
        let mut rx = slot.state.subscribe();
        let settled = |s: &McpServerState| {
            matches!(
                s,
                McpServerState::Ready | McpServerState::Failed { .. } | McpServerState::Disabled
            )
        };
        let _ = tokio::time::timeout(timeout, rx.wait_for(settled)).await;
        Ok(slot.state())
    }

    /// Snapshot of every server.
    #[must_use]
    pub fn status(&self) -> Vec<McpServerStatus> {
        self.inner
            .slots
            .values()
            .map(|slot| {
                let info = lock(&slot.info);
                McpServerStatus {
                    name: slot.spec.name().to_owned(),
                    transport: slot.spec.config.transport,
                    state: slot.state(),
                    tools: lock(&slot.tools).keys().cloned().collect(),
                    skipped_tools: info
                        .skipped
                        .iter()
                        .map(|s| (s.tool.clone(), s.reason.clone()))
                        .collect(),
                    pid: slot.client().and_then(|c| c.pid()).or(info.pid),
                    restarts: info.restarts,
                    last_error: info.last_error.clone(),
                    server_info: info.server_info.clone(),
                    protocol_version: info.protocol_version.clone(),
                }
            })
            .collect()
    }

    /// Diagnostic findings: unreachable servers and skipped tools.
    #[must_use]
    pub fn diagnostics(&self) -> Vec<McpFinding> {
        let mut out = Vec::new();
        for slot in self.inner.slots.values() {
            let name = slot.spec.name().to_owned();
            if let McpServerState::Failed { reason } = slot.state() {
                out.push(McpFinding {
                    server: name.clone(),
                    code: "mcp.unreachable",
                    message: format!("unreachable MCP server `{name}`: {reason}"),
                });
            }
            for s in &lock(&slot.info).skipped {
                out.push(McpFinding {
                    server: name.clone(),
                    code: "mcp.tool_skipped",
                    message: format!(
                        "MCP tool `{}` of server `{name}` is not offered: {}",
                        s.tool, s.reason
                    ),
                });
            }
        }
        out
    }

    /// Recent log lines of a server (stderr, log notifications), redacted.
    ///
    /// # Errors
    ///
    /// Unknown server.
    pub fn logs(&self, name: &str) -> Result<Vec<String>, McpError> {
        Ok(self.slot(name)?.logs.snapshot())
    }

    /// The connected client, starting a lazy server and waiting up to its
    /// startup timeout.
    async fn ready_client(&self, name: &str) -> Result<Arc<McpClient>, McpError> {
        let slot = Arc::clone(self.slot(name)?);
        if let Some(c) = slot.client().filter(|c| !c.is_closed()) {
            return Ok(c);
        }
        if lock(&slot.run).is_none() {
            self.start(name)?;
        }
        self.wait_settled(name, slot.spec.startup_timeout()).await?;
        slot.client()
            .filter(|c| !c.is_closed())
            .ok_or_else(|| slot.unavailable())
    }

    /// The server's resources. Not injected into any model context.
    ///
    /// # Errors
    ///
    /// Unknown/unavailable server, no resources capability, request failures.
    pub async fn resources(&self, server: &str) -> Result<Vec<McpResource>, McpError> {
        self.ready_client(server).await?.list_resources().await
    }

    /// Read one resource.
    ///
    /// # Errors
    ///
    /// See [`McpManager::resources`].
    pub async fn read_resource(
        &self,
        server: &str,
        uri: &str,
    ) -> Result<Vec<McpResourceContents>, McpError> {
        self.ready_client(server).await?.read_resource(uri).await
    }

    /// The server's prompts. Not injected into any model context.
    ///
    /// # Errors
    ///
    /// Unknown/unavailable server, no prompts capability, request failures.
    pub async fn prompts(&self, server: &str) -> Result<Vec<McpPrompt>, McpError> {
        self.ready_client(server).await?.list_prompts().await
    }

    /// Render one prompt.
    ///
    /// # Errors
    ///
    /// See [`McpManager::prompts`].
    pub async fn get_prompt(
        &self,
        server: &str,
        prompt: &str,
        arguments: &BTreeMap<String, String>,
    ) -> Result<McpPromptResult, McpError> {
        self.ready_client(server)
            .await?
            .get_prompt(prompt, arguments)
            .await
    }

    /// Stop every server within `deadline`: supervisors close their
    /// connections gracefully; whatever is still running at the deadline is
    /// aborted and its process group killed. Idempotent.
    pub async fn shutdown(&self, deadline: Duration) -> McpShutdownReport {
        let inner = &self.inner;
        inner.shutting_down.store(true, Ordering::SeqCst);
        let grace = (deadline / 3).min(inner.ctx.deps.limits.close_grace);
        inner.ctx.close_grace_ms.store(
            u64::try_from(grace.as_millis()).unwrap_or(u64::MAX),
            Ordering::Relaxed,
        );
        let mut tasks = std::mem::take(&mut *lock(&inner.tasks));
        let servers = tasks.len();
        inner.root.cancel();
        let graceful = tokio::time::timeout(deadline, async {
            while tasks.join_next().await.is_some() {}
        })
        .await
        .is_ok();
        if !graceful {
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}
        }
        for slot in inner.slots.values() {
            if let Some(c) = slot.take_client().or_else(|| slot.connection()) {
                c.kill();
            }
            slot.unregister_all(&inner.ctx.deps.registry);
            if slot.spec.config.enabled {
                slot.set_state(McpServerState::Disconnected);
            }
        }
        McpShutdownReport { servers, graceful }
    }
}

// ---- supervisor ---------------------------------------------------------------

async fn supervise(inner: Arc<Ctx>, slot: Arc<ServerSlot>, token: CancellationToken) {
    let name = slot.spec.name().to_owned();
    let mut failures = 0u32;
    loop {
        if token.is_cancelled() {
            break;
        }
        slot.set_state(McpServerState::Connecting);
        let attempt = tokio::select! {
            () = token.cancelled() => break,
            r = connect(&inner, &slot) => r,
        };
        let reason = match attempt {
            Ok((client, tools)) => {
                let client = Arc::new(client);
                // Publish the connection before the tools that use it.
                slot.set_client(Some(Arc::clone(&client)));
                sync_tools(&inner, &slot, &tools);
                let ready_at = Instant::now();
                let reason = serve(&inner, &slot, &client, &token).await;
                slot.unregister_all(&inner.deps.registry);
                slot.set_client(None);
                client.close(inner.close_grace()).await;
                if ready_at.elapsed() >= STABLE_AFTER {
                    failures = 0;
                }
                reason
            }
            Err(e) => e.to_string(),
        };
        if token.is_cancelled() {
            break;
        }
        failures += 1;
        let reason = one_line(&reason, 512);
        let last_log = slot.logs.last();
        tracing::warn!(server = %name, reason = %reason, last_log = ?last_log, "MCP server connection failed");
        {
            let mut info = lock(&slot.info);
            info.last_error = Some(reason.clone());
            info.pid = None;
        }
        if failures > slot.spec.config.max_restarts {
            tracing::error!(server = %name, reason = %reason, "unreachable MCP server; giving up");
            slot.set_state(McpServerState::Failed { reason });
            return;
        }
        lock(&slot.info).restarts += 1;
        let backoff = BACKOFF_BASE
            .saturating_mul(2u32.saturating_pow(failures.saturating_sub(1)))
            .min(BACKOFF_MAX);
        slot.set_state(McpServerState::Connecting);
        tokio::select! {
            () = token.cancelled() => break,
            () = tokio::time::sleep(backoff) => {}
        }
    }
    slot.unregister_all(&inner.deps.registry);
    if let Some(c) = slot.take_client() {
        c.close(inner.close_grace()).await;
    }
    if slot.spec.config.enabled {
        slot.set_state(McpServerState::Disconnected);
    }
}

/// Resolve credentials, connect, handshake and list the tools.
async fn connect(
    inner: &Ctx,
    slot: &Arc<ServerSlot>,
) -> Result<(McpClient, Vec<McpToolInfo>), McpError> {
    let spec = &slot.spec;
    let parent_env = inner
        .deps
        .parent_env
        .clone()
        .unwrap_or_else(|| std::env::vars().collect());
    let transport = spec
        .resolve(
            inner.deps.credentials.as_ref(),
            &inner.deps.redactor,
            parent_env,
        )
        .await?;
    let started = Instant::now();
    let client = McpClient::connect(
        &transport,
        ClientOptions {
            server: spec.name().to_owned(),
            limits: inner.deps.limits.clone(),
            request_timeout: spec.request_timeout(),
            logs: Arc::clone(&slot.logs),
        },
        spec.startup_timeout(),
    )
    .await?;
    let remaining = spec.startup_timeout().saturating_sub(started.elapsed());
    let tools = match tokio::time::timeout(remaining, client.list_tools()).await {
        Ok(Ok(tools)) => tools,
        Ok(Err(e)) => {
            client.close(inner.deps.limits.close_grace).await;
            return Err(e);
        }
        Err(_) => {
            client.close(inner.deps.limits.close_grace).await;
            return Err(McpError::Timeout(spec.startup_timeout()));
        }
    };
    {
        let mut info = lock(&slot.info);
        let init = client.server_info();
        info.server_info = Some(Implementation {
            name: one_line(&init.server_info.name, 128),
            version: one_line(&init.server_info.version, 64),
            title: init.server_info.title.as_deref().map(|t| one_line(t, 128)),
        });
        info.protocol_version = Some(client.protocol_version().to_owned());
        info.pid = client.pid();
    }
    Ok((client, tools))
}

/// Serve a ready connection until it closes or the run is cancelled.
async fn serve(
    inner: &Ctx,
    slot: &Arc<ServerSlot>,
    client: &Arc<McpClient>,
    token: &CancellationToken,
) -> String {
    slot.set_state(McpServerState::Ready);
    tracing::info!(server = %slot.spec.name(), tools = lock(&slot.tools).len(), "MCP server ready");
    let mut notices = client.take_notices();
    loop {
        let notice = tokio::select! {
            () = token.cancelled() => return "stopped".to_owned(),
            reason = client.closed() => return reason,
            n = async {
                match notices.as_mut() {
                    Some(rx) => rx.recv().await,
                    None => std::future::pending().await,
                }
            } => n,
        };
        match notice {
            None => notices = None,
            Some(ServerNotice::ToolsChanged) => {
                // Coalesce a burst into one re-list.
                tokio::select! {
                    () = token.cancelled() => return "stopped".to_owned(),
                    () = tokio::time::sleep(slot.limits.list_changed_debounce) => {}
                }
                if let Some(rx) = notices.as_mut() {
                    while rx.try_recv().is_ok() {}
                }
                match client.list_tools().await {
                    Ok(tools) => sync_tools(inner, slot, &tools),
                    Err(e) => {
                        tracing::warn!(server = %slot.spec.name(), error = %e, "MCP tool re-list failed");
                    }
                }
            }
            Some(_) => {}
        }
    }
}

/// Reconcile the registry with the server's current tool list.
fn sync_tools(inner: &Ctx, slot: &Arc<ServerSlot>, tools: &[McpToolInfo]) {
    let registry = &inner.deps.registry;
    let server = slot.spec.name();
    let mut skipped = Vec::new();
    let offered: Vec<&McpToolInfo> = tools
        .iter()
        .filter(|t| {
            let ok = slot.spec.offers(&t.name);
            if !ok {
                tracing::debug!(server, tool = %one_line(&t.name, 128), "MCP tool filtered by configuration");
            }
            ok
        })
        .collect();
    let mut unique: BTreeMap<&str, &McpToolInfo> = BTreeMap::new();
    for t in offered {
        unique.entry(t.name.as_str()).or_insert(t);
    }
    let originals: Vec<&str> = unique.keys().copied().collect();
    let names = assign_names(server, &originals);
    let mut desired: BTreeMap<String, McpTool> = BTreeMap::new();
    for (original, name) in names {
        let Some(info) = unique.get(original.as_str()) else {
            continue;
        };
        match McpTool::new(slot, &name, info) {
            Ok(tool) => {
                desired.insert(name, tool);
            }
            Err(s) => skipped.push(s),
        }
    }
    let mut current = lock(&slot.tools);
    // Remove what disappeared or changed (matched by the server's name, so a
    // tool registered under its collision-safe fallback name stays put).
    let stale: Vec<String> = current
        .iter()
        .filter(|(_, (remote, fp))| {
            desired
                .values()
                .find(|t| t.remote_name() == remote.as_str())
                .is_none_or(|t| t.fingerprint() != *fp)
        })
        .map(|(n, _)| n.clone())
        .collect();
    for name in stale {
        registry.unregister(&name);
        current.remove(&name);
    }
    for (name, tool) in desired {
        let remote = tool.remote_name().to_owned();
        if current.values().any(|(r, _)| *r == remote) {
            continue;
        }
        let fp = tool.fingerprint();
        let info = unique.get(remote.as_str()).copied();
        match registry.register(Arc::new(tool)) {
            Ok(()) => {
                current.insert(name, (remote, fp));
            }
            Err(RegistryError::Duplicate(_)) => {
                // Another server or a built-in owns the name: fall back to the
                // hashed, collision-safe name.
                let alt = hashed_name(server, &remote);
                let registered = info
                    .and_then(|i| McpTool::new(slot, &alt, i).ok())
                    .map(|t| registry.register(Arc::new(t)));
                match registered {
                    Some(Ok(())) => {
                        current.insert(alt, (remote, fp));
                    }
                    Some(Err(e)) => skipped.push(Skipped {
                        tool: one_line(&remote, 128),
                        reason: e.to_string(),
                    }),
                    None => skipped.push(Skipped {
                        tool: one_line(&remote, 128),
                        reason: "its name collides with another tool".to_owned(),
                    }),
                }
            }
            Err(e) => skipped.push(Skipped {
                tool: one_line(&remote, 128),
                reason: one_line(&e.to_string(), 256),
            }),
        }
    }
    let count = current.len();
    drop(current);
    if !skipped.is_empty() {
        for s in &skipped {
            tracing::warn!(server, tool = %s.tool, reason = %s.reason, "MCP tool not offered");
        }
    }
    if tools.len() >= slot.limits.max_tools {
        skipped.push(Skipped {
            tool: "*".to_owned(),
            reason: format!(
                "the server lists at least {} tools; the rest are ignored",
                slot.limits.max_tools
            ),
        });
    }
    lock(&slot.info).skipped = skipped;
    tracing::debug!(server, tools = count, "MCP tools synchronised");
}
