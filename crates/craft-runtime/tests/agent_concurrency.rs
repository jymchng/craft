//! One runner serving many sessions at once, and no leaked tasks.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use craft_domain::entities::{ItemKind, SideEffectClass};
use craft_provider_testing::provider::{MockToolCall, MockedProvider};
use craft_runtime::seam::{TurnEnd, TurnRunner};
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World};
use tokio_util::sync::CancellationToken;

fn provider() -> MockedProvider {
    // Every request is answered by the same two-step script, selected by
    // whether the conversation already contains a tool result.
    MockedProvider::builder()
        .scenario()
        .when_last_message_is_tool_result()
        .respond_with_text("final answer")
        .repeat_forever()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c", "read").arguments(json!({"p": 1}))])
        .repeat_forever()
        .build()
        .unwrap()
}

fn host() -> ScriptedToolHost {
    ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Slow(std::time::Duration::from_millis(5), "data".into()),
        SideEffectClass::PureReadOnly,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_runner_serves_many_sessions_concurrently() {
    let w = World::new(provider(), host()).await;
    // The seeded session plus seven more, all in the same store.
    w.user_says("hello from main").await;
    let mut assignments = vec![(w.session_id(), w.assignment(false))];
    for i in 0..7 {
        assignments.push(w.extra_session(&format!("s{i}")).await);
    }

    let runs = assignments.iter().map(|(_, a)| {
        let runner = w.runner.clone();
        let gw = w.gateway.clone();
        let a = a.clone();
        async move { runner.run(a, gw, CancellationToken::new()).await }
    });
    let ends = futures::future::join_all(runs).await;
    assert!(ends.iter().all(|e| *e == TurnEnd::Completed), "{ends:?}");

    // Each session has exactly its own transcript: user, call, result, answer.
    use craft_runtime::context::ConversationSource;
    for (session, _) in &assignments {
        let items = w.source.items(session).await.unwrap();
        let kinds: Vec<_> = items.iter().map(|i| i.kind()).collect();
        assert_eq!(
            kinds,
            vec![
                ItemKind::UserMessage,
                ItemKind::ToolCall,
                ItemKind::ToolResult,
                ItemKind::AssistantMessage
            ],
            "session {session}"
        );
        assert!(items.iter().all(|i| i.session_id == *session));
    }
    // 8 sessions x (tool call + final answer) = 16 model requests, 8 tool runs.
    w.provider.assert_invocation_count(16);
    assert_eq!(w.host.runs("read"), 8);
    // Every write was accepted: sessions did not fence each other.
    assert_eq!(w.gateway.rejected(), 0);
}

#[tokio::test(flavor = "current_thread")]
async fn a_finished_run_leaves_no_task_behind() {
    let w = World::new(provider(), host()).await;
    w.user_says("hi").await;
    let before = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    assert_eq!(w.run().await, TurnEnd::Completed);
    let after = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    assert_eq!(before, after, "the runner must not spawn detached work");
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn cancelled_runs_leave_no_task_behind_either() {
    let provider = MockedProvider::builder()
        .respond_with(
            craft_provider_testing::provider::MockResponse::text("x".repeat(500))
                .chunk_size(10)
                .chunk_delay(std::time::Duration::from_millis(50)),
        )
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    let before = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    let cancel = CancellationToken::new();
    let (end, ()) = tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
        tokio::time::sleep(std::time::Duration::from_millis(120)).await;
        cancel.cancel();
    });
    assert_eq!(end, TurnEnd::Interrupted);
    let after = tokio::runtime::Handle::current()
        .metrics()
        .num_alive_tasks();
    assert_eq!(before, after);
}
