//! Domain entities (PRD §5).
//!
//! Entities are plain data plus invariant-preserving methods. They never read
//! the clock, touch storage or spawn tasks; time is always a parameter.
//!
//! | Module | Entities |
//! |---|---|
//! | `tenancy` | [`Organization`], [`User`], [`Project`], [`Workspace`] |
//! | `session` | [`Session`], [`SessionConfig`], [`ExecutionMode`] |
//! | `turn` / `item` | [`Turn`], [`Item`] and typed [`ItemPayload`] |
//! | `runtime` / `lease` / `worker` | [`Runtime`], [`ExecutionLease`], [`Worker`] |
//! | `attachment` | [`Attachment`], [`Client`] |
//! | `process` | [`ProcessRecord`] |
//! | `checkpoint` / `snapshot` | [`Checkpoint`], [`Snapshot`], [`SessionSnapshot`] |
//! | `artifact` | [`Artifact`] |
//! | `agent` | [`AgentDefinition`], [`AgentExecution`], [`AgentDelegation`] |
//! | `tool` | [`ToolDefinition`], [`ToolExecution`] |
//! | `provider` | [`ProviderInfo`], [`ModelInfo`], [`CredentialReference`] |
//! | `permission` / `approval` | [`PermissionPolicy`], [`ApprovalRequest`] |
//! | `usage` | [`UsageRecord`] |
//! | `execution` | [`Execution`] (logical attempt; PRD 04) |
//! | `provider_invocation` | [`ProviderInvocation`] (one record per attempt) |
//! | `replay` | [`ReplayManifest`], [`ReplayMode`] |
//! | `capture` / `retention` / `redaction` | [`CapturePolicy`], [`RetentionPolicy`], [`RedactionRecord`] |
//! | `recovery` | [`IncompleteOperation`], [`RecoveryClass`], [`classify_incomplete`] |
//! | `memory` | [`MemoryEntry`], [`MemoryRevision`], [`MemoryChange`], [`MemoryScope`] (agentic memory, WP12) |
//! | `transcript` | [`TranscriptEntryKind`], [`MessageLifecycle`] (views over [`Item`]) |

mod agent;
mod approval;
mod artifact;
mod attachment;
mod capture;
mod checkpoint;
mod common;
mod execution;
mod item;
mod lease;
mod memory;
mod message;
mod permission;
mod process;
mod provider;
mod provider_invocation;
mod recovery;
mod redaction;
mod replay;
mod retention;
mod runtime;
mod session;
mod snapshot;
mod span;
mod tenancy;
mod tool;
mod transcript;
mod turn;
mod usage;
mod worker;

pub use agent::{
    AgentDefinition, AgentDelegation, AgentExecution, AgentOutcome, DelegationContext,
    DelegationOrigin, OutputContract, ResultDelivery,
};
pub use approval::{
    ApprovalDecision, ApprovalRequest, ApprovalRule, Approver, DecisionKind, DecisionOutcome,
    MAX_PAYLOAD_SUMMARY_CHARS, NewApprovalRequest,
};
pub use artifact::{Artifact, ArtifactRef};
pub use attachment::{Attachment, CapabilitySet, Client, ClientCapability, ClientType};
pub use capture::{CapturePolicy, PartialStreamPolicy};
pub use checkpoint::{
    CHECKPOINT_PAYLOAD_SCHEMA_VERSION, Checkpoint, CheckpointKind, CheckpointPayload,
    OrchestrationState, PendingWork, TranscriptPosition, WorkspaceRef,
};
pub use common::{ErrorInfo, Metadata, ResourceUsage, TokenUsage};
pub use execution::{Execution, ExecutionKind};
pub use item::{
    AgentDelegationPayload, AgentResultPayload, ApprovalRequestPayload, ApprovalResponsePayload,
    AssistantMessage, AttachmentPayload, CommandExecutionPayload, CompactionPinnedFacts,
    CompactionRequestPayload, CompactionSummaryPayload, ContentState, DeltaOutcome,
    ErrorItemPayload, FileChangeKind, FileChangePayload, FileReadPayload, FileReference,
    FileReferenceKind, ImageInputPayload, Item, ItemKind, ItemPayload, LineRange,
    MAX_ITEM_TEXT_BYTES, MessageAuthor, ReasoningSummary, STATUS_PHASE_COMPACTION_SKIPPED,
    SearchHit, SearchResultPayload, StatusUpdatePayload, StreamingText, TextSnapshot,
    ToolCallPayload, ToolResultPayload, UserMessage,
};
pub use lease::{ExecutionLease, FencingToken};
pub use memory::{
    AgentMemoryOwner, ApplicableScopes, ClaimCheckResult, ClaimKind, LinkRelation, LinkSource,
    MAX_CLAIM_VALUE_LEN, MAX_MEMORY_DESCRIPTION_CHARS, MAX_MEMORY_NAME_LEN, MemoryActor,
    MemoryChange, MemoryChangeKind, MemoryClaim, MemoryClaimCheck, MemoryContent, MemoryEntry,
    MemoryLink, MemoryName, MemoryOrigin, MemoryRevision, MemoryScope, MemoryScopeKind,
    MemoryStatus, MemoryType,
};
pub use message::{
    DeliveryOutcome, IdleWatch, MAX_MESSAGE_BODY_BYTES, MAX_SENDER_NAME_CHARS, MessagePayload,
    MessageRelation, MessageSender, MessageType, SHORT_ID_LEN, SenderKind, clean_sender_name,
    short_session_id,
};
pub use permission::{
    CategoryFilter, GrantScope, PermissionCategory, PermissionContext, PermissionMode,
    PermissionPolicy, PolicyEffect, PolicyResolution, PolicyScope, RiskLevel, TargetFilter,
    resolve_policies,
};
pub use process::ProcessRecord;
pub use provider::{
    CredentialReference, CredentialSource, ModelCapabilities, ModelInfo, ProviderInfo,
    ProviderKind, ReasoningEffort,
};
pub use provider_invocation::{
    ContextAccounting, FinishReason, ProviderInvocation, ProviderUsage, RetryInfo, RetryReason,
};
pub use recovery::{
    IncompleteOperation, OperationKind, OperationRef, RecoveryClass, classify_incomplete,
};
pub use redaction::{RedactionMode, RedactionRecord, RedactionTarget};
pub use replay::{
    ComparisonPolicy, ComparisonSettings, Divergence, DivergenceKind, DivergenceSide, NewReplay,
    ReplayConfiguration, ReplayInputs, ReplayManifest, ReplayMode, TextComparison,
};
pub use retention::{
    RetainedData, RetentionPeriod, RetentionPolicy, RetentionScope, resolve_retention,
};
pub use runtime::Runtime;
pub use session::{
    AttachmentState, Budgets, CompactionStrategy, ContextSettings, ExecutionMode,
    MAX_CONFIG_PROFILE_NAME_LEN, NewSession, Session, SessionConfig, SessionStatusView,
    TitleSource, ToolPermissions, is_valid_config_profile_name,
};
pub use snapshot::{SESSION_SNAPSHOT_SCHEMA_VERSION, SessionSnapshot, Snapshot, SnapshotKind};
pub use span::{SpanKind, SpanRecord, SpanStatus, span_id_for};
pub use tenancy::{
    AuthenticationIdentity, EnvironmentConfiguration, Organization, Project, User, Workspace,
    WorkspaceKind,
};
pub use tool::{
    PermissionDecisionRecord, ReplayPolicy, SideEffectClass, ToolCategory, ToolDefinition,
    ToolExecution, ToolExecutionMode,
};
pub use transcript::{MessageLifecycle, TranscriptEntryKind};
pub use turn::{MAX_ACTIVATED_SKILLS, MAX_SKILL_ARGUMENTS_BYTES, SkillActivation, Turn};
pub use usage::{PRICE_SOURCE_COST_ESTIMATOR, PRICE_SOURCE_LEGACY, UsageRecord, UsageTotals};
pub use worker::{HeartbeatThresholds, Worker, WorkerCapacity, WorkerHealth};
