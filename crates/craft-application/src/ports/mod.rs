//! The ports: every boundary an infrastructure crate implements or a service
//! consumes. Traits only (plus small value types and two trivial
//! implementations); no backend lives here.
//!
//! | Area | Traits |
//! |---|---|
//! | Tenancy | [`OrganizationRepo`], [`UserRepo`], [`ProjectRepo`], [`WorkspaceRepo`] |
//! | Sessions | [`SessionRepo`], [`TurnRepo`], [`ItemRepo`], [`TranscriptStore`] |
//! | Execution plane records | [`RuntimeRepo`], [`WorkerRepo`], [`LeaseRepo`], [`ExecutionRepo`], [`ProviderInvocationRepo`], [`ToolExecutionRepo`], [`ProcessRepo`] |
//! | Clients | [`ClientRepo`], [`AttachmentRepo`] |
//! | Permissions | [`ApprovalRepo`], [`PolicyRepo`], [`DelegationRepo`] |
//! | History | [`EventStore`], [`OutboxStore`], [`UnitOfWork`] |
//! | Recovery and debugging | [`CheckpointStore`], [`SnapshotStore`], [`ReplayStore`], [`RedactionStore`], [`SpanStore`] |
//! | Replay and export seams | [`ReplayRuntime`], [`PayloadSanitizer`] |
//! | Credentials | [`ApiTokenRepo`] (API token digests; never tokens) |
//! | Cross-cutting | [`UsageRepo`], [`ConfigStore`], [`IdempotencyStore`], [`ArtifactStore`], [`TelemetrySink`], [`IdGenerator`], `Clock` |
//! | Runtime-facing | [`ApprovalSink`], [`WorkerGateway`], [`EventPublisher`], [`ProviderUsageSink`], [`ToolHost`] |
//! | Live-only delivery | [`EphemeralSink`] (ephemeral stream updates; never persisted) |
//! | Extensions | [`SkillCatalog`] (installed Agent Skills), [`ConfigProfileCatalog`] (configuration profiles, ADR 0031) |
//! | Instruction memory | [`InstructionActivationRepo`] (durable on-demand activations), [`InstructionResolver`] |
//! | Agentic memory | [`MemoryRepository`] (entries, revisions, change feed), [`MemoryService`] (WP12) |
//!
//! All async traits use `async_trait` and are **dyn-compatible**: services hold
//! `Arc<dyn Port>`. Every fallible method returns [`PortResult`].

mod api_token;
mod approval;
mod artifact;
mod attachment;
mod background;
mod config_profiles;
mod ephemeral;
mod error;
mod event_store;
mod execution;
mod file_snapshot;
mod gateway;
mod hub_state;
mod ids;
mod instructions;
mod memory;
mod misc;
mod page;
mod recovery;
mod replay;
mod runtime;
mod session;
mod skills;
mod telemetry;
mod tenancy;
mod tool_host;
mod trace;
mod transcript;
mod turn;
mod uow;

pub use api_token::{ApiTokenRecord, ApiTokenRepo, ApiTokenSource};
pub use approval::{ApprovalRepo, DelegationRepo, PolicyRepo};
pub use artifact::{ArtifactStore, BlobInfo, ByteStream, ContentHash, PutOutcome};
pub use attachment::{AttachmentRepo, ClientRepo};
pub use background::{
    BackgroundNotice, BackgroundStore, BackgroundTask, BackgroundTaskKind, BackgroundTaskStatus,
    NoticeKind, NoticeState,
};
pub use config_profiles::{
    ConfigProfileCatalog, ConfigProfileKey, ConfigProfileKeyScope, ConfigProfileListing,
    ConfigProfileResolution, ConfigProfileSource, ConfigProfileSummary, ProfileSessionValues,
    SessionProfileDefaults,
};
pub use ephemeral::{
    DroppingEphemeralSink, EphemeralEvent, EphemeralReceipt, EphemeralRejected, EphemeralSink,
    StreamKey,
};
pub use error::{PortError, PortErrorKind, PortResult};
pub use event_store::{
    AppendOptions, ArchiveReceipt, EVENT_CURSOR_ENTITY, EventFilter, EventStore, ExpectedSequence,
    OutboxEntry, OutboxId, OutboxStore, cursor_expired, cursor_invalid, is_cursor_expired,
    is_not_appendable, log_accepts, not_appendable,
};
pub use execution::{ExecutionRepo, ProcessRepo, ProviderInvocationRepo, ToolExecutionRepo};
pub use file_snapshot::{
    FileEffect, FileMutation, FileMutationHook, FileSnapshot, FileSnapshotRepo, FileState,
    NewFileSnapshot, PreImage, RewindRecord, RewindStatus, ShellCaveat, SnapshotBlobStore,
    WorkspaceFiles,
};
pub use gateway::{
    ApprovalSink, EventPublisher, ProviderUsageSink, ResumeContext, TurnOutcome, WorkerGateway,
};
pub use hub_state::{
    ActivityKind, Attention, FEED_CURSOR_ENTITY, FeedBounds, FeedData, FeedEntry, FeedKind,
    FeedScope, HubStateStore, NewFeedEntry, SeenMarker, SessionActivity, SessionHubState,
    SessionUsage, StoredPreferences, feed_cursor_expired,
};
pub use ids::{IdGenerator, RandomIdGenerator};
pub use instructions::{
    Activation, ActivationKind, InstructionActivation, InstructionActivationRepo,
    InstructionBundle, InstructionResolver, NoInstructionResolver,
};
pub use memory::{
    BodyEdit, CursorProblem, MEMORY_ENTITY, MemoryCaller, MemoryChangeFilter, MemoryChangePage,
    MemoryChanges, MemoryDelete, MemoryFeedBounds, MemoryPatch, MemoryQuery, MemoryRecall,
    MemoryRepository, MemoryRestore, MemoryResync, MemorySave, MemorySaved, MemoryService,
    MemoryServiceError, MemoryStatusFilter, MemoryTarget, MemoryUpdate, MemoryView, NewMemory,
    clamp_change_limit, memory_name_taken, memory_revision_conflict, memory_status_conflict,
};
pub use misc::{
    ConfigScope, ConfigStore, IdempotencyRecord, IdempotencyScope, IdempotencyState,
    IdempotencyStore, UsageRepo,
};
pub use page::{
    DEFAULT_PAGE_LIMIT, MAX_PAGE_LIMIT, Page, PageCursor, PageRequest, Revision, SortDirection,
    Versioned,
};
pub use recovery::{CheckpointStore, RedactionStore, ReplayStore, SnapshotStore};
pub use replay::{
    KeyNameSanitizer, NoReplayRuntime, PayloadSanitizer, REDACTED_MARKER, ReplayPlan,
    ReplayRecords, ReplayRuntime, is_sensitive_key,
};
pub use runtime::{LeaseRepo, RuntimeRepo, WorkerRepo};
pub use session::{
    ArchivedFilter, ParentFilter, SessionFilter, SessionQuery, SessionRepo, SessionSortKey,
};
pub use skills::{
    MissingSkill, ShadowedSkill, SkillCatalog, SkillListing, SkillProblem, SkillProvenance,
    SkillReload, SkillSummary,
};
#[cfg(feature = "observability")]
pub use telemetry::RedactingTelemetrySink;
pub use telemetry::{
    BoundedTelemetrySink, NoopTelemetrySink, TelemetryKind, TelemetryRecord, TelemetrySink,
};
pub use tenancy::{OrganizationRepo, ProjectRepo, UserRepo, WorkspaceRepo};
pub use tool_host::{
    ToolCallRequest, ToolContent, ToolDisposition, ToolHost, ToolHostError, ToolInvocationContext,
    ToolOutcome, ToolOutcomeStatus, ToolPrincipal, ToolScope, ToolSpec, ToolWorkspace,
};
pub use trace::SpanStore;
pub use transcript::{
    ItemRepo, TranscriptAnchor, TranscriptFilter, TranscriptPage, TranscriptStore,
};
pub use turn::{CreateTurnOutcome, TurnRepo};
pub use uow::{CommitReceipt, Precondition, UnitOfWork, WriteBatch, WriteOp};

/// Time source, re-exported from the domain so services depend on one `Clock`.
pub use craft_domain::clock::{Clock, FixedClock, ManualClock, SystemClock};
