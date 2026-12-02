//! Server assembly and lifecycle.
//!
//! ```ignore
//! let server = Server::builder()
//!     .services(services)
//!     .config(ServerConfig::loopback_ephemeral())
//!     .token_store(Arc::new(MemoryTokenStore::new()))
//!     .build()?;
//! let handle = server.serve().await?;
//! println!("listening on {}", handle.local_addr().unwrap());
//! // ... later
//! handle.shutdown(Duration::from_secs(5)).await;
//! ```
//!
//! # Shutdown
//!
//! [`ServerHandle::shutdown`] is bounded by its deadline and idempotent:
//!
//! 1. stop accepting connections and mark the server draining (new requests
//!    are refused with `unavailable` / `serverShuttingDown`);
//! 2. tell every connection with a `system.notice` (`kind = "shutting_down"`);
//! 3. wait for in-flight requests to finish;
//! 4. stop the outbox relay and the approval sweeper (the relay drains
//!    committed events to subscribers first);
//! 5. close every connection (WebSocket close code 1001), await supervisors and
//!    abort what still runs after the deadline;
//! 6. remove the unix socket file.
//!
//! Nothing here stops sessions, turns or runtimes: they belong to the control
//! plane and keep running; clients reconnect and resume from the durable log.

use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_application::services::{
    RelayHandle, Services, ShutdownReport as RelayReport, SweeperHandle,
};
use craft_observability::metrics::MetricsRegistry;
use craft_protocol::jsonrpc::Notification;
use serde_json::json;
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::auth::{AuthAudit, MemoryTokenStore, TokenStore};
use crate::config::ServerConfig;
use crate::connection::{ClientRegistry, CloseReason, ConnectionTable};
use crate::dispatch::Dispatcher;
use crate::error::ServerError;
use crate::metrics::ServerMetrics;
use crate::ports::{ProcessControl, UnavailableProcessControl};
use crate::state::{Lifecycle, ServerInfo, ServerShared};
use crate::transport::TransportEnv;

/// Builder of a [`Server`].
#[derive(Default)]
pub struct ServerBuilder {
    services: Option<Services>,
    config: Option<ServerConfig>,
    tokens: Option<Arc<dyn TokenStore>>,
    process: Option<Arc<dyn ProcessControl>>,
    rewind: Option<Arc<craft_application::services::RewindService>>,
    metrics: Option<MetricsRegistry>,
    relay: Option<RelayHandle>,
    sweeper: Option<SweeperHandle>,
}

impl std::fmt::Debug for ServerBuilder {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerBuilder").finish_non_exhaustive()
    }
}

impl ServerBuilder {
    /// The application services the server fronts (required).
    #[must_use]
    pub fn services(mut self, services: Services) -> Self {
        self.services = Some(services);
        self
    }

    /// The configuration (defaults to [`ServerConfig::default`]).
    #[must_use]
    pub fn config(mut self, config: ServerConfig) -> Self {
        self.config = Some(config);
        self
    }

    /// The API token store (defaults to an in-memory store: tokens do not
    /// survive a restart).
    #[must_use]
    pub fn token_store(mut self, store: Arc<dyn TokenStore>) -> Self {
        self.tokens = Some(store);
        self
    }

    /// The process-control backend (defaults to "unavailable").
    #[must_use]
    pub fn process_control(mut self, process: Arc<dyn ProcessControl>) -> Self {
        self.process = Some(process);
        self
    }

    /// The checkpoint-and-rewind service behind `session.rewind`,
    /// `session.checkpoints.list` and `files.changed` (ADR 0018). Without it
    /// those methods answer `unsupported_capability`.
    #[must_use]
    pub fn rewind_service(
        mut self,
        rewind: Arc<craft_application::services::RewindService>,
    ) -> Self {
        self.rewind = Some(rewind);
        self
    }

    /// The metrics registry rendered by `GET /metrics` (defaults to a fresh
    /// registry with the observability catalog).
    #[must_use]
    pub fn metrics_registry(mut self, registry: MetricsRegistry) -> Self {
        self.metrics = Some(registry);
        self
    }

    /// Hands the outbox relay to the server so shutdown stops it in order.
    #[must_use]
    pub fn relay(mut self, relay: RelayHandle) -> Self {
        self.relay = Some(relay);
        self
    }

    /// Hands the approval sweeper to the server so shutdown stops it.
    #[must_use]
    pub fn approval_sweeper(mut self, sweeper: SweeperHandle) -> Self {
        self.sweeper = Some(sweeper);
        self
    }

    /// Validates the configuration and builds the server.
    ///
    /// # Errors
    ///
    /// [`ServerError::MissingParameter`] without services, or the error of
    /// [`ServerConfig::validate`] (including the refusal to bind a
    /// non-loopback address without authentication).
    pub fn build(self) -> Result<Server, ServerError> {
        let services = self
            .services
            .ok_or(ServerError::MissingParameter("services"))?;
        let config = self.config.unwrap_or_default();
        config.validate()?;
        let metrics =
            ServerMetrics::new(self.metrics.unwrap_or_else(MetricsRegistry::with_catalog));
        let started_at = services.ctx.now();
        let shared = Arc::new(ServerShared {
            services,
            audit: AuthAudit::new(config.limits.auth_audit_per_minute),
            connections: ConnectionTable::new(config.limits.max_connections),
            info: ServerInfo {
                name: config.server_name.clone(),
                version: env!("CARGO_PKG_VERSION"),
                instance_id: uuid::Uuid::new_v4().simple().to_string(),
                started_at,
            },
            config: Arc::new(config),
            tokens: self
                .tokens
                .unwrap_or_else(|| Arc::new(MemoryTokenStore::new())),
            metrics,
            registry: ClientRegistry::new(),
            tasks: TaskTracker::new(),
            process: self
                .process
                .unwrap_or_else(|| Arc::new(UnavailableProcessControl)),
            rewind: self.rewind,
            lifecycle: Arc::new(Lifecycle::new()),
            owner: tokio::sync::OnceCell::new(),
        });
        Ok(Server {
            dispatcher: Dispatcher::new(Arc::clone(&shared)),
            shared,
            relay: self.relay,
            sweeper: self.sweeper,
        })
    }
}

/// A configured, not yet listening server.
#[derive(Debug)]
pub struct Server {
    shared: Arc<ServerShared>,
    dispatcher: Dispatcher,
    relay: Option<RelayHandle>,
    sweeper: Option<SweeperHandle>,
}

impl Server {
    /// Starts building a server.
    #[must_use]
    pub fn builder() -> ServerBuilder {
        ServerBuilder::default()
    }

    /// The request dispatcher (usable without any listener, for in-process
    /// embedding and tests).
    #[must_use]
    pub fn dispatcher(&self) -> &Dispatcher {
        &self.dispatcher
    }

    /// The shared state.
    #[must_use]
    pub fn shared(&self) -> &Arc<ServerShared> {
        &self.shared
    }

    /// Binds the configured listeners and starts serving.
    ///
    /// # Errors
    ///
    /// [`ServerError`] when a listener cannot be bound or the unix socket
    /// location is unsafe. Nothing stays bound on failure.
    pub async fn serve(self) -> Result<ServerHandle, ServerError> {
        let shared = self.shared;
        let config = Arc::clone(&shared.config);
        // Make sure the local owner exists before the first client arrives.
        shared
            .local_owner()
            .await
            .map_err(|e| ServerError::Config(format!("cannot create the local owner user: {e}")))?;
        if let Some(name) = &config.named_pipe {
            crate::transport::pipe::check_supported(name)?;
        }
        let accept = CancellationToken::new();
        let env = TransportEnv {
            shared: Arc::clone(&shared),
            dispatcher: self.dispatcher.clone(),
            accept: accept.clone(),
        };
        let mut local_addr = None;
        let mut tcp_task = None;
        if let Some(tcp) = &config.tcp {
            let listener =
                TcpListener::bind(tcp.addr)
                    .await
                    .map_err(|source| ServerError::Bind {
                        what: tcp.addr.to_string(),
                        source,
                    })?;
            let addr = listener.local_addr()?;
            local_addr = Some(addr);
            let app = crate::transport::http::router(env.clone(), addr);
            let stop = accept.clone();
            let hard = CancellationToken::new();
            let hard_in = hard.clone();
            let task = tokio::spawn(async move {
                let serve = axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .with_graceful_shutdown(async move { stop.cancelled().await });
                tokio::select! {
                    r = serve => {
                        if let Err(e) = r {
                            tracing::warn!(component = "server", error = %e, "tcp server ended with an error");
                        }
                    }
                    () = hard_in.cancelled() => {}
                }
            });
            tcp_task = Some((task, hard));
        }
        #[cfg(unix)]
        let mut unix_path = None;
        #[cfg(not(unix))]
        let unix_path: Option<PathBuf> = None;
        #[cfg(unix)]
        if let Some(unix) = &config.unix {
            let bound = crate::transport::unix::bind(unix).await?;
            unix_path = Some(bound.path.clone());
            let env = env.clone();
            shared
                .tasks
                .spawn(async move { crate::transport::unix::accept_loop(env, bound).await });
        }
        #[cfg(not(unix))]
        if config.unix.is_some() {
            return Err(ServerError::Unsupported(
                "unix domain sockets are not available on this platform".to_owned(),
            ));
        }
        tracing::info!(
            component = "server",
            tcp = ?local_addr,
            unix = ?unix_path,
            "craft server listening"
        );
        let inner = Arc::new(HandleInner {
            shared: Arc::clone(&shared),
            dispatcher: self.dispatcher,
            local_addr,
            unix_path,
            accept,
            tcp_task: Mutex::new(tcp_task),
            relay: Mutex::new(self.relay),
            sweeper: Mutex::new(self.sweeper),
            report: Mutex::new(None),
            coordinator: std::sync::Mutex::new(None),
        });
        let watcher = Arc::clone(&inner);
        let coordinator = tokio::spawn(async move {
            let grace = watcher.shared.lifecycle.shutdown_requested().await;
            watcher.shutdown_inner(grace, true).await;
        });
        *inner
            .coordinator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(coordinator);
        Ok(ServerHandle { inner })
    }
}

/// What a shutdown did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShutdownReport {
    /// Whether every in-flight request finished before the deadline.
    pub drained: bool,
    /// Connections that were open when shutdown began.
    pub connections_closed: usize,
    /// Outcome of the relay shutdown, when a relay was attached.
    pub relay_drained: Option<bool>,
    /// Tasks still alive after the deadline (aborted).
    pub tasks_remaining: usize,
}

struct HandleInner {
    shared: Arc<ServerShared>,
    dispatcher: Dispatcher,
    local_addr: Option<SocketAddr>,
    unix_path: Option<PathBuf>,
    accept: CancellationToken,
    tcp_task: Mutex<Option<(JoinHandle<()>, CancellationToken)>>,
    relay: Mutex<Option<RelayHandle>>,
    sweeper: Mutex<Option<SweeperHandle>>,
    report: Mutex<Option<ShutdownReport>>,
    coordinator: std::sync::Mutex<Option<JoinHandle<()>>>,
}

impl HandleInner {
    async fn shutdown_inner(&self, deadline: Duration, from_coordinator: bool) -> ShutdownReport {
        let mut done = self.report.lock().await;
        if let Some(r) = done.as_ref() {
            return r.clone();
        }
        let started = tokio::time::Instant::now();
        let remaining = || deadline.saturating_sub(started.elapsed());
        let shared = &self.shared;

        // 1. stop accepting, start draining
        shared.lifecycle.start_draining();
        self.accept.cancel();
        // 2. tell everyone
        let connections = shared.connections.all();
        let notice = Notification::new(
            "system.notice",
            Some(json!({
                "kind": "shutting_down",
                "reason": "serverShuttingDown",
                "retry_after_ms": 1000,
            })),
        );
        for c in &connections {
            if c.is_bidirectional() {
                let _ = c.send_notification(&notice);
            }
        }
        // 3. drain in-flight requests
        let drained = shared.lifecycle.wait_idle(remaining()).await;
        // 4. relay and sweeper
        let relay_drained = {
            let relay = self.relay.lock().await.take();
            match relay {
                Some(r) => {
                    let report: RelayReport = r.shutdown(remaining()).await;
                    Some(report.graceful)
                }
                None => None,
            }
        };
        if let Some(s) = self.sweeper.lock().await.take() {
            let _ = s.shutdown(remaining()).await;
        }
        // 5. close connections, await supervisors
        for c in &connections {
            c.close(CloseReason::ServerShutdown);
        }
        for c in shared.connections.all() {
            c.close(CloseReason::ServerShutdown);
        }
        shared.tasks.close();
        if tokio::time::timeout(
            remaining().max(Duration::from_millis(50)),
            shared.tasks.wait(),
        )
        .await
        .is_err()
        {
            tracing::warn!(
                component = "server",
                "shutdown deadline reached with tasks still running"
            );
        }
        if let Some((mut task, hard)) = self.tcp_task.lock().await.take() {
            // The graceful TCP server may still hold a keep-alive connection
            // open: everything of ours is closed by now, so stop it.
            if tokio::time::timeout(remaining().max(Duration::from_millis(50)), &mut task)
                .await
                .is_err()
            {
                hard.cancel();
                let _ = task.await;
            }
        }
        // 6. unix socket file
        #[cfg(unix)]
        if let Some(path) = &self.unix_path {
            crate::transport::unix::cleanup(path);
        }
        if !from_coordinator
            && let Some(c) = self
                .coordinator
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
        {
            c.abort();
        }
        let report = ShutdownReport {
            drained,
            connections_closed: connections.len(),
            relay_drained,
            tasks_remaining: shared.tasks.len(),
        };
        *done = Some(report.clone());
        report
    }
}

/// A running server.
#[derive(Clone)]
pub struct ServerHandle {
    inner: Arc<HandleInner>,
}

impl std::fmt::Debug for ServerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerHandle")
            .field("local_addr", &self.inner.local_addr)
            .field("unix_path", &self.inner.unix_path)
            .finish_non_exhaustive()
    }
}

impl ServerHandle {
    /// The bound TCP address (with the real port when `0` was configured).
    #[must_use]
    pub fn local_addr(&self) -> Option<SocketAddr> {
        self.inner.local_addr
    }

    /// The unix socket path, if listening on one.
    #[must_use]
    pub fn unix_path(&self) -> Option<&std::path::Path> {
        self.inner.unix_path.as_deref()
    }

    /// The shared server state.
    #[must_use]
    pub fn shared(&self) -> &Arc<ServerShared> {
        &self.inner.shared
    }

    /// The dispatcher.
    #[must_use]
    pub fn dispatcher(&self) -> &Dispatcher {
        &self.inner.dispatcher
    }

    /// Tasks (accept loops, connection supervisors) still owned by the server.
    #[must_use]
    pub fn task_count(&self) -> usize {
        self.inner.shared.tasks.len()
    }

    /// Gracefully shuts down within `deadline`. Idempotent: later calls return
    /// the first report.
    pub async fn shutdown(&self, deadline: Duration) -> ShutdownReport {
        self.inner.shutdown_inner(deadline, false).await
    }

    /// Resolves once a shutdown has completed (started by `system.shutdown` or
    /// by [`ServerHandle::shutdown`]).
    pub async fn closed(&self) -> ShutdownReport {
        loop {
            if let Some(r) = self.inner.report.lock().await.clone() {
                return r;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }
}
