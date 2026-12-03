//! Test world for replay: the in-memory store, the real application services
//! (with the replay capability installed), the production fenced
//! `StoreGateway` decorated with span recording, the real `AgentRunner`, and
//! a small driver that plays the worker host's part for one turn (runtime,
//! lease, slot, run, finish).
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::Duration as ChronoDuration;
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    Clock, ExecutionRepo, IdGenerator, LeaseRepo, PortResult, ProviderInvocationRepo,
    RandomIdGenerator, ReplayRecords, RuntimeRepo, ToolCallRequest, ToolDisposition, ToolHost,
    ToolHostError, ToolInvocationContext, ToolOutcome, ToolOutcomeStatus, ToolScope, ToolSpec,
    TurnOutcome, WorkerGateway,
};
use craft_application::services::testing::Harness;
use craft_application::services::{Principal, Services, StartTurn};
use craft_domain::clock::ManualClock;
use craft_domain::entities::{
    ErrorInfo, Execution, ExecutionLease, Item, ProviderInvocation, Runtime, Session,
    SideEffectClass, TokenUsage, ToolExecution,
};
use craft_domain::ids::{ExecutionId, ExecutorId, SessionId, TurnId, WorkerId};
use craft_domain::names::{ModelId, ToolId};
use craft_domain::sequence::Sequence;
use craft_observability::Redactor;
use craft_provider::Provider;
use craft_replay::{ReplayCapability, ReplayRunnerParts, ReplayTurnRunner};
use craft_runtime::agent::{AgentRunner, RunnerConfig};
use craft_runtime::context::{ContextEngine, ConversationSource, SessionInfo};
use craft_runtime::seam::{SteerInbox, TurnAssignment, TurnEnd, TurnRunner, WorkspaceRef};
use craft_runtime::spans::{SpanRecordingGateway, SpanRecordingToolHost};
use craft_runtime::worker::{EventFactory, GatewayConfig, StoreGateway};
use tokio_util::sync::CancellationToken;

/// What the harmless read-only tool returns.
pub const TIME_OUTPUT: &str = "2026-12-01T12:00:00Z";

/// One scripted tool.
#[derive(Debug, Clone)]
pub struct TestTool {
    pub output: String,
    pub class: SideEffectClass,
}

/// A live tool host: persists records through the fenced gateway (like the
/// production host), runs registered tools and counts executions.
pub struct CountingToolHost {
    tools: Mutex<Vec<(String, TestTool)>>,
    runs: Mutex<Vec<String>>,
    gateway: Mutex<Option<Arc<dyn WorkerGateway>>>,
    clock: Arc<dyn Clock>,
    pub begins: AtomicUsize,
}

impl std::fmt::Debug for CountingToolHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CountingToolHost").finish_non_exhaustive()
    }
}

impl CountingToolHost {
    pub fn new(clock: Arc<dyn Clock>) -> Self {
        Self {
            tools: Mutex::new(Vec::new()),
            runs: Mutex::new(Vec::new()),
            gateway: Mutex::new(None),
            clock,
            begins: AtomicUsize::new(0),
        }
    }

    pub fn with_tool(self, name: &str, output: &str, class: SideEffectClass) -> Self {
        self.tools.lock().unwrap().push((
            name.to_owned(),
            TestTool {
                output: output.to_owned(),
                class,
            },
        ));
        self
    }

    pub fn set_gateway(&self, g: Arc<dyn WorkerGateway>) {
        *self.gateway.lock().unwrap() = Some(g);
    }

    /// Executions of `name`.
    pub fn runs(&self, name: &str) -> usize {
        self.runs
            .lock()
            .unwrap()
            .iter()
            .filter(|n| *n == name)
            .count()
    }

    pub fn total_runs(&self) -> usize {
        self.runs.lock().unwrap().len()
    }
}

#[async_trait]
impl ToolHost for CountingToolHost {
    fn definitions(&self, _scope: &ToolScope) -> Vec<ToolSpec> {
        self.tools
            .lock()
            .unwrap()
            .iter()
            .map(|(n, _)| ToolSpec {
                id: ToolId::new(n.as_str()).unwrap(),
                name: n.clone(),
                description: format!("test tool {n}"),
                input_schema: serde_json::json!({"type": "object"}),
                version: "1".to_owned(),
            })
            .collect()
    }

    async fn begin(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        self.begins.fetch_add(1, Ordering::AcqRel);
        let tool = self
            .tools
            .lock()
            .unwrap()
            .iter()
            .find(|(n, _)| *n == call.tool_name)
            .map(|(_, t)| t.clone());
        let Some(tool) = tool else {
            return Ok(ToolDisposition::Rejected(ToolOutcome::text(
                ToolOutcomeStatus::Failed,
                "unknown tool",
            )));
        };
        self.runs.lock().unwrap().push(call.tool_name.clone());
        let now = self.clock.now();
        let mut rec = ToolExecution::request(
            ctx.session_id,
            ctx.turn_id,
            ToolId::new(call.tool_name.as_str()).unwrap(),
            call.arguments.clone(),
            now,
        );
        if let Some(id) = call.tool_execution_id {
            rec.id = id;
        }
        rec.item_id = call.item_id;
        rec.execution_id = ctx.execution_id;
        rec.agent_id = Some(ctx.agent_id.clone());
        rec.execution_backend = Some("test".to_owned());
        if let Some((t, s)) = ctx.trace {
            rec.trace_id = Some(t);
            rec.span_id = Some(s);
        }
        rec.classify(tool.class).unwrap();
        rec.start(ctx.runtime_id, now).unwrap();
        rec.complete(now).unwrap();
        let gateway = self.gateway.lock().unwrap().clone();
        if let (Some(g), Some(token)) = (gateway, ctx.principal.fencing) {
            let id = rec.id;
            let tool_id = rec.tool_id.clone();
            g.put_tool_execution(&token, rec, None).await?;
            // Like the production host: the lifecycle is announced as events.
            let mk = |payload: craft_domain::events::EventPayload| {
                let mut e = craft_domain::events::NewEvent::new(
                    ctx.session_id,
                    payload,
                    ctx.correlation_id,
                    ctx.causation_id.unwrap_or_default(),
                    now,
                )
                .unwrap()
                .with_turn(ctx.turn_id)
                .with_runtime(token.runtime_id, token.generation);
                if let Some(x) = ctx.execution_id {
                    e = e.with_execution(x);
                }
                if let Some((t, sp)) = ctx.trace {
                    e = e.with_trace(t, sp);
                }
                e
            };
            use craft_domain::events::payloads::{
                ToolExecutionCompletedPayload, ToolExecutionStartedPayload,
            };
            let events = vec![
                mk(craft_domain::events::EventPayload::ToolExecutionStarted(
                    ToolExecutionStartedPayload {
                        tool_execution_id: id,
                        tool_id,
                        input_summary: "{}".to_owned(),
                    },
                )),
                mk(craft_domain::events::EventPayload::ToolExecutionCompleted(
                    ToolExecutionCompletedPayload {
                        tool_execution_id: id,
                        duration_ms: 0,
                        truncated: false,
                        output_artifact_id: None,
                    },
                )),
            ];
            g.publish_events(&token, events, Default::default()).await?;
        }
        Ok(ToolDisposition::Completed(ToolOutcome::text(
            ToolOutcomeStatus::Succeeded,
            tool.output,
        )))
    }

    async fn resume(
        &self,
        tool_execution_id: craft_domain::ids::ToolExecutionId,
        _ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        Err(ToolHostError::NotFound(tool_execution_id))
    }
}

/// A provider that must never be called (proves "no network").
#[derive(Debug)]
pub struct NoNetworkProvider {
    id: craft_domain::names::ProviderId,
    pub calls: AtomicUsize,
}

impl NoNetworkProvider {
    pub fn new() -> Self {
        Self {
            id: craft_domain::names::ProviderId::new("offline").unwrap(),
            calls: AtomicUsize::new(0),
        }
    }
}

#[async_trait]
impl Provider for NoNetworkProvider {
    fn id(&self) -> &craft_domain::names::ProviderId {
        &self.id
    }
    fn capabilities(&self) -> craft_provider::ProviderCapabilities {
        craft_provider::ProviderCapabilities::NONE
    }
    async fn list_models(
        &self,
        _ctx: &craft_provider::CallContext,
    ) -> craft_provider::ProviderResult<Vec<craft_domain::entities::ModelInfo>> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Err(craft_provider::ProviderError::network(
            "network access is unavailable in this test",
        ))
    }
    async fn model_metadata(
        &self,
        _model: &ModelId,
        _ctx: &craft_provider::CallContext,
    ) -> craft_provider::ProviderResult<craft_domain::entities::ModelInfo> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Err(craft_provider::ProviderError::network(
            "network access is unavailable in this test",
        ))
    }
    async fn complete(
        &self,
        _request: craft_provider::ChatRequest,
        _ctx: &craft_provider::CallContext,
    ) -> craft_provider::ProviderResult<craft_provider::ChatResponse> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Err(craft_provider::ProviderError::network(
            "network access is unavailable in this test",
        ))
    }
    async fn stream(
        &self,
        _request: craft_provider::ChatRequest,
        _ctx: &craft_provider::CallContext,
    ) -> craft_provider::ProviderResult<craft_provider::ChatStream> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        Err(craft_provider::ProviderError::network(
            "network access is unavailable in this test",
        ))
    }
}

/// Reads the durable conversation from the ports.
#[derive(Debug)]
pub struct PortsSource {
    store: MemoryStore,
}

#[async_trait]
impl ConversationSource for PortsSource {
    async fn session_info(&self, session: &SessionId) -> PortResult<SessionInfo> {
        let s = craft_application::ports::SessionRepo::get(&self.store, session)
            .await?
            .value;
        let mut info = SessionInfo::new(s.id, s.project_id);
        info.config = s.config;
        Ok(info)
    }
    async fn items(&self, session: &SessionId) -> PortResult<Vec<Item>> {
        let p = craft_application::ports::TranscriptStore::page(
            &self.store,
            session,
            craft_application::ports::TranscriptAnchor::Latest,
            500,
            &Default::default(),
        )
        .await?;
        Ok(p.items)
    }
    async fn head_sequence(&self, session: &SessionId) -> PortResult<Option<Sequence>> {
        craft_application::ports::EventStore::last_sequence(&self.store, session).await
    }
    async fn provider_invocations(
        &self,
        _session: &SessionId,
        turn: &TurnId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        ProviderInvocationRepo::list_by_turn(&self.store, turn).await
    }
    async fn read_project_file(
        &self,
        _workspace: &WorkspaceRef,
        _relative: &str,
        _max_bytes: usize,
    ) -> PortResult<Option<String>> {
        Ok(None)
    }
}

pub struct World {
    pub h: Harness,
    pub services: Services,
    pub gateway: Arc<dyn WorkerGateway>,
    pub source: Arc<dyn ConversationSource>,
    pub tools: Arc<CountingToolHost>,
    pub clock: Arc<ManualClock>,
    pub ids: Arc<dyn IdGenerator>,
    pub model: ModelId,
}

impl World {
    pub async fn new(tools: CountingToolHost, model: &str) -> Self {
        let h = Harness::new().await;
        let services = Services::new(Arc::clone(&h.ctx)).with_debugging(
            Some(Arc::new(ReplayCapability)),
            None,
            None,
        );
        let clock = Arc::clone(&h.clock);
        let ids: Arc<dyn IdGenerator> = Arc::new(RandomIdGenerator);
        let clock_dyn: Arc<dyn Clock> = clock.clone();
        let store_gateway = StoreGateway::new(
            h.ctx.ports.clone(),
            EventFactory::new(Arc::clone(&clock_dyn), Arc::clone(&ids)),
            GatewayConfig::default(),
        );
        let gateway: Arc<dyn WorkerGateway> = Arc::new(SpanRecordingGateway::new(
            Arc::new(store_gateway),
            Arc::clone(&h.ctx.ports.spans),
            Arc::clone(&clock_dyn),
        ));
        let tools = Arc::new(tools);
        tools.set_gateway(Arc::clone(&gateway));
        let source: Arc<dyn ConversationSource> = Arc::new(PortsSource {
            store: h.store.clone(),
        });
        Self {
            services,
            gateway,
            source,
            tools,
            clock,
            ids,
            model: ModelId::new(model).unwrap(),
            h,
        }
    }

    pub fn owner(&self) -> &Principal {
        &self.h.owner
    }

    fn config(&self) -> RunnerConfig {
        let mut c = RunnerConfig::new(self.model.clone());
        c.cancel_grace = std::time::Duration::from_millis(200);
        c
    }

    fn live_tools(&self) -> Arc<dyn ToolHost> {
        Arc::new(SpanRecordingToolHost::new(
            self.tools.clone(),
            Arc::clone(&self.h.ctx.ports.spans),
            self.clock.clone(),
        ))
    }

    /// The normal agent runner over `provider`.
    pub fn normal_runner(&self, provider: Arc<dyn Provider>) -> Arc<dyn TurnRunner> {
        Arc::new(
            AgentRunner::builder()
                .provider(provider)
                .tools(self.live_tools())
                .conversation_source(Arc::clone(&self.source))
                .clock(self.clock.clone())
                .config(self.config())
                .build()
                .unwrap(),
        )
    }

    /// The replay-aware runner: `live` is the provider the normal path (and
    /// provider re-execution / branch) uses.
    pub fn replay_runner(&self, live: Arc<dyn Provider>) -> Arc<dyn TurnRunner> {
        let records: Arc<dyn ReplayRecords> = Arc::new(self.services.replay.clone());
        Arc::new(ReplayTurnRunner::new(
            self.normal_runner(Arc::clone(&live)),
            ReplayRunnerParts {
                provider: live,
                tools: self.live_tools(),
                source: Arc::clone(&self.source),
                context: ContextEngine::default(),
                agents: craft_runtime::agent::AgentRegistry::new(
                    craft_runtime::agent::AgentRegistry::builtin_default_profile().unwrap(),
                ),
                clock: self.clock.clone(),
                ids: Arc::clone(&self.ids),
                config: self.config(),
                redactor: Arc::new(Redactor::new().unwrap()),
                records,
                metrics: None,
            },
        ))
    }

    pub async fn new_session(&self, title: &str) -> Session {
        self.h.seed_session(title).await
    }

    /// Start a turn with `text` in `session` (normal path).
    pub async fn start_turn(&self, session: SessionId, text: &str) -> TurnId {
        self.services
            .turns
            .start(
                self.owner(),
                StartTurn {
                    session_id: session,
                    text: text.to_owned(),
                    idempotency_key: None,
                    queue_if_busy: false,
                    skills: Vec::new(),
                    file_references: Vec::new(),
                },
            )
            .await
            .unwrap()
            .turn
            .value
            .id
    }

    /// Play the worker host for `turn`: runtime, lease, execution (unless a
    /// replay pre-created it), slot, run, finish. Returns the turn end and
    /// the execution id.
    pub async fn drive(
        &self,
        runner: &Arc<dyn TurnRunner>,
        session: SessionId,
        turn: TurnId,
        cancel: CancellationToken,
    ) -> (TurnEnd, ExecutionId) {
        let store = &self.h.store;
        let now = Clock::now(self.clock.as_ref());
        let mut rt = Runtime::new(session, None, now);
        rt.assign_worker(WorkerId::new()).unwrap();
        rt.begin_start().unwrap();
        rt.mark_running(now).unwrap();
        RuntimeRepo::create(store, rt.clone()).await.unwrap();
        let token = rt.fencing_token().unwrap();
        LeaseRepo::issue(
            store,
            ExecutionLease::issue(token, now, ChronoDuration::minutes(10)).unwrap(),
            now,
        )
        .await
        .unwrap();
        let active = ExecutionRepo::list_active(store, &session).await.unwrap();
        let execution = match active
            .iter()
            .find(|e| e.value.trigger_turn_id == Some(turn))
        {
            Some(e) => e.value.id,
            None => {
                let mut ex = Execution::initial(session, "0.1.0", now).unwrap();
                ex.trigger_turn_id = Some(turn);
                ex.start(now).unwrap();
                let id = ex.id;
                ExecutionRepo::create(store, ex).await.unwrap();
                id
            }
        };
        self.services
            .turns
            .begin_execution(&Principal::system(), &token, &turn)
            .await
            .unwrap();
        let end = runner
            .run_with_inbox(
                TurnAssignment {
                    token,
                    turn_id: turn,
                    execution_id: execution,
                    workspace: WorkspaceRef {
                        workspace_id: self.h.workspace.id,
                        root: "/work".into(),
                        executor_id: ExecutorId::new(),
                    },
                    resume: false,
                    activated_skills: Vec::new(),
                },
                Arc::clone(&self.gateway),
                cancel,
                SteerInbox::closed(),
            )
            .await;
        let outcome = match &end {
            TurnEnd::Completed => Some(TurnOutcome::Completed {
                usage: TokenUsage::default(),
                cost_micro_usd: 0,
            }),
            TurnEnd::Failed { code, message, .. } => Some(TurnOutcome::Failed(ErrorInfo::new(
                code.clone(),
                message.clone(),
            ))),
            TurnEnd::Cancelled => Some(TurnOutcome::Cancelled),
            TurnEnd::Interrupted => Some(TurnOutcome::Interrupted),
            TurnEnd::AwaitingApproval { .. } | TurnEnd::NeedsIntervention { .. } => None,
        };
        if let Some(o) = outcome {
            self.gateway.finish_turn(&token, &turn, o).await.unwrap();
        }
        (end, execution)
    }

    /// Items of a session in ordinal order.
    pub async fn items(&self, session: SessionId) -> Vec<Item> {
        self.source.items(&session).await.unwrap()
    }

    /// (event count, session revision) of a session.
    pub async fn fingerprint(&self, session: SessionId) -> (Option<Sequence>, u64, usize) {
        let head = craft_application::ports::EventStore::last_sequence(&self.h.store, &session)
            .await
            .unwrap();
        let s = craft_application::ports::SessionRepo::get(&self.h.store, &session)
            .await
            .unwrap();
        let count = self.items(session).await.len();
        (head, s.revision.get(), count)
    }
}
