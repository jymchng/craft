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
pub mod diagnostics;
pub mod error;
pub mod event;
pub mod external;
pub mod hub;
pub mod orchestration;
pub mod principal;
pub mod project;
pub mod recovery;
pub mod relay;
pub mod session;
pub mod snapshot;
pub mod testing;
pub mod transitions;
pub mod turn;

pub use context::{
    ApprovalConfig, Collaborators, CommandCtx, DiagnosticsConfig, Ports, QueuePolicy, RelayConfig,
    ServiceContext, ServiceLimits, SubscriptionLimits,
};
pub use error::{ErrorKind, ServiceError, ServiceResult};
pub use external::{
    ApprovalPolicyEngine, ControlAck, DomainRulesOnly, PolicyVerdict, RuntimeControl, SteerInput,
    TurnScheduler, WorkspaceOps, WorkspaceProvision, WorkspaceSource,
};
pub use principal::{Grant, Principal, SessionAccess};
pub use project::{
    CreateProject, CreateWorkspace, ProjectNeed, ProjectPatch, ProjectService, WorkspaceService,
};
