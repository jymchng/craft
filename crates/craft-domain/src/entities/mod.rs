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

mod agent;
mod approval;
mod artifact;
mod attachment;
mod checkpoint;
mod common;
mod item;
mod lease;
mod permission;
mod process;
mod provider;
mod runtime;
mod session;
mod snapshot;
mod tenancy;
mod tool;
mod turn;
mod usage;
mod worker;

pub use agent::{
    AgentDefinition, AgentDelegation, AgentExecution, AgentOutcome, DelegationContext,
    OutputContract,
};
pub use approval::{
    ApprovalDecision, ApprovalRequest, ApprovalRule, Approver, DecisionKind, DecisionOutcome,
    MAX_PAYLOAD_SUMMARY_CHARS, NewApprovalRequest,
};
pub use artifact::Artifact;
pub use attachment::{Attachment, CapabilitySet, Client, ClientCapability, ClientType};
pub use checkpoint::{Checkpoint, CheckpointKind};
pub use common::{ErrorInfo, Metadata, ResourceUsage, TokenUsage};
pub use item::{
    AgentDelegationPayload, AgentResultPayload, ApprovalRequestPayload, ApprovalResponsePayload,
    AssistantMessage, AttachmentPayload, CommandExecutionPayload, ContentState, DeltaOutcome,
    ErrorItemPayload, FileChangeKind, FileChangePayload, FileReadPayload, ImageInputPayload, Item,
    ItemKind, ItemPayload, MAX_ITEM_TEXT_BYTES, ReasoningSummary, SearchHit, SearchResultPayload,
    StatusUpdatePayload, StreamingText, TextSnapshot, ToolCallPayload, ToolResultPayload,
    UserMessage,
};
pub use lease::{ExecutionLease, FencingToken};
pub use permission::{
    CategoryFilter, PermissionCategory, PermissionContext, PermissionPolicy, PolicyEffect,
    PolicyResolution, PolicyScope, RiskLevel, TargetFilter, resolve_policies,
};
pub use process::ProcessRecord;
pub use provider::{
    CredentialReference, CredentialSource, ModelCapabilities, ModelInfo, ProviderInfo,
    ProviderKind, ReasoningEffort,
};
pub use runtime::Runtime;
pub use session::{
    AttachmentState, Budgets, CompactionStrategy, ContextSettings, ExecutionMode, NewSession,
    Session, SessionConfig, SessionStatusView, ToolPermissions,
};
pub use snapshot::{SESSION_SNAPSHOT_SCHEMA_VERSION, SessionSnapshot, Snapshot, SnapshotKind};
pub use tenancy::{
    AuthenticationIdentity, EnvironmentConfiguration, Organization, Project, User, Workspace,
    WorkspaceKind,
};
pub use tool::{ToolCategory, ToolDefinition, ToolExecution, ToolExecutionMode};
pub use turn::Turn;
pub use usage::{UsageRecord, UsageTotals};
pub use worker::{HeartbeatThresholds, Worker, WorkerCapacity, WorkerHealth};
