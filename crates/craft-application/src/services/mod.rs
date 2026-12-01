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

pub mod approval;
pub mod attachment;
pub mod context;
pub mod control;
pub mod diagnostics;
pub mod error;
pub mod event;
pub mod external;
pub mod facade;
pub mod hub;
pub mod orchestration;
pub mod principal;
pub mod project;
pub mod recovery;
pub mod relay;
pub mod rewind;
pub mod session;
pub mod snapshot;
pub mod testing;
pub mod transitions;
pub mod turn;

pub use approval::{ApprovalService, ApprovalSweeper, DecisionResult, SweepReport, SweeperHandle};
pub use attachment::{
    AttachRequest, AttachResult, AttachmentService, ClientCapabilities, ClientHello, Negotiated,
    Presence, Registration, ServerCapabilities,
};
pub use context::{
    ApprovalConfig, Collaborators, CommandCtx, DiagnosticsConfig, Ports, QueuePolicy, RelayConfig,
    ServiceContext, ServiceLimits, SubscriptionLimits,
};
pub use control::StopOutcome;
pub use diagnostics::{
    ChildSummary, DiagnosticsService, Finding, InspectOptions, SessionInspection, Severity, Subject,
};
pub use error::{ErrorKind, ServiceError, ServiceResult};
pub use event::{EventPage, EventService};
pub use external::{
    ApprovalPolicyEngine, ControlAck, DomainRulesOnly, PolicyVerdict, RuntimeControl, SteerInput,
    TurnScheduler, WorkspaceOps, WorkspaceProvision, WorkspaceSource,
};
pub use facade::Services;
pub use hub::{
    CloseReason, EphemeralEvent, EphemeralStats, ResyncReason, SubscribeRequest, Subscription,
    SubscriptionFilter, SubscriptionFrame, SubscriptionHub,
};
pub use orchestration::{
    ChildInspection, ChildStop, ChildView, CollectedResult, OrchestrationService, SpawnChild,
};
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
pub use snapshot::SessionSnapshotView;
pub use turn::{
    MAX_INPUT_BYTES, StartDisposition, StartTurn, StartedTurn, SteerOutcome, TurnService,
};
