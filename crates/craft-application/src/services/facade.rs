//! [`Services`]: the thin facade that wires every service over one
//! [`ServiceContext`].
//!
//! There is deliberately no logic here: each service is a small, focused
//! struct that can be built and used on its own (`SessionService::new(ctx)`).
//! The facade only guarantees they share one context and one
//! [`SubscriptionHub`], and offers the two owned background tasks
//! ([`start_relay`](Services::start_relay),
//! [`start_approval_sweeper`](Services::start_approval_sweeper)) with their
//! lifecycle handles. Nothing is spawned unless one of those is called.
//!
//! ```
//! # #[cfg(feature = "memory")]
//! # #[tokio::main(flavor = "current_thread")]
//! # async fn main() {
//! use craft_application::services::testing::Harness;
//! use craft_application::services::{CreateSession, Services, StartTurn};
//!
//! // Wire services over the in-memory backend (tests / embedding).
//! let h = Harness::new().await;
//! let services = Services::new(h.ctx.clone());
//! let session = services
//!     .sessions
//!     .create(
//!         &h.owner,
//!         CreateSession {
//!             project_id: Some(h.project.id),
//!             workspace_id: Some(h.workspace.id),
//!             title: Some("hello".into()),
//!             ..CreateSession::default()
//!         },
//!     )
//!     .await
//!     .unwrap();
//! let started = services
//!     .turns
//!     .start(
//!         &h.owner,
//!         StartTurn {
//!             session_id: session.value.id,
//!             text: "say hi".into(),
//!             idempotency_key: None,
//!             queue_if_busy: false,
//!         },
//!     )
//!     .await
//!     .unwrap();
//! assert!(started.scheduled);
//! // Live fan-out is owned by the relay; history is always readable.
//! let relay = services.start_relay();
//! relay.run_once().await.unwrap();
//! let report = relay.shutdown_default().await;
//! assert!(report.graceful);
//! # }
//! # #[cfg(not(feature = "memory"))]
//! # fn main() {}
//! ```

use std::sync::Arc;

use super::approval::{ApprovalService, ApprovalSweeper, SweeperHandle};
use super::attachment::{AttachmentService, ServerCapabilities};
use super::context::ServiceContext;
use super::debug::{DebugService, ReplayService};
use super::diagnostics::DiagnosticsService;
use super::event::EventService;
use super::hub::SubscriptionHub;
use super::orchestration::OrchestrationService;
use super::project::{ProjectService, WorkspaceService};
use super::recovery::RecoveryService;
use super::relay::{OutboxRelay, RelayHandle};
use super::session::SessionService;
use super::turn::TurnService;

/// Every service, wired over one context and one subscription hub.
#[derive(Debug, Clone)]
pub struct Services {
    /// Shared environment.
    pub ctx: Arc<ServiceContext>,
    /// Projects.
    pub projects: ProjectService,
    /// Workspaces.
    pub workspaces: WorkspaceService,
    /// Sessions and session control.
    pub sessions: SessionService,
    /// Turns.
    pub turns: TurnService,
    /// Clients and attachments.
    pub attachments: AttachmentService,
    /// History reads, snapshots and subscriptions.
    pub events: EventService,
    /// The live fan-out hub (delivery only; the store is authoritative).
    pub hub: Arc<SubscriptionHub>,
    /// Approvals.
    pub approvals: ApprovalService,
    /// Parent / child sessions.
    pub orchestration: OrchestrationService,
    /// Startup recovery.
    pub recovery: RecoveryService,
    /// Health checks and inspection.
    pub diagnostics: DiagnosticsService,
    /// Replay manifests, execution and comparison (PRD 04 §11).
    pub replay: ReplayService,
    /// Timelines, traces, explicit checkpoints and diagnostic export.
    pub debug: DebugService,
}

impl Services {
    /// Wire all services over `ctx` with default server capabilities.
    #[must_use]
    pub fn new(ctx: Arc<ServiceContext>) -> Self {
        Self::with_capabilities(ctx, ServerCapabilities::default())
    }

    /// Wire all services, advertising `capabilities` to connecting clients.
    #[must_use]
    pub fn with_capabilities(ctx: Arc<ServiceContext>, capabilities: ServerCapabilities) -> Self {
        let hub = SubscriptionHub::new(Arc::clone(&ctx));
        Self {
            projects: ProjectService::new(Arc::clone(&ctx)),
            workspaces: WorkspaceService::new(Arc::clone(&ctx)),
            sessions: SessionService::new(Arc::clone(&ctx)),
            turns: TurnService::new(Arc::clone(&ctx)),
            attachments: AttachmentService::with_capabilities(Arc::clone(&ctx), capabilities),
            events: EventService::new(Arc::clone(&ctx), Arc::clone(&hub)),
            approvals: ApprovalService::new(Arc::clone(&ctx)),
            orchestration: OrchestrationService::new(Arc::clone(&ctx)),
            recovery: RecoveryService::new(Arc::clone(&ctx)),
            diagnostics: DiagnosticsService::new(Arc::clone(&ctx)),
            replay: ReplayService::new(Arc::clone(&ctx)),
            debug: DebugService::new(Arc::clone(&ctx)),
            hub,
            ctx,
        }
    }

    /// Start the outbox relay that feeds the hub from the durable outbox.
    ///
    /// The caller owns the handle: call
    /// [`RelayHandle::shutdown`] (bounded by a deadline) during daemon shutdown.
    #[must_use]
    pub fn start_relay(&self) -> RelayHandle {
        OutboxRelay::start(Arc::clone(&self.ctx), Arc::clone(&self.hub))
    }

    /// Install the debugging collaborators: the execution plane's replay
    /// capability, the export sanitizer and the artifact store bundles are
    /// written to. Compositions that install the replay-aware turn runner
    /// call this; without it executing replay modes are refused.
    #[must_use]
    pub fn with_debugging(
        mut self,
        runtime: Option<Arc<dyn crate::ports::ReplayRuntime>>,
        sanitizer: Option<Arc<dyn crate::ports::PayloadSanitizer>>,
        artifacts: Option<Arc<dyn crate::ports::ArtifactStore>>,
    ) -> Self {
        if let Some(r) = runtime {
            self.replay = self.replay.with_runtime(r);
        }
        if let Some(s) = sanitizer {
            self.debug = self.debug.with_sanitizer(s);
        }
        if let Some(a) = artifacts {
            self.debug = self.debug.with_artifacts(a);
        }
        self
    }

    /// Start the approval-expiry sweeper. The caller owns the handle.
    #[must_use]
    pub fn start_approval_sweeper(&self) -> SweeperHandle {
        ApprovalSweeper::start(Arc::clone(&self.ctx))
    }
}
