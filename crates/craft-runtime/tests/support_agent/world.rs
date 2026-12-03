use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::Duration as ChronoDuration;
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    CheckpointStore, Clock, ItemRepo, LeaseRepo, PageRequest, ProviderInvocationRepo, RuntimeRepo,
};
use craft_application::services::testing::Harness;
use craft_config::JitterMode;
use craft_domain::clock::ManualClock;
use craft_domain::entities::{
    AssistantMessage, Checkpoint, ExecutionLease, FencingToken, Item, ItemPayload,
    ProviderInvocation, Runtime, Session, StreamingText, ToolCallPayload, ToolResultPayload,
    UserMessage,
};
use craft_domain::events::{Event, EventType, NewEvent};
use craft_domain::ids::{
    ExecutionId, ExecutorId, ItemId, SessionId, ToolExecutionId, TurnId, WorkerId,
};
use craft_domain::names::ModelId;
use craft_domain::names::ToolId;
use craft_domain::state::ItemStatus;
use craft_observability::RetryPolicy;
use craft_provider::Provider;
use craft_provider_testing::provider::{DEFAULT_MODEL, MockedProvider};
use craft_runtime::agent::{AgentRunner, AgentRunnerBuilder, RunnerConfig};
use craft_runtime::seam::{TurnAssignment, TurnEnd, TurnRunner, WorkspaceRef};
use tokio_util::sync::CancellationToken;

use super::{ScriptedToolHost, StoreSource, TestGateway};

pub struct WorldOptions {
    pub configure: Box<dyn FnOnce(&mut RunnerConfig)>,
    pub customize: Box<dyn FnOnce(AgentRunnerBuilder) -> AgentRunnerBuilder>,
    /// Use this provider instead of the `MockedProvider` argument.
    pub provider_override: Option<Arc<dyn Provider>>,
}

impl Default for WorldOptions {
    fn default() -> Self {
        Self {
            configure: Box::new(|_| {}),
            customize: Box::new(|b| b),
            provider_override: None,
        }
    }
}

/// A seeded session with a live lease, a scripted provider and tool host.
pub struct World {
    pub h: Harness,
    pub store: MemoryStore,
    pub clock: Arc<ManualClock>,
    pub session: Session,
    pub runtime: Runtime,
    token: Mutex<FencingToken>,
    pub gateway: Arc<TestGateway>,
    pub source: Arc<StoreSource>,
    pub host: Arc<ScriptedToolHost>,
    pub provider: MockedProvider,
    pub runner: Arc<AgentRunner>,
    pub turn_id: TurnId,
    pub execution_id: ExecutionId,
    pub workspace: WorkspaceRef,
}

pub fn test_retry() -> RetryPolicy {
    RetryPolicy::new(3)
        .with_backoff(Duration::from_millis(5), Duration::from_millis(20))
        .with_jitter(JitterMode::None)
}

impl World {
    pub async fn new(provider: MockedProvider, host: ScriptedToolHost) -> Self {
        Self::with_options(provider, host, WorldOptions::default()).await
    }

    pub async fn with_options(
        provider: MockedProvider,
        host: ScriptedToolHost,
        opts: WorldOptions,
    ) -> Self {
        let h = Harness::new().await;
        let store = h.store.clone();
        let clock = Arc::clone(&h.clock);
        let session = h.seed_session("agent test").await;

        let now = Clock::now(clock.as_ref());
        let mut runtime = Runtime::new(session.id, None, now);
        runtime.assign_worker(WorkerId::new()).unwrap();
        runtime.begin_start().unwrap();
        runtime.mark_running(now).unwrap();
        RuntimeRepo::create(&store, runtime.clone()).await.unwrap();
        let token = runtime.fencing_token().unwrap();
        LeaseRepo::issue(
            &store,
            ExecutionLease::issue(token, now, ChronoDuration::minutes(10)).unwrap(),
            now,
        )
        .await
        .unwrap();

        let gateway = Arc::new(
            TestGateway::new(store.clone(), Arc::clone(&clock))
                .with_writer(Arc::clone(&host.writer)),
        );
        let source = Arc::new(StoreSource::new(
            store.clone(),
            session.id,
            session.project_id,
        ));
        let host = Arc::new(host);
        let provider_arc: Arc<dyn Provider> = opts
            .provider_override
            .clone()
            .unwrap_or_else(|| Arc::new(provider.clone()));
        let mut config = RunnerConfig::new(ModelId::new(DEFAULT_MODEL).unwrap());
        config.retry = test_retry();
        config.cancel_grace = Duration::from_millis(200);
        (opts.configure)(&mut config);
        let builder = AgentRunner::builder()
            .provider(provider_arc)
            .tools(host.clone())
            .conversation_source(source.clone())
            .clock(clock.clone())
            .config(config);
        let runner = Arc::new((opts.customize)(builder).build().unwrap());
        let workspace = WorkspaceRef {
            workspace_id: session.workspace_id,
            root: "/work".into(),
            executor_id: ExecutorId::new(),
        };
        Self {
            h,
            store,
            clock,
            session,
            runtime,
            token: Mutex::new(token),
            gateway,
            source,
            host,
            provider,
            runner,
            turn_id: TurnId::new(),
            execution_id: ExecutionId::new(),
            workspace,
        }
    }

    pub fn token(&self) -> FencingToken {
        *self.token.lock().unwrap()
    }

    pub fn session_id(&self) -> SessionId {
        self.session.id
    }

    /// Append a user message as the next item.
    pub async fn user_says(&self, text: &str) -> ItemId {
        self.user_says_in(self.turn_id, text).await
    }

    /// Append a user message belonging to `turn`.
    pub async fn user_says_in(&self, turn: TurnId, text: &str) -> ItemId {
        let ordinal = ItemRepo::next_ordinal(&self.store, &self.session.id)
            .await
            .unwrap();
        let mut item = Item::new(
            self.session.id,
            turn,
            ordinal,
            ItemPayload::UserMessage(UserMessage {
                text: text.into(),
                author: None,
                file_references: Vec::new(),
            }),
            Clock::now(self.clock.as_ref()),
        );
        item.status = ItemStatus::Completed;
        let id = item.id;
        ItemRepo::append(&self.store, item).await.unwrap();
        id
    }

    /// Insert an item of this turn directly into the store (crash fixtures).
    pub async fn seed_item(&self, payload: ItemPayload, status: ItemStatus) -> Item {
        let ordinal = ItemRepo::next_ordinal(&self.store, &self.session.id)
            .await
            .unwrap();
        let now = Clock::now(self.clock.as_ref());
        let mut item = Item::new(self.session.id, self.turn_id, ordinal, payload, now)
            .with_execution(self.execution_id);
        item.status = status;
        ItemRepo::append(&self.store, item.clone()).await.unwrap();
        item
    }

    /// A persisted `ToolCall` item with a fresh execution id.
    pub async fn seed_tool_call(&self, tool: &str, args: serde_json::Value) -> ToolExecutionId {
        let id = ToolExecutionId::new();
        self.seed_item(
            ItemPayload::ToolCall(ToolCallPayload {
                tool_execution_id: id,
                tool_id: ToolId::new(format!("test.{tool}")).unwrap(),
                arguments: args,
            }),
            ItemStatus::Completed,
        )
        .await;
        id
    }

    pub async fn seed_tool_result(&self, id: ToolExecutionId, text: &str) {
        self.seed_item(
            ItemPayload::ToolResult(ToolResultPayload {
                tool_execution_id: id,
                output: text.into(),
                is_error: false,
                truncated: false,
                artifact_id: None,
            }),
            ItemStatus::Completed,
        )
        .await;
    }

    /// An assistant message that was streaming when the process died.
    pub async fn seed_streaming_assistant(&self, partial: &str) -> ItemId {
        let ordinal = ItemRepo::next_ordinal(&self.store, &self.session.id)
            .await
            .unwrap();
        let mut item = Item::new(
            self.session.id,
            self.turn_id,
            ordinal,
            ItemPayload::AssistantMessage(AssistantMessage {
                content: StreamingText::partial(),
                model: None,
            }),
            Clock::now(self.clock.as_ref()),
        );
        item.start().unwrap();
        item.apply_delta(1, partial).unwrap();
        let id = item.id;
        ItemRepo::append(&self.store, item).await.unwrap();
        id
    }

    pub async fn seed_completed_assistant(&self, text: &str) -> ItemId {
        let item = self
            .seed_item(
                ItemPayload::AssistantMessage(AssistantMessage {
                    content: StreamingText::finalized(text).unwrap(),
                    model: None,
                }),
                ItemStatus::Completed,
            )
            .await;
        item.id
    }

    /// A provider attempt in the given state (`None` finish = still in flight).
    pub async fn seed_invocation(
        &self,
        finish: Option<craft_domain::entities::FinishReason>,
    ) -> ProviderInvocation {
        use craft_domain::entities::ProviderUsage;
        use craft_domain::names::ProviderId;
        let now = Clock::now(self.clock.as_ref());
        let mut inv = ProviderInvocation::start(
            self.session.id,
            self.execution_id,
            ProviderId::new("mock").unwrap(),
            ModelId::new(DEFAULT_MODEL).unwrap(),
            serde_json::json!({}),
            now,
        );
        inv.turn_id = Some(self.turn_id);
        inv.mark_prepared(None, now).unwrap();
        inv.mark_sent(now).unwrap();
        if let Some(f) = finish {
            inv.complete(f, ProviderUsage::default(), now).unwrap();
        }
        ProviderInvocationRepo::create(&self.store, inv.clone())
            .await
            .unwrap();
        inv
    }

    pub fn assignment(&self, resume: bool) -> TurnAssignment {
        TurnAssignment {
            token: self.token(),
            turn_id: self.turn_id,
            execution_id: self.execution_id,
            workspace: self.workspace.clone(),
            resume,
            activated_skills: Vec::new(),
        }
    }

    pub async fn run(&self) -> TurnEnd {
        self.run_with(self.assignment(false), CancellationToken::new())
            .await
    }

    /// Run another turn (new turn id) over the same session.
    pub async fn run_turn(&self, turn: TurnId) -> TurnEnd {
        let mut a = self.assignment(false);
        a.turn_id = turn;
        a.execution_id = ExecutionId::new();
        self.run_with(a, CancellationToken::new()).await
    }

    pub async fn resume(&self) -> TurnEnd {
        self.run_with(self.assignment(true), CancellationToken::new())
            .await
    }

    pub async fn run_with(&self, assignment: TurnAssignment, cancel: CancellationToken) -> TurnEnd {
        self.runner
            .run(assignment, self.gateway.clone(), cancel)
            .await
    }

    /// All items in ordinal order.
    pub async fn items(&self) -> Vec<Item> {
        use craft_runtime::context::ConversationSource;
        self.source.items(&self.session.id).await.unwrap()
    }

    /// The durable events of the session (the event log).
    pub fn events(&self) -> Vec<Event> {
        self.store.all_events(&self.session.id)
    }

    /// The ephemeral stream updates of the session (`item.delta`, ...), in
    /// publish order; the event log never holds them (ADR 0015).
    pub fn stream_events(&self) -> Vec<NewEvent> {
        self.gateway
            .stream
            .lock()
            .unwrap()
            .iter()
            .filter(|e| e.session_id == self.session.id)
            .cloned()
            .collect()
    }

    /// The durable events, then the stream updates.
    pub fn envelopes(&self) -> Vec<NewEvent> {
        let mut all: Vec<NewEvent> = self.events().into_iter().map(|e| e.envelope).collect();
        all.extend(self.stream_events());
        all
    }

    pub fn event_types(&self) -> Vec<EventType> {
        self.envelopes()
            .iter()
            .filter_map(NewEvent::known_type)
            .collect()
    }

    pub fn count_events(&self, t: EventType) -> usize {
        self.event_types().into_iter().filter(|x| *x == t).count()
    }

    pub async fn invocations(&self) -> Vec<ProviderInvocation> {
        let mut v = ProviderInvocationRepo::list_by_turn(&self.store, &self.turn_id)
            .await
            .unwrap();
        v.sort_by_key(|i| (i.started_at, i.attempt));
        v
    }

    pub async fn checkpoints(&self) -> Vec<Checkpoint> {
        let mut page =
            CheckpointStore::list(&self.store, &self.session.id, &PageRequest::default())
                .await
                .unwrap()
                .items;
        page.reverse();
        page
    }

    /// Another session in the same store with its own runtime and lease, for
    /// concurrency tests. Returns the assignment for a fresh turn of it.
    pub async fn extra_session(&self, title: &str) -> (SessionId, TurnAssignment) {
        let session = self.h.seed_session(title).await;
        let now = Clock::now(self.clock.as_ref());
        let mut rt = Runtime::new(session.id, None, now);
        rt.assign_worker(WorkerId::new()).unwrap();
        rt.begin_start().unwrap();
        rt.mark_running(now).unwrap();
        RuntimeRepo::create(&self.store, rt.clone()).await.unwrap();
        let token = rt.fencing_token().unwrap();
        LeaseRepo::issue(
            &self.store,
            ExecutionLease::issue(token, now, ChronoDuration::minutes(10)).unwrap(),
            now,
        )
        .await
        .unwrap();
        let turn = TurnId::new();
        let ordinal = ItemRepo::next_ordinal(&self.store, &session.id)
            .await
            .unwrap();
        let mut item = Item::new(
            session.id,
            turn,
            ordinal,
            ItemPayload::UserMessage(UserMessage {
                text: format!("hello from {title}"),
                author: None,
                file_references: Vec::new(),
            }),
            now,
        );
        item.status = ItemStatus::Completed;
        ItemRepo::append(&self.store, item).await.unwrap();
        let assignment = TurnAssignment {
            token,
            turn_id: turn,
            execution_id: ExecutionId::new(),
            workspace: self.workspace.clone(),
            resume: false,
            activated_skills: Vec::new(),
        };
        (session.id, assignment)
    }

    /// Simulate the supervisor replacing the runtime: a new generation and a
    /// new lease. The previous token is stale from now on.
    pub async fn restart_runtime(&self) -> FencingToken {
        let old = self.token();
        let new_worker = WorkerId::new();
        let now = Clock::now(self.clock.as_ref());
        // Running -> Recovering -> (new generation) Starting -> Running.
        let mut rt = RuntimeRepo::get(&self.store, &old.runtime_id)
            .await
            .unwrap();
        rt.begin_recovery().unwrap();
        RuntimeRepo::update(&self.store, rt, old.generation)
            .await
            .unwrap();
        let mut next =
            RuntimeRepo::bump_generation(&self.store, &old.runtime_id, old.generation, new_worker)
                .await
                .unwrap();
        next.mark_running(now).unwrap();
        RuntimeRepo::update(&self.store, next.clone(), next.generation)
            .await
            .unwrap();
        let new_token = FencingToken {
            session_id: old.session_id,
            runtime_id: old.runtime_id,
            generation: next.generation,
            worker_id: new_worker,
        };
        LeaseRepo::issue(
            &self.store,
            ExecutionLease::issue(new_token, now, ChronoDuration::minutes(10)).unwrap(),
            now,
        )
        .await
        .unwrap();
        *self.token.lock().unwrap() = new_token;
        new_token
    }
}
