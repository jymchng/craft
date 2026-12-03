//! Messages of the worker channel (internal protocol, version
//! [`PROTOCOL_VERSION`]). **Not** part of the public client protocol: it is
//! spoken only between a daemon and the `craft-worker` processes it spawned,
//! and both ends are built from the same source tree. It is still versioned
//! and negotiated so that a mismatched pair fails loudly at the handshake
//! instead of misbehaving later.
//!
//! Every frame is one [`Message`]. After the handshake
//! ([`Hello`] -> [`Welcome`] or `Refused`) both sides may send
//! `Request`s (answered by exactly one `Response` with the same id) and
//! fire-and-forget `Notice`s. Request bodies are typed per direction:
//! [`WorkerRequest`] (worker -> control plane) and [`DaemonRequest`]
//! (control plane -> worker). Domain records travel in their own serde form;
//! types that have none on purpose (ports-level option and outcome types) get
//! a mirror here, converted at the edge.

use std::path::PathBuf;
use std::time::Duration;

use chrono::{DateTime, Utc};
use craft_application::ports::{
    AppendOptions, BlobInfo, ExpectedSequence, FileMutation, InstructionActivation, PutOutcome,
    ResumeContext, TurnOutcome,
};
use craft_domain::entities::SpanRecord;
use craft_domain::entities::{
    ApprovalRequest, ApprovalRule, CapturePolicy, Checkpoint, ErrorInfo, FencingToken, Item,
    NewApprovalRequest, PartialStreamPolicy, PermissionCategory, ProcessRecord, ProviderInvocation,
    ResourceUsage, RiskLevel, SessionConfig, SkillActivation, TokenUsage, ToolExecution,
    UsageRecord,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::DelegationId;
use craft_domain::ids::{
    ApprovalId, ExecutionId, ExecutorId, ProjectId, ProviderInvocationId, RuntimeId, SessionId,
    ToolExecutionId, TurnId, UserId, WorkerId, WorkspaceId,
};
use craft_domain::names::AgentId;
use craft_domain::sequence::Sequence;
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};
use craft_permissions::{ApprovalRecord, PolicyRule, RequestScope};
use craft_tools::ToolError;
use craft_tools::delegation::{DelegationCaller, DelegationRequest};
use craft_tools::messaging::OutgoingMessage;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::error::WireError;
use crate::context::SessionInfo;
use crate::seam::{SteerMessage, TurnAssignment, WorkspaceRef};
use crate::worker::{
    CancelMode, HostShutdownReport, Settlement, StopResult, TurnReport, WorkerSpec,
};

/// Protocol version this build speaks.
///
/// Version 2 added the calls the merged execution stack needs (permission
/// modes, tool spans, replay records, delegation tools, checkpoint file
/// mutations) and the skills configuration in [`WorkerSettings`]. A version 1 worker would evaluate
/// permissions without the session's permission mode, so version 1 is no
/// longer accepted.
pub const PROTOCOL_VERSION: u16 = 2;
/// Oldest protocol version this build accepts.
pub const MIN_PROTOCOL_VERSION: u16 = 2;

/// A shared secret. Its `Debug` never shows the value.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    /// Wrap a secret value.
    #[must_use]
    pub fn new(value: String) -> Self {
        Self(value)
    }

    /// The value (only for comparison and transmission).
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Constant-time comparison (no early exit on the first difference).
    #[must_use]
    pub fn matches(&self, other: &Self) -> bool {
        let (a, b) = (self.0.as_bytes(), other.0.as_bytes());
        let mut diff = u8::from(a.len() != b.len());
        for i in 0..a.len().max(b.len()) {
            diff |= a.get(i).copied().unwrap_or(0) ^ b.get(i).copied().unwrap_or(0xff);
        }
        diff == 0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// One frame.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    /// Worker -> daemon, first frame.
    Hello(Hello),
    /// Daemon -> worker: accepted.
    Welcome(Box<Welcome>),
    /// Daemon -> worker: refused; the daemon closes the connection.
    Refused(WireError),
    /// A call; answered by one `Response` with the same `id`.
    Request {
        /// Correlation id, unique per sender and connection.
        id: u64,
        /// [`WorkerRequest`] or [`DaemonRequest`] depending on the direction.
        body: Value,
    },
    /// The answer to a `Request`.
    Response {
        /// The request's id.
        id: u64,
        /// Success value (`null` for unit results).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        ok: Option<Value>,
        /// Failure.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        error: Option<WireError>,
    },
    /// Fire and forget (bounded, droppable).
    Notice {
        /// [`WorkerNotice`].
        body: Value,
    },
}

/// Supported protocol range of a peer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VersionRange {
    /// Oldest supported.
    pub min: u16,
    /// Newest supported.
    pub max: u16,
}

impl VersionRange {
    /// What this build speaks.
    #[must_use]
    pub const fn current() -> Self {
        Self {
            min: MIN_PROTOCOL_VERSION,
            max: PROTOCOL_VERSION,
        }
    }

    /// The highest version both ranges contain.
    #[must_use]
    pub fn negotiate(self, other: Self) -> Option<u16> {
        let hi = self.max.min(other.max);
        let lo = self.min.max(other.min);
        (hi >= lo).then_some(hi)
    }
}

/// The worker introduces itself.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Hello {
    /// Versions the worker speaks.
    pub protocol: VersionRange,
    /// Worker software version.
    pub worker_version: String,
    /// Spawn slot the daemon assigned (from argv; not secret).
    pub slot: String,
    /// Per-spawn registration secret (from the inherited stdin pipe).
    pub secret: Secret,
    /// Identity to resume after a reconnect (`None` on first contact).
    #[serde(default)]
    pub resume: Option<WorkerId>,
}

/// What the daemon tells an accepted worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Welcome {
    /// Negotiated version.
    pub protocol: u16,
    /// Daemon software version.
    pub daemon_version: String,
    /// How to run.
    pub settings: WorkerSettings,
}

/// Run-time settings handed to the worker, so it is built from **the same
/// configuration** as the daemon (no second config lookup that could drift).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerSettings {
    /// The daemon's effective configuration (`CraftConfig` as JSON). Contains
    /// credential *references*, never resolved secrets.
    pub config: Value,
    /// Executor identity the worker's local executor registers under.
    pub executor_id: ExecutorId,
    /// Root of the daemon-managed workspaces (clones, worktrees).
    pub managed_root: PathBuf,
    /// Root of the per-session scratch directories on this host (ADR 0030).
    /// `None`: scratch is disabled, or the daemon predates it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scratch_root: Option<PathBuf>,
    /// Display name for the worker record.
    pub name: String,
    /// Concurrent turns.
    pub capacity: u32,
    /// Heartbeat period, milliseconds.
    pub heartbeat_interval_ms: u64,
    /// Lease TTL, milliseconds.
    pub lease_ttl_ms: u64,
    /// Cancel grace, milliseconds.
    pub cancel_grace_ms: u64,
    /// Upper bound of one call to the control plane, milliseconds.
    pub call_timeout_ms: u64,
    /// How long the worker keeps trying to reconnect after losing the
    /// channel before it stops its turns and exits, milliseconds.
    pub reconnect_window_ms: u64,
    /// The daemon's Agent Skills configuration (`craft_skills::SkillsConfig`
    /// as JSON: locations, workspace trust, integrity policy, limits). The
    /// worker reads skills from the same host file system with the same
    /// trust decisions. `null`: the library default (no user locations, no
    /// trusted workspace).
    #[serde(default)]
    pub skills: Value,
    /// The daemon's instruction settings (operator locations, resolver
    /// limits, `enabled`), as JSON. The worker resolves instruction files
    /// through its own executors with the same settings. `null`: the library
    /// default (no operator files).
    #[serde(default)]
    pub instructions: Value,
}

impl WorkerSettings {
    /// Heartbeat period.
    #[must_use]
    pub fn heartbeat_interval(&self) -> Duration {
        Duration::from_millis(self.heartbeat_interval_ms.max(10))
    }
    /// Lease TTL.
    #[must_use]
    pub fn lease_ttl(&self) -> chrono::Duration {
        chrono::Duration::milliseconds(i64::try_from(self.lease_ttl_ms).unwrap_or(i64::MAX))
    }
    /// Cancel grace.
    #[must_use]
    pub fn cancel_grace(&self) -> Duration {
        Duration::from_millis(self.cancel_grace_ms)
    }
    /// Call timeout.
    #[must_use]
    pub fn call_timeout(&self) -> Duration {
        Duration::from_millis(self.call_timeout_ms.max(100))
    }
    /// Reconnect window.
    #[must_use]
    pub fn reconnect_window(&self) -> Duration {
        Duration::from_millis(self.reconnect_window_ms)
    }
}

// ---- worker -> control plane -------------------------------------------------

/// Calls a worker makes. Every gateway call carries its fencing token; the
/// control plane validates it (and that its worker is the connection's bound
/// worker) before anything is written.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "call", rename_all = "snake_case")]
#[allow(clippy::large_enum_variant)]
pub enum WorkerRequest {
    // -- directory --
    /// `WorkerDirectory::register` (binds the connection to the identity).
    Register {
        /// What the worker presents.
        spec: WireWorkerSpec,
    },
    /// `WorkerDirectory::heartbeat`.
    WorkerHeartbeat {
        /// Worker.
        worker_id: WorkerId,
        /// Resource usage.
        usage: Option<ResourceUsage>,
        /// What it does.
        current_operation: Option<String>,
    },
    /// `WorkerDirectory::deregister`.
    Deregister {
        /// Worker.
        worker_id: WorkerId,
    },
    // -- gateway --
    /// `WorkerGateway::heartbeat`.
    Heartbeat {
        /// Token.
        token: FencingToken,
        /// Resource usage.
        usage: Option<ResourceUsage>,
        /// What it does.
        current_operation: Option<String>,
    },
    /// `WorkerGateway::load_resume_context`.
    LoadResumeContext {
        /// Token.
        token: FencingToken,
    },
    /// `WorkerGateway::publish_events` (durable or mixed batches).
    PublishEvents {
        /// Token.
        token: FencingToken,
        /// Events.
        events: Vec<NewEvent>,
        /// Options.
        options: WireAppendOptions,
    },
    /// `WorkerGateway::put_item`.
    PutItem {
        /// Token.
        token: FencingToken,
        /// Item.
        item: Box<Item>,
    },
    /// `WorkerGateway::put_provider_invocation`.
    PutProviderInvocation {
        /// Token.
        token: FencingToken,
        /// Record.
        invocation: Box<ProviderInvocation>,
        /// CAS status (`None`: create).
        expected_status: Option<ProviderInvocationStatus>,
    },
    /// `WorkerGateway::put_tool_execution`.
    PutToolExecution {
        /// Token.
        token: FencingToken,
        /// Record.
        tool: Box<ToolExecution>,
        /// CAS status (`None`: create).
        expected_status: Option<ToolExecutionStatus>,
    },
    /// `WorkerGateway::put_process`.
    PutProcess {
        /// Token.
        token: FencingToken,
        /// Record.
        process: Box<ProcessRecord>,
        /// CAS status (`None`: create).
        expected_status: Option<ProcessStatus>,
    },
    /// `WorkerGateway::save_checkpoint`.
    SaveCheckpoint {
        /// Token.
        token: FencingToken,
        /// Checkpoint.
        checkpoint: Box<Checkpoint>,
    },
    /// `WorkerGateway::request_approval`.
    RequestApproval {
        /// Token.
        token: FencingToken,
        /// Request.
        request: Box<WireNewApprovalRequest>,
    },
    /// `WorkerGateway::get_approval`.
    GetApproval {
        /// Token.
        token: FencingToken,
        /// Approval.
        approval_id: ApprovalId,
    },
    /// `WorkerGateway::finish_turn`.
    FinishTurn {
        /// Token.
        token: FencingToken,
        /// Turn.
        turn_id: TurnId,
        /// Outcome.
        outcome: WireTurnOutcome,
    },
    /// `WorkerGateway::release`.
    Release {
        /// Token.
        token: FencingToken,
    },
    /// `WorkerGateway::record_instruction_activations`.
    RecordInstructionActivations {
        /// Token.
        token: FencingToken,
        /// Activations of the token's session.
        activations: Vec<InstructionActivation>,
        /// The `instructions.loaded` events.
        events: Vec<NewEvent>,
    },
    // -- host reports --
    /// A turn ended on the worker (`HostEvent::TurnEnded`).
    TurnEnded {
        /// The report.
        report: WireTurnReport,
    },
    // -- conversation (read-only, assigned sessions only) --
    /// `ConversationSource::session_info`.
    SessionInfo {
        /// Session.
        session_id: SessionId,
    },
    /// `ConversationSource::items`.
    Items {
        /// Session.
        session_id: SessionId,
    },
    /// `ConversationSource::head_sequence`.
    HeadSequence {
        /// Session.
        session_id: SessionId,
    },
    /// `ConversationSource::instruction_activations`.
    InstructionActivations {
        /// Session.
        session_id: SessionId,
    },
    /// `ConversationSource::provider_invocations`.
    ProviderInvocations {
        /// Session.
        session_id: SessionId,
        /// Turn.
        turn_id: TurnId,
    },
    // -- tool runtime storage --
    /// `ToolExecutionRepo::get` (assigned sessions only).
    ToolExecutionGet {
        /// Record.
        id: ToolExecutionId,
    },
    /// A tool runtime commit: tool records plus their events, fenced, one
    /// session, one atomic batch.
    ToolCommit {
        /// Session of every record and event.
        session_id: SessionId,
        /// Records (create or replace).
        records: Vec<ToolExecution>,
        /// Events appended in the same batch.
        events: Vec<NewEvent>,
        /// Must carry the fencing token.
        options: WireAppendOptions,
    },
    /// `ArtifactStore::put`.
    ArtifactPut {
        /// Content, base64 (standard alphabet).
        data: String,
        /// Media type.
        media_type: String,
        /// Caller's clock.
        now: DateTime<Utc>,
    },
    /// `ArtifactStore::get`.
    ArtifactGet {
        /// Content hash (hex SHA-256).
        hash: String,
    },
    /// `ArtifactStore::stat`.
    ArtifactStat {
        /// Content hash (hex SHA-256).
        hash: String,
    },
    // -- approvals (permission broker sink) --
    /// `ApprovalSink::create`.
    ApprovalCreate {
        /// Record.
        record: Box<ApprovalRecord>,
    },
    /// `ApprovalSink::get`.
    ApprovalGet {
        /// Approval.
        id: ApprovalId,
    },
    /// `ApprovalSink::find_by_tool_execution`.
    ApprovalFindByToolExecution {
        /// Tool execution.
        id: ToolExecutionId,
    },
    /// `ApprovalSink::cancel`.
    ApprovalCancel {
        /// Approval.
        id: ApprovalId,
        /// Caller's clock.
        now: DateTime<Utc>,
    },
    // -- policy --
    /// `PolicyStore::rules_for`.
    PolicyRulesFor {
        /// Scope.
        scope: RequestScope,
    },
    /// `PolicyStore::permission_mode` (the session's durable permission
    /// mode; the broker fails closed when it cannot be read).
    PolicyPermissionMode {
        /// Scope.
        scope: RequestScope,
    },
    // -- trace --
    /// `SpanStore::record` (tool invocation spans of an assigned session).
    SpanRecord {
        /// Span.
        span: Box<SpanRecord>,
    },
    // -- replay --
    /// `ReplayRecords::plan_for_execution` (an execution of an assigned
    /// session).
    ReplayPlan {
        /// Execution.
        execution_id: ExecutionId,
    },
    /// `ReplayRecords::tool_execution` (a record of an assigned session).
    ReplayToolExecution {
        /// Tool execution.
        id: ToolExecutionId,
    },
    // -- checkpoints --
    /// `FileMutationHook::before_mutation` (record pre-images). Fail-open on
    /// both sides: an error only makes the change not restorable.
    FileMutationBefore {
        /// The mutation (a tool call of an assigned session).
        mutation: Box<FileMutation>,
    },
    /// `FileMutationHook::after_mutation` (record post-images, retention).
    FileMutationAfter {
        /// The mutation.
        mutation: Box<FileMutation>,
    },
    // -- delegation tools --
    /// `DelegationBackend::delegate`. Answered with a [`WireToolResult`].
    Delegate {
        /// The calling tool invocation (of an assigned session).
        caller: DelegationCaller,
        /// Request.
        request: Box<DelegationRequest>,
    },
    /// `DelegationBackend::take_result`. Answered with a [`WireToolResult`].
    DelegationTakeResult {
        /// The calling tool invocation.
        caller: DelegationCaller,
        /// Delegation.
        delegation_id: DelegationId,
    },
    /// `DelegationBackend::status`. Answered with a [`WireToolResult`].
    DelegationStatus {
        /// The calling tool invocation.
        caller: DelegationCaller,
        /// One delegation, or all of the caller's session.
        delegation_id: Option<DelegationId>,
    },
    /// `DelegationBackend::message`. Answered with a [`WireToolResult`].
    DelegationMessage {
        /// The calling tool invocation.
        caller: DelegationCaller,
        /// Delegation.
        delegation_id: DelegationId,
        /// Message.
        message: String,
    },
    // -- messaging tools (WP11) --
    /// `MessagingBackend::send`. Answered with a [`WireToolResult`].
    MessageSend {
        /// The calling tool invocation (of an assigned session).
        caller: DelegationCaller,
        /// The message.
        message: OutgoingMessage,
    },
    /// `MessagingBackend::list`. Answered with a [`WireToolResult`].
    MessageListAgents {
        /// The calling tool invocation.
        caller: DelegationCaller,
    },
    // -- usage --
    /// `ProviderUsageSink::record_usage`.
    UsageRecord {
        /// Record.
        record: Box<UsageRecord>,
        /// Invocation.
        invocation: Option<ProviderInvocationId>,
    },
    /// `ProviderUsageSink::session_totals`.
    UsageSessionTotals {
        /// Session.
        session_id: SessionId,
    },
    // -- workspaces --
    /// `WorkspaceRepo::get` (workspaces of assigned turns only).
    WorkspaceGet {
        /// Workspace.
        workspace_id: WorkspaceId,
    },
}

impl WorkerRequest {
    /// Stable name for logs and metrics.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Self::Register { .. } => "register",
            Self::WorkerHeartbeat { .. } => "worker_heartbeat",
            Self::Deregister { .. } => "deregister",
            Self::Heartbeat { .. } => "heartbeat",
            Self::LoadResumeContext { .. } => "load_resume_context",
            Self::PublishEvents { .. } => "publish_events",
            Self::PutItem { .. } => "put_item",
            Self::PutProviderInvocation { .. } => "put_provider_invocation",
            Self::PutToolExecution { .. } => "put_tool_execution",
            Self::PutProcess { .. } => "put_process",
            Self::SaveCheckpoint { .. } => "save_checkpoint",
            Self::RequestApproval { .. } => "request_approval",
            Self::GetApproval { .. } => "get_approval",
            Self::FinishTurn { .. } => "finish_turn",
            Self::Release { .. } => "release",
            Self::RecordInstructionActivations { .. } => "record_instruction_activations",
            Self::TurnEnded { .. } => "turn_ended",
            Self::SessionInfo { .. } => "session_info",
            Self::Items { .. } => "items",
            Self::HeadSequence { .. } => "head_sequence",
            Self::InstructionActivations { .. } => "instruction_activations",
            Self::ProviderInvocations { .. } => "provider_invocations",
            Self::ToolExecutionGet { .. } => "tool_execution_get",
            Self::ToolCommit { .. } => "tool_commit",
            Self::ArtifactPut { .. } => "artifact_put",
            Self::ArtifactGet { .. } => "artifact_get",
            Self::ArtifactStat { .. } => "artifact_stat",
            Self::ApprovalCreate { .. } => "approval_create",
            Self::ApprovalGet { .. } => "approval_get",
            Self::ApprovalFindByToolExecution { .. } => "approval_find_by_tool_execution",
            Self::ApprovalCancel { .. } => "approval_cancel",
            Self::PolicyRulesFor { .. } => "policy_rules_for",
            Self::PolicyPermissionMode { .. } => "policy_permission_mode",
            Self::SpanRecord { .. } => "span_record",
            Self::ReplayPlan { .. } => "replay_plan",
            Self::ReplayToolExecution { .. } => "replay_tool_execution",
            Self::FileMutationBefore { .. } => "file_mutation_before",
            Self::FileMutationAfter { .. } => "file_mutation_after",
            Self::Delegate { .. } => "delegate",
            Self::DelegationTakeResult { .. } => "delegation_take_result",
            Self::DelegationStatus { .. } => "delegation_status",
            Self::DelegationMessage { .. } => "delegation_message",
            Self::MessageSend { .. } => "message_send",
            Self::MessageListAgents { .. } => "message_list_agents",
            Self::UsageRecord { .. } => "usage_record",
            Self::UsageSessionTotals { .. } => "usage_session_totals",
            Self::WorkspaceGet { .. } => "workspace_get",
        }
    }
}

/// Fire-and-forget messages from a worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum WorkerNotice {
    /// Ephemeral stream frames (`item.delta`, `tool.execution.output`, ...)
    /// for live subscribers. Bounded and droppable on both ends (ADR 0015):
    /// clients rebuild from durable snapshots.
    Stream {
        /// Token of the producing turn.
        token: FencingToken,
        /// Ephemeral events only.
        events: Vec<NewEvent>,
    },
}

// ---- control plane -> worker -------------------------------------------------

/// Commands the control plane sends to a worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "command", rename_all = "snake_case")]
pub enum DaemonRequest {
    /// Run a turn (`WorkerEndpoint::assign`). Answer: [`AssignAnswer`].
    Assign {
        /// The fenced assignment.
        assignment: WireAssignment,
    },
    /// Stop a running turn (`WorkerEndpoint::stop_turn`). Answer: [`WireStopResult`].
    Stop {
        /// Session.
        session_id: SessionId,
        /// Why.
        mode: WireCancelMode,
    },
    /// Shut down within `deadline_ms`, then exit. Answer: [`WireShutdownReport`].
    Shutdown {
        /// Deadline, milliseconds.
        deadline_ms: u64,
    },
}

/// Fire-and-forget messages from the control plane.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "notice", rename_all = "snake_case")]
pub enum DaemonNotice {
    /// Deliver steering (`WorkerEndpoint::deliver`). A hint: the message is
    /// already durable, a dropped notice is recovered by the runner.
    Deliver {
        /// Session.
        session_id: SessionId,
        /// Message.
        message: WireSteer,
    },
}

/// Answer to [`DaemonRequest::Assign`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssignAnswer {
    /// Accepted.
    Accepted,
    /// At capacity / intake full.
    Full,
    /// Stopping.
    Closed,
    /// Already runs a turn of the session.
    Duplicate,
}

// ---- mirrors -----------------------------------------------------------------

/// Mirror of [`WorkerSpec`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireWorkerSpec {
    /// Display name.
    pub name: String,
    /// Version.
    pub version: String,
    /// Capacity.
    pub max_runtimes: u32,
    /// Executors.
    pub executor_ids: Vec<ExecutorId>,
    /// Identity when re-registering.
    pub existing_id: Option<WorkerId>,
}

impl From<WorkerSpec> for WireWorkerSpec {
    fn from(s: WorkerSpec) -> Self {
        Self {
            name: s.name,
            version: s.version,
            max_runtimes: s.max_runtimes,
            executor_ids: s.executor_ids,
            existing_id: s.existing_id,
        }
    }
}

impl From<WireWorkerSpec> for WorkerSpec {
    fn from(s: WireWorkerSpec) -> Self {
        Self {
            name: s.name,
            version: s.version,
            max_runtimes: s.max_runtimes,
            executor_ids: s.executor_ids,
            existing_id: s.existing_id,
        }
    }
}

/// Mirror of [`ExpectedSequence`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(tag = "kind", content = "sequence", rename_all = "snake_case")]
pub enum WireExpected {
    /// No check.
    #[default]
    Any,
    /// Empty log.
    Empty,
    /// Exactly this head.
    Exactly(Sequence),
}

/// Mirror of [`AppendOptions`].
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WireAppendOptions {
    /// Head check.
    #[serde(default)]
    pub expected_last_sequence: WireExpected,
    /// Idempotency key.
    #[serde(default)]
    pub idempotency_key: Option<IdempotencyKey>,
    /// Fencing token.
    #[serde(default)]
    pub fencing: Option<FencingToken>,
}

impl From<AppendOptions> for WireAppendOptions {
    fn from(o: AppendOptions) -> Self {
        Self {
            expected_last_sequence: match o.expected_last_sequence {
                ExpectedSequence::Any => WireExpected::Any,
                ExpectedSequence::Empty => WireExpected::Empty,
                ExpectedSequence::Exactly(s) => WireExpected::Exactly(s),
            },
            idempotency_key: o.idempotency_key,
            fencing: o.fencing,
        }
    }
}

impl From<WireAppendOptions> for AppendOptions {
    fn from(o: WireAppendOptions) -> Self {
        Self {
            expected_last_sequence: match o.expected_last_sequence {
                WireExpected::Any => ExpectedSequence::Any,
                WireExpected::Empty => ExpectedSequence::Empty,
                WireExpected::Exactly(s) => ExpectedSequence::Exactly(s),
            },
            idempotency_key: o.idempotency_key,
            fencing: o.fencing,
        }
    }
}

/// Mirror of [`TurnOutcome`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireTurnOutcome {
    /// Completed.
    Completed {
        /// Usage.
        usage: TokenUsage,
        /// Cost.
        cost_micro_usd: u64,
    },
    /// Failed.
    Failed {
        /// Error.
        error: ErrorInfo,
    },
    /// Interrupted.
    Interrupted,
    /// Cancelled.
    Cancelled,
}

impl From<TurnOutcome> for WireTurnOutcome {
    fn from(o: TurnOutcome) -> Self {
        match o {
            TurnOutcome::Completed {
                usage,
                cost_micro_usd,
            } => Self::Completed {
                usage,
                cost_micro_usd,
            },
            TurnOutcome::Failed(error) => Self::Failed { error },
            TurnOutcome::Interrupted => Self::Interrupted,
            TurnOutcome::Cancelled => Self::Cancelled,
        }
    }
}

impl From<WireTurnOutcome> for TurnOutcome {
    fn from(o: WireTurnOutcome) -> Self {
        match o {
            WireTurnOutcome::Completed {
                usage,
                cost_micro_usd,
            } => Self::Completed {
                usage,
                cost_micro_usd,
            },
            WireTurnOutcome::Failed { error } => Self::Failed(error),
            WireTurnOutcome::Interrupted => Self::Interrupted,
            WireTurnOutcome::Cancelled => Self::Cancelled,
        }
    }
}

/// Mirror of [`ResumeContext`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireResumeContext {
    /// Latest checkpoint.
    pub checkpoint: Option<Checkpoint>,
    /// Events after it.
    pub events_after: Vec<Event>,
    /// Head at read time.
    pub head: Option<Sequence>,
}

impl From<ResumeContext> for WireResumeContext {
    fn from(r: ResumeContext) -> Self {
        Self {
            checkpoint: r.checkpoint,
            events_after: r.events_after,
            head: r.head,
        }
    }
}

impl From<WireResumeContext> for ResumeContext {
    fn from(r: WireResumeContext) -> Self {
        Self {
            checkpoint: r.checkpoint,
            events_after: r.events_after,
            head: r.head,
        }
    }
}

/// Mirror of [`NewApprovalRequest`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireNewApprovalRequest {
    /// Session.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// Tool execution.
    pub tool_execution_id: Option<ToolExecutionId>,
    /// Agent.
    pub requesting_agent: AgentId,
    /// Description.
    pub action_description: String,
    /// Risk.
    pub risk_level: RiskLevel,
    /// Permissions.
    pub requested_permissions: Vec<PermissionCategory>,
    /// Redacted summary.
    pub request_payload_summary: String,
    /// Who decides.
    pub rule: ApprovalRule,
    /// Deadline.
    pub expires_at: DateTime<Utc>,
}

impl From<NewApprovalRequest> for WireNewApprovalRequest {
    fn from(r: NewApprovalRequest) -> Self {
        Self {
            session_id: r.session_id,
            turn_id: r.turn_id,
            runtime_id: r.runtime_id,
            tool_execution_id: r.tool_execution_id,
            requesting_agent: r.requesting_agent,
            action_description: r.action_description,
            risk_level: r.risk_level,
            requested_permissions: r.requested_permissions,
            request_payload_summary: r.request_payload_summary,
            rule: r.rule,
            expires_at: r.expires_at,
        }
    }
}

impl From<WireNewApprovalRequest> for NewApprovalRequest {
    fn from(r: WireNewApprovalRequest) -> Self {
        Self {
            session_id: r.session_id,
            turn_id: r.turn_id,
            runtime_id: r.runtime_id,
            tool_execution_id: r.tool_execution_id,
            requesting_agent: r.requesting_agent,
            action_description: r.action_description,
            risk_level: r.risk_level,
            requested_permissions: r.requested_permissions,
            request_payload_summary: r.request_payload_summary,
            rule: r.rule,
            expires_at: r.expires_at,
        }
    }
}

/// Mirror of [`SessionInfo`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireSessionInfo {
    /// Session.
    pub session_id: SessionId,
    /// Project.
    pub project_id: ProjectId,
    /// Configuration.
    pub config: SessionConfig,
    /// Capture policy.
    pub capture_policy: CapturePolicy,
    /// Partial stream policy.
    pub partial_stream_policy: PartialStreamPolicy,
    /// Actor.
    pub actor: Option<UserId>,
    /// Approval rule.
    pub approval_rule: ApprovalRule,
    /// Approval TTL.
    pub approval_ttl_secs: i64,
    /// Delegation depth.
    pub delegation_depth: u32,
}

impl From<SessionInfo> for WireSessionInfo {
    fn from(s: SessionInfo) -> Self {
        Self {
            session_id: s.session_id,
            project_id: s.project_id,
            config: s.config,
            capture_policy: s.capture_policy,
            partial_stream_policy: s.partial_stream_policy,
            actor: s.actor,
            approval_rule: s.approval_rule,
            approval_ttl_secs: s.approval_ttl_secs,
            delegation_depth: s.delegation_depth,
        }
    }
}

impl From<WireSessionInfo> for SessionInfo {
    fn from(s: WireSessionInfo) -> Self {
        Self {
            session_id: s.session_id,
            project_id: s.project_id,
            config: s.config,
            capture_policy: s.capture_policy,
            partial_stream_policy: s.partial_stream_policy,
            actor: s.actor,
            approval_rule: s.approval_rule,
            approval_ttl_secs: s.approval_ttl_secs,
            delegation_depth: s.delegation_depth,
        }
    }
}

/// Mirror of [`PutOutcome`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WirePutOutcome {
    /// Blob.
    pub info: BlobInfo,
    /// Newly stored.
    pub newly_stored: bool,
}

impl From<PutOutcome> for WirePutOutcome {
    fn from(p: PutOutcome) -> Self {
        Self {
            info: p.info,
            newly_stored: p.newly_stored,
        }
    }
}

impl From<WirePutOutcome> for PutOutcome {
    fn from(p: WirePutOutcome) -> Self {
        Self {
            info: p.info,
            newly_stored: p.newly_stored,
        }
    }
}

/// Mirror of [`TurnAssignment`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireAssignment {
    /// Token.
    pub token: FencingToken,
    /// Turn.
    pub turn_id: TurnId,
    /// Execution.
    pub execution_id: ExecutionId,
    /// Workspace.
    pub workspace: WorkspaceRef,
    /// Resume.
    pub resume: bool,
    /// Skills the user activated for the turn.
    #[serde(default)]
    pub activated_skills: Vec<SkillActivation>,
}

impl From<TurnAssignment> for WireAssignment {
    fn from(a: TurnAssignment) -> Self {
        Self {
            token: a.token,
            turn_id: a.turn_id,
            execution_id: a.execution_id,
            workspace: a.workspace,
            resume: a.resume,
            activated_skills: a.activated_skills,
        }
    }
}

impl From<WireAssignment> for TurnAssignment {
    fn from(a: WireAssignment) -> Self {
        Self {
            token: a.token,
            turn_id: a.turn_id,
            execution_id: a.execution_id,
            workspace: a.workspace,
            resume: a.resume,
            activated_skills: a.activated_skills,
        }
    }
}

/// A tool error that crossed the worker channel as data (the delegation
/// tools' backend runs in the control plane). Channel failures stay
/// [`WireError`]s; this is the backend's own answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireToolError {
    /// [`ToolError::InvalidArguments`].
    InvalidArguments {
        /// Message.
        message: String,
    },
    /// [`ToolError::Cancelled`].
    Cancelled,
    /// [`ToolError::TimedOut`].
    TimedOut,
    /// [`ToolError::Failed`]; executor and repository errors travel as
    /// `failed` with code `execution` / `git`.
    Failed {
        /// Code.
        code: String,
        /// Message.
        message: String,
    },
}

impl From<ToolError> for WireToolError {
    fn from(e: ToolError) -> Self {
        match e {
            ToolError::InvalidArguments(message) => Self::InvalidArguments { message },
            ToolError::Cancelled => Self::Cancelled,
            ToolError::TimedOut => Self::TimedOut,
            ToolError::Failed { code, message } => Self::Failed { code, message },
            ToolError::Execution(e) => Self::Failed {
                code: "execution".to_owned(),
                message: e.to_string(),
            },
            ToolError::Git(e) => Self::Failed {
                code: "git".to_owned(),
                message: e.to_string(),
            },
            other => Self::Failed {
                code: "tool".to_owned(),
                message: other.to_string(),
            },
        }
    }
}

impl From<WireToolError> for ToolError {
    fn from(e: WireToolError) -> Self {
        match e {
            WireToolError::InvalidArguments { message } => Self::InvalidArguments(message),
            WireToolError::Cancelled => Self::Cancelled,
            WireToolError::TimedOut => Self::TimedOut,
            WireToolError::Failed { code, message } => Self::Failed { code, message },
        }
    }
}

/// The answer to a delegation call: the backend's result or its tool error.
pub type WireToolResult<T> = Result<T, WireToolError>;

/// Mirror of [`CancelMode`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireCancelMode {
    /// Interrupt.
    Interrupt,
    /// Cancel.
    Cancel,
    /// Shutdown.
    Shutdown,
    /// Abandon.
    Abandon,
}

impl From<CancelMode> for WireCancelMode {
    fn from(m: CancelMode) -> Self {
        match m {
            CancelMode::Interrupt => Self::Interrupt,
            CancelMode::Cancel => Self::Cancel,
            CancelMode::Shutdown => Self::Shutdown,
            CancelMode::Abandon => Self::Abandon,
        }
    }
}

impl From<WireCancelMode> for CancelMode {
    fn from(m: WireCancelMode) -> Self {
        match m {
            WireCancelMode::Interrupt => Self::Interrupt,
            WireCancelMode::Cancel => Self::Cancel,
            WireCancelMode::Shutdown => Self::Shutdown,
            WireCancelMode::Abandon => Self::Abandon,
        }
    }
}

/// Mirror of [`StopResult`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WireStopResult {
    /// Not running.
    NotRunning,
    /// Stopped.
    Stopped,
    /// Forced.
    Forced,
}

impl From<StopResult> for WireStopResult {
    fn from(r: StopResult) -> Self {
        match r {
            StopResult::NotRunning => Self::NotRunning,
            StopResult::Stopped => Self::Stopped,
            StopResult::Forced => Self::Forced,
        }
    }
}

impl From<WireStopResult> for StopResult {
    fn from(r: WireStopResult) -> Self {
        match r {
            WireStopResult::NotRunning => Self::NotRunning,
            WireStopResult::Stopped => Self::Stopped,
            WireStopResult::Forced => Self::Forced,
        }
    }
}

/// Mirror of [`SteerMessage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSteer {
    /// Steering text.
    Input {
        /// Text.
        text: String,
    },
    /// Approval resolved.
    ApprovalResolved {
        /// Approval.
        approval_id: ApprovalId,
    },
}

impl From<SteerMessage> for WireSteer {
    fn from(m: SteerMessage) -> Self {
        match m {
            SteerMessage::Input(text) => Self::Input { text },
            SteerMessage::ApprovalResolved(approval_id) => Self::ApprovalResolved { approval_id },
        }
    }
}

impl From<WireSteer> for SteerMessage {
    fn from(m: WireSteer) -> Self {
        match m {
            WireSteer::Input { text } => Self::Input(text),
            WireSteer::ApprovalResolved { approval_id } => Self::ApprovalResolved(approval_id),
        }
    }
}

/// Mirror of [`HostShutdownReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct WireShutdownReport {
    /// Turns at start.
    pub turns_at_start: usize,
    /// Stopped.
    pub stopped: usize,
    /// Aborted.
    pub aborted: usize,
    /// Leaked tasks.
    pub leaked_tasks: usize,
}

impl From<HostShutdownReport> for WireShutdownReport {
    fn from(r: HostShutdownReport) -> Self {
        Self {
            turns_at_start: r.turns_at_start,
            stopped: r.stopped,
            aborted: r.aborted,
            leaked_tasks: r.leaked_tasks,
        }
    }
}

impl From<WireShutdownReport> for HostShutdownReport {
    fn from(r: WireShutdownReport) -> Self {
        Self {
            turns_at_start: r.turns_at_start,
            stopped: r.stopped,
            aborted: r.aborted,
            leaked_tasks: r.leaked_tasks,
        }
    }
}

/// Mirror of [`Settlement`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WireSettlement {
    /// Completed.
    Completed,
    /// Failed.
    Failed {
        /// Error.
        error: ErrorInfo,
    },
    /// Interrupted.
    Interrupted,
    /// Cancelled.
    Cancelled,
    /// Parked on an approval.
    AwaitingApproval {
        /// Approval.
        approval_id: ApprovalId,
    },
    /// Needs a human.
    NeedsIntervention {
        /// Why.
        reason: String,
    },
    /// Runner panicked.
    Panicked {
        /// Error.
        error: ErrorInfo,
    },
    /// Retry requested.
    RetryRequested {
        /// Error.
        error: ErrorInfo,
    },
    /// Lease lost.
    LeaseLost,
    /// Shutdown interrupted.
    ShutdownInterrupted,
    /// Abandoned.
    Abandoned,
    /// Persist failed.
    PersistFailed {
        /// Why.
        message: String,
    },
}

impl From<Settlement> for WireSettlement {
    fn from(s: Settlement) -> Self {
        match s {
            Settlement::Completed => Self::Completed,
            Settlement::Failed(error) => Self::Failed { error },
            Settlement::Interrupted => Self::Interrupted,
            Settlement::Cancelled => Self::Cancelled,
            Settlement::AwaitingApproval(approval_id) => Self::AwaitingApproval { approval_id },
            Settlement::NeedsIntervention(reason) => Self::NeedsIntervention { reason },
            Settlement::Panicked(error) => Self::Panicked { error },
            Settlement::RetryRequested(error) => Self::RetryRequested { error },
            Settlement::LeaseLost => Self::LeaseLost,
            Settlement::ShutdownInterrupted => Self::ShutdownInterrupted,
            Settlement::Abandoned => Self::Abandoned,
            Settlement::PersistFailed(message) => Self::PersistFailed { message },
        }
    }
}

impl From<WireSettlement> for Settlement {
    fn from(s: WireSettlement) -> Self {
        match s {
            WireSettlement::Completed => Self::Completed,
            WireSettlement::Failed { error } => Self::Failed(error),
            WireSettlement::Interrupted => Self::Interrupted,
            WireSettlement::Cancelled => Self::Cancelled,
            WireSettlement::AwaitingApproval { approval_id } => Self::AwaitingApproval(approval_id),
            WireSettlement::NeedsIntervention { reason } => Self::NeedsIntervention(reason),
            WireSettlement::Panicked { error } => Self::Panicked(error),
            WireSettlement::RetryRequested { error } => Self::RetryRequested(error),
            WireSettlement::LeaseLost => Self::LeaseLost,
            WireSettlement::ShutdownInterrupted => Self::ShutdownInterrupted,
            WireSettlement::Abandoned => Self::Abandoned,
            WireSettlement::PersistFailed { message } => Self::PersistFailed(message),
        }
    }
}

/// Mirror of [`TurnReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WireTurnReport {
    /// Worker.
    pub worker_id: WorkerId,
    /// Token.
    pub token: FencingToken,
    /// Turn.
    pub turn_id: TurnId,
    /// Settlement.
    pub settlement: WireSettlement,
}

impl From<TurnReport> for WireTurnReport {
    fn from(r: TurnReport) -> Self {
        Self {
            worker_id: r.worker_id,
            token: r.token,
            turn_id: r.turn_id,
            settlement: r.settlement.into(),
        }
    }
}

impl From<WireTurnReport> for TurnReport {
    fn from(r: WireTurnReport) -> Self {
        Self {
            worker_id: r.worker_id,
            token: r.token,
            turn_id: r.turn_id,
            settlement: r.settlement.into(),
        }
    }
}

/// The JSON value of a typed result (unit results are `null`).
///
/// # Errors
///
/// When the value cannot be serialized (never for craft's own types).
pub fn to_value<T: Serialize>(value: &T) -> Result<Value, WireError> {
    serde_json::to_value(value).map_err(|e| WireError::new(super::WireErrorCode::Other, e))
}

/// Decode a typed result.
///
/// # Errors
///
/// [`WireError`] with `BadRequest` when the value has the wrong shape.
pub fn from_value<T: serde::de::DeserializeOwned>(value: Value) -> Result<T, WireError> {
    serde_json::from_value(value).map_err(|e| WireError::bad_request(format!("bad payload: {e}")))
}

/// Type aliases kept for readers of the protocol: the records the worker
/// reads and writes travel in their domain serde form.
pub type WireApprovalRequest = ApprovalRequest;
/// See [`WireApprovalRequest`].
pub type WirePolicyRule = PolicyRule;

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn version_negotiation() {
        let a = VersionRange { min: 1, max: 3 };
        assert_eq!(a.negotiate(VersionRange { min: 2, max: 5 }), Some(3));
        assert_eq!(a.negotiate(VersionRange { min: 4, max: 5 }), None);
        assert_eq!(
            VersionRange::current().negotiate(VersionRange::current()),
            Some(PROTOCOL_VERSION)
        );
    }

    #[test]
    fn secret_debug_never_shows_the_value_and_compares_fully() {
        let s = Secret::new("abcdef".into());
        assert!(!format!("{s:?}").contains("abc"));
        assert!(s.matches(&Secret::new("abcdef".into())));
        assert!(!s.matches(&Secret::new("abcdeg".into())));
        assert!(!s.matches(&Secret::new("abcde".into())));
        assert!(!s.matches(&Secret::new("abcdefg".into())));
        assert!(!s.matches(&Secret::new(String::new())));
    }

    #[test]
    fn requests_round_trip() {
        let req = WorkerRequest::Release {
            token: FencingToken {
                session_id: SessionId::new(),
                runtime_id: RuntimeId::new(),
                generation: craft_domain::sequence::Generation::FIRST,
                worker_id: WorkerId::new(),
            },
        };
        let json = serde_json::to_value(&req).unwrap();
        assert_eq!(json["call"], "release");
        let back: WorkerRequest = serde_json::from_value(json).unwrap();
        assert_eq!(back.name(), "release");
        let unknown = serde_json::json!({"call": "drop_database"});
        assert!(serde_json::from_value::<WorkerRequest>(unknown).is_err());
    }
}
