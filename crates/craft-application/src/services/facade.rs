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
//!             skills: Vec::new(),
//!             file_references: Vec::new(),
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
use super::catalog::{CatalogService, ModelCatalog, NoModelCatalog};
use super::config_profiles::ConfigProfileService;
use super::context::ServiceContext;
use super::debug::{DebugService, ReplayService};
use super::diagnostics::DiagnosticsService;
use super::event::EventService;
use super::hub::SubscriptionHub;
use super::instructions::InstructionService;
use super::messaging::MessagingService;
use super::orchestration::OrchestrationService;
use super::overview::{FanoutSink, OverviewService};
use super::permission::PermissionService;
use super::project::{ProjectService, WorkspaceService};
use super::recovery::RecoveryService;
use super::relay::{OutboxRelay, RelayHandle, RelaySink};
use super::session::SessionService;
use super::session_controls::{ControlsConfig, SessionControlService};
use super::settlement::{ReactingSink, SettlementReactor};
use super::turn::TurnService;
use super::workspace_view::{NoWorkspaceInspector, WorkspaceInspector, WorkspaceViewService};
use crate::ports::{ConfigProfileCatalog, HubStateStore, UsageRepo};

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
    /// Permission modes and the policy listing.
    pub permissions: PermissionService,
    /// Parent / child sessions.
    pub orchestration: OrchestrationService,
    /// Messages between sessions and agents, discovery and idle notices.
    pub messaging: MessagingService,
    /// Startup recovery.
    pub recovery: RecoveryService,
    /// Health checks and inspection.
    pub diagnostics: DiagnosticsService,
    /// Providers and models (`provider.list`, `model.list`).
    pub catalog: CatalogService,
    /// Model switching, manual compaction, context and usage reports.
    pub controls: SessionControlService,
    /// Workspace files, git status and diff.
    pub workspace_view: WorkspaceViewService,
    /// The instruction bundle of a session (`instructions.resolve`).
    pub instructions: InstructionService,
    /// Replay manifests, execution and comparison (PRD 04 §11).
    pub replay: ReplayService,
    /// Timelines, traces, explicit checkpoints and diagnostic export.
    pub debug: DebugService,
    /// Agent-hub capabilities: feed, attention, preferences, activity and
    /// usage, cross-session approvals. Disabled until
    /// [`with_hub_state`](Self::with_hub_state) provides a store.
    pub overview: OverviewService,
    /// Configuration profiles (`profile.list`, ADR 0031). Disabled until
    /// [`with_config_profiles`](Self::with_config_profiles) provides a
    /// catalog.
    pub profiles: ConfigProfileService,
}

/// The out-call ports of the session controls, wired by the composition root.
/// [`Services::new`] uses [`ServiceExtensions::default`]: no catalog, no usage
/// records, no workspace inspector (those operations answer `unsupported` or
/// refuse model selections).
#[derive(Clone)]
pub struct ServiceExtensions {
    /// Provider / model registry.
    pub catalog: Arc<dyn ModelCatalog>,
    /// Durable usage records.
    pub usage: Option<Arc<dyn UsageRepo>>,
    /// Read-only workspace inspection (also reads `turn.start` file
    /// references).
    pub inspector: Arc<dyn WorkspaceInspector>,
    /// Static facts for reports.
    pub controls: ControlsConfig,
}

impl Default for ServiceExtensions {
    fn default() -> Self {
        Self {
            catalog: Arc::new(NoModelCatalog),
            usage: None,
            inspector: Arc::new(NoWorkspaceInspector),
            controls: ControlsConfig::default(),
        }
    }
}

impl std::fmt::Debug for ServiceExtensions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServiceExtensions")
            .field("usage", &self.usage.is_some())
            .field("controls", &self.controls)
            .finish_non_exhaustive()
    }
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
        let ext = ServiceExtensions::default();
        Self {
            catalog: CatalogService::new(Arc::clone(&ctx), Arc::clone(&ext.catalog)),
            controls: SessionControlService::new(
                Arc::clone(&ctx),
                Arc::clone(&ext.catalog),
                ext.usage.clone(),
                ext.controls,
            ),
            workspace_view: WorkspaceViewService::new(Arc::clone(&ctx), Arc::clone(&ext.inspector)),
            instructions: InstructionService::unconfigured(Arc::clone(&ctx)),
            projects: ProjectService::new(Arc::clone(&ctx)),
            workspaces: WorkspaceService::new(Arc::clone(&ctx)),
            sessions: SessionService::new(Arc::clone(&ctx)),
            turns: TurnService::new(Arc::clone(&ctx)),
            attachments: AttachmentService::with_capabilities(Arc::clone(&ctx), capabilities),
            events: EventService::new(Arc::clone(&ctx), Arc::clone(&hub)),
            approvals: ApprovalService::new(Arc::clone(&ctx)),
            permissions: PermissionService::new(Arc::clone(&ctx)),
            orchestration: OrchestrationService::new(Arc::clone(&ctx)),
            messaging: MessagingService::new(Arc::clone(&ctx)),
            recovery: RecoveryService::new(Arc::clone(&ctx)),
            diagnostics: DiagnosticsService::new(Arc::clone(&ctx)),
            replay: ReplayService::new(Arc::clone(&ctx)),
            debug: DebugService::new(Arc::clone(&ctx)),
            overview: OverviewService::disabled(Arc::clone(&ctx)),
            profiles: ConfigProfileService::new(Arc::clone(&ctx), None),
            hub,
            ctx,
        }
    }

    /// Enable the agent-hub capabilities over `store` (the daemon passes its
    /// SQLite store). Must be called before [`start_relay`](Self::start_relay)
    /// so the relay also drives the hub projection.
    #[must_use]
    pub fn with_hub_state(mut self, store: Arc<dyn HubStateStore>) -> Self {
        self.overview = OverviewService::new(Arc::clone(&self.ctx), store);
        self
    }

    /// Replace the session-control ports (catalog, usage, inspector).
    #[must_use]
    pub fn with_extensions(mut self, ext: ServiceExtensions) -> Self {
        self.catalog = CatalogService::new(Arc::clone(&self.ctx), Arc::clone(&ext.catalog));
        self.controls = SessionControlService::new(
            Arc::clone(&self.ctx),
            Arc::clone(&ext.catalog),
            ext.usage,
            ext.controls,
        );
        if let Some(profiles) = self.profiles.catalog() {
            self.controls = self.controls.with_config_profiles(profiles);
        }
        self.turns = self.turns.with_inspector(Arc::clone(&ext.inspector));
        self.workspace_view = WorkspaceViewService::new(Arc::clone(&self.ctx), ext.inspector);
        self
    }

    /// Attach the configuration profiles (ADR 0031): `profile.list`, the
    /// `profile` of `session.create` and `session.set_profile`. Without them
    /// sessions are created as before and naming a profile is a
    /// `validation_error`.
    #[must_use]
    pub fn with_config_profiles(mut self, catalog: Arc<dyn ConfigProfileCatalog>) -> Self {
        self.sessions = self.sessions.with_config_profiles(Arc::clone(&catalog));
        self.controls = self.controls.with_config_profiles(Arc::clone(&catalog));
        self.profiles = ConfigProfileService::new(Arc::clone(&self.ctx), Some(catalog));
        self
    }

    /// Attach instruction resolution (`instructions.resolve`): the
    /// composition root's resolver and the durable activation store.
    #[must_use]
    pub fn with_instructions(
        mut self,
        resolver: Arc<dyn crate::ports::InstructionResolver>,
        activations: Option<Arc<dyn crate::ports::InstructionActivationRepo>>,
        enabled: bool,
    ) -> Self {
        self.instructions =
            InstructionService::new(Arc::clone(&self.ctx), resolver, activations, enabled);
        self
    }

    /// Start the outbox relay that feeds the hub from the durable outbox and
    /// then applies the durable follow-ups of ended turns and sessions (child
    /// result reporting, parent wake-ups, cascading cancellation, late
    /// steering; see [`SettlementReactor`]).
    ///
    /// The caller owns the handle: call
    /// [`RelayHandle::shutdown`] (bounded by a deadline) during daemon shutdown.
    ///
    /// With a hub store ([`with_hub_state`](Self::with_hub_state)) the relay
    /// delivers each batch to the hub first and then to the hub projection
    /// ([`FanoutSink`]).
    #[must_use]
    pub fn start_relay(&self) -> RelayHandle {
        OutboxRelay::start_with_sink(Arc::clone(&self.ctx), self.relay_sink())
    }

    /// The reactor applied by [`start_relay`](Self::start_relay).
    #[must_use]
    pub fn settlement_reactor(&self) -> SettlementReactor {
        SettlementReactor::new(self.orchestration.clone(), self.turns.clone())
            .with_messaging(self.messaging.clone())
    }

    /// The sink [`start_relay`](Self::start_relay) delivers into (also for
    /// manual relays in tests): the session hub plus the settlement reactor,
    /// then (with a hub store) the agent-hub projection.
    #[must_use]
    pub fn relay_sink(&self) -> Arc<dyn RelaySink> {
        let primary: Arc<dyn RelaySink> = Arc::new(ReactingSink::new(
            Arc::clone(&self.hub),
            self.settlement_reactor(),
        ));
        match self.overview.projector() {
            Some(projector) => Arc::new(FanoutSink { primary, projector }),
            None => primary,
        }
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

    /// Start the delegation timeout sweeper (times out overdue delegations
    /// every `limits.delegation_timeouts.sweep_interval`). The caller owns
    /// the handle and shuts it down with a deadline.
    #[must_use]
    pub fn start_delegation_sweeper(&self) -> super::orchestration::DelegationSweeperHandle {
        super::orchestration::DelegationSweeper::start(
            Arc::clone(&self.ctx),
            self.ctx.limits.delegation_timeouts.sweep_interval,
        )
    }
}
