//! The application **service layer**: the use cases every client shares.
//!
//! Services depend only on [ports](crate::ports) (`Arc<dyn Port>`), never on
//! SQLite, axum or sockets. They are the single implementation of session
//! semantics behind the TUI, web, mobile, IDE and SDK clients (the server maps
//! protocol methods onto them one-to-one).
//!
//! See `docs/architecture/application-services.md` for the service map,
//! transaction boundaries, the replay-to-live subscription algorithm,
//! backpressure and recovery rules.

pub mod agent_catalog;
pub mod approval;
pub mod attachment;
pub mod background;
pub mod catalog;
pub mod compaction;
pub mod config_profiles;
pub mod context;
pub mod control;
pub mod debug;
pub mod diagnostics;
pub mod error;
pub mod event;
pub mod external;
pub mod facade;
pub mod file_references;
pub mod hub;
pub mod instructions;
pub mod memory;
pub mod messaging;
pub mod orchestration;
pub mod overview;
pub mod permission;
pub mod principal;
pub mod project;
pub mod recovery;
pub mod relay;
pub mod rewind;
pub mod session;
pub mod session_controls;
pub mod settlement;
pub mod snapshot;
pub mod testing;
pub mod transitions;
pub mod turn;
pub mod workspace_view;

pub use agent_catalog::{
    AgentCatalog, AgentCatalogListing, AgentCatalogService, AgentSource, CatalogAgent,
    CatalogDiagnostic, NoAgentCatalog,
};
pub use approval::{ApprovalService, ApprovalSweeper, DecisionResult, SweepReport, SweeperHandle};
pub use attachment::{
    AttachRequest, AttachResult, AttachmentService, ClientCapabilities, ClientHello, Negotiated,
    Presence, Registration, ServerCapabilities,
};
pub use background::{
    BACKGROUND_NOTICES_CLOSE, BACKGROUND_NOTICES_OPEN, DispatchOutcome, NoticeConfig,
    NoticeDispatcher,
};
pub use catalog::{CatalogService, ModelCatalog, ModelLookup, NoModelCatalog, ProviderEntry};
pub use compaction::{
    COMPACTION_REQUEST_MARKER, COMPACTION_SUMMARY_MARKER, CompactionRequest, SummaryFacts,
};
pub use config_profiles::{ConfigProfileService, PROFILE_FIELD, ProfileScope};
pub use context::{
    ApprovalConfig, Collaborators, CommandCtx, DelegationTimeouts, DiagnosticsConfig, Ports,
    QueuePolicy, RelayConfig, ServiceContext, ServiceLimits, SubscriptionLimits,
};
pub use control::StopOutcome;
pub use debug::{
    CreateReplay, DebugService, ExportRequest, ExportSection, ExportedBundle, ReplayService,
    SpanView, TimelineQuery, TraceView,
};
pub use diagnostics::{
    ChildSummary, DiagnosticsService, Finding, InspectOptions, SessionInspection, Severity, Subject,
};
pub use error::{ErrorKind, ServiceError, ServiceResult};
pub use event::{EventPage, EventService};
pub use external::{
    ApprovalPolicyEngine, ControlAck, DomainRulesOnly, EffectivePolicy, GrantOutcome, GrantRequest,
    PolicySource, PolicyVerdict, RuntimeControl, SteerInput, TurnScheduler, WorkspaceOps,
    WorkspaceProvision, WorkspaceSource,
};
pub use facade::{ServiceExtensions, Services};
pub use file_references::FileReferenceRequest;
pub use hub::{
    CloseReason, EphemeralEvent, EphemeralStats, ResyncReason, SubscribeRequest, Subscription,
    SubscriptionFilter, SubscriptionFrame, SubscriptionHub,
};
pub use instructions::{InstructionService, InstructionsView, session_activations};
pub use memory::{
    AgenticMemoryService, ExportedFile, ImportConflict, ImportFile, ImportOutcome, ImportRequest,
    ImportResult, MemoryAccess, MemoryContext, MemoryListFilter, MemoryServiceConfig,
    TransferLimits,
};
pub use messaging::{
    IdleWatchView, MessageOrigin, MessagingLimits, MessagingService, PeerDirectory, PeerEntry,
    SendMessage, SentMessage,
};
pub use orchestration::{
    ChildActivity, ChildInspection, ChildOutcome, ChildStop, ChildView, ChildWorktree,
    CollectedResult, DelegateTask, DelegationSweeper, DelegationSweeperHandle, InTurnResult,
    OrchestrationService, SpawnChild, TreeUsage,
};
pub use overview::{
    ApprovalPage, FeedFilter, FeedFrame, FeedPage, FeedSubscription, GroupMode, HubPreferences,
    OverviewService, PreferencesView, SeenResult, SessionOverview,
};
pub use permission::{MAX_MODE_REASON_CHARS, PermissionService, PolicyListing};
pub use principal::{Grant, Principal, SessionAccess};
pub use project::{
    CreateProject, CreateWorkspace, ProjectNeed, ProjectPatch, ProjectService, WorkspaceService,
};
pub use recovery::{REQUIRES_INTERVENTION_CODE, RecoveryReport, RecoveryService};
pub use relay::{OutboxRelay, RelayHandle, RelaySink, ShutdownReport};
pub use rewind::{
    ChangedFile, FileChangeKind, FileRestore, FileRestoreStatus, FileSnapshotRecorder,
    RewindOutcome, RewindRequest, RewindService, SnapshotDeps, SnapshotPolicy, TurnCheckpoint,
};
pub use session::{CreateSession, ForkRequest, SessionPatch, SessionService};
pub use session_controls::{
    CompactionInfo, CompactionStarted, ContextBreakdownReport, ContextReport, ControlsConfig,
    ModelChange, ModelSelection, ModelSource, ModelUsageTotals, PRICE_SOURCE_MIXED,
    ProfileSelection, SessionControlService, UsageReport,
};
pub use settlement::{ReactingSink, SettlementReactor};
pub use snapshot::SessionSnapshotView;
pub use turn::{
    MAX_INPUT_BYTES, StartDisposition, StartTurn, StartedTurn, SteerOutcome, TurnService,
};
pub use workspace_view::{
    ChangeKind, DiffQuery, DiffView, EntryKind, FileDiff, FileEntry, FilePage, FileQuery, FileScan,
    FileStatus, NoWorkspaceInspector, ReferenceQuery, ReferenceRead, ScanRequest, ScanSource,
    StatusView, WorkspaceInspector, WorkspaceViewService,
};
