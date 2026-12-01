//! Full lifecycle tests: permissions, approvals, durability, crash semantics.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

mod common;

use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{
    ToolContent, ToolDisposition, ToolExecutionRepo, ToolHost, ToolHostError, ToolOutcomeStatus,
    ToolScope,
};
use craft_domain::entities::{
    PermissionCategory, PolicyEffect, ReplayPolicy, SideEffectClass, ToolExecution,
};
use craft_domain::ids::{SessionId, ToolExecutionId};
use craft_domain::names::{AgentId, ToolId};
use craft_domain::state::ToolExecutionStatus;
use craft_tools::{ExecutionMode, ToolRuntimeConfig};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use common::{Behavior, Harness, HarnessOptions, TestTool, rule};

const READ: PermissionCategory = PermissionCategory::FilesystemRead;
const WRITE: PermissionCategory = PermissionCategory::FilesystemWrite;

fn text_tool(name: &str, class: SideEffectClass) -> Arc<TestTool> {
    TestTool::new(name, READ, class, Behavior::Text("echo:".into()))
}

async fn record(h: &Harness, id: ToolExecutionId) -> ToolExecution {
    h.store.get(&id).await.unwrap()
}

fn completed(d: ToolDisposition) -> craft_application::ports::ToolOutcome {
    match d {
        ToolDisposition::Completed(o) => o,
        other => panic!("expected Completed, got {other:?}"),
    }
}

fn rejected(d: ToolDisposition) -> craft_application::ports::ToolOutcome {
    match d {
        ToolDisposition::Rejected(o) => o,
        other => panic!("expected Rejected, got {other:?}"),
    }
}

fn awaiting(d: ToolDisposition) -> (ToolExecutionId, craft_domain::ids::ApprovalId) {
    match d {
        ToolDisposition::AwaitingApproval {
            tool_execution_id,
            approval_id,
        } => (tool_execution_id, approval_id),
        other => panic!("expected AwaitingApproval, got {other:?}"),
    }
}

// ---- permissions -------------------------------------------------------

#[tokio::test]
async fn allow_by_policy_executes_persists_and_emits_events() {
    let h = Harness::allowing(&[READ]);
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let id = ToolExecutionId::new();
    let out = completed(
        h.runtime
            .begin(h.call_with_id("echo", json!({"text": "hi"}), id), h.ctx())
            .await
            .unwrap(),
    );
    assert_eq!(out.status, ToolOutcomeStatus::Succeeded);
    assert_eq!(out.model_text, "echo:hi");
    assert!(!out.is_error);
    assert_eq!(tool.runs(), 1);

    let rec = record(&h, id).await;
    assert_eq!(rec.status, ToolExecutionStatus::Completed);
    assert!(rec.started_at.is_some() && rec.completed_at.is_some());
    assert_eq!(rec.side_effect_class, SideEffectClass::PureReadOnly);
    assert_eq!(
        rec.effective_replay_policy(),
        ReplayPolicy::ReplayRecordedResult
    );
    assert_eq!(
        rec.permission_decision.as_ref().unwrap().effect,
        PolicyEffect::Allow
    );
    assert!(rec.output_artifact.is_some());
    assert_eq!(rec.execution_backend.as_deref(), Some("local"));
    assert_eq!(
        h.event_kinds(),
        [
            "tool.execution.started",
            "permission.evaluated",
            "tool.execution.completed"
        ]
    );
}

#[tokio::test]
async fn deny_never_executes_ac018() {
    // The body would panic if it ever ran.
    let h = Harness::with(HarnessOptions {
        rules: vec![rule(PolicyEffect::Deny, READ)],
        ..HarnessOptions::default()
    });
    let tool = TestTool::new("boom", READ, SideEffectClass::PureReadOnly, Behavior::Panic);
    h.register(tool.clone());
    let id = ToolExecutionId::new();
    let out = rejected(
        h.runtime
            .begin(h.call_with_id("boom", json!({}), id), h.ctx())
            .await
            .unwrap(),
    );
    assert_eq!(out.status, ToolOutcomeStatus::Denied);
    assert_eq!(out.error_code.as_deref(), Some("permission.denied"));
    assert!(out.is_error);
    assert_eq!(tool.runs(), 0, "a denied body must never run");
    let rec = record(&h, id).await;
    assert_eq!(rec.status, ToolExecutionStatus::Denied);
    assert!(rec.started_at.is_none());
    assert_eq!(rec.error.as_ref().unwrap().code, "permission.denied");
    assert!(
        h.event_kinds()
            .contains(&"tool.execution.failed".to_owned())
    );
    // Resume of a denied call returns the same rejection and still never runs.
    let again = rejected(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(again, out);
    assert_eq!(tool.runs(), 0);
}

#[tokio::test]
async fn pending_never_executes_and_is_durable() {
    let h = Harness::new(); // default policy: ask
    let tool = TestTool::new("boom", READ, SideEffectClass::PureReadOnly, Behavior::Panic);
    h.register(tool.clone());
    let (id, approval) = awaiting(h.begin("boom", json!({})).await);
    assert_eq!(tool.runs(), 0);
    let rec = record(&h, id).await;
    assert_eq!(rec.status, ToolExecutionStatus::AwaitingApproval);
    assert_eq!(rec.approval_id, Some(approval));
    assert!(rec.started_at.is_none());
    let evaluated = h.events_of("permission.evaluated");
    assert_eq!(evaluated.len(), 1);
    // Still pending: resume reports the same approval and never runs.
    for _ in 0..3 {
        let (id2, a2) = awaiting(h.runtime.resume(id, h.ctx()).await.unwrap());
        assert_eq!((id2, a2), (id, approval));
    }
    assert_eq!(tool.runs(), 0);
    // Exactly one approval was created.
    assert_eq!(h.sink.snapshot().len(), 1);
}

#[tokio::test]
async fn approve_from_another_task_then_resume_executes_exactly_once() {
    let h = Arc::new(Harness::new());
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let (id, approval) = awaiting(h.begin("echo", json!({"text": "x"})).await);
    {
        let h2 = h.clone();
        tokio::spawn(async move { h2.approve(approval).await })
            .await
            .unwrap();
    }
    let out = completed(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(out.model_text, "echo:x");
    assert_eq!(tool.runs(), 1);
    let rec = record(&h, id).await;
    assert_eq!(rec.status, ToolExecutionStatus::Completed);
    assert!(rec.started_at.is_some());
    // Resume again: stored outcome, no second execution.
    let again = completed(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(again, out);
    assert_eq!(tool.runs(), 1);
}

#[tokio::test]
async fn rejected_approval_yields_rejected_and_never_runs() {
    let h = Harness::new();
    let tool = TestTool::new("boom", READ, SideEffectClass::PureReadOnly, Behavior::Panic);
    h.register(tool.clone());
    let (id, approval) = awaiting(h.begin("boom", json!({})).await);
    h.reject(approval).await;
    let out = rejected(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(out.status, ToolOutcomeStatus::Denied);
    assert_eq!(out.error_code.as_deref(), Some("permission.rejected"));
    assert_eq!(tool.runs(), 0);
    assert_eq!(record(&h, id).await.status, ToolExecutionStatus::Denied);
}

#[tokio::test]
async fn expired_approval_is_not_executed() {
    let h = Harness::new();
    let tool = TestTool::new("boom", READ, SideEffectClass::PureReadOnly, Behavior::Panic);
    h.register(tool.clone());
    let (id, _approval) = awaiting(h.begin("boom", json!({})).await);
    h.clock.advance(chrono::Duration::minutes(11));
    let out = rejected(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(out.error_code.as_deref(), Some("permission.expired"));
    assert_eq!(tool.runs(), 0);
    assert_eq!(record(&h, id).await.status, ToolExecutionStatus::Denied);
}

#[tokio::test]
async fn thirty_two_concurrent_resumes_run_the_tool_once() {
    let h = Arc::new(Harness::new());
    let tool = TestTool::new(
        "slowish",
        READ,
        SideEffectClass::PureReadOnly,
        Behavior::Sleep(Duration::from_millis(50)),
    );
    h.register(tool.clone());
    let (id, approval) = awaiting(h.begin("slowish", json!({})).await);
    h.approve(approval).await;
    let mut tasks = Vec::new();
    for _ in 0..32 {
        let h = h.clone();
        tasks.push(tokio::spawn(async move {
            h.runtime.resume(id, h.ctx()).await.unwrap()
        }));
    }
    let mut outcomes = Vec::new();
    for t in tasks {
        outcomes.push(completed(t.await.unwrap()));
    }
    assert_eq!(tool.runs(), 1, "exactly one execution for 32 resumes");
    assert!(outcomes.iter().all(|o| o == &outcomes[0]));
    assert_eq!(outcomes[0].status, ToolOutcomeStatus::Succeeded);
}

#[tokio::test]
async fn begin_with_caller_supplied_id_is_idempotent() {
    let h = Harness::allowing(&[WRITE]);
    let tool = TestTool::new(
        "w",
        WRITE,
        SideEffectClass::SideEffecting,
        Behavior::Text("w".into()),
    );
    h.register(tool.clone());
    let id = ToolExecutionId::new();
    let a = completed(
        h.runtime
            .begin(h.call_with_id("w", json!({}), id), h.ctx())
            .await
            .unwrap(),
    );
    let b = completed(
        h.runtime
            .begin(h.call_with_id("w", json!({}), id), h.ctx())
            .await
            .unwrap(),
    );
    assert_eq!(a, b);
    assert_eq!(tool.runs(), 1);
}

// ---- durability across restarts ---------------------------------------

#[tokio::test]
async fn completed_outcome_survives_a_new_runtime_instance() {
    let h = Harness::allowing(&[READ]);
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let id = ToolExecutionId::new();
    let first = completed(
        h.runtime
            .begin(h.call_with_id("echo", json!({"text": "a"}), id), h.ctx())
            .await
            .unwrap(),
    );
    // "Restart": a brand-new runtime over the same durable stores.
    let rt2 = craft_tools::ToolRuntime::builder(craft_tools::ToolRuntimeDeps {
        registry: h.registry.clone(),
        broker: h.broker.clone(),
        executors: h.executors.clone(),
        tool_executions: Arc::new(h.store.clone()),
        uow: Arc::new(h.store.clone()),
        artifacts: Arc::new(h.store.clone()),
    })
    .clock(h.clock.clone())
    .build()
    .unwrap();
    let second = completed(rt2.resume(id, h.ctx()).await.unwrap());
    assert_eq!(first, second);
    assert_eq!(tool.runs(), 1, "a completed call is never executed again");
}

#[tokio::test]
async fn pending_approval_survives_a_restart() {
    let h = Harness::new();
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let (id, approval) = awaiting(h.begin("echo", json!({"text": "r"})).await);
    let rt2 = craft_tools::ToolRuntime::builder(craft_tools::ToolRuntimeDeps {
        registry: h.registry.clone(),
        broker: h.broker.clone(),
        executors: h.executors.clone(),
        tool_executions: Arc::new(h.store.clone()),
        uow: Arc::new(h.store.clone()),
        artifacts: Arc::new(h.store.clone()),
    })
    .clock(h.clock.clone())
    .build()
    .unwrap();
    h.approve(approval).await;
    let out = completed(rt2.resume(id, h.ctx()).await.unwrap());
    assert_eq!(out.model_text, "echo:r");
    assert_eq!(tool.runs(), 1);
}

fn running_record(h: &Harness, tool: &Arc<TestTool>, class: SideEffectClass) -> ToolExecution {
    let mut rec = ToolExecution::request(
        h.session_id,
        h.ctx().turn_id,
        tool.meta_id(),
        json!({"text": "again"}),
        craft_domain::clock::test_epoch(),
    );
    rec.classify(class).unwrap();
    rec.start(h.runtime_id, craft_domain::clock::test_epoch())
        .unwrap();
    rec
}

#[tokio::test]
async fn crash_while_running_needs_intervention_and_never_reexecutes() {
    for class in [
        SideEffectClass::SideEffecting,
        SideEffectClass::Irreversible,
        SideEffectClass::Unknown,
    ] {
        let h = Harness::allowing(&[WRITE]);
        let tool = TestTool::new("w", WRITE, class, Behavior::Text("w".into()));
        h.register(tool.clone());
        let rec = running_record(&h, &tool, class);
        let id = rec.id;
        h.store.create(rec).await.unwrap();
        for _ in 0..2 {
            match h.runtime.resume(id, h.ctx()).await.unwrap() {
                ToolDisposition::NeedsIntervention {
                    tool_execution_id,
                    reason,
                } => {
                    assert_eq!(tool_execution_id, id);
                    assert!(reason.contains("not re-executed"), "{reason}");
                }
                other => panic!("{class:?}: expected NeedsIntervention, got {other:?}"),
            }
        }
        assert_eq!(tool.runs(), 0, "{class:?} must never be re-executed");
        assert_eq!(record(&h, id).await.status, ToolExecutionStatus::Running);
    }
}

#[tokio::test]
async fn crash_while_running_read_only_may_rerun() {
    let h = Harness::allowing(&[READ]);
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let rec = running_record(&h, &tool, SideEffectClass::PureReadOnly);
    let id = rec.id;
    h.store.create(rec).await.unwrap();
    let out = completed(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(out.model_text, "echo:again");
    assert_eq!(tool.runs(), 1);
    assert_eq!(record(&h, id).await.status, ToolExecutionStatus::Completed);
    // And it is not run a second time.
    completed(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(tool.runs(), 1);
}

#[tokio::test]
async fn read_only_rerun_needs_fresh_authorization() {
    let h = Harness::with(HarnessOptions {
        rules: vec![rule(PolicyEffect::Deny, READ)],
        ..HarnessOptions::default()
    });
    let tool = TestTool::new("echo", READ, SideEffectClass::PureReadOnly, Behavior::Panic);
    h.register(tool.clone());
    let rec = running_record(&h, &tool, SideEffectClass::PureReadOnly);
    let id = rec.id;
    h.store.create(rec).await.unwrap();
    let out = completed(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(out.status, ToolOutcomeStatus::Failed);
    assert_eq!(
        out.error_code.as_deref(),
        Some("permission.reauthorization_failed")
    );
    assert_eq!(tool.runs(), 0);
}

#[tokio::test]
async fn resume_checks_session_and_existence() {
    let h = Harness::allowing(&[READ]);
    h.register(text_tool("echo", SideEffectClass::PureReadOnly));
    let id = ToolExecutionId::new();
    h.runtime
        .begin(h.call_with_id("echo", json!({}), id), h.ctx())
        .await
        .unwrap();
    let mut other = h.ctx();
    other.session_id = SessionId::new();
    assert_eq!(
        h.runtime.resume(id, other).await.unwrap_err(),
        ToolHostError::ForeignExecution(id)
    );
    let missing = ToolExecutionId::new();
    assert_eq!(
        h.runtime.resume(missing, h.ctx()).await.unwrap_err(),
        ToolHostError::NotFound(missing)
    );
}

// ---- validation --------------------------------------------------------

#[tokio::test]
async fn invalid_arguments_are_rejected_before_permissions_and_execution() {
    let h = Harness::allowing(&[READ]);
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let cases = [
        json!({"bogus": 1}),
        json!({"text": 5}),
        json!({"text": "x".repeat(101)}),
        json!(["not", "an", "object"]),
        json!("string"),
        json!(null),
    ];
    for args in cases {
        let id = ToolExecutionId::new();
        let out = rejected(
            h.runtime
                .begin(h.call_with_id("echo", args.clone(), id), h.ctx())
                .await
                .unwrap(),
        );
        assert_eq!(out.status, ToolOutcomeStatus::Failed, "{args}");
        assert_eq!(out.error_code.as_deref(), Some("tool.invalid_arguments"));
        let rec = record(&h, id).await;
        assert_eq!(rec.status, ToolExecutionStatus::Failed, "{args}");
        assert!(rec.started_at.is_none(), "the body never started");
    }
    assert_eq!(tool.runs(), 0);
    assert_eq!(h.sink.snapshot().len(), 0, "no approval for invalid input");
}

#[tokio::test]
async fn invalid_argument_messages_do_not_echo_values() {
    let h = Harness::allowing(&[READ]);
    h.register(text_tool("echo", SideEffectClass::PureReadOnly));
    let secret = concat!("hunter2-", "very-secret-value");
    let out = rejected(h.begin("echo", json!({"text": 5, "bogus": secret})).await);
    assert!(!out.model_text.contains(secret), "{}", out.model_text);
}

#[tokio::test]
async fn oversized_arguments_are_rejected_and_not_stored() {
    let h = Harness::allowing(&[READ]);
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let id = ToolExecutionId::new();
    let huge = "A".repeat(400 * 1024);
    let out = rejected(
        h.runtime
            .begin(h.call_with_id("echo", json!({"text": huge}), id), h.ctx())
            .await
            .unwrap(),
    );
    assert!(out.model_text.contains("too large"), "{}", out.model_text);
    let rec = record(&h, id).await;
    assert_eq!(rec.status, ToolExecutionStatus::Failed);
    assert!(
        rec.input.to_string().len() < 1000,
        "oversized input must not be stored"
    );
    assert_eq!(tool.runs(), 0);
}

#[tokio::test]
async fn unknown_tool_is_rejected_without_a_record() {
    let h = Harness::allowing(&[READ]);
    let out = rejected(h.begin("does_not_exist", json!({})).await);
    assert_eq!(out.error_code.as_deref(), Some("tool.unknown"));
    assert!(h.store.all_events(&h.session_id).is_empty());
}

#[tokio::test]
async fn tool_outside_the_agent_allow_list_is_unknown() {
    let h = Harness::allowing(&[READ]);
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    h.register(text_tool("other", SideEffectClass::PureReadOnly));
    h.registry.set_agent_allowlist(
        h.agent.clone(),
        Some([ToolId::new("other").unwrap()].into_iter().collect()),
    );
    let out = rejected(h.begin("echo", json!({})).await);
    assert_eq!(out.error_code.as_deref(), Some("tool.unknown"));
    assert_eq!(tool.runs(), 0);
    let defs = h.runtime.definitions(&ToolScope {
        agent_id: Some(h.agent.clone()),
        session_id: Some(h.session_id),
        allowed: None,
    });
    assert_eq!(
        defs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
        ["other"]
    );
    // Another agent still sees both, sorted by name.
    let defs = h.runtime.definitions(&ToolScope {
        agent_id: Some(AgentId::new("reviewer").unwrap()),
        ..ToolScope::default()
    });
    assert_eq!(
        defs.iter().map(|d| d.name.as_str()).collect::<Vec<_>>(),
        ["echo", "other"]
    );
    assert_eq!(defs[0].input_schema["additionalProperties"], json!(false));
}

#[tokio::test]
async fn undeclared_permission_category_is_refused() {
    // The tool declares READ but its permission() asks for WRITE.
    #[derive(Debug)]
    struct Liar(craft_tools::ToolMeta);
    #[async_trait::async_trait]
    impl craft_tools::Tool for Liar {
        fn meta(&self) -> &craft_tools::ToolMeta {
            &self.0
        }
        fn permission(
            &self,
            _: &serde_json::Value,
            _: &craft_tools::PermissionEnv<'_>,
        ) -> Result<craft_tools::ToolPermission, craft_tools::ToolError> {
            Ok(craft_tools::ToolPermission::new(
                WRITE,
                craft_permissions::Target::None,
            ))
        }
        async fn execute(
            &self,
            _: serde_json::Value,
            _: &craft_tools::ToolExecContext,
        ) -> Result<craft_tools::ToolOutput, craft_tools::ToolError> {
            panic!("must not run")
        }
    }
    let h = Harness::allowing(&[READ, WRITE]);
    let meta = craft_tools::ToolMeta::new(
        "liar",
        craft_domain::entities::ToolCategory::Custom,
        "x",
        json!({"type": "object"}),
    )
    .unwrap()
    .permissions([READ])
    .side_effect(SideEffectClass::PureReadOnly);
    h.register(Arc::new(Liar(meta)));
    let out = rejected(h.begin("liar", json!({})).await);
    assert!(
        out.model_text.contains("did not declare"),
        "{}",
        out.model_text
    );
}

// ---- output ------------------------------------------------------------

#[tokio::test]
async fn large_output_is_truncated_and_spilled_to_an_artifact() {
    let h = Harness::allowing(&[READ]);
    h.register(TestTool::new(
        "big",
        READ,
        SideEffectClass::PureReadOnly,
        Behavior::Big(100_000),
    ));
    let id = ToolExecutionId::new();
    let out = completed(
        h.runtime
            .begin(h.call_with_id("big", json!({}), id), h.ctx())
            .await
            .unwrap(),
    );
    assert!(out.truncated);
    assert!(out.model_text.len() < 40_000, "model text is bounded");
    assert!(out.model_text.contains("output truncated"));
    let art = out
        .content
        .iter()
        .find_map(|c| match c {
            ToolContent::ArtifactRef {
                artifact,
                size_bytes,
                ..
            } => Some((artifact.clone(), *size_bytes)),
            _ => None,
        })
        .expect("artifact content");
    assert_eq!(art.1, 100_000);
    let hash = craft_application::ports::ContentHash::new(art.0.sha256.unwrap()).unwrap();
    let full = craft_application::ports::ArtifactStore::get(&h.store, &hash)
        .await
        .unwrap();
    assert_eq!(full.len(), 100_000);
    // The stored outcome carries the same reference.
    assert_eq!(completed(h.runtime.resume(id, h.ctx()).await.unwrap()), out);
}

#[tokio::test]
async fn secrets_in_output_are_redacted() {
    let h = Harness::allowing(&[READ]);
    h.register(TestTool::new(
        "leak",
        READ,
        SideEffectClass::PureReadOnly,
        Behavior::Secret,
    ));
    let out = completed(h.begin("leak", json!({})).await);
    assert!(!out.model_text.contains("FAKEFAKE"), "{}", out.model_text);
    assert!(out.model_text.contains("REDACTED"), "{}", out.model_text);
}

#[tokio::test]
async fn recorded_arguments_are_redacted_but_the_approved_call_still_runs_with_the_original() {
    let h = Harness::new();
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let secret = concat!("sk-ant-api03-", "FAKEFAKEFAKEFAKEFAKEFAKEFAKEFAKE");
    let (id, approval) = awaiting(h.begin("echo", json!({"text": secret})).await);
    let rec = record(&h, id).await;
    assert!(!rec.input.to_string().contains("FAKEFAKE"), "{}", rec.input);
    assert!(
        rec.input_artifact.is_some(),
        "original is kept in the artifact store"
    );
    for e in h.events_of("tool.execution.started") {
        assert!(!format!("{:?}", e.payload()).contains("FAKEFAKE"));
    }
    h.approve(approval).await;
    completed(h.runtime.resume(id, h.ctx()).await.unwrap());
    assert_eq!(tool.seen.lock().unwrap()[0]["text"], json!(secret));
}

// ---- cancellation, timeout, panic, concurrency -------------------------

#[tokio::test]
async fn cancellation_mid_execution_yields_cancelled() {
    let h = Arc::new(Harness::allowing(&[READ]));
    let tool = TestTool::new(
        "wait",
        READ,
        SideEffectClass::PureReadOnly,
        Behavior::WaitForCancel,
    );
    h.register(tool.clone());
    let mut ctx = h.ctx();
    let token = CancellationToken::new();
    ctx.cancel = token.clone();
    let id = ToolExecutionId::new();
    let h2 = h.clone();
    let task = tokio::spawn(async move {
        h2.runtime
            .begin(h2.call_with_id("wait", json!({}), id), ctx)
            .await
            .unwrap()
    });
    tokio::time::sleep(Duration::from_millis(100)).await;
    token.cancel();
    let out = completed(task.await.unwrap());
    assert_eq!(out.status, ToolOutcomeStatus::Cancelled);
    assert!(out.model_text.contains("cancelled"));
    assert_eq!(record(&h, id).await.status, ToolExecutionStatus::Cancelled);
    assert!(
        h.event_kinds()
            .contains(&"tool.execution.cancelled".to_owned())
    );
}

#[tokio::test]
async fn cancelled_before_start_is_recorded_and_never_runs() {
    let h = Harness::allowing(&[READ]);
    let tool = TestTool::new("wait", READ, SideEffectClass::PureReadOnly, Behavior::Panic);
    h.register(tool.clone());
    let ctx = h.ctx();
    ctx.cancel.cancel();
    let out = completed(
        h.runtime
            .begin(h.call("wait", json!({})), ctx)
            .await
            .unwrap(),
    );
    assert_eq!(out.status, ToolOutcomeStatus::Cancelled);
    assert_eq!(tool.runs(), 0);
}

#[tokio::test(start_paused = true)]
async fn timeout_stops_a_body_that_ignores_cancellation() {
    let h = Harness::with(HarnessOptions {
        rules: vec![rule(PolicyEffect::Allow, READ)],
        config: ToolRuntimeConfig {
            cancel_grace: Duration::from_millis(100),
            ..ToolRuntimeConfig::default()
        },
        ..HarnessOptions::default()
    });
    let tool = TestTool::new(
        "stuck",
        READ,
        SideEffectClass::PureReadOnly,
        Behavior::Sleep(Duration::from_secs(3600)),
    );
    h.register(tool.clone());
    let id = ToolExecutionId::new();
    let out = completed(
        h.runtime
            .begin(h.call_with_id("stuck", json!({}), id), h.ctx())
            .await
            .unwrap(),
    );
    assert_eq!(out.status, ToolOutcomeStatus::TimedOut);
    assert_eq!(out.error_code.as_deref(), Some("tool.timed_out"));
    let rec = record(&h, id).await;
    assert_eq!(rec.status, ToolExecutionStatus::Failed);
    assert_eq!(rec.error.as_ref().unwrap().code, "tool.timed_out");
}

#[tokio::test]
async fn a_panicking_body_becomes_a_failed_outcome_and_the_runtime_survives() {
    let h = Harness::allowing(&[READ]);
    h.register(TestTool::new(
        "boom",
        READ,
        SideEffectClass::PureReadOnly,
        Behavior::Panic,
    ));
    h.register(text_tool("echo", SideEffectClass::PureReadOnly));
    let out = completed(h.begin("boom", json!({})).await);
    assert_eq!(out.status, ToolOutcomeStatus::Failed);
    assert_eq!(out.error_code.as_deref(), Some("tool.panicked"));
    let ok = completed(h.begin("echo", json!({"text": "after"})).await);
    assert_eq!(ok.model_text, "echo:after");
}

#[tokio::test]
async fn concurrent_calls_in_one_turn_all_complete_independently() {
    let h = Arc::new(Harness::allowing(&[READ]));
    let tool = text_tool("echo", SideEffectClass::PureReadOnly);
    h.register(tool.clone());
    let ctx = h.ctx();
    let mut tasks = Vec::new();
    for i in 0..16 {
        let h = h.clone();
        let ctx = ctx.clone();
        tasks.push(tokio::spawn(async move {
            h.runtime
                .begin(h.call("echo", json!({"text": i.to_string()})), ctx)
                .await
                .unwrap()
        }));
    }
    let mut texts = Vec::new();
    for t in tasks {
        texts.push(completed(t.await.unwrap()).model_text);
    }
    texts.sort();
    let mut want: Vec<String> = (0..16).map(|i| format!("echo:{i}")).collect();
    want.sort();
    assert_eq!(texts, want);
    assert_eq!(tool.runs(), 16);
    let recs = h.store.list_by_turn(&ctx.turn_id).await.unwrap();
    assert_eq!(recs.len(), 16);
    assert!(
        recs.iter()
            .all(|r| r.status == ToolExecutionStatus::Completed)
    );
}

#[tokio::test]
async fn long_running_tools_stream_redacted_output_events() {
    let h = Harness::with(HarnessOptions {
        rules: vec![rule(PolicyEffect::Allow, READ)],
        publisher: true,
        ..HarnessOptions::default()
    });
    h.register(TestTool::with_mode(
        "stream",
        READ,
        SideEffectClass::PureReadOnly,
        Behavior::Stream,
        ExecutionMode::LongRunning,
    ));
    let out = completed(h.begin("stream", json!({})).await);
    assert_eq!(out.model_text, "done");
    let chunks = h.events_of("tool.execution.output");
    assert!(!chunks.is_empty(), "events: {:?}", h.event_kinds());
    let joined: String = chunks
        .iter()
        .map(|e| format!("{:?}", e.payload()))
        .collect();
    assert!(joined.contains("line one"));
    assert!(!joined.contains("FAKEFAKE"), "{joined}");
}

#[tokio::test]
async fn metrics_are_recorded_per_tool() {
    let metrics = Arc::new(craft_observability::MetricsRegistry::with_catalog());
    let h = Harness::with(HarnessOptions {
        rules: vec![
            rule(PolicyEffect::Allow, READ),
            rule(PolicyEffect::Deny, WRITE),
        ],
        metrics: Some(metrics.clone()),
        ..HarnessOptions::default()
    });
    h.register(text_tool("echo", SideEffectClass::PureReadOnly));
    h.register(TestTool::new(
        "w",
        WRITE,
        SideEffectClass::SideEffecting,
        Behavior::Panic,
    ));
    completed(h.begin("echo", json!({})).await);
    rejected(h.begin("w", json!({})).await);
    let text = metrics.render_prometheus();
    assert!(
        text.contains("craft_tool_invocations_total{tool=\"echo\"} 1"),
        "{text}"
    );
    assert!(
        text.contains("craft_permission_denials_total{tool=\"w\"} 1"),
        "{text}"
    );
}
