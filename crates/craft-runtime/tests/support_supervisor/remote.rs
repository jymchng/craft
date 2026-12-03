//! Remote mode of the test stack: every worker host talks to the control
//! plane over the real worker channel (a unix socket pair), exactly like a
//! `craft-worker` process does: `RemoteGateway` / `RemoteDirectory` on the
//! worker side, `WorkerBinding` + `StoreGateway` on the control side, a
//! `RemoteWorkerEndpoint` registered with the supervisor.
//!
//! Enabled per stack with `StackOptions::remote`, or for a whole test binary
//! at compile time with `CRAFT_TEST_REMOTE_WORKERS=1` (the gateway contract
//! and fencing suites run unchanged against the remote gateway that way).

#![allow(dead_code)]

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    AppendOptions, PortResult, ProviderUsageSink, ResumeContext, TurnOutcome, WorkerGateway,
};
use craft_application::services::Ports;
use craft_domain::clock::Clock;
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ExecutionLease, FencingToken, Item, NewApprovalRequest,
    ProcessRecord, ProviderInvocation, ResourceUsage, ToolExecution, UsageRecord, UsageTotals,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ApprovalId, ProviderInvocationId, SessionId, TurnId, WorkerId};
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};
use craft_permissions::{InMemoryApprovalSink, InMemoryPolicyStore};
use craft_runtime::context::InMemoryConversationSource;
use craft_runtime::worker::remote::{
    ControlLink, ControlServices, EndpointConfig, EndpointRegistry, Hello, PeerConfig,
    RemoteDirectory, RemoteGateway, RpcPeer, Secret, VersionRange, WorkerAgent, WorkerBinding,
    accept, worker_handshake,
};
use craft_runtime::worker::{
    EphemeralRouteStats, GatewayConfig, StoreGateway, StoreWorkerDirectory, WorkerDirectory,
};

/// The gateway the tests call directly: the store gateway, or (remote mode)
/// the remote gateway of the worker a token names.
pub enum TestGateway {
    /// In-process.
    Store(Arc<StoreGateway>),
    /// Over the worker channel.
    Remote {
        /// The control plane's gateway (for inherent accessors).
        store: Arc<StoreGateway>,
        /// Remote gateways by bound worker.
        remotes: std::sync::Mutex<HashMap<WorkerId, Arc<RemoteGateway>>>,
        /// Used for tokens of unknown workers (they are fenced by binding).
        fallback: std::sync::Mutex<Option<Arc<RemoteGateway>>>,
    },
}

impl TestGateway {
    /// The store gateway's configuration.
    pub fn config(&self) -> GatewayConfig {
        self.store().config()
    }

    /// Ephemeral routing counters of the store gateway.
    pub fn ephemeral_stats(&self) -> EphemeralRouteStats {
        self.store().ephemeral_stats()
    }

    /// The store gateway.
    pub fn store(&self) -> &Arc<StoreGateway> {
        match self {
            Self::Store(s) | Self::Remote { store: s, .. } => s,
        }
    }

    /// Whether calls go over the worker channel.
    pub fn is_remote(&self) -> bool {
        matches!(self, Self::Remote { .. })
    }

    fn route(&self, token: &FencingToken) -> Arc<dyn WorkerGateway> {
        match self {
            Self::Store(s) => s.clone(),
            Self::Remote {
                store,
                remotes,
                fallback,
            } => {
                if let Some(r) = remotes.lock().unwrap().get(&token.worker_id) {
                    return r.clone();
                }
                match fallback.lock().unwrap().clone() {
                    Some(r) => r,
                    None => store.clone(),
                }
            }
        }
    }

    pub(super) fn add_remote(&self, worker: WorkerId, gateway: Arc<RemoteGateway>) {
        if let Self::Remote {
            remotes, fallback, ..
        } = self
        {
            remotes.lock().unwrap().insert(worker, gateway.clone());
            fallback.lock().unwrap().get_or_insert(gateway);
        }
    }
}

#[async_trait]
impl WorkerGateway for TestGateway {
    async fn heartbeat(
        &self,
        token: &FencingToken,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<ExecutionLease> {
        self.route(token)
            .heartbeat(token, usage, current_operation)
            .await
    }
    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext> {
        self.route(token).load_resume_context(token).await
    }
    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        self.route(token)
            .publish_events(token, events, options)
            .await
    }
    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()> {
        self.route(token).put_item(token, item).await
    }
    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()> {
        self.route(token)
            .put_provider_invocation(token, invocation, expected_status)
            .await
    }
    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        self.route(token)
            .put_tool_execution(token, tool, expected_status)
            .await
    }
    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()> {
        self.route(token)
            .put_process(token, process, expected_status)
            .await
    }
    async fn save_checkpoint(
        &self,
        token: &FencingToken,
        checkpoint: Checkpoint,
    ) -> PortResult<()> {
        self.route(token).save_checkpoint(token, checkpoint).await
    }
    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        self.route(token).request_approval(token, request).await
    }
    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest> {
        self.route(token).get_approval(token, id).await
    }
    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()> {
        self.route(token).finish_turn(token, turn, outcome).await
    }
    async fn release(&self, token: &FencingToken) -> PortResult<()> {
        self.route(token).release(token).await
    }
}

/// Usage sink that records nothing (the stack's runners do not report usage).
#[derive(Debug, Default)]
pub struct NoUsage;

#[async_trait]
impl ProviderUsageSink for NoUsage {
    async fn record_usage(
        &self,
        _record: UsageRecord,
        _invocation: Option<ProviderInvocationId>,
    ) -> PortResult<()> {
        Ok(())
    }
    async fn session_totals(&self, _session: &SessionId) -> PortResult<UsageTotals> {
        Ok(UsageTotals::default())
    }
}

/// Control services over the in-memory store.
pub fn services(
    ports: &Ports,
    store: &MemoryStore,
    clock: Arc<dyn Clock>,
    gateway: Arc<dyn WorkerGateway>,
) -> Arc<ControlServices> {
    Arc::new(ControlServices {
        ports: ports.clone(),
        clock: clock.clone(),
        gateway,
        directory: Arc::new(StoreWorkerDirectory::new(ports.workers.clone(), clock)),
        conversation: Arc::new(InMemoryConversationSource::new()),
        artifacts: Arc::new(store.clone()),
        approvals: Arc::new(InMemoryApprovalSink::new()),
        policies: Arc::new(InMemoryPolicyStore::new()),
        usage: Arc::new(NoUsage),
        replay: None,
        delegation: None,
        messaging: None,
        file_hook: None,
    })
}

/// One connected worker: its binding (control side) and its link.
pub struct RemoteWorker {
    /// Control side.
    pub binding: Arc<WorkerBinding>,
    /// Worker side of the channel.
    pub peer: Arc<RpcPeer>,
    /// The worker's command handler (holds the host once started).
    pub agent: Arc<WorkerAgent>,
    /// The secret of the slot.
    pub secret: Secret,
}

impl RemoteWorker {
    /// Worker-side gateway.
    pub fn gateway(&self) -> Arc<RemoteGateway> {
        Arc::new(RemoteGateway::new(self.peer.clone() as Arc<dyn ControlLink>))
    }
    /// Worker-side directory.
    pub fn directory(&self) -> Arc<dyn WorkerDirectory> {
        Arc::new(RemoteDirectory::new(
            self.peer.clone() as Arc<dyn ControlLink>
        ))
    }
}

/// Connect a worker to the control side over a real unix socket pair:
/// handshake, authenticate against a fresh slot, start both peers.
pub async fn connect(
    slot: &str,
    services: Arc<ControlServices>,
    registry: Arc<dyn EndpointRegistry>,
) -> RemoteWorker {
    let secret = Secret::new(format!("secret-{slot}-0123456789abcdef"));
    let binding = WorkerBinding::new(
        slot,
        secret.clone(),
        services,
        registry,
        EndpointConfig {
            stop_timeout: Duration::from_secs(5),
            assign_timeout: Duration::from_secs(5),
            shutdown_margin: Duration::from_secs(2),
        },
    );
    let (control, worker) = tokio::net::UnixStream::pair().expect("socket pair");
    let (cr, cw) = control.into_split();
    let lookup_binding = binding.clone();
    let accepted = tokio::spawn(async move {
        accept(
            cr,
            cw,
            move |s| (s == lookup_binding.slot()).then(|| lookup_binding.clone()),
            |_| settings(),
            PeerConfig::default(),
            Duration::from_secs(5),
        )
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
    });
    let (mut wr, mut ww) = worker.into_split();
    let hello = Hello {
        protocol: VersionRange::current(),
        worker_version: "test".into(),
        slot: slot.into(),
        secret: secret.clone(),
        resume: None,
    };
    worker_handshake(&mut wr, &mut ww, &hello, Duration::from_secs(5))
        .await
        .expect("handshake");
    accepted.await.expect("accept task").expect("accepted");
    let agent = Arc::new(WorkerAgent::new());
    let peer = Arc::new(RpcPeer::start(wr, ww, agent.clone(), PeerConfig::default()));
    RemoteWorker {
        binding,
        peer,
        agent,
        secret,
    }
}

/// Settings a test control side hands out (not used by in-test workers).
pub fn settings() -> craft_runtime::worker::remote::WorkerSettings {
    craft_runtime::worker::remote::WorkerSettings {
        config: serde_json::json!({}),
        executor_id: craft_domain::ids::ExecutorId::new(),
        managed_root: std::path::PathBuf::from("/nonexistent"),
        scratch_root: None,
        name: "test".into(),
        capacity: 4,
        heartbeat_interval_ms: 10_000,
        lease_ttl_ms: 45_000,
        cancel_grace_ms: 200,
        call_timeout_ms: 10_000,
        reconnect_window_ms: 1_000,
        skills: serde_json::Value::Null,
        instructions: serde_json::Value::Null,
    }
}
