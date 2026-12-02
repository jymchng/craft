//! The crash/resume matrix (PRD 01 §7.4): what the loop does when it finds a
//! turn half done after a restart.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use craft_domain::entities::{FinishReason, ItemKind, ItemPayload, SideEffectClass};
use craft_domain::events::EventType;
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use craft_provider::Role;
use craft_provider_testing::provider::MockedProvider;
use craft_runtime::seam::TurnEnd;
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World};

fn answering(text: &str) -> MockedProvider {
    MockedProvider::builder()
        .respond_with_text(text)
        .build()
        .unwrap()
}

fn host_with(tool: &str, class: SideEffectClass) -> ScriptedToolHost {
    ScriptedToolHost::new().with_tool(tool, Behavior::Text(format!("{tool} ran")), class)
}

fn tool_results(items: &[craft_domain::entities::Item]) -> Vec<String> {
    items
        .iter()
        .filter_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r.output.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn killed_after_the_call_was_persisted_but_before_the_tool_ran() {
    let w = World::new(
        answering("all done"),
        host_with("read", SideEffectClass::PureReadOnly),
    )
    .await;
    w.user_says("read it").await;
    let id = w.seed_tool_call("read", json!({"path": "a"})).await;
    // The tool host never saw the call (crash before `begin`).
    w.restart_runtime().await;

    assert_eq!(w.resume().await, TurnEnd::Completed);

    assert_eq!(w.host.runs("read"), 1);
    assert_eq!(w.host.resumes(), vec![id]);
    // The same execution id was used: begin was idempotent per id.
    assert_eq!(w.host.begins().len(), 1);
    assert_eq!(tool_results(&w.items().await), vec!["read ran"]);
    // The model got the result in its next (first) request.
    let msgs = w.provider.invocation(0).unwrap().request.messages;
    assert_eq!(msgs.last().unwrap().role, Role::Tool);
}

#[tokio::test]
async fn killed_during_streaming_marks_the_item_interrupted_and_asks_again() {
    let w = World::new(answering("fresh answer"), ScriptedToolHost::new()).await;
    w.user_says("hello").await;
    let partial_id = w.seed_streaming_assistant("par").await;
    let inflight = w.seed_invocation(None).await;
    w.restart_runtime().await;

    assert_eq!(w.resume().await, TurnEnd::Completed);

    let items = w.items().await;
    let partial = items.iter().find(|i| i.id == partial_id).unwrap();
    assert_eq!(partial.status, ItemStatus::Interrupted);
    assert_eq!(partial.payload.streaming_text().unwrap().text(), "par");
    assert!(!partial.payload.streaming_text().unwrap().is_finalized());
    // A NEW model request: partial text is not part of it.
    let req = w.provider.invocation(0).unwrap().request;
    assert_eq!(req.messages.len(), 1);
    assert_eq!(req.messages[0].role, Role::User);
    // The in-flight attempt was closed as failed; the new attempt is its
    // retry, with its own record.
    let invs = w.invocations().await;
    assert_eq!(invs.len(), 2);
    let old = invs.iter().find(|i| i.id == inflight.id).unwrap();
    assert_eq!(old.status, ProviderInvocationStatus::Failed);
    assert_eq!(old.error.as_ref().unwrap().code, "provider.interrupted");
    let new = invs.iter().find(|i| i.id != inflight.id).unwrap();
    assert_eq!(new.status, ProviderInvocationStatus::Completed);
    assert_eq!(new.attempt, 2);
    assert_eq!(new.original_invocation_id, Some(inflight.id));
    assert_eq!(
        new.retry.as_ref().unwrap().previous_invocation_id,
        inflight.id
    );
    assert_eq!(w.count_events(EventType::ItemCancelled), 1);
    assert_eq!(items.last().unwrap().status, ItemStatus::Completed);
}

#[tokio::test]
async fn completed_tool_whose_result_was_not_persisted_is_not_executed_again() {
    let w = World::new(
        answering("thanks"),
        host_with("write", SideEffectClass::SideEffecting),
    )
    .await;
    w.user_says("write it").await;
    let id = w.seed_tool_call("write", json!({})).await;
    // The tool finished (stored outcome) but the result item never made it.
    w.host.seed_completed(id, "write", "written");
    assert_eq!(w.host.runs("write"), 1);
    w.restart_runtime().await;

    assert_eq!(w.resume().await, TurnEnd::Completed);

    assert_eq!(
        w.host.runs("write"),
        1,
        "a completed call is never run twice"
    );
    assert_eq!(tool_results(&w.items().await), vec!["written"]);
}

#[tokio::test]
async fn side_effecting_tool_interrupted_mid_run_needs_intervention_and_is_not_rerun() {
    let w = World::new(
        answering("never"),
        host_with("write", SideEffectClass::SideEffecting),
    )
    .await;
    w.user_says("write it").await;
    let id = w.seed_tool_call("write", json!({})).await;
    w.host.seed_running(id, "write");

    for _ in 0..2 {
        w.restart_runtime().await;
        let end = w.resume().await;
        let TurnEnd::NeedsIntervention { reason } = end else {
            panic!("expected NeedsIntervention, got {end:?}");
        };
        assert!(reason.contains("write"));
    }
    assert_eq!(w.host.runs("write"), 0);
    w.provider.assert_not_called();
    assert!(tool_results(&w.items().await).is_empty());
}

#[tokio::test]
async fn read_only_tool_interrupted_mid_run_is_safely_rerun() {
    let w = World::new(
        answering("ok"),
        host_with("read", SideEffectClass::PureReadOnly),
    )
    .await;
    w.user_says("read").await;
    let id = w.seed_tool_call("read", json!({})).await;
    w.host.seed_running(id, "read");
    w.restart_runtime().await;
    assert_eq!(w.resume().await, TurnEnd::Completed);
    assert_eq!(w.host.runs("read"), 1);
}

#[tokio::test]
async fn final_answer_persisted_before_the_crash_completes_without_a_model_call() {
    let w = World::new(answering("never used"), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    w.seed_completed_assistant("the answer").await;
    w.seed_invocation(Some(FinishReason::Stop)).await;
    w.restart_runtime().await;
    assert_eq!(w.resume().await, TurnEnd::Completed);
    w.provider.assert_not_called();
}

#[tokio::test]
async fn tool_calls_lost_between_response_and_persistence_trigger_a_new_request() {
    let w = World::new(answering("second try"), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    // The model answered with text AND tool calls (finish_reason tool_calls),
    // the text was finalized, then the process died before the call items.
    w.seed_completed_assistant("let me look").await;
    w.seed_invocation(Some(FinishReason::ToolCalls)).await;
    w.restart_runtime().await;
    assert_eq!(w.resume().await, TurnEnd::Completed);
    w.provider.assert_invocation_count(1);
}

#[tokio::test]
async fn resume_with_only_a_user_message_just_runs_the_turn() {
    let w = World::new(answering("hello"), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    w.restart_runtime().await;
    assert_eq!(w.resume().await, TurnEnd::Completed);
    let kinds: Vec<_> = w.items().await.iter().map(|i| i.kind()).collect();
    assert_eq!(
        kinds,
        vec![ItemKind::UserMessage, ItemKind::AssistantMessage]
    );
}

#[tokio::test]
async fn host_errors_during_resume_fail_the_turn_retryably_without_assuming_state() {
    let w = World::new(
        answering("x"),
        host_with("read", SideEffectClass::PureReadOnly),
    )
    .await;
    w.user_says("read").await;
    w.seed_tool_call("read", json!({})).await;
    w.host
        .fail_next_with(craft_application::ports::ToolHostError::Internal(
            "db down".into(),
        ));
    w.restart_runtime().await;
    let TurnEnd::Failed {
        code, retryable, ..
    } = w.resume().await
    else {
        panic!("expected Failed");
    };
    assert_eq!(code, "tool_host_error");
    assert!(retryable);
    assert_eq!(w.host.runs("read"), 0);
}
