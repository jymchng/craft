//! The control-plane side of the worker channel: authentication, binding a
//! connection to one worker identity, and serving every call a worker makes
//! against the control plane's own ports.
//!
//! # Authorization model
//!
//! 1. **Connection**: the transport (a 0600 unix socket whose peer uid the
//!    daemon checks) plus a per-spawn secret compared in constant time
//!    ([`WorkerBinding::authenticate`]). A slot accepts one live connection.
//! 2. **Identity**: the first `register` binds the connection's slot to the
//!    worker id the directory assigns; later registrations must name that id.
//!    Every call that names a worker (tokens, heartbeats, reports) must name
//!    the bound one, otherwise it is refused as **fenced**.
//! 3. **Turn scope**: gateway writes are fenced by the [`WorkerGateway`]
//!    (lease, generation, worker, session). Reads and the tool-runtime
//!    commits are allowed only for sessions currently handed to this worker
//!    (tracked by its [`RemoteWorkerEndpoint`]), tool commits additionally
//!    carry a token validated against the lease and runtime.
//! 4. **No control-plane decisions**: a worker cannot decide approvals, sweep
//!    them, add policy rules, delete artifacts or write records other than
//!    its tool executions, events and tool spans. Delegation calls are made
//!    on behalf of a tool invocation of an assigned session: the named tool
//!    execution must exist and belong to that session and turn; the
//!    orchestration service then applies its own rules (depth, budgets,
//!    ownership of the delegation).

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as B64;
use bytes::Bytes;
use craft_application::ports::{
    ArtifactStore, ContentHash, PortError, PortResult, ProviderUsageSink, WorkerGateway, WriteBatch,
};
use craft_application::ports::{FileMutation, FileMutationHook, ReplayRecords};
use craft_application::services::Ports;
use craft_domain::clock::Clock;
use craft_domain::entities::FencingToken;
use craft_domain::ids::{SessionId, WorkerId};
use craft_permissions::{ApprovalSink, PolicyStore};
use craft_tools::delegation::{DelegationBackend, DelegationCaller};
use craft_tools::messaging::MessagingBackend;
use serde_json::Value;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::mpsc;

use super::endpoint::{EndpointConfig, RemoteWorkerEndpoint};
use super::error::{WireError, WireErrorCode};
use super::handshake::{self, HandshakeError};
use super::peer::{Inbound, PeerConfig, RpcPeer};
use super::wire::{
    Hello, VersionRange, Welcome, WireSessionInfo, WireToolError, WorkerNotice, WorkerRequest,
    WorkerSettings, from_value, to_value,
};
use crate::context::ConversationSource;
use crate::worker::fenced::fenced;
use crate::worker::{HostEvent, WorkerDirectory, WorkerEndpoint};

/// Everything the control plane serves to workers.
#[derive(Clone)]
pub struct ControlServices {
    /// Application ports (fence checks, tool records, workspaces, commits).
    pub ports: Ports,
    /// Domain clock.
    pub clock: Arc<dyn Clock>,
    /// The fenced gateway (the same one the in-process worker uses).
    pub gateway: Arc<dyn WorkerGateway>,
    /// Worker registration.
    pub directory: Arc<dyn WorkerDirectory>,
    /// Durable conversation reads.
    pub conversation: Arc<dyn ConversationSource>,
    /// Blob storage.
    pub artifacts: Arc<dyn ArtifactStore>,
    /// The durable approval sink of the permission broker.
    pub approvals: Arc<dyn ApprovalSink>,
    /// Policy rules.
    pub policies: Arc<dyn PolicyStore>,
    /// Provider usage.
    pub usage: Arc<dyn ProviderUsageSink>,
    /// Replay plans and records (`None`: replay calls are refused).
    pub replay: Option<Arc<dyn ReplayRecords>>,
    /// The delegation tools' control-plane operations (`None`: refused).
    pub delegation: Option<Arc<dyn DelegationBackend>>,
    /// The messaging tools' control-plane operations (`None`: refused).
    pub messaging: Option<Arc<dyn MessagingBackend>>,
    /// Checkpoints: the file-mutation recorder (`None`: snapshots are
    /// disabled; the calls succeed and record nothing).
    pub file_hook: Option<Arc<dyn FileMutationHook>>,
}

impl fmt::Debug for ControlServices {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ControlServices").finish_non_exhaustive()
    }
}

/// Where workers become schedulable (the supervisor in a daemon).
#[async_trait]
pub trait EndpointRegistry: Send + Sync + fmt::Debug {
    /// The channel worker reports go to.
    fn host_events(&self) -> mpsc::Sender<HostEvent>;
    /// A worker registered (or re-registered): make it schedulable.
    async fn worker_ready(&self, endpoint: Arc<dyn WorkerEndpoint>);
    /// A worker is gone: stop scheduling onto it.
    fn worker_gone(&self, worker: &WorkerId);
}

#[async_trait]
impl EndpointRegistry for crate::supervisor::RuntimeSupervisor {
    fn host_events(&self) -> mpsc::Sender<HostEvent> {
        crate::supervisor::RuntimeSupervisor::host_events(self)
    }

    async fn worker_ready(&self, endpoint: Arc<dyn WorkerEndpoint>) {
        self.register_worker(endpoint).await;
    }

    fn worker_gone(&self, worker: &WorkerId) {
        self.unregister_worker(worker);
    }
}

#[derive(Default)]
struct BindingState {
    worker: Option<WorkerId>,
    endpoint: Option<RemoteWorkerEndpoint>,
    peer: Option<Arc<RpcPeer>>,
    revoked: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// One spawn slot: the secret a worker process must present, and the
/// identity and endpoint it is bound to. Survives reconnects of the same
/// process; revoked when the process is gone.
pub struct WorkerBinding {
    slot: String,
    secret: super::wire::Secret,
    services: Arc<ControlServices>,
    registry: Arc<dyn EndpointRegistry>,
    endpoint_config: EndpointConfig,
    state: Mutex<BindingState>,
}

impl fmt::Debug for WorkerBinding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let st = lock(&self.state);
        f.debug_struct("WorkerBinding")
            .field("slot", &self.slot)
            .field("worker", &st.worker)
            .field("revoked", &st.revoked)
            .finish_non_exhaustive()
    }
}

impl WorkerBinding {
    /// A slot expecting `secret`.
    #[must_use]
    pub fn new(
        slot: impl Into<String>,
        secret: super::wire::Secret,
        services: Arc<ControlServices>,
        registry: Arc<dyn EndpointRegistry>,
        endpoint_config: EndpointConfig,
    ) -> Arc<Self> {
        Arc::new(Self {
            slot: slot.into(),
            secret,
            services,
            registry,
            endpoint_config,
            state: Mutex::new(BindingState::default()),
        })
    }

    /// The slot name.
    #[must_use]
    pub fn slot(&self) -> &str {
        &self.slot
    }

    /// The bound worker identity, once registered.
    #[must_use]
    pub fn worker_id(&self) -> Option<WorkerId> {
        lock(&self.state).worker
    }

    /// The endpoint, once registered.
    #[must_use]
    pub fn endpoint(&self) -> Option<RemoteWorkerEndpoint> {
        lock(&self.state).endpoint.clone()
    }

    /// Whether a live connection is attached.
    #[must_use]
    pub fn is_connected(&self) -> bool {
        lock(&self.state)
            .peer
            .as_ref()
            .is_some_and(|p| !p.is_closed())
    }

    /// Check a `Hello` against this slot.
    ///
    /// # Errors
    ///
    /// `Unauthenticated` for a wrong secret, a revoked slot, a slot with a
    /// live connection, or a resume naming another identity.
    pub fn authenticate(&self, hello: &Hello) -> Result<(), WireError> {
        let refuse = |why: &str| Err(WireError::new(WireErrorCode::Unauthenticated, why));
        if !self.secret.matches(&hello.secret) {
            return refuse("invalid registration secret");
        }
        let st = lock(&self.state);
        if st.revoked {
            return refuse("this worker slot was revoked");
        }
        if st.peer.as_ref().is_some_and(|p| !p.is_closed()) {
            return refuse("this worker slot already has a live connection");
        }
        match (st.worker, hello.resume) {
            (None, None) => Ok(()),
            (Some(bound), Some(resume)) if bound == resume => Ok(()),
            (Some(_), None) => refuse("this worker slot is bound; resume with its identity"),
            _ => refuse("resume identity does not match this worker slot"),
        }
    }

    /// Attach an established channel (first contact or reconnect).
    pub fn attach(&self, peer: Arc<RpcPeer>) {
        let mut st = lock(&self.state);
        if let Some(ep) = &st.endpoint {
            ep.attach(Arc::clone(&peer));
        }
        st.peer = Some(peer);
    }

    /// The inbound handler for a connection of this slot.
    #[must_use]
    pub fn handler(self: &Arc<Self>) -> Arc<dyn Inbound> {
        Arc::new(ConnectionHandler {
            binding: Arc::clone(self),
        })
    }

    /// The worker process is gone: every turn it held goes to recovery, the
    /// worker is no longer scheduled and its record goes offline. Idempotent.
    pub async fn revoke(&self) {
        let (worker, endpoint, peer) = {
            let mut st = lock(&self.state);
            if st.revoked {
                return;
            }
            st.revoked = true;
            (st.worker, st.endpoint.clone(), st.peer.take())
        };
        if let Some(w) = worker {
            self.registry.worker_gone(&w);
        }
        if let Some(ep) = endpoint {
            ep.declare_dead().await;
        }
        if let Some(p) = peer {
            let _ = p.close(Duration::from_millis(500)).await;
        }
        if let Some(w) = worker
            && let Err(e) = self.services.directory.deregister(&w).await
        {
            tracing::debug!(component = "worker_channel", error = %e, "deregistering a lost worker failed");
        }
    }

    fn bound(&self) -> Result<(WorkerId, RemoteWorkerEndpoint), WireError> {
        let st = lock(&self.state);
        match (st.worker, &st.endpoint) {
            (Some(w), Some(ep)) => Ok((w, ep.clone())),
            _ => Err(WireError::bad_request("register first")),
        }
    }

    fn check_worker(&self, worker: &WorkerId) -> Result<RemoteWorkerEndpoint, WireError> {
        let (bound, ep) = self.bound()?;
        if *worker == bound {
            Ok(ep)
        } else {
            Err(WireError::fenced(
                "the worker named in the call is not the worker bound to this connection",
            ))
        }
    }

    fn check_token(&self, token: &FencingToken) -> Result<RemoteWorkerEndpoint, WireError> {
        self.check_worker(&token.worker_id)
    }

    fn check_session(&self, session: &SessionId) -> Result<RemoteWorkerEndpoint, WireError> {
        let (_, ep) = self.bound()?;
        if ep.runs_session(session) {
            Ok(ep)
        } else {
            Err(WireError::fenced(
                "the session is not assigned to this worker",
            ))
        }
    }

    async fn register(&self, spec: super::wire::WireWorkerSpec) -> Result<Value, WireError> {
        let bound = {
            let st = lock(&self.state);
            if st.revoked {
                return Err(WireError::new(
                    WireErrorCode::Unauthenticated,
                    "this worker slot was revoked",
                ));
            }
            st.worker
        };
        if spec.existing_id != bound {
            return Err(WireError::fenced(
                "registration identity does not match this worker slot",
            ));
        }
        let capacity = spec.max_runtimes;
        let worker = self
            .services
            .directory
            .register(spec.into())
            .await
            .map_err(WireError::from)?;
        let endpoint = {
            let mut st = lock(&self.state);
            if st.worker.is_none() {
                st.worker = Some(worker.id);
            }
            let ep = st.endpoint.get_or_insert_with(|| {
                RemoteWorkerEndpoint::new(
                    worker.id,
                    capacity,
                    self.registry.host_events(),
                    self.endpoint_config.clone(),
                )
            });
            let ep = ep.clone();
            // Same critical section as `attach`: whichever runs second sees
            // both the endpoint and the channel.
            if let Some(p) = &st.peer {
                ep.attach(Arc::clone(p));
            }
            ep
        };
        tracing::info!(
            component = "worker_channel",
            slot = %self.slot,
            worker_id = %worker.id,
            "worker registered"
        );
        self.registry.worker_ready(Arc::new(endpoint)).await;
        to_value(&worker)
    }
}

/// Validate `token` against the durable lease and runtime (the same check
/// the gateway runs before its writes).
async fn check_fence(ports: &Ports, clock: &dyn Clock, token: &FencingToken) -> PortResult<()> {
    match ports.leases.validate(token, clock.now()).await {
        Ok(_) => {}
        Err(PortError::Conflict {
            expected, actual, ..
        }) => return Err(fenced(format!("{expected}; {actual}"))),
        Err(PortError::NotFound { .. }) => return Err(fenced("no execution lease")),
        Err(other) => return Err(other),
    }
    let runtime = match ports.runtimes.get(&token.runtime_id).await {
        Ok(r) => r,
        Err(PortError::NotFound { .. }) => return Err(fenced("runtime does not exist")),
        Err(other) => return Err(other),
    };
    if runtime.session_id != token.session_id
        || runtime.generation != token.generation
        || runtime.worker_id != Some(token.worker_id)
    {
        return Err(fenced("the token does not match the current runtime"));
    }
    if !runtime.status.accepts_worker_writes() {
        return Err(fenced(format!("runtime is {}", runtime.status)));
    }
    Ok(())
}

struct ConnectionHandler {
    binding: Arc<WorkerBinding>,
}

fn port<T: serde::Serialize>(r: PortResult<T>) -> Result<Value, WireError> {
    match r {
        Ok(v) => to_value(&v),
        Err(e) => Err(WireError::from(e)),
    }
}

#[async_trait]
impl Inbound for ConnectionHandler {
    async fn request(&self, body: Value) -> Result<Value, WireError> {
        let request: WorkerRequest = from_value(body)?;
        let name = request.name();
        let result = self.dispatch(request).await;
        if let Err(e) = &result
            && !matches!(e.code, WireErrorCode::NotFound | WireErrorCode::Fenced)
        {
            tracing::debug!(component = "worker_channel", call = name, error = %e, "worker call failed");
        }
        result
    }

    async fn notice(&self, body: Value) {
        let Ok(notice) = from_value::<WorkerNotice>(body) else {
            return;
        };
        match notice {
            WorkerNotice::Stream { token, events } => {
                if self.binding.check_token(&token).is_err() {
                    return;
                }
                // The gateway routes ephemeral frames to the live sink with
                // its cached fence check; nothing is stored.
                if let Err(e) = self
                    .binding
                    .services
                    .gateway
                    .publish_events(
                        &token,
                        events,
                        craft_application::ports::AppendOptions::default(),
                    )
                    .await
                {
                    tracing::debug!(component = "worker_channel", error = %e, "stream frames refused");
                }
            }
        }
    }
}

impl ConnectionHandler {
    #[allow(clippy::too_many_lines)]
    async fn dispatch(&self, request: WorkerRequest) -> Result<Value, WireError> {
        let b = &self.binding;
        let s = &b.services;
        match request {
            // -- directory --
            WorkerRequest::Register { spec } => b.register(spec).await,
            WorkerRequest::WorkerHeartbeat {
                worker_id,
                usage,
                current_operation,
            } => {
                b.check_worker(&worker_id)?;
                port(
                    s.directory
                        .heartbeat(&worker_id, usage, current_operation)
                        .await,
                )
            }
            WorkerRequest::Deregister { worker_id } => {
                b.check_worker(&worker_id)?;
                port(s.directory.deregister(&worker_id).await)
            }
            // -- gateway --
            WorkerRequest::Heartbeat {
                token,
                usage,
                current_operation,
            } => {
                b.check_token(&token)?;
                port(s.gateway.heartbeat(&token, usage, current_operation).await)
            }
            WorkerRequest::LoadResumeContext { token } => {
                b.check_token(&token)?;
                let ctx = s
                    .gateway
                    .load_resume_context(&token)
                    .await
                    .map_err(WireError::from)?;
                to_value(&super::wire::WireResumeContext::from(ctx))
            }
            WorkerRequest::PublishEvents {
                token,
                events,
                options,
            } => {
                b.check_token(&token)?;
                port(
                    s.gateway
                        .publish_events(&token, events, options.into())
                        .await,
                )
            }
            WorkerRequest::RecordInstructionActivations {
                token,
                activations,
                events,
            } => {
                b.check_token(&token)?;
                port(
                    s.gateway
                        .record_instruction_activations(&token, activations, events)
                        .await,
                )
            }
            WorkerRequest::PutItem { token, item } => {
                b.check_token(&token)?;
                port(s.gateway.put_item(&token, *item).await)
            }
            WorkerRequest::PutProviderInvocation {
                token,
                invocation,
                expected_status,
            } => {
                b.check_token(&token)?;
                port(
                    s.gateway
                        .put_provider_invocation(&token, *invocation, expected_status)
                        .await,
                )
            }
            WorkerRequest::PutToolExecution {
                token,
                tool,
                expected_status,
            } => {
                b.check_token(&token)?;
                port(
                    s.gateway
                        .put_tool_execution(&token, *tool, expected_status)
                        .await,
                )
            }
            WorkerRequest::PutProcess {
                token,
                process,
                expected_status,
            } => {
                b.check_token(&token)?;
                port(
                    s.gateway
                        .put_process(&token, *process, expected_status)
                        .await,
                )
            }
            WorkerRequest::SaveCheckpoint { token, checkpoint } => {
                b.check_token(&token)?;
                port(s.gateway.save_checkpoint(&token, *checkpoint).await)
            }
            WorkerRequest::RequestApproval { token, request } => {
                b.check_token(&token)?;
                port(s.gateway.request_approval(&token, (*request).into()).await)
            }
            WorkerRequest::GetApproval { token, approval_id } => {
                b.check_token(&token)?;
                port(s.gateway.get_approval(&token, &approval_id).await)
            }
            WorkerRequest::FinishTurn {
                token,
                turn_id,
                outcome,
            } => {
                b.check_token(&token)?;
                port(
                    s.gateway
                        .finish_turn(&token, &turn_id, outcome.into())
                        .await,
                )
            }
            WorkerRequest::Release { token } => {
                b.check_token(&token)?;
                port(s.gateway.release(&token).await)
            }
            // -- reports --
            WorkerRequest::TurnEnded { report } => {
                let ep = b.check_worker(&report.worker_id)?;
                b.check_token(&report.token)?;
                ep.forward_report(report.into()).await;
                Ok(Value::Null)
            }
            // -- conversation --
            WorkerRequest::SessionInfo { session_id } => {
                b.check_session(&session_id)?;
                let info = s
                    .conversation
                    .session_info(&session_id)
                    .await
                    .map_err(WireError::from)?;
                to_value(&WireSessionInfo::from(info))
            }
            WorkerRequest::Items { session_id } => {
                b.check_session(&session_id)?;
                port(s.conversation.items(&session_id).await)
            }
            WorkerRequest::HeadSequence { session_id } => {
                b.check_session(&session_id)?;
                port(s.conversation.head_sequence(&session_id).await)
            }
            WorkerRequest::InstructionActivations { session_id } => {
                b.check_session(&session_id)?;
                port(s.conversation.instruction_activations(&session_id).await)
            }
            WorkerRequest::ProviderInvocations {
                session_id,
                turn_id,
            } => {
                b.check_session(&session_id)?;
                port(
                    s.conversation
                        .provider_invocations(&session_id, &turn_id)
                        .await,
                )
            }
            // -- tool runtime storage --
            WorkerRequest::ToolExecutionGet { id } => {
                let record = s
                    .ports
                    .tool_executions
                    .get(&id)
                    .await
                    .map_err(WireError::from)?;
                b.check_session(&record.session_id)?;
                to_value(&record)
            }
            WorkerRequest::ToolCommit {
                session_id,
                records,
                events,
                options,
            } => self.tool_commit(session_id, records, events, options).await,
            WorkerRequest::ArtifactPut {
                data,
                media_type,
                now,
            } => {
                b.bound()?;
                let bytes = B64
                    .decode(data.as_bytes())
                    .map_err(|e| WireError::bad_request(format!("artifact payload: {e}")))?;
                let out = s
                    .artifacts
                    .put(Bytes::from(bytes), &media_type, now)
                    .await
                    .map_err(WireError::from)?;
                to_value(&super::wire::WirePutOutcome::from(out))
            }
            WorkerRequest::ArtifactGet { hash } => {
                b.bound()?;
                let hash = ContentHash::new(hash).map_err(WireError::bad_request)?;
                let bytes = s.artifacts.get(&hash).await.map_err(WireError::from)?;
                if bytes.len() > super::client::MAX_REMOTE_ARTIFACT_BYTES {
                    return Err(WireError::new(
                        WireErrorCode::Constraint,
                        "artifact exceeds the worker channel limit",
                    ));
                }
                to_value(&B64.encode(&bytes))
            }
            WorkerRequest::ArtifactStat { hash } => {
                b.bound()?;
                let hash = ContentHash::new(hash).map_err(WireError::bad_request)?;
                port(s.artifacts.stat(&hash).await)
            }
            // -- approvals --
            WorkerRequest::ApprovalCreate { record } => {
                b.check_session(&record.request.session_id)?;
                if let Some(token) = &record.fencing {
                    b.check_token(token)?;
                    check_fence(&s.ports, s.clock.as_ref(), token)
                        .await
                        .map_err(WireError::from)?;
                }
                s.approvals.create(*record).await.map_err(WireError::from)?;
                Ok(Value::Null)
            }
            WorkerRequest::ApprovalGet { id } => {
                let found = s.approvals.get(id).await.map_err(WireError::from)?;
                if let Some(r) = &found {
                    b.check_session(&r.request.session_id)?;
                }
                to_value(&found)
            }
            WorkerRequest::ApprovalFindByToolExecution { id } => {
                let found = s
                    .approvals
                    .find_by_tool_execution(id)
                    .await
                    .map_err(WireError::from)?;
                if let Some(r) = &found {
                    b.check_session(&r.request.session_id)?;
                }
                to_value(&found)
            }
            WorkerRequest::ApprovalCancel { id, now } => {
                let Some(current) = s.approvals.get(id).await.map_err(WireError::from)? else {
                    return to_value(&Option::<()>::None);
                };
                b.check_session(&current.request.session_id)?;
                let r = s.approvals.cancel(id, now).await.map_err(WireError::from)?;
                to_value(&r)
            }
            // -- policy --
            WorkerRequest::PolicyRulesFor { scope } => {
                b.check_session(&scope.session_id)?;
                let rules = s
                    .policies
                    .rules_for(&scope)
                    .await
                    .map_err(WireError::from)?;
                to_value(&rules)
            }
            WorkerRequest::PolicyPermissionMode { scope } => {
                b.check_session(&scope.session_id)?;
                let mode = s
                    .policies
                    .permission_mode(&scope)
                    .await
                    .map_err(WireError::from)?;
                to_value(&mode)
            }
            // -- trace --
            WorkerRequest::SpanRecord { span } => {
                let session = span
                    .session_id
                    .ok_or_else(|| WireError::bad_request("a worker span must name its session"))?;
                b.check_session(&session)?;
                port(s.ports.spans.record(*span).await)
            }
            // -- replay --
            WorkerRequest::ReplayPlan { execution_id } => {
                let replay = s.replay.as_ref().ok_or_else(|| {
                    WireError::new(WireErrorCode::Unsupported, "replay is not available")
                })?;
                let execution = s
                    .ports
                    .executions
                    .get(&execution_id)
                    .await
                    .map_err(WireError::from)?;
                b.check_session(&execution.value.session_id)?;
                port(replay.plan_for_execution(&execution_id).await)
            }
            WorkerRequest::ReplayToolExecution { id } => {
                let replay = s.replay.as_ref().ok_or_else(|| {
                    WireError::new(WireErrorCode::Unsupported, "replay is not available")
                })?;
                let found = replay.tool_execution(&id).await.map_err(WireError::from)?;
                if let Some(r) = &found {
                    b.check_session(&r.session_id)?;
                }
                to_value(&found)
            }
            // -- checkpoints --
            WorkerRequest::FileMutationBefore { mutation } => {
                if let Some(hook) = self.file_mutation(&mutation).await? {
                    hook.before_mutation(&mutation).await;
                }
                Ok(Value::Null)
            }
            WorkerRequest::FileMutationAfter { mutation } => {
                if let Some(hook) = self.file_mutation(&mutation).await? {
                    hook.after_mutation(&mutation).await;
                }
                Ok(Value::Null)
            }
            // -- delegation tools --
            WorkerRequest::Delegate { caller, request } => {
                let backend = self.delegation_caller(&caller).await?;
                to_value(
                    &backend
                        .delegate(&caller, *request)
                        .await
                        .map_err(WireToolError::from),
                )
            }
            WorkerRequest::DelegationTakeResult {
                caller,
                delegation_id,
            } => {
                let backend = self.delegation_caller(&caller).await?;
                to_value(
                    &backend
                        .take_result(&caller, &delegation_id)
                        .await
                        .map_err(WireToolError::from),
                )
            }
            WorkerRequest::DelegationStatus {
                caller,
                delegation_id,
            } => {
                let backend = self.delegation_caller(&caller).await?;
                to_value(
                    &backend
                        .status(&caller, delegation_id.as_ref())
                        .await
                        .map_err(WireToolError::from),
                )
            }
            WorkerRequest::DelegationMessage {
                caller,
                delegation_id,
                message,
            } => {
                let backend = self.delegation_caller(&caller).await?;
                to_value(
                    &backend
                        .message(&caller, &delegation_id, message)
                        .await
                        .map_err(WireToolError::from),
                )
            }
            // -- messaging tools --
            WorkerRequest::MessageSend { caller, message } => {
                let backend = self.messaging_caller(&caller).await?;
                to_value(
                    &backend
                        .send(&caller, message)
                        .await
                        .map_err(WireToolError::from),
                )
            }
            WorkerRequest::MessageListAgents { caller } => {
                let backend = self.messaging_caller(&caller).await?;
                to_value(&backend.list(&caller).await.map_err(WireToolError::from))
            }
            // -- usage --
            WorkerRequest::UsageRecord { record, invocation } => {
                b.check_session(&record.session_id)?;
                port(s.usage.record_usage(*record, invocation).await)
            }
            WorkerRequest::UsageSessionTotals { session_id } => {
                b.check_session(&session_id)?;
                port(s.usage.session_totals(&session_id).await)
            }
            // -- workspaces --
            WorkerRequest::WorkspaceGet { workspace_id } => {
                let (_, ep) = b.bound()?;
                if !ep.runs_workspace(&workspace_id) {
                    return Err(WireError::fenced(
                        "the workspace does not belong to a turn of this worker",
                    ));
                }
                port(s.ports.workspaces.get(&workspace_id).await)
            }
        }
    }

    /// The file-mutation hook, for a mutation announced by this worker: the
    /// session is assigned to it, the tool execution belongs to that session
    /// and its running turn, and the workspace root is the one the turn was
    /// assigned (the control plane reads files only there).
    async fn file_mutation(
        &self,
        mutation: &FileMutation,
    ) -> Result<Option<&Arc<dyn FileMutationHook>>, WireError> {
        let b = &self.binding;
        let s = &b.services;
        let ep = b.check_session(&mutation.session_id)?;
        let Some((turn, root)) = ep.assigned_turn(&mutation.session_id) else {
            return Err(WireError::fenced(
                "the session is not assigned to this worker",
            ));
        };
        if turn != mutation.turn_id || root != mutation.workspace_root {
            return Err(WireError::fenced(
                "the mutation does not belong to the running turn and its workspace",
            ));
        }
        let record = s
            .ports
            .tool_executions
            .get(&mutation.tool_execution_id)
            .await
            .map_err(WireError::from)?;
        if record.session_id != mutation.session_id || record.turn_id != mutation.turn_id {
            return Err(WireError::fenced(
                "the tool execution does not belong to the named session and turn",
            ));
        }
        Ok(s.file_hook.as_ref())
    }

    /// The delegation backend, for a call made by `caller`: a tool
    /// invocation of a session assigned to this worker, recorded for that
    /// session and turn.
    async fn delegation_caller(
        &self,
        caller: &DelegationCaller,
    ) -> Result<&Arc<dyn DelegationBackend>, WireError> {
        let b = &self.binding;
        let s = &b.services;
        let backend = s.delegation.as_ref().ok_or_else(|| {
            WireError::new(
                WireErrorCode::Unsupported,
                "delegation is not available to workers",
            )
        })?;
        b.check_session(&caller.session_id)?;
        let record = s
            .ports
            .tool_executions
            .get(&caller.tool_execution_id)
            .await
            .map_err(WireError::from)?;
        if record.session_id != caller.session_id || record.turn_id != caller.turn_id {
            return Err(WireError::fenced(
                "the calling tool invocation does not belong to the named session and turn",
            ));
        }
        Ok(backend)
    }

    /// The messaging backend, for a call made by `caller` (the same checks
    /// as [`delegation_caller`](Self::delegation_caller)).
    async fn messaging_caller(
        &self,
        caller: &DelegationCaller,
    ) -> Result<&Arc<dyn MessagingBackend>, WireError> {
        let b = &self.binding;
        let s = &b.services;
        let backend = s.messaging.as_ref().ok_or_else(|| {
            WireError::new(
                WireErrorCode::Unsupported,
                "messaging is not available to workers",
            )
        })?;
        b.check_session(&caller.session_id)?;
        let record = s
            .ports
            .tool_executions
            .get(&caller.tool_execution_id)
            .await
            .map_err(WireError::from)?;
        if record.session_id != caller.session_id || record.turn_id != caller.turn_id {
            return Err(WireError::fenced(
                "the calling tool invocation does not belong to the named session and turn",
            ));
        }
        Ok(backend)
    }

    /// One tool-runtime commit: records and events of one session, fenced.
    async fn tool_commit(
        &self,
        session_id: SessionId,
        records: Vec<craft_domain::entities::ToolExecution>,
        events: Vec<craft_domain::events::NewEvent>,
        options: super::wire::WireAppendOptions,
    ) -> Result<Value, WireError> {
        let b = &self.binding;
        let s = &b.services;
        let token = match options.fencing {
            Some(t) => t,
            // A record-only commit carries no append options (the tool
            // runtime only adds them with events): the authority is the
            // session's live lease, which must be this worker's and name the
            // records' runtime.
            None if events.is_empty() => {
                let lease = s
                    .ports
                    .leases
                    .get(&session_id)
                    .await
                    .map_err(WireError::from)?
                    .ok_or_else(|| WireError::fenced("no execution lease"))?;
                if records
                    .iter()
                    .any(|r| r.runtime_id.is_some_and(|id| id != lease.token.runtime_id))
                {
                    return Err(WireError::fenced(
                        "the records belong to another runtime than the live lease",
                    ));
                }
                lease.token
            }
            None => {
                return Err(WireError::fenced(
                    "a worker commit with events must carry a fencing token",
                ));
            }
        };
        b.check_token(&token)?;
        if token.session_id != session_id
            || records.iter().any(|r| r.session_id != session_id)
            || events.iter().any(|e| e.session_id != session_id)
        {
            return Err(WireError::fenced(
                "the commit names a session the token does not authorise",
            ));
        }
        check_fence(&s.ports, s.clock.as_ref(), &token)
            .await
            .map_err(WireError::from)?;
        let mut batch = WriteBatch::new();
        for r in records {
            batch = batch.tool_execution(r);
        }
        if !events.is_empty() {
            // The store re-validates the token inside the commit.
            batch = batch.append_events(session_id, events, options.into());
        }
        let receipt = s.ports.uow.commit(batch).await.map_err(WireError::from)?;
        to_value(&receipt.events)
    }
}

/// Accept one connection: handshake, authenticate against the slot found by
/// `lookup`, answer, then start the channel and attach it to the slot.
///
/// # Errors
///
/// The handshake failed or the worker was refused (the refusal was sent).
pub async fn accept<R, W>(
    mut reader: R,
    mut writer: W,
    lookup: impl Fn(&str) -> Option<Arc<WorkerBinding>>,
    settings: impl Fn(&WorkerBinding) -> WorkerSettings,
    peer_config: PeerConfig,
    handshake_timeout: Duration,
) -> Result<(Arc<WorkerBinding>, Arc<RpcPeer>), HandshakeError>
where
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let hello = handshake::read_hello(&mut reader, handshake_timeout).await?;
    let refuse = |e: WireError| HandshakeError::Refused(e);
    let Some(version) = VersionRange::current().negotiate(hello.protocol) else {
        let e = WireError::new(
            WireErrorCode::VersionMismatch,
            format!(
                "worker speaks {}..={}, control plane {}..={}",
                hello.protocol.min,
                hello.protocol.max,
                super::wire::MIN_PROTOCOL_VERSION,
                super::wire::PROTOCOL_VERSION
            ),
        );
        let _ = handshake::answer(&mut writer, Err(e.clone())).await;
        return Err(refuse(e));
    };
    let Some(binding) = lookup(&hello.slot) else {
        let e = WireError::new(WireErrorCode::Unauthenticated, "unknown worker slot");
        let _ = handshake::answer(&mut writer, Err(e.clone())).await;
        return Err(refuse(e));
    };
    if let Err(e) = binding.authenticate(&hello) {
        let _ = handshake::answer(&mut writer, Err(e.clone())).await;
        return Err(refuse(e));
    }
    let welcome = Welcome {
        protocol: version,
        daemon_version: env!("CARGO_PKG_VERSION").to_owned(),
        settings: settings(&binding),
    };
    handshake::answer(&mut writer, Ok(welcome))
        .await
        .map_err(HandshakeError::Frame)?;
    let peer = Arc::new(RpcPeer::start(
        reader,
        writer,
        binding.handler(),
        peer_config,
    ));
    binding.attach(Arc::clone(&peer));
    Ok((binding, peer))
}
