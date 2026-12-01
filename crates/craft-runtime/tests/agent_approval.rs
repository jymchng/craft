//! Approval pause and resume (PRD 01 §16, `runtime-lifecycle.md` §4).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use craft_domain::entities::{ItemKind, ItemPayload, OperationKind, OperationRef, SideEffectClass};
use craft_provider_testing::provider::{MockToolCall, MockedProvider};
use craft_runtime::seam::TurnEnd;
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World};

fn provider() -> MockedProvider {
    MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([
            MockToolCall::new("c1", "deploy").arguments(json!({"env": "prod"}))
        ])
        .scenario()
        .respond_with_text("deployed to prod")
        .build()
        .unwrap()
}

fn host() -> ScriptedToolHost {
    ScriptedToolHost::new().with_tool(
        "deploy",
        Behavior::Approval("deploy ok".into()),
        SideEffectClass::SideEffecting,
    )
}

#[tokio::test]
async fn approval_parks_the_turn_and_a_later_resume_executes_the_tool_once() {
    let w = World::new(provider(), host()).await;
    w.user_says("deploy it").await;

    let TurnEnd::AwaitingApproval { approval_id } = w.run().await else {
        panic!("expected AwaitingApproval");
    };
    // The call is durable, nothing ran, the model was asked once.
    assert_eq!(w.host.runs("deploy"), 0);
    w.provider.assert_invocation_count(1);
    let kinds: Vec<_> = w.items().await.iter().map(|i| i.kind()).collect();
    assert_eq!(kinds, vec![ItemKind::UserMessage, ItemKind::ToolCall]);
    // The waiting state is checkpointed so the supervisor can resume from it.
    let last = w.checkpoints().await.pop().unwrap().payload().unwrap();
    assert!(last.pending_work.iter().any(|p| {
        p.kind == OperationKind::ApprovalWait && p.operation == OperationRef::Approval(approval_id)
    }));

    // A human approves; the supervisor starts a new runtime generation and
    // resumes the turn.
    w.host.approve_all_waiting();
    w.restart_runtime().await;
    assert_eq!(w.resume().await, TurnEnd::Completed);

    assert_eq!(w.host.runs("deploy"), 1, "executed exactly once");
    assert_eq!(w.host.begins().len(), 1, "never begun twice");
    w.provider.assert_invocation_count(2);
    let items = w.items().await;
    let result = items
        .iter()
        .find_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r.output.clone()),
            _ => None,
        })
        .unwrap();
    assert_eq!(result, "deploy ok");
    assert_eq!(items.last().unwrap().kind(), ItemKind::AssistantMessage);
}

#[tokio::test]
async fn pending_approval_stays_pending_across_resumes() {
    let w = World::new(provider(), host()).await;
    w.user_says("deploy it").await;
    let TurnEnd::AwaitingApproval { approval_id: first } = w.run().await else {
        panic!("expected AwaitingApproval");
    };
    for _ in 0..2 {
        w.restart_runtime().await;
        let TurnEnd::AwaitingApproval { approval_id } = w.resume().await else {
            panic!("still pending");
        };
        assert_eq!(approval_id, first);
    }
    assert_eq!(w.host.runs("deploy"), 0);
    // No second model call while parked.
    w.provider.assert_invocation_count(1);
}

#[tokio::test]
async fn independent_calls_finish_while_one_waits_and_results_stay_in_order() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([
            MockToolCall::new("c1", "deploy"),
            MockToolCall::new("c2", "read"),
        ])
        .scenario()
        .respond_with_text("both done")
        .build()
        .unwrap();
    let host = host().with_tool(
        "read",
        Behavior::Text("read ok".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider, host).await;
    w.user_says("go").await;
    assert!(matches!(w.run().await, TurnEnd::AwaitingApproval { .. }));
    // The read ran, but its result is not appended before the earlier call's.
    assert_eq!(w.host.runs("read"), 1);
    let results = w
        .items()
        .await
        .iter()
        .filter(|i| i.kind() == ItemKind::ToolResult)
        .count();
    assert_eq!(results, 0);

    w.host.approve_all_waiting();
    w.restart_runtime().await;
    assert_eq!(w.resume().await, TurnEnd::Completed);
    // Results in call order; the read was not executed a second time.
    let outputs: Vec<String> = w
        .items()
        .await
        .iter()
        .filter_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r.output.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(outputs, vec!["deploy ok", "read ok"]);
    assert_eq!(w.host.runs("read"), 1);
    assert_eq!(w.host.runs("deploy"), 1);
}
