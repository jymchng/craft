//! Worker-side implementations of every port the execution stack needs, each
//! forwarding over a [`ControlLink`] to the control plane. A worker process
//! holds **only** these: it has no repository, no event store and no database
//! handle, so every durable effect is decided (and fenced) by the control
//! plane (CLAUDE.md §6.1).
//!
//! | Port | Type | Notes |
//! |---|---|---|
//! | `WorkerGateway` | [`RemoteGateway`] | every method; ephemeral-only batches go as droppable notices |
//! | `WorkerDirectory` | [`RemoteDirectory`] | register binds the connection to the identity |
//! | `ConversationSource` | [`RemoteConversationSource`] | reads of assigned sessions; project files are read locally |
//! | `ToolExecutionRepo` | [`RemoteToolExecutions`] | `get` only (all the tool runtime reads) |
//! | `UnitOfWork` | [`RemoteToolCommits`] | tool-record + fenced-event batches only |
//! | `ArtifactStore` | [`RemoteArtifacts`] | put/get/stat; no delete |
//! | `ApprovalSink` (permissions) | [`RemoteApprovalSink`] | no decisions, no sweeps |
//! | `PolicyStore` | [`RemotePolicyStore`] | read-only (rules and the session's permission mode) |
//! | `SpanStore` | [`RemoteSpanStore`] | `record` only (tool spans) |
//! | `EventPublisher` (tool live output) | [`RemoteEventPublisher`] | fenced stream frames to the daemon's gateway |
//! | `ReplayRecords` | [`RemoteReplayRecords`] | plans and records of assigned sessions |
//! | `FileMutationHook` (checkpoints) | [`RemoteFileMutationHook`] | pre/post-images recorded by the control plane |
//! | `DelegationBackend` (tools) | [`RemoteDelegationBackend`] | the delegation tools' control-plane side |
//! | `MessagingBackend` (tools) | [`RemoteMessagingBackend`] | the messaging tools' control-plane side |
//! | `ProviderUsageSink` | [`RemoteUsageSink`] | |
//! | `WorkspaceRepo` | [`RemoteWorkspaces`] | `get` only |

use std::fmt;
use std::sync::Arc;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::Bytes;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    AppendOptions, ArtifactStore, BlobInfo, ByteStream, CommitReceipt, ContentHash, Page,
    PageRequest, PortError, PortResult, ProviderUsageSink, PutOutcome, ResumeContext,
    ToolExecutionRepo, TurnOutcome, UnitOfWork, WorkerGateway, WorkspaceRepo, WriteBatch, WriteOp,
};
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ExecutionLease, FencingToken, Item, NewApprovalRequest,
    ProcessRecord, ProviderInvocation, ResourceUsage, ToolExecution, UsageRecord, UsageTotals,
    Worker, Workspace,
};
use craft_domain::events::{Event, EventDurability, NewEvent};
use craft_domain::ids::{
    ApprovalId, ExecutionId, ProjectId, ProviderInvocationId, SessionId, ToolExecutionId, TurnId,
    WorkerId, WorkspaceId,
};
use craft_domain::sequence::Sequence;
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};
use craft_permissions::{
    ApprovalRecord, ApprovalSink, DecisionApplied, DecisionRequest, PolicyRule, PolicyStore,
    RequestScope, SinkError, StoreError,
};
use futures::StreamExt;
use serde::de::DeserializeOwned;

use super::error::WireError;
use super::link::ControlLink;
use super::wire::{
    WirePutOutcome, WireResumeContext, WireSessionInfo, WireToolResult, WorkerNotice,
    WorkerRequest, from_value,
};
use crate::context::{ConversationSource, SessionInfo};
use crate::seam::WorkspaceRef;
use crate::worker::{WorkerDirectory, WorkerSpec};
use craft_application::ports::{
    EventPublisher, FileMutation, FileMutationHook, ReplayPlan, ReplayRecords, SpanStore,
};
use craft_domain::entities::{PermissionMode, SpanRecord};
use craft_domain::ids::DelegationId;
use craft_domain::trace::{SpanId, TraceId};
use craft_tools::ToolError;
use craft_tools::delegation::{
    AgentType, DelegationBackend, DelegationCaller, DelegationPoll, DelegationReport,
    DelegationRequest, DelegationTicket, MessageOutcome,
};
use craft_tools::messaging::{AgentListing, MessageReceipt, MessagingBackend, OutgoingMessage};

/// Largest artifact moved over the channel in one call (the frame limit is
/// larger; base64 grows the payload by a third).
pub const MAX_REMOTE_ARTIFACT_BYTES: usize = 8 * 1024 * 1024;

async fn call<T: DeserializeOwned>(
    link: &dyn ControlLink,
    request: WorkerRequest,
) -> PortResult<T> {
    let value = link.call(request).await.map_err(WireError::into_port)?;
    from_value(value).map_err(WireError::into_port)
}

async fn call_unit(link: &dyn ControlLink, request: WorkerRequest) -> PortResult<()> {
    link.call(request)
        .await
        .map(|_| ())
        .map_err(WireError::into_port)
}

fn unsupported<T>(what: &str) -> PortResult<T> {
    Err(PortError::Unsupported(format!(
        "{what} is not available to a worker process"
    )))
}

/// Whether `event` is an ephemeral stream frame (never stored).
fn is_ephemeral(event: &NewEvent) -> bool {
    event
        .known_type()
        .is_some_and(|t| t.durability() == EventDurability::EphemeralStream)
}

// ---- gateway -------------------------------------------------------------------

/// [`WorkerGateway`] over the channel.
#[derive(Clone)]
pub struct RemoteGateway {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteGateway {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteGateway").finish_non_exhaustive()
    }
}

impl RemoteGateway {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl WorkerGateway for RemoteGateway {
    async fn heartbeat(
        &self,
        token: &FencingToken,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<ExecutionLease> {
        call(
            self.link.as_ref(),
            WorkerRequest::Heartbeat {
                token: *token,
                usage,
                current_operation,
            },
        )
        .await
    }

    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext> {
        let ctx: WireResumeContext = call(
            self.link.as_ref(),
            WorkerRequest::LoadResumeContext { token: *token },
        )
        .await?;
        Ok(ctx.into())
    }

    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        if !events.is_empty() && events.iter().all(is_ephemeral) {
            // Live-only frames: bounded and droppable (ADR 0015). A dropped
            // frame is recovered by the next durable snapshot.
            if !self.link.notify(WorkerNotice::Stream {
                token: *token,
                events,
            }) {
                tracing::debug!(
                    component = "remote_gateway",
                    "dropped ephemeral stream frames"
                );
            }
            return Ok(Vec::new());
        }
        call(
            self.link.as_ref(),
            WorkerRequest::PublishEvents {
                token: *token,
                events,
                options: options.into(),
            },
        )
        .await
    }

    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::PutItem {
                token: *token,
                item: Box::new(item),
            },
        )
        .await
    }

    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::PutProviderInvocation {
                token: *token,
                invocation: Box::new(invocation),
                expected_status,
            },
        )
        .await
    }

    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::PutToolExecution {
                token: *token,
                tool: Box::new(tool),
                expected_status,
            },
        )
        .await
    }

    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::PutProcess {
                token: *token,
                process: Box::new(process),
                expected_status,
            },
        )
        .await
    }

    async fn save_checkpoint(
        &self,
        token: &FencingToken,
        checkpoint: Checkpoint,
    ) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::SaveCheckpoint {
                token: *token,
                checkpoint: Box::new(checkpoint),
            },
        )
        .await
    }

    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        call(
            self.link.as_ref(),
            WorkerRequest::RequestApproval {
                token: *token,
                request: Box::new(request.into()),
            },
        )
        .await
    }

    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest> {
        call(
            self.link.as_ref(),
            WorkerRequest::GetApproval {
                token: *token,
                approval_id: *id,
            },
        )
        .await
    }

    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::FinishTurn {
                token: *token,
                turn_id: *turn,
                outcome: outcome.into(),
            },
        )
        .await
    }

    async fn release(&self, token: &FencingToken) -> PortResult<()> {
        call_unit(self.link.as_ref(), WorkerRequest::Release { token: *token }).await
    }

    async fn record_instruction_activations(
        &self,
        token: &FencingToken,
        activations: Vec<craft_application::ports::InstructionActivation>,
        events: Vec<NewEvent>,
    ) -> PortResult<Vec<Event>> {
        call(
            self.link.as_ref(),
            WorkerRequest::RecordInstructionActivations {
                token: *token,
                activations,
                events,
            },
        )
        .await
    }
}

// ---- directory -----------------------------------------------------------------

/// [`WorkerDirectory`] over the channel.
#[derive(Clone)]
pub struct RemoteDirectory {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteDirectory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteDirectory").finish_non_exhaustive()
    }
}

impl RemoteDirectory {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl WorkerDirectory for RemoteDirectory {
    async fn register(&self, spec: WorkerSpec) -> PortResult<Worker> {
        call(
            self.link.as_ref(),
            WorkerRequest::Register { spec: spec.into() },
        )
        .await
    }

    async fn heartbeat(
        &self,
        worker: &WorkerId,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::WorkerHeartbeat {
                worker_id: *worker,
                usage,
                current_operation,
            },
        )
        .await
    }

    async fn deregister(&self, worker: &WorkerId) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::Deregister { worker_id: *worker },
        )
        .await
    }
}

// ---- conversation --------------------------------------------------------------

/// Reads project instruction files below a workspace root. In a worker this
/// goes through the worker's own executor (the files are local to it).
#[async_trait]
pub trait ProjectFileReader: Send + Sync + fmt::Debug {
    /// See [`ConversationSource::read_project_file`].
    async fn read_project_file(
        &self,
        workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>>;
}

/// [`ConversationSource`] over the channel (durable reads) plus a local
/// [`ProjectFileReader`].
#[derive(Clone)]
pub struct RemoteConversationSource {
    link: Arc<dyn ControlLink>,
    files: Arc<dyn ProjectFileReader>,
}

impl fmt::Debug for RemoteConversationSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteConversationSource")
            .finish_non_exhaustive()
    }
}

impl RemoteConversationSource {
    /// Durable reads through `link`, files through `files`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>, files: Arc<dyn ProjectFileReader>) -> Self {
        Self { link, files }
    }
}

#[async_trait]
impl ConversationSource for RemoteConversationSource {
    async fn session_info(&self, session: &SessionId) -> PortResult<SessionInfo> {
        let info: WireSessionInfo = call(
            self.link.as_ref(),
            WorkerRequest::SessionInfo {
                session_id: *session,
            },
        )
        .await?;
        Ok(info.into())
    }

    async fn items(&self, session: &SessionId) -> PortResult<Vec<Item>> {
        call(
            self.link.as_ref(),
            WorkerRequest::Items {
                session_id: *session,
            },
        )
        .await
    }

    async fn head_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        call(
            self.link.as_ref(),
            WorkerRequest::HeadSequence {
                session_id: *session,
            },
        )
        .await
    }

    async fn instruction_activations(
        &self,
        session: &SessionId,
    ) -> PortResult<Vec<craft_application::ports::InstructionActivation>> {
        call(
            self.link.as_ref(),
            WorkerRequest::InstructionActivations {
                session_id: *session,
            },
        )
        .await
    }

    async fn provider_invocations(
        &self,
        session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        call(
            self.link.as_ref(),
            WorkerRequest::ProviderInvocations {
                session_id: *session,
                turn_id: *turn,
            },
        )
        .await
    }

    async fn read_project_file(
        &self,
        workspace: &WorkspaceRef,
        relative: &str,
        max_bytes: usize,
    ) -> PortResult<Option<String>> {
        self.files
            .read_project_file(workspace, relative, max_bytes)
            .await
    }
}

// ---- tool runtime storage ------------------------------------------------------

/// [`ToolExecutionRepo`] over the channel: `get` only.
#[derive(Clone)]
pub struct RemoteToolExecutions {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteToolExecutions {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteToolExecutions")
            .finish_non_exhaustive()
    }
}

impl RemoteToolExecutions {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl ToolExecutionRepo for RemoteToolExecutions {
    async fn create(&self, _tool: ToolExecution) -> PortResult<()> {
        unsupported("tool_executions.create")
    }

    async fn get(&self, id: &ToolExecutionId) -> PortResult<ToolExecution> {
        call(
            self.link.as_ref(),
            WorkerRequest::ToolExecutionGet { id: *id },
        )
        .await
    }

    async fn update(
        &self,
        _tool: ToolExecution,
        _expected_status: ToolExecutionStatus,
    ) -> PortResult<()> {
        unsupported("tool_executions.update")
    }

    async fn list_by_turn(&self, _turn: &TurnId) -> PortResult<Vec<ToolExecution>> {
        unsupported("tool_executions.list_by_turn")
    }

    async fn list_by_execution(
        &self,
        _execution: &ExecutionId,
        _page: &PageRequest,
    ) -> PortResult<Page<ToolExecution>> {
        unsupported("tool_executions.list_by_execution")
    }

    async fn list_incomplete(&self, _session: &SessionId) -> PortResult<Vec<ToolExecution>> {
        unsupported("tool_executions.list_incomplete")
    }
}

/// [`UnitOfWork`] over the channel for the tool runtime's commits: tool
/// execution records plus events of one session, with a fencing token. Any
/// other write is refused locally; the control plane re-checks everything.
#[derive(Clone)]
pub struct RemoteToolCommits {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteToolCommits {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteToolCommits").finish_non_exhaustive()
    }
}

impl RemoteToolCommits {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl UnitOfWork for RemoteToolCommits {
    async fn commit(&self, batch: WriteBatch) -> PortResult<CommitReceipt> {
        let mut session: Option<SessionId> = None;
        let mut records = Vec::new();
        let mut events = Vec::new();
        let mut options: Option<AppendOptions> = None;
        let mut same = |s: SessionId| -> PortResult<()> {
            match session {
                None => {
                    session = Some(s);
                    Ok(())
                }
                Some(x) if x == s => Ok(()),
                Some(_) => Err(PortError::Constraint(
                    "a worker commit touches exactly one session".to_owned(),
                )),
            }
        };
        for op in batch.into_ops() {
            match op {
                WriteOp::ToolExecution(t) => {
                    same(t.session_id)?;
                    records.push(*t);
                }
                WriteOp::AppendEvents {
                    session_id,
                    events: e,
                    options: o,
                } => {
                    same(session_id)?;
                    if options.is_some() {
                        return Err(PortError::Constraint(
                            "a worker commit has at most one event append".to_owned(),
                        ));
                    }
                    events = e;
                    options = Some(o);
                }
                _ => {
                    return Err(PortError::Unsupported(
                        "a worker may commit tool execution records and their events only"
                            .to_owned(),
                    ));
                }
            }
        }
        let Some(session_id) = session else {
            return Ok(CommitReceipt::default());
        };
        let options = options.unwrap_or_default();
        let persisted: Vec<Event> = call(
            self.link.as_ref(),
            WorkerRequest::ToolCommit {
                session_id,
                records,
                events,
                options: options.into(),
            },
        )
        .await?;
        Ok(CommitReceipt {
            events: persisted,
            ..CommitReceipt::default()
        })
    }
}

/// [`ArtifactStore`] over the channel (no delete).
#[derive(Clone)]
pub struct RemoteArtifacts {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteArtifacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteArtifacts").finish_non_exhaustive()
    }
}

impl RemoteArtifacts {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl ArtifactStore for RemoteArtifacts {
    async fn put(
        &self,
        bytes: Bytes,
        media_type: &str,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome> {
        if bytes.len() > MAX_REMOTE_ARTIFACT_BYTES {
            return Err(PortError::Constraint(format!(
                "artifact of {} bytes exceeds the worker channel limit of {MAX_REMOTE_ARTIFACT_BYTES}",
                bytes.len()
            )));
        }
        let out: WirePutOutcome = call(
            self.link.as_ref(),
            WorkerRequest::ArtifactPut {
                data: B64.encode(&bytes),
                media_type: media_type.to_owned(),
                now,
            },
        )
        .await?;
        Ok(out.into())
    }

    async fn put_stream(
        &self,
        mut stream: ByteStream,
        media_type: &str,
        max_bytes: u64,
        now: DateTime<Utc>,
    ) -> PortResult<PutOutcome> {
        let limit = usize::try_from(max_bytes)
            .unwrap_or(usize::MAX)
            .min(MAX_REMOTE_ARTIFACT_BYTES);
        let mut buf = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if buf.len() + chunk.len() > limit {
                return Err(PortError::Constraint(format!(
                    "artifact exceeds {limit} bytes"
                )));
            }
            buf.extend_from_slice(&chunk);
        }
        self.put(Bytes::from(buf), media_type, now).await
    }

    async fn get(&self, hash: &ContentHash) -> PortResult<Bytes> {
        let data: String = call(
            self.link.as_ref(),
            WorkerRequest::ArtifactGet {
                hash: hash.as_str().to_owned(),
            },
        )
        .await?;
        B64.decode(data.as_bytes())
            .map(Bytes::from)
            .map_err(|e| PortError::Corrupt(format!("artifact payload: {e}")))
    }

    async fn get_range(&self, hash: &ContentHash, offset: u64, len: u64) -> PortResult<Bytes> {
        let all = self.get(hash).await?;
        let start = usize::try_from(offset).unwrap_or(usize::MAX).min(all.len());
        let end = start
            .saturating_add(usize::try_from(len).unwrap_or(usize::MAX))
            .min(all.len());
        Ok(all.slice(start..end))
    }

    async fn open(&self, hash: &ContentHash) -> PortResult<ByteStream> {
        let all = self.get(hash).await?;
        Ok(futures::stream::once(async move { Ok(all) }).boxed())
    }

    async fn stat(&self, hash: &ContentHash) -> PortResult<Option<BlobInfo>> {
        call(
            self.link.as_ref(),
            WorkerRequest::ArtifactStat {
                hash: hash.as_str().to_owned(),
            },
        )
        .await
    }

    async fn delete(&self, _hash: &ContentHash) -> PortResult<bool> {
        unsupported("artifacts.delete")
    }
}

// ---- approvals and policy ------------------------------------------------------

/// The permission broker's [`ApprovalSink`] over the channel. Deciding and
/// sweeping approvals are control-plane decisions and are refused.
#[derive(Clone)]
pub struct RemoteApprovalSink {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteApprovalSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteApprovalSink").finish_non_exhaustive()
    }
}

impl RemoteApprovalSink {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }

    async fn sink_call<T: DeserializeOwned>(&self, request: WorkerRequest) -> Result<T, SinkError> {
        let value = self.link.call(request).await.map_err(|e| {
            if e.code == super::WireErrorCode::NotFound {
                SinkError::Backend(format!("not found: {}", e.message))
            } else {
                e.into_sink()
            }
        })?;
        from_value(value).map_err(WireError::into_sink)
    }
}

#[async_trait]
impl ApprovalSink for RemoteApprovalSink {
    async fn create(&self, record: ApprovalRecord) -> Result<(), SinkError> {
        let _: serde_json::Value = self
            .sink_call(WorkerRequest::ApprovalCreate {
                record: Box::new(record),
            })
            .await?;
        Ok(())
    }

    async fn get(&self, id: ApprovalId) -> Result<Option<ApprovalRecord>, SinkError> {
        self.sink_call(WorkerRequest::ApprovalGet { id }).await
    }

    async fn find_by_tool_execution(
        &self,
        id: ToolExecutionId,
    ) -> Result<Option<ApprovalRecord>, SinkError> {
        self.sink_call(WorkerRequest::ApprovalFindByToolExecution { id })
            .await
    }

    async fn decide_atomic(
        &self,
        _id: ApprovalId,
        _decision: DecisionRequest,
        _expected_status: craft_domain::state::ApprovalStatus,
    ) -> Result<DecisionApplied, SinkError> {
        Err(SinkError::Backend(
            "approval decisions are made by the control plane, not by a worker".to_owned(),
        ))
    }

    async fn expire_due(&self, _now: DateTime<Utc>) -> Result<Vec<ApprovalRecord>, SinkError> {
        // The daemon's approval sweeper owns expiry.
        Ok(Vec::new())
    }

    async fn cancel(
        &self,
        id: ApprovalId,
        now: DateTime<Utc>,
    ) -> Result<Option<ApprovalRecord>, SinkError> {
        self.sink_call(WorkerRequest::ApprovalCancel { id, now })
            .await
    }
}

/// [`PolicyStore`] over the channel (read-only: grants are added by the
/// control plane when an approval is decided).
#[derive(Clone)]
pub struct RemotePolicyStore {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemotePolicyStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemotePolicyStore").finish_non_exhaustive()
    }
}

impl RemotePolicyStore {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl PolicyStore for RemotePolicyStore {
    async fn rules_for(&self, scope: &RequestScope) -> Result<Vec<PolicyRule>, StoreError> {
        let value = self
            .link
            .call(WorkerRequest::PolicyRulesFor {
                scope: scope.clone(),
            })
            .await
            .map_err(WireError::into_store)?;
        from_value(value).map_err(WireError::into_store)
    }

    async fn add_rules(&self, _rules: Vec<PolicyRule>) -> Result<(), StoreError> {
        Err(StoreError(
            "policy grants are written by the control plane, not by a worker".to_owned(),
        ))
    }

    async fn permission_mode(&self, scope: &RequestScope) -> Result<PermissionMode, StoreError> {
        // Never the trait's `Default` fallback: the mode is durable session
        // state and a failed read fails the evaluation closed.
        let value = self
            .link
            .call(WorkerRequest::PolicyPermissionMode {
                scope: scope.clone(),
            })
            .await
            .map_err(WireError::into_store)?;
        from_value(value).map_err(WireError::into_store)
    }
}

// ---- live tool output ----------------------------------------------------------

/// The tool runtime's [`EventPublisher`] in a worker process: live output
/// (`tool.execution.output`) goes to the daemon's fenced gateway as stream
/// frames, carrying the tool call's fencing token, exactly as the daemon's
/// own `StoreEventPublisher` hands it to the same gateway in-process. A batch
/// without a fencing token is dropped: who is streaming into the session
/// could not be established. The tool runtime publishes nothing durable
/// through this port (its records and events go through
/// [`RemoteToolCommits`]); a durable batch is forwarded as a fenced
/// `publish_events` call all the same.
#[derive(Clone)]
pub struct RemoteEventPublisher {
    gateway: RemoteGateway,
}

impl fmt::Debug for RemoteEventPublisher {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteEventPublisher")
            .finish_non_exhaustive()
    }
}

impl RemoteEventPublisher {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self {
            gateway: RemoteGateway::new(link),
        }
    }
}

#[async_trait]
impl EventPublisher for RemoteEventPublisher {
    async fn publish(
        &self,
        _session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        let Some(token) = options.fencing else {
            tracing::debug!(
                component = "remote_publisher",
                dropped = events.len(),
                "dropping live output published without a fencing token"
            );
            return Ok(Vec::new());
        };
        self.gateway.publish_events(&token, events, options).await
    }

    async fn notify_committed(&self, _events: &[Event]) {}
}

// ---- checkpoints ---------------------------------------------------------------

/// [`FileMutationHook`] over the channel: the control plane records the
/// pre- and post-images (it reads the workspace on the same host, through
/// its symlink-safe workspace file access). Fail-open like every hook: an
/// error is logged and only makes the change not restorable.
#[derive(Clone)]
pub struct RemoteFileMutationHook {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteFileMutationHook {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteFileMutationHook")
            .finish_non_exhaustive()
    }
}

impl RemoteFileMutationHook {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }

    async fn forward(&self, request: WorkerRequest) {
        let name = request.name();
        if let Err(e) = self.link.call(request).await {
            tracing::debug!(
                component = "remote_file_hook",
                call = name,
                error = %e,
                "file snapshot not recorded; the change is not restorable"
            );
        }
    }
}

#[async_trait]
impl FileMutationHook for RemoteFileMutationHook {
    async fn before_mutation(&self, mutation: &FileMutation) {
        self.forward(WorkerRequest::FileMutationBefore {
            mutation: Box::new(mutation.clone()),
        })
        .await;
    }

    async fn after_mutation(&self, mutation: &FileMutation) {
        self.forward(WorkerRequest::FileMutationAfter {
            mutation: Box::new(mutation.clone()),
        })
        .await;
    }
}

// ---- trace, replay, delegation -------------------------------------------------

/// [`SpanStore`] over the channel: the stack only records tool spans; trace
/// reads are served by the control plane to clients, never to a worker.
#[derive(Clone)]
pub struct RemoteSpanStore {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteSpanStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteSpanStore").finish_non_exhaustive()
    }
}

impl RemoteSpanStore {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl SpanStore for RemoteSpanStore {
    async fn record(&self, span: SpanRecord) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::SpanRecord {
                span: Box::new(span),
            },
        )
        .await
    }

    async fn list_trace(
        &self,
        _trace: &TraceId,
        _page: &PageRequest,
    ) -> PortResult<Page<SpanRecord>> {
        unsupported("spans.list_trace")
    }

    async fn get(&self, _span: &SpanId, _trace: Option<&TraceId>) -> PortResult<SpanRecord> {
        unsupported("spans.get")
    }

    async fn children(
        &self,
        _trace: &TraceId,
        _parent: &SpanId,
        _limit: u32,
    ) -> PortResult<Vec<SpanRecord>> {
        unsupported("spans.children")
    }

    async fn list_by_session(
        &self,
        _session: &SessionId,
        _page: &PageRequest,
    ) -> PortResult<Page<SpanRecord>> {
        unsupported("spans.list_by_session")
    }
}

/// [`ReplayRecords`] over the channel (the replay-aware runner's reads).
#[derive(Clone)]
pub struct RemoteReplayRecords {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteReplayRecords {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteReplayRecords")
            .finish_non_exhaustive()
    }
}

impl RemoteReplayRecords {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl ReplayRecords for RemoteReplayRecords {
    async fn plan_for_execution(&self, execution: &ExecutionId) -> PortResult<Option<ReplayPlan>> {
        call(
            self.link.as_ref(),
            WorkerRequest::ReplayPlan {
                execution_id: *execution,
            },
        )
        .await
    }

    async fn tool_execution(&self, id: &ToolExecutionId) -> PortResult<Option<ToolExecution>> {
        call(
            self.link.as_ref(),
            WorkerRequest::ReplayToolExecution { id: *id },
        )
        .await
    }
}

/// [`DelegationBackend`] over the channel: the delegation tools run in the
/// worker, their control-plane operations (child sessions, results, steering)
/// in the daemon. The agent types are the worker's own copy of the daemon's
/// list (both are built from the same source).
#[derive(Clone)]
pub struct RemoteDelegationBackend {
    link: Arc<dyn ControlLink>,
    agent_types: Vec<AgentType>,
}

impl fmt::Debug for RemoteDelegationBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteDelegationBackend")
            .field("agent_types", &self.agent_types.len())
            .finish_non_exhaustive()
    }
}

impl RemoteDelegationBackend {
    /// Forward through `link`, offering `agent_types`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>, agent_types: Vec<AgentType>) -> Self {
        Self { link, agent_types }
    }

    async fn tool_call<T: DeserializeOwned>(&self, request: WorkerRequest) -> Result<T, ToolError> {
        let channel = |e: WireError| {
            ToolError::failed(
                "worker_channel",
                format!("the control plane could not be reached: {e}"),
            )
        };
        let value = self.link.call(request).await.map_err(channel)?;
        let answer: WireToolResult<T> = from_value(value).map_err(channel)?;
        answer.map_err(ToolError::from)
    }
}

#[async_trait]
impl DelegationBackend for RemoteDelegationBackend {
    fn agent_types(&self) -> Vec<AgentType> {
        self.agent_types.clone()
    }

    async fn delegate(
        &self,
        caller: &DelegationCaller,
        request: DelegationRequest,
    ) -> Result<DelegationTicket, ToolError> {
        self.tool_call(WorkerRequest::Delegate {
            caller: *caller,
            request: Box::new(request),
        })
        .await
    }

    async fn take_result(
        &self,
        caller: &DelegationCaller,
        delegation: &DelegationId,
    ) -> Result<DelegationPoll, ToolError> {
        self.tool_call(WorkerRequest::DelegationTakeResult {
            caller: *caller,
            delegation_id: *delegation,
        })
        .await
    }

    async fn status(
        &self,
        caller: &DelegationCaller,
        delegation: Option<&DelegationId>,
    ) -> Result<Vec<DelegationReport>, ToolError> {
        self.tool_call(WorkerRequest::DelegationStatus {
            caller: *caller,
            delegation_id: delegation.copied(),
        })
        .await
    }

    async fn message(
        &self,
        caller: &DelegationCaller,
        delegation: &DelegationId,
        message: String,
    ) -> Result<MessageOutcome, ToolError> {
        self.tool_call(WorkerRequest::DelegationMessage {
            caller: *caller,
            delegation_id: *delegation,
            message,
        })
        .await
    }
}

/// [`MessagingBackend`] over the channel: the messaging tools run in the
/// worker, message delivery in the daemon (WP11).
#[derive(Clone)]
pub struct RemoteMessagingBackend {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteMessagingBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteMessagingBackend")
            .finish_non_exhaustive()
    }
}

impl RemoteMessagingBackend {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }

    async fn tool_call<T: DeserializeOwned>(&self, request: WorkerRequest) -> Result<T, ToolError> {
        let channel = |e: WireError| {
            ToolError::failed(
                "worker_channel",
                format!("the control plane could not be reached: {e}"),
            )
        };
        let value = self.link.call(request).await.map_err(channel)?;
        let answer: WireToolResult<T> = from_value(value).map_err(channel)?;
        answer.map_err(ToolError::from)
    }
}

#[async_trait]
impl MessagingBackend for RemoteMessagingBackend {
    async fn send(
        &self,
        caller: &DelegationCaller,
        message: OutgoingMessage,
    ) -> Result<MessageReceipt, ToolError> {
        self.tool_call(WorkerRequest::MessageSend {
            caller: *caller,
            message,
        })
        .await
    }

    async fn list(&self, caller: &DelegationCaller) -> Result<AgentListing, ToolError> {
        self.tool_call(WorkerRequest::MessageListAgents { caller: *caller })
            .await
    }
}

// ---- usage and workspaces ------------------------------------------------------

/// [`ProviderUsageSink`] over the channel.
#[derive(Clone)]
pub struct RemoteUsageSink {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteUsageSink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteUsageSink").finish_non_exhaustive()
    }
}

impl RemoteUsageSink {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl ProviderUsageSink for RemoteUsageSink {
    async fn record_usage(
        &self,
        record: UsageRecord,
        invocation: Option<ProviderInvocationId>,
    ) -> PortResult<()> {
        call_unit(
            self.link.as_ref(),
            WorkerRequest::UsageRecord {
                record: Box::new(record),
                invocation,
            },
        )
        .await
    }

    async fn session_totals(&self, session: &SessionId) -> PortResult<UsageTotals> {
        call(
            self.link.as_ref(),
            WorkerRequest::UsageSessionTotals {
                session_id: *session,
            },
        )
        .await
    }
}

/// [`WorkspaceRepo`] over the channel: `get` only.
#[derive(Clone)]
pub struct RemoteWorkspaces {
    link: Arc<dyn ControlLink>,
}

impl fmt::Debug for RemoteWorkspaces {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RemoteWorkspaces").finish_non_exhaustive()
    }
}

impl RemoteWorkspaces {
    /// Forward through `link`.
    #[must_use]
    pub fn new(link: Arc<dyn ControlLink>) -> Self {
        Self { link }
    }
}

#[async_trait]
impl WorkspaceRepo for RemoteWorkspaces {
    async fn create(&self, _workspace: Workspace) -> PortResult<()> {
        unsupported("workspaces.create")
    }

    async fn update(&self, _workspace: Workspace) -> PortResult<()> {
        unsupported("workspaces.update")
    }

    async fn get(&self, id: &WorkspaceId) -> PortResult<Workspace> {
        call(
            self.link.as_ref(),
            WorkerRequest::WorkspaceGet { workspace_id: *id },
        )
        .await
    }

    async fn list_by_project(
        &self,
        _project: &ProjectId,
        _page: &PageRequest,
    ) -> PortResult<Page<Workspace>> {
        unsupported("workspaces.list_by_project")
    }

    async fn delete(&self, _id: &WorkspaceId) -> PortResult<()> {
        unsupported("workspaces.delete")
    }
}
