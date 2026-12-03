//! Shared test harness: in-memory persistence, a real broker and executor, and
//! configurable test tools.
#![allow(
    dead_code,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::disallowed_methods
)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    AppendOptions, EventPublisher, EventStore, PortResult, ToolCallRequest, ToolDisposition,
    ToolHost, ToolInvocationContext, ToolPrincipal, ToolWorkspace, log_accepts,
};
use craft_domain::authz::AccessLevel;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{
    Approver, CategoryFilter, PermissionCategory, PermissionPolicy, PolicyEffect, PolicyScope,
    ReplayPolicy, SideEffectClass, TargetFilter, ToolCategory,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{
    ApprovalId, CorrelationId, ProjectId, RuntimeId, SessionId, ToolExecutionId, TurnId, UserId,
    WorkspaceId,
};
use craft_domain::names::AgentId;
use craft_execution::{ExecutionPolicy, ExecutorRegistry, LocalExecutor};
use craft_observability::Redactor;
use craft_permissions::{
    ApprovalVerdict, BrokerConfig, InMemoryApprovalSink, InMemoryAuditSink, InMemoryPolicyStore,
    PermissionBroker, PolicyRule, Target,
};
use craft_tools::{
    PermissionEnv, Tool, ToolError, ToolExecContext, ToolMeta, ToolOutput, ToolPermission,
    ToolRegistry, ToolRuntime, ToolRuntimeConfig, ToolRuntimeDeps,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

/// Publishes durable events through the event store and keeps ephemeral
/// stream updates (`tool.execution.output`, ...) in memory, like the daemon's
/// publisher routes them to the ephemeral sink: the event log never accepts
/// them (ADR 0015). Tests read both back.
#[derive(Debug)]
pub struct StorePublisher {
    pub store: MemoryStore,
    pub live: Arc<Mutex<Vec<NewEvent>>>,
}

#[async_trait]
impl EventPublisher for StorePublisher {
    async fn publish(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        let (durable, live): (Vec<_>, Vec<_>) = events
            .into_iter()
            .partition(|e| e.known_type().is_none_or(log_accepts));
        self.live.lock().unwrap().extend(live);
        if durable.is_empty() {
            return Ok(Vec::new());
        }
        self.store.append(session, durable, options).await
    }

    async fn notify_committed(&self, _events: &[Event]) {}
}

pub fn rule(effect: PolicyEffect, category: PermissionCategory) -> PolicyRule {
    PolicyRule {
        policy: PermissionPolicy {
            id: craft_domain::ids::PolicyId::new(),
            scope: PolicyScope::Global,
            category: CategoryFilter::Only(category),
            target: TargetFilter::Any,
            effect,
            expires_at: None,
            reason: None,
            created_by: UserId::new(),
            created_at: craft_domain::clock::test_epoch(),
        },
        pattern: None,
    }
}

pub struct Harness {
    pub store: MemoryStore,
    /// Ephemeral stream updates the publisher received (never appended).
    pub live: Arc<Mutex<Vec<NewEvent>>>,
    pub clock: Arc<ManualClock>,
    pub sink: Arc<InMemoryApprovalSink>,
    pub policies: Arc<InMemoryPolicyStore>,
    pub broker: Arc<PermissionBroker>,
    pub registry: Arc<ToolRegistry>,
    pub executors: Arc<ExecutorRegistry>,
    pub runtime: Arc<ToolRuntime>,
    pub dir: tempfile::TempDir,
    /// The scratch root, when the harness was built with one.
    pub scratch: Option<tempfile::TempDir>,
    pub session_id: SessionId,
    pub project_id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub runtime_id: RuntimeId,
    pub agent: AgentId,
}

pub struct HarnessOptions {
    pub rules: Vec<PolicyRule>,
    pub config: ToolRuntimeConfig,
    pub publisher: bool,
    pub register_executor: bool,
    pub metrics: Option<Arc<craft_observability::MetricsRegistry>>,
    /// Give sessions a scratch root (ADR 0030) with this pre-approval.
    pub scratch: Option<craft_permissions::ScratchPolicy>,
}

impl Default for HarnessOptions {
    fn default() -> Self {
        Self {
            rules: Vec::new(),
            config: ToolRuntimeConfig::default(),
            publisher: false,
            register_executor: true,
            metrics: None,
            scratch: None,
        }
    }
}

impl Harness {
    pub fn new() -> Self {
        Self::with(HarnessOptions::default())
    }

    pub fn allowing(categories: &[PermissionCategory]) -> Self {
        Self::with(HarnessOptions {
            rules: categories
                .iter()
                .map(|c| rule(PolicyEffect::Allow, *c))
                .collect(),
            ..HarnessOptions::default()
        })
    }

    pub fn with(opts: HarnessOptions) -> Self {
        let clock = Arc::new(ManualClock::at_epoch());
        let store = MemoryStore::with_clock(clock.clone());
        let sink = Arc::new(InMemoryApprovalSink::new());
        let policies = Arc::new(InMemoryPolicyStore::with_rules(opts.rules));
        let redactor = Arc::new(Redactor::new().unwrap());
        let broker = Arc::new(PermissionBroker::new(
            sink.clone(),
            policies.clone(),
            Arc::new(InMemoryAuditSink::new()),
            clock.clone(),
            redactor.clone(),
            BrokerConfig {
                scratch: opts.scratch.unwrap_or_default(),
                ..BrokerConfig::default()
            },
        ));
        let scratch = opts.scratch.map(|_| tempfile::tempdir().unwrap());
        let registry = Arc::new(ToolRegistry::new());
        let executors = Arc::new(ExecutorRegistry::new());
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        if opts.register_executor {
            let mut roots = vec![root];
            if let Some(s) = &scratch {
                roots.push(s.path().canonicalize().unwrap());
            }
            let policy = Arc::new(ExecutionPolicy::builder(roots).build().unwrap());
            executors
                .register_default(Arc::new(LocalExecutor::new(policy)))
                .unwrap();
        }
        let deps = ToolRuntimeDeps {
            registry: registry.clone(),
            broker: broker.clone(),
            executors: executors.clone(),
            tool_executions: Arc::new(store.clone()),
            uow: Arc::new(store.clone()),
            artifacts: Arc::new(store.clone()),
        };
        let mut builder = ToolRuntime::builder(deps)
            .clock(clock.clone())
            .redactor(redactor)
            .config(opts.config);
        if let Some(s) = &scratch {
            builder = builder.scratch(craft_tools::ScratchDirs::new(
                s.path().canonicalize().unwrap(),
            ));
        }
        if let Some(m) = opts.metrics {
            builder = builder.metrics(m);
        }
        let live = Arc::new(Mutex::new(Vec::new()));
        if opts.publisher {
            builder = builder.event_publisher(Arc::new(StorePublisher {
                store: store.clone(),
                live: Arc::clone(&live),
            }));
        }
        let runtime = Arc::new(builder.build().unwrap());
        Self {
            store,
            live,
            clock,
            sink,
            policies,
            broker,
            registry,
            executors,
            runtime,
            dir,
            scratch,
            session_id: SessionId::new(),
            project_id: ProjectId::new(),
            workspace_id: WorkspaceId::new(),
            runtime_id: RuntimeId::new(),
            agent: AgentId::new("coder").unwrap(),
        }
    }

    pub fn root(&self) -> std::path::PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    pub fn ctx(&self) -> ToolInvocationContext {
        ToolInvocationContext {
            session_id: self.session_id,
            project_id: self.project_id,
            turn_id: TurnId::new(),
            runtime_id: self.runtime_id,
            execution_id: None,
            agent_id: self.agent.clone(),
            workspace: ToolWorkspace {
                id: self.workspace_id,
                root: self.root().to_string_lossy().into_owned(),
                executor_id: None,
            },
            principal: ToolPrincipal::default(),
            cancel: CancellationToken::new(),
            correlation_id: CorrelationId::new(),
            causation_id: None,
            trace: None,
        }
    }

    pub fn call(&self, tool: &str, args: Value) -> ToolCallRequest {
        ToolCallRequest::new("call_1", tool, args)
    }

    pub fn call_with_id(&self, tool: &str, args: Value, id: ToolExecutionId) -> ToolCallRequest {
        let mut c = self.call(tool, args);
        c.tool_execution_id = Some(id);
        c
    }

    pub fn register(&self, tool: Arc<dyn Tool>) {
        self.registry.register(tool).unwrap();
    }

    pub async fn begin(&self, tool: &str, args: Value) -> ToolDisposition {
        self.runtime
            .begin(self.call(tool, args), self.ctx())
            .await
            .unwrap()
    }

    pub fn approver() -> Approver {
        Approver {
            user_id: UserId::new(),
            access_level: AccessLevel::Approver,
            client_id: None,
        }
    }

    pub async fn approve(&self, id: ApprovalId) {
        self.broker
            .resolve(
                id,
                Self::approver(),
                ApprovalVerdict::approve(),
                self.clock.now(),
            )
            .await
            .unwrap();
    }

    pub async fn reject(&self, id: ApprovalId) {
        self.broker
            .resolve(
                id,
                Self::approver(),
                ApprovalVerdict::reject("no"),
                self.clock.now(),
            )
            .await
            .unwrap();
    }

    /// The durable events of the session, then the ephemeral updates the
    /// publisher received.
    pub fn envelopes(&self) -> Vec<NewEvent> {
        let mut all: Vec<NewEvent> = self
            .store
            .all_events(&self.session_id)
            .into_iter()
            .map(|e| e.envelope)
            .collect();
        all.extend(
            self.live
                .lock()
                .unwrap()
                .iter()
                .filter(|e| e.session_id == self.session_id)
                .cloned(),
        );
        all
    }

    pub fn events_of(&self, kind: &str) -> Vec<NewEvent> {
        self.envelopes()
            .into_iter()
            .filter(|e| e.event_type.to_string() == kind)
            .collect()
    }

    pub fn event_kinds(&self) -> Vec<String> {
        self.envelopes()
            .into_iter()
            .map(|e| e.event_type.to_string())
            .collect()
    }
}

#[derive(Clone)]
pub enum Behavior {
    Text(String),
    Panic,
    /// Returns when the cancellation token fires.
    WaitForCancel,
    /// Ignores cancellation for this long.
    Sleep(Duration),
    /// Returns this many bytes of text.
    Big(usize),
    /// Returns a text containing a secret-shaped value.
    Secret,
    /// Emits live output chunks, then returns.
    Stream,
}

/// A configurable tool that counts its executions.
#[derive(Debug)]
pub struct TestTool {
    meta: ToolMeta,
    pub runs: Arc<AtomicUsize>,
    behavior: Behavior,
    category: PermissionCategory,
    pub seen: std::sync::Mutex<Vec<Value>>,
}

impl std::fmt::Debug for Behavior {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Behavior")
    }
}

impl TestTool {
    pub fn new(
        name: &str,
        category: PermissionCategory,
        class: SideEffectClass,
        behavior: Behavior,
    ) -> Arc<Self> {
        Self::with_mode(
            name,
            category,
            class,
            behavior,
            craft_tools::ExecutionMode::Sync,
        )
    }

    pub fn with_mode(
        name: &str,
        category: PermissionCategory,
        class: SideEffectClass,
        behavior: Behavior,
        mode: craft_tools::ExecutionMode,
    ) -> Arc<Self> {
        let schema = json!({
            "type": "object",
            "properties": {"text": {"type": "string", "maxLength": 100}, "path": {"type": "string"}},
        });
        let meta = ToolMeta::new(name, ToolCategory::Custom, "A test tool.", schema)
            .unwrap()
            .permissions([category])
            .side_effect(class)
            .replay(match class {
                SideEffectClass::SideEffecting | SideEffectClass::Irreversible => {
                    ReplayPolicy::NeverReexecute
                }
                _ => ReplayPolicy::ReplayRecordedResult,
            })
            .mode(mode)
            .timeout(Duration::from_millis(500), Duration::from_secs(1));
        Arc::new(Self {
            meta,
            runs: Arc::new(AtomicUsize::new(0)),
            behavior,
            category,
            seen: std::sync::Mutex::new(Vec::new()),
        })
    }

    pub fn meta_id(&self) -> craft_domain::names::ToolId {
        self.meta.id.clone()
    }

    pub fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl Tool for TestTool {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        _env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let target = args
            .get("path")
            .and_then(Value::as_str)
            .map_or(Target::None, |p| Target::Path(p.to_owned()));
        Ok(ToolPermission::new(self.category, target))
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        self.runs.fetch_add(1, Ordering::SeqCst);
        self.seen.lock().unwrap().push(args.clone());
        match &self.behavior {
            Behavior::Text(t) => Ok(ToolOutput::text(format!(
                "{t}{}",
                args.get("text").and_then(Value::as_str).unwrap_or("")
            ))),
            Behavior::Panic => panic!("tool body panicked"),
            Behavior::WaitForCancel => {
                ctx.cancel.cancelled().await;
                Err(ToolError::Cancelled)
            }
            Behavior::Sleep(d) => {
                tokio::time::sleep(*d).await;
                Ok(ToolOutput::text("slept"))
            }
            Behavior::Big(n) => Ok(ToolOutput::text("x".repeat(*n))),
            Behavior::Stream => {
                ctx.output
                    .emit(craft_execution::StreamKind::Stdout, "line one\n");
                ctx.output.emit(
                    craft_execution::StreamKind::Stderr,
                    concat!(
                        "warn token=",
                        "sk-ant-api03-",
                        "FAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKE\n"
                    ),
                );
                tokio::time::sleep(Duration::from_millis(20)).await;
                Ok(ToolOutput::text("done"))
            }
            Behavior::Secret => Ok(ToolOutput::text(concat!(
                "token=",
                "sk-ant-api03-",
                "FAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKE"
            ))),
        }
    }
}

pub fn completed(d: ToolDisposition) -> craft_application::ports::ToolOutcome {
    match d {
        ToolDisposition::Completed(o) => o,
        other => panic!("expected Completed, got {other:?}"),
    }
}

pub fn rejected(d: ToolDisposition) -> craft_application::ports::ToolOutcome {
    match d {
        ToolDisposition::Rejected(o) => o,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

pub fn awaiting(d: ToolDisposition) -> (ToolExecutionId, ApprovalId) {
    match d {
        ToolDisposition::AwaitingApproval {
            tool_execution_id,
            approval_id,
        } => (tool_execution_id, approval_id),
        other => panic!("expected AwaitingApproval, got {other:?}"),
    }
}

/// Run a call; if it needs approval (for example `sh -c ...`, a nested shell
/// that the policy never matches through), approve it and resume.
pub async fn run_approved(
    h: &Harness,
    tool: &str,
    args: Value,
) -> craft_application::ports::ToolOutcome {
    match h.begin(tool, args).await {
        ToolDisposition::AwaitingApproval {
            tool_execution_id,
            approval_id,
        } => {
            h.approve(approval_id).await;
            completed(h.runtime.resume(tool_execution_id, h.ctx()).await.unwrap())
        }
        other => completed(other),
    }
}

/// A harness with every built-in tool registered and all categories allowed.
pub fn tools_harness() -> Harness {
    tools_harness_with(craft_tools::BuiltinConfig::default())
}

pub fn tools_harness_with(cfg: craft_tools::BuiltinConfig) -> Harness {
    let h = Harness::allowing(&PermissionCategory::ALL);
    craft_tools::register_builtins(&h.registry, &cfg).unwrap();
    h
}
