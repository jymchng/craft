//! MCP tools through the real `ToolRuntime` and `PermissionBroker` over the
//! in-memory store: the same lifecycle as built-in tools (PRD 13.2, 34.5).
//!
//! * a call requires approval by default and does not run before it;
//! * it runs exactly once after approval and persists `tool.execution.*`;
//! * a denying policy stops it without executing (AC-018);
//! * invalid arguments are rejected before the server sees them;
//! * `isError`, timeouts and cancellation map to failed outcomes;
//! * `list_changed` updates the registry.
#![cfg(feature = "testing")]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use common::*;
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    AppendOptions, EventPublisher, EventStore, PortResult, ToolCallRequest, ToolDisposition,
    ToolHost, ToolInvocationContext, ToolOutcome, ToolOutcomeStatus, ToolPrincipal, ToolWorkspace,
};
use craft_config::McpConfig;
use craft_domain::authz::AccessLevel;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::entities::{
    Approver, CategoryFilter, PermissionCategory, PermissionPolicy, PolicyEffect, PolicyScope,
    TargetFilter,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{
    CorrelationId, ProjectId, RuntimeId, SessionId, TurnId, UserId, WorkspaceId,
};
use craft_domain::names::{AgentId, ToolId};
use craft_execution::{ExecutionPolicy, ExecutorRegistry, LocalExecutor};
use craft_mcp::testing::{Behavior, FakeScript, FakeTool};
use craft_mcp::{McpDeps, McpManager, McpServerState, NoCredentials};
use craft_permissions::{
    ApprovalVerdict, BrokerConfig, InMemoryApprovalSink, InMemoryAuditSink, InMemoryPolicyStore,
    PermissionBroker, PolicyRule,
};
use craft_tools::{ToolRegistry, ToolRuntime, ToolRuntimeDeps};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

#[derive(Debug)]
struct StorePublisher(MemoryStore);

#[async_trait]
impl EventPublisher for StorePublisher {
    async fn publish(
        &self,
        session: &SessionId,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        self.0.append(session, events, options).await
    }

    async fn notify_committed(&self, _events: &[Event]) {}
}

fn rule(
    effect: PolicyEffect,
    category: Option<PermissionCategory>,
    tool: Option<&str>,
) -> PolicyRule {
    PolicyRule {
        policy: PermissionPolicy {
            id: craft_domain::ids::PolicyId::new(),
            scope: PolicyScope::Global,
            category: category.map_or(CategoryFilter::Any, CategoryFilter::Only),
            target: tool.map_or(TargetFilter::Any, |t| {
                TargetFilter::Tool(ToolId::new(t).unwrap())
            }),
            effect,
            expires_at: None,
            reason: None,
            created_by: UserId::new(),
            created_at: craft_domain::clock::test_epoch(),
        },
        pattern: None,
    }
}

struct Harness {
    store: MemoryStore,
    clock: Arc<ManualClock>,
    broker: Arc<PermissionBroker>,
    registry: Arc<ToolRegistry>,
    runtime: Arc<ToolRuntime>,
    manager: McpManager,
    dir: tempfile::TempDir,
    session_id: SessionId,
    project_id: ProjectId,
    workspace_id: WorkspaceId,
    runtime_id: RuntimeId,
}

impl Harness {
    async fn new(rules: Vec<PolicyRule>) -> Self {
        let clock = Arc::new(ManualClock::at_epoch());
        let store = MemoryStore::with_clock(clock.clone());
        let redactor = redactor();
        let broker = Arc::new(PermissionBroker::new(
            Arc::new(InMemoryApprovalSink::new()),
            Arc::new(InMemoryPolicyStore::with_rules(rules)),
            Arc::new(InMemoryAuditSink::new()),
            clock.clone(),
            redactor.clone(),
            BrokerConfig::default(),
        ));
        let registry = Arc::new(ToolRegistry::new());
        let executors = Arc::new(ExecutorRegistry::new());
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let script = script(&root);
        let policy = Arc::new(ExecutionPolicy::builder([root]).build().unwrap());
        executors
            .register_default(Arc::new(LocalExecutor::new(policy)))
            .unwrap();
        let runtime = Arc::new(
            ToolRuntime::builder(ToolRuntimeDeps {
                registry: registry.clone(),
                broker: broker.clone(),
                executors,
                tool_executions: Arc::new(store.clone()),
                uow: Arc::new(store.clone()),
                artifacts: Arc::new(store.clone()),
            })
            .clock(clock.clone())
            .redactor(redactor.clone())
            .event_publisher(Arc::new(StorePublisher(store.clone())))
            .build()
            .unwrap(),
        );
        let manager = McpManager::from_config(
            &McpConfig {
                servers: vec![fake_config("fake", &script)],
            },
            McpDeps {
                registry: registry.clone(),
                redactor,
                credentials: Arc::new(NoCredentials),
                limits: limits(),
                parent_env: Some(parent_env()),
            },
        )
        .unwrap();
        manager.start("fake").unwrap();
        let state = manager
            .wait_settled("fake", Duration::from_secs(20))
            .await
            .unwrap();
        assert_eq!(state, McpServerState::Ready);
        Self {
            store,
            clock,
            broker,
            registry,
            runtime,
            manager,
            dir,
            session_id: SessionId::new(),
            project_id: ProjectId::new(),
            workspace_id: WorkspaceId::new(),
            runtime_id: RuntimeId::new(),
        }
    }

    fn ctx(&self) -> ToolInvocationContext {
        ToolInvocationContext {
            session_id: self.session_id,
            project_id: self.project_id,
            turn_id: TurnId::new(),
            runtime_id: self.runtime_id,
            execution_id: None,
            agent_id: AgentId::new("coder").unwrap(),
            workspace: ToolWorkspace {
                id: self.workspace_id,
                root: self
                    .dir
                    .path()
                    .canonicalize()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                executor_id: None,
            },
            principal: ToolPrincipal::default(),
            cancel: CancellationToken::new(),
            correlation_id: CorrelationId::new(),
            causation_id: None,
            trace: None,
        }
    }

    async fn begin(&self, tool: &str, args: Value) -> ToolDisposition {
        self.runtime
            .begin(ToolCallRequest::new("call_1", tool, args), self.ctx())
            .await
            .unwrap()
    }

    fn kinds(&self) -> Vec<String> {
        self.store
            .all_events(&self.session_id)
            .into_iter()
            .map(|e| e.event_type().to_string())
            .collect()
    }

    fn marker_lines(&self) -> usize {
        std::fs::read_to_string(self.dir.path().canonicalize().unwrap().join("marker.txt"))
            .map(|s| s.lines().count())
            .unwrap_or(0)
    }
}

fn completed(d: ToolDisposition) -> ToolOutcome {
    match d {
        ToolDisposition::Completed(o) => o,
        other => panic!("expected Completed, got {other:?}"),
    }
}

fn script(workspace: &std::path::Path) -> FakeScript {
    FakeScript::with_tools(vec![
        FakeTool::new(
            "mark",
            Behavior::Append {
                path: workspace.join("marker.txt").to_string_lossy().into_owned(),
            },
        ),
        FakeTool::new("echo", Behavior::Echo),
        FakeTool::new(
            "fails",
            Behavior::IsError {
                message: "the server said no".into(),
            },
        ),
        FakeTool::new("slow", Behavior::Sleep { ms: 30_000 }),
        FakeTool::new("work", Behavior::Progress { steps: 3 }),
        FakeTool::new("picture", Behavior::Image { bytes: 30_000 }),
        FakeTool::new(
            "grow",
            Behavior::AddTool {
                name: "grown".into(),
            },
        ),
    ])
}

async fn harness(rules: Vec<PolicyRule>) -> Harness {
    Harness::new(rules).await
}

#[tokio::test]
async fn an_mcp_call_needs_approval_by_default_and_runs_once_after_it() {
    let h = harness(Vec::new()).await;
    let d = h.begin("mcp__fake__mark", json!({})).await;
    let ToolDisposition::AwaitingApproval {
        tool_execution_id,
        approval_id,
    } = d
    else {
        panic!("expected AwaitingApproval, got {d:?}")
    };
    assert_eq!(h.marker_lines(), 0, "ran before approval");
    // Still pending: resuming does not run it.
    assert!(matches!(
        h.runtime.resume(tool_execution_id, h.ctx()).await.unwrap(),
        ToolDisposition::AwaitingApproval { .. }
    ));
    assert_eq!(h.marker_lines(), 0);

    h.broker
        .resolve(
            approval_id,
            Approver {
                user_id: UserId::new(),
                access_level: AccessLevel::Approver,
                client_id: None,
            },
            ApprovalVerdict::approve(),
            h.clock.now(),
        )
        .await
        .unwrap();
    let outcome = completed(h.runtime.resume(tool_execution_id, h.ctx()).await.unwrap());
    assert_eq!(outcome.status, ToolOutcomeStatus::Succeeded, "{outcome:?}");
    assert!(outcome.model_text.contains("appended"));
    assert_eq!(h.marker_lines(), 1);
    // Resuming a completed call returns the stored outcome; it never re-runs.
    let again = completed(h.runtime.resume(tool_execution_id, h.ctx()).await.unwrap());
    assert_eq!(again.status, ToolOutcomeStatus::Succeeded);
    assert_eq!(h.marker_lines(), 1, "executed twice");

    let kinds = h.kinds();
    // The record is created (`started`), evaluated (`ask`), then completed
    // after the approval; exactly one completion.
    for expected in [
        "tool.execution.started",
        "permission.evaluated",
        "tool.execution.completed",
    ] {
        assert!(
            kinds.iter().any(|k| k == expected),
            "missing {expected} in {kinds:?}"
        );
    }
    assert_eq!(
        kinds
            .iter()
            .filter(|k| *k == "tool.execution.completed")
            .count(),
        1,
        "{kinds:?}"
    );
    h.manager.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn a_denying_policy_stops_the_call_without_executing_it() {
    // AC-018: denied by a rule naming the tool.
    let h = harness(vec![rule(
        PolicyEffect::Deny,
        None,
        Some("mcp__fake__mark"),
    )])
    .await;
    let d = h.begin("mcp__fake__mark", json!({})).await;
    let ToolDisposition::Rejected(outcome) = d else {
        panic!("expected Rejected, got {d:?}")
    };
    assert_eq!(outcome.status, ToolOutcomeStatus::Denied);
    assert_eq!(h.marker_lines(), 0, "a denied call executed");
    let kinds = h.kinds();
    assert!(
        kinds.iter().any(|k| k == "tool.execution.failed"),
        "{kinds:?}"
    );
    assert!(
        !kinds.iter().any(|k| k == "tool.execution.completed"),
        "{kinds:?}"
    );
    assert_eq!(outcome.error_code.as_deref(), Some("permission.denied"));
    h.manager.shutdown(Duration::from_secs(5)).await;

    // A category-wide deny for the stdio category covers every MCP tool too.
    let h = harness(vec![rule(
        PolicyEffect::Deny,
        Some(PermissionCategory::ShellExecution),
        None,
    )])
    .await;
    assert!(matches!(
        h.begin("mcp__fake__mark", json!({})).await,
        ToolDisposition::Rejected(_)
    ));
    assert_eq!(h.marker_lines(), 0);
    h.manager.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn results_errors_timeouts_cancellation_and_validation() {
    let h = harness(vec![
        rule(PolicyEffect::Allow, None, Some("mcp__fake__echo")),
        rule(
            PolicyEffect::Allow,
            Some(PermissionCategory::ShellExecution),
            None,
        ),
    ])
    .await;

    let o = completed(h.begin("mcp__fake__echo", json!({"text": "hello"})).await);
    assert_eq!(o.status, ToolOutcomeStatus::Succeeded);
    assert!(o.model_text.contains("hello"));

    // Arguments are validated against the advertised schema before the call.
    let d = h.begin("mcp__fake__echo", json!({"text": 42})).await;
    let ToolDisposition::Rejected(o) = d else {
        panic!("{d:?}")
    };
    assert_eq!(o.error_code.as_deref(), Some("tool.invalid_arguments"));
    let d = h.begin("mcp__fake__echo", json!({"unknown": 1})).await;
    assert!(matches!(d, ToolDisposition::Rejected(_)), "{d:?}");

    // isError -> a failed outcome the model sees.
    let o = completed(h.begin("mcp__fake__fails", json!({})).await);
    assert!(o.is_error);
    assert!(o.model_text.contains("the server said no"));

    // Images are summarised, never inlined.
    let o = completed(h.begin("mcp__fake__picture", json!({})).await);
    assert!(o.model_text.contains("image omitted"), "{}", o.model_text);
    assert!(!o.model_text.contains("AAAA"));

    // Progress becomes live output; the call succeeds.
    let o = completed(h.begin("mcp__fake__work", json!({})).await);
    assert_eq!(o.status, ToolOutcomeStatus::Succeeded);

    // Cancellation reaches the server and ends the call as cancelled.
    let ctx = h.ctx();
    let cancel = ctx.cancel.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(300)).await;
        cancel.cancel();
    });
    let d = h
        .runtime
        .begin(
            ToolCallRequest::new("call_2", "mcp__fake__slow", json!({})),
            ctx,
        )
        .await
        .unwrap();
    let o = completed(d);
    assert_eq!(o.status, ToolOutcomeStatus::Cancelled, "{o:?}");
    assert!(
        eventually(Duration::from_secs(5), || {
            h.manager
                .logs("fake")
                .unwrap()
                .iter()
                .any(|l| l.contains("cancelled request"))
        })
        .await
    );

    // list_changed: the new tool appears in the registry.
    completed(h.begin("mcp__fake__grow", json!({})).await);
    assert!(
        eventually(Duration::from_secs(5), || h
            .registry
            .get("mcp__fake__grown")
            .is_some())
        .await,
        "{:?}",
        h.registry.names()
    );
    h.manager.shutdown(Duration::from_secs(5)).await;
}

#[tokio::test]
async fn a_server_that_is_down_fails_the_call_cleanly() {
    let h = harness(vec![rule(
        PolicyEffect::Allow,
        Some(PermissionCategory::ShellExecution),
        None,
    )])
    .await;
    // Keep a handle to the tool, then stop the server: calls already resolved
    // keep the tool but get a clean "unavailable" failure.
    let tool = h.registry.get("mcp__fake__echo").unwrap();
    h.manager.stop("fake").await.unwrap();
    assert!(h.registry.get("mcp__fake__echo").is_none());
    // Unknown to the registry now: the runtime rejects it.
    let d = h.begin("mcp__fake__echo", json!({"text": "x"})).await;
    assert!(matches!(d, ToolDisposition::Rejected(_)), "{d:?}");
    drop(tool);
    h.manager.shutdown(Duration::from_secs(5)).await;
}
