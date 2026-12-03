//! State shared by the dispatcher, the transports and the connection
//! supervisors of one server instance.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use craft_application::services::Services;
use craft_domain::ids::UserId;
use craft_protocol::capabilities::{CapabilitySet, ServerCapabilities, ServerLimits, Transport};
use craft_protocol::events::event_types;
use craft_protocol::methods::Method;
use craft_protocol::version::VersionRange;
use tokio::sync::{Notify, OnceCell};
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use crate::auth::{AuthAudit, TokenStore};
use crate::config::ServerConfig;
use crate::connection::{ClientRegistry, ConnectionTable};
use crate::metrics::ServerMetrics;
use crate::ports::{BackgroundControl, ProcessControl};
use crate::status::{Status, method_status};

/// Static facts about this server instance.
#[derive(Debug, Clone)]
pub struct ServerInfo {
    /// Display name.
    pub name: String,
    /// Software version.
    pub version: &'static str,
    /// Unique per process start.
    pub instance_id: String,
    /// Start time (service clock).
    pub started_at: DateTime<Utc>,
}

/// Shutdown and drain coordination.
#[derive(Debug)]
pub struct Lifecycle {
    draining: AtomicBool,
    inflight: AtomicUsize,
    idle: Notify,
    started: Instant,
    shutdown_requested: Notify,
    requested: Mutex<Option<Duration>>,
    /// Fired by the close phase of a shutdown: subscription bridges write
    /// what is already queued for them and end.
    closing: CancellationToken,
}

impl Lifecycle {
    pub(crate) fn new() -> Self {
        Self {
            draining: AtomicBool::new(false),
            inflight: AtomicUsize::new(0),
            idle: Notify::new(),
            started: Instant::now(),
            shutdown_requested: Notify::new(),
            requested: Mutex::new(None),
            closing: CancellationToken::new(),
        }
    }

    /// Fired when the server enters the close phase of a shutdown (after
    /// draining): subscription bridges flush and end.
    pub(crate) fn closing(&self) -> &CancellationToken {
        &self.closing
    }

    /// Whether a shutdown was requested (`system.shutdown`).
    #[must_use]
    pub fn is_shutdown_requested(&self) -> bool {
        self.requested
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some()
    }

    /// Whether the server is draining: new requests are refused with
    /// `unavailable` / `serverShuttingDown`.
    #[must_use]
    pub fn is_draining(&self) -> bool {
        self.draining.load(Ordering::Acquire)
    }

    pub(crate) fn start_draining(&self) {
        self.draining.store(true, Ordering::Release);
    }

    /// Seconds since the server started.
    #[must_use]
    pub fn uptime(&self) -> Duration {
        self.started.elapsed()
    }

    /// Requests being handled right now.
    #[must_use]
    pub fn inflight(&self) -> usize {
        self.inflight.load(Ordering::Acquire)
    }

    pub(crate) fn enter(self: &Arc<Self>) -> InflightGuard {
        self.inflight.fetch_add(1, Ordering::AcqRel);
        InflightGuard(Arc::clone(self))
    }

    /// Waits until no request is in flight, at most `deadline`. Returns
    /// whether the server became idle.
    pub(crate) async fn wait_idle(&self, deadline: Duration) -> bool {
        let wait = async {
            loop {
                let notified = self.idle.notified();
                if self.inflight() == 0 {
                    return;
                }
                notified.await;
            }
        };
        tokio::time::timeout(deadline, wait).await.is_ok()
    }

    /// Asks the serving task to shut down (`system.shutdown`).
    pub(crate) fn request_shutdown(&self, grace: Duration) {
        *self
            .requested
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(grace);
        self.shutdown_requested.notify_waiters();
    }

    pub(crate) async fn shutdown_requested(&self) -> Duration {
        loop {
            let notified = self.shutdown_requested.notified();
            if let Some(d) = *self
                .requested
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
            {
                return d;
            }
            notified.await;
        }
    }
}

/// Decrements the in-flight counter when dropped.
#[derive(Debug)]
pub(crate) struct InflightGuard(Arc<Lifecycle>);

impl Drop for InflightGuard {
    fn drop(&mut self) {
        if self.0.inflight.fetch_sub(1, Ordering::AcqRel) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

/// Everything the request path needs.
pub struct ServerShared {
    /// The application services.
    pub services: Services,
    /// Validated configuration.
    pub config: Arc<ServerConfig>,
    /// API token store.
    pub tokens: Arc<dyn TokenStore>,
    /// Authentication-failure audit.
    pub audit: AuthAudit,
    /// Metrics.
    pub metrics: ServerMetrics,
    /// Presence registry.
    pub registry: ClientRegistry,
    /// Every live connection.
    pub connections: ConnectionTable,
    /// Owner of the connection supervisors and accept loops.
    pub tasks: TaskTracker,
    /// Process control port.
    pub process: Arc<dyn ProcessControl>,
    /// Installed Agent Skills (`skill.list`); `None` answers
    /// `unsupported_capability`.
    pub skills: Option<Arc<dyn craft_application::ports::SkillCatalog>>,
    /// Checkpoints and rewind (ADR 0021); `None` when no file snapshot store
    /// is attached.
    pub rewind: Option<Arc<craft_application::services::RewindService>>,
    /// Background-work port (`monitor.*`, `tool.background`).
    pub background: Arc<dyn BackgroundControl>,
    /// Agentic memory (WP12); `None` answers `memory.*` with
    /// `unsupported_capability`.
    pub memory: Option<Arc<craft_application::services::AgenticMemoryService>>,
    /// Instance facts.
    pub info: ServerInfo,
    /// Drain coordination.
    pub lifecycle: Arc<Lifecycle>,
    pub(crate) owner: OnceCell<UserId>,
}

impl std::fmt::Debug for ServerShared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerShared")
            .field("info", &self.info)
            .finish_non_exhaustive()
    }
}

impl ServerShared {
    /// The current time on the service clock.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.services.ctx.now()
    }

    /// The local owner user, created on first use.
    ///
    /// # Errors
    ///
    /// The storage error when the user cannot be loaded or created.
    pub async fn local_owner(&self) -> Result<UserId, craft_application::PortError> {
        self.owner
            .get_or_try_init(|| async {
                let users = &self.services.ctx.ports.users;
                if let Some(u) = users.find_by_identity("local", "owner").await? {
                    return Ok(u.id);
                }
                let user = craft_domain::entities::User::local_owner(
                    self.config.local_owner_name.clone(),
                    self.now(),
                )
                .map_err(|e| craft_application::PortError::Other(e.to_string()))?;
                let id = user.id;
                users.put(user).await?;
                Ok(id)
            })
            .await
            .copied()
    }

    /// What this server offers, as advertised by `client.hello` and
    /// `system.capabilities`.
    #[must_use]
    pub fn server_capabilities(&self) -> ServerCapabilities {
        let methods = Method::ALL
            .iter()
            .filter(|m| !matches!(method_status(**m), Status::NotYet(_)))
            .map(|m| m.as_str().to_owned())
            .collect();
        let mut transports = Vec::new();
        if self.config.tcp.is_some() {
            transports.extend([Transport::Http, Transport::Websocket, Transport::Sse]);
        }
        if self.config.unix.is_some() {
            transports.push(Transport::UnixSocket);
        }
        if self.config.named_pipe.is_some() {
            transports.push(Transport::NamedPipe);
        }
        ServerCapabilities {
            protocol: VersionRange::current(),
            server_version: self.info.version.to_owned(),
            features: offered_features(),
            methods,
            event_types: event_types::ALL.iter().map(|s| (*s).to_owned()).collect(),
            transports,
            limits: ServerLimits {
                max_page_size: craft_protocol::pagination::MAX_PAGE_LIMIT,
                max_event_batch: u32::try_from(self.config.limits.max_event_batch)
                    .unwrap_or(u32::MAX),
                max_frame_bytes: self.config.limits.max_frame_bytes as u64,
            },
            deprecations: Vec::new(),
        }
    }
}

/// Features this server speaks. Artifact reads have no backing service yet,
/// so that capability is not offered (clients negotiating it get the
/// intersection, never a promise).
#[must_use]
pub fn offered_features() -> CapabilitySet {
    use craft_protocol::capabilities::names;
    const WITHHELD: &[&str] = &[names::ARTIFACT_READ];
    CapabilitySet::try_from_names(names::ALL.iter().copied().filter(|n| !WITHHELD.contains(n)))
        .unwrap_or_default()
}
