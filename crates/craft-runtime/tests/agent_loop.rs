//! The happy paths of the loop: completion, multi-turn, tool cycles, streaming
//! persistence, checkpoints.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use craft_domain::entities::{CheckpointKind, ItemKind, ItemPayload, SideEffectClass};
use craft_domain::events::{EventPayload, EventType};
use craft_domain::ids::TurnId;
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use craft_provider::{ContentBlock, Role};
use craft_provider_testing::provider::{MockResponse, MockToolCall, MockedProvider};
use craft_runtime::seam::TurnEnd;
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World, WorldOptions};

fn assistant_texts(items: &[craft_domain::entities::Item]) -> Vec<String> {
    items
        .iter()
        .filter_map(|i| match &i.payload {
            ItemPayload::AssistantMessage(m) if i.status == ItemStatus::Completed => {
                Some(m.content.text().to_owned())
            }
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn basic_completion_persists_one_stable_assistant_item() {
    let provider = MockedProvider::builder()
        .respond_with(
            MockResponse::text("Hello there, friend")
                .usage_tokens(12, 3)
                .chunk_size(5),
        )
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("hi").await;

    assert_eq!(w.run().await, TurnEnd::Completed);

    let items = w.items().await;
    assert_eq!(items.len(), 2);
    assert_eq!(items[1].kind(), ItemKind::AssistantMessage);
    assert_eq!(items[1].status, ItemStatus::Completed);
    let text = items[1].payload.streaming_text().unwrap();
    assert!(text.is_finalized());
    assert_eq!(text.text(), "Hello there, friend");

    // One row per item; the stream produced coalesced deltas, never one
    // event per token.
    assert_eq!(w.count_events(EventType::ItemCreated), 1);
    assert_eq!(w.count_events(EventType::ItemCompleted), 1);
    assert_eq!(w.count_events(EventType::MessageFinalized), 1);
    assert!(w.count_events(EventType::ItemDelta) >= 1);

    // The attempt record carries status, usage, ttft and finish reason.
    let invs = w.invocations().await;
    assert_eq!(invs.len(), 1);
    let inv = &invs[0];
    assert_eq!(inv.status, ProviderInvocationStatus::Completed);
    assert_eq!(inv.attempt, 1);
    let reported = inv.usage.reported.unwrap();
    assert_eq!((reported.input_tokens, reported.output_tokens), (12, 3));
    assert!(inv.time_to_first_token_ms.is_some());
    assert!(inv.latency_ms.is_some());
    assert_eq!(
        inv.finish_reason,
        Some(craft_domain::entities::FinishReason::Stop)
    );
    assert_eq!(w.count_events(EventType::ProviderInvocationStarted), 1);
    assert_eq!(w.count_events(EventType::ProviderInvocationCompleted), 1);
    assert_eq!(w.count_events(EventType::ProviderFirstToken), 1);

    // Checkpoints at the documented boundaries.
    let kinds: Vec<_> = w.checkpoints().await.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        vec![
            CheckpointKind::BeforeTurn,
            CheckpointKind::AfterModelResponse,
            CheckpointKind::AfterTurn
        ]
    );
    assert_eq!(w.count_events(EventType::CheckpointCreated), 3);
}

#[tokio::test]
async fn non_streaming_models_fall_back_to_complete() {
    let provider = MockedProvider::builder()
        .streaming(false)
        .respond_with_text("plain answer")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);
    assert!(!provider.last_invocation().unwrap().streaming);
    assert_eq!(assistant_texts(&w.items().await), vec!["plain answer"]);
    assert_eq!(w.count_events(EventType::ItemDelta), 0);
}

#[tokio::test]
async fn multi_turn_conversation_sends_the_history() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_text("first answer")
        .scenario()
        .respond_with_text("second answer")
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("question one").await;
    assert_eq!(w.run().await, TurnEnd::Completed);

    let turn2 = TurnId::new();
    w.user_says_in(turn2, "question two").await;
    assert_eq!(w.run_turn(turn2).await, TurnEnd::Completed);

    let second = provider.invocation(1).unwrap();
    let roles: Vec<Role> = second.request.messages.iter().map(|m| m.role).collect();
    assert_eq!(roles, vec![Role::User, Role::Assistant, Role::User]);
    assert_eq!(second.request.messages[0].text(), "question one");
    assert_eq!(second.request.messages[1].text(), "first answer");
    assert_eq!(second.request.messages[2].text(), "question two");
    assert_eq!(
        assistant_texts(&w.items().await),
        vec!["first answer", "second answer"]
    );
}

#[tokio::test]
async fn tool_cycle_persists_call_before_running_and_feeds_the_result_back() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([
            MockToolCall::new("model-call-1", "read").arguments(json!({"path": "a.txt"}))
        ])
        .scenario()
        .respond_with_text("the file says: contents")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("contents".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider.clone(), host).await;
    w.user_says("read a.txt").await;
    // The tool body observes the transcript: the call item is already durable.
    let store = w.store.clone();
    let session = w.session_id();
    w.host.on_run(move |_| {
        let items = futures::executor::block_on(async {
            use craft_application::ports::{TranscriptAnchor, TranscriptFilter, TranscriptStore};
            TranscriptStore::page(
                &store,
                &session,
                TranscriptAnchor::Latest,
                100,
                &TranscriptFilter::default(),
            )
            .await
            .unwrap()
            .items
        });
        assert!(items.iter().any(|i| i.kind() == ItemKind::ToolCall));
        assert!(!items.iter().any(|i| i.kind() == ItemKind::ToolResult));
    });

    assert_eq!(w.run().await, TurnEnd::Completed);

    let items = w.items().await;
    let kinds: Vec<_> = items.iter().map(|i| i.kind()).collect();
    assert_eq!(
        kinds,
        vec![
            ItemKind::UserMessage,
            ItemKind::ToolCall,
            ItemKind::ToolResult,
            ItemKind::AssistantMessage
        ]
    );
    assert_eq!(w.host.runs("read"), 1);
    assert_eq!(w.host.begins()[0].1, json!({"path": "a.txt"}));

    // The follow-up request pairs the call with its result and offers tools.
    let second = provider.invocation(1).unwrap();
    assert_eq!(second.tool_names(), vec!["read"]);
    let msgs = &second.request.messages;
    assert_eq!(msgs.len(), 3);
    let ContentBlock::ToolCall {
        id: call_id, name, ..
    } = &msgs[1].content[0]
    else {
        panic!("expected a tool call: {:?}", msgs[1]);
    };
    assert_eq!(name, "read");
    assert_eq!(msgs[2].role, Role::Tool);
    let ContentBlock::ToolResult {
        id,
        content,
        is_error,
    } = &msgs[2].content[0]
    else {
        panic!("expected a tool result");
    };
    assert_eq!(id, call_id);
    assert_eq!(content, "contents");
    assert!(!is_error);
    // Two model attempts, tool events handled by the host (not the runner).
    assert_eq!(w.invocations().await.len(), 2);
}

/// Regression: appending a finished call's result must not starve a call
/// that is still running. The second call holds the store's writer across a
/// suspension point (a transaction in progress); the first call's result
/// needs that writer. The batch has to keep driving the second call while it
/// appends, or the turn deadlocks.
#[tokio::test]
async fn appending_a_result_keeps_driving_a_call_that_holds_the_writer() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([
            MockToolCall::new("c1", "first").arguments(json!({"n": 1})),
            MockToolCall::new("c2", "holder").arguments(json!({"n": 2})),
        ])
        .scenario()
        .respond_with_text("done")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new()
        .with_tool(
            "first",
            Behavior::Slow(std::time::Duration::from_millis(10), "first-result".into()),
            SideEffectClass::PureReadOnly,
        )
        .with_tool(
            "holder",
            Behavior::HoldsWriter(std::time::Duration::from_millis(200), "held-result".into()),
            SideEffectClass::PureReadOnly,
        );
    let w = World::new(provider.clone(), host).await;
    w.user_says("go").await;
    let end = tokio::time::timeout(std::time::Duration::from_secs(20), w.run())
        .await
        .expect("the batch deadlocked on the writer");
    assert_eq!(end, TurnEnd::Completed);
    let results: Vec<String> = w
        .items()
        .await
        .iter()
        .filter_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r.output.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(results, vec!["first-result", "held-result"]);
}

#[tokio::test]
async fn several_calls_in_one_response_run_and_append_in_call_order() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([
            MockToolCall::new("c1", "slow").arguments(json!({"n": 1})),
            MockToolCall::new("c2", "fast").arguments(json!({"n": 2})),
            MockToolCall::new("c3", "fast").arguments(json!({"n": 3})),
        ])
        .scenario()
        .respond_with_text("done")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new()
        .with_tool(
            "slow",
            Behavior::Slow(std::time::Duration::from_millis(50), "slow-result".into()),
            SideEffectClass::PureReadOnly,
        )
        .with_tool(
            "fast",
            Behavior::Text("fast-result".into()),
            SideEffectClass::PureReadOnly,
        );
    let w = World::new(provider.clone(), host).await;
    w.user_says("go").await;
    assert_eq!(w.run().await, TurnEnd::Completed);

    let items = w.items().await;
    let results: Vec<String> = items
        .iter()
        .filter_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r.output.clone()),
            _ => None,
        })
        .collect();
    // The slow call finished last but its result is first: call order.
    assert_eq!(results, vec!["slow-result", "fast-result", "fast-result"]);
    // All three calls are persisted before any result.
    let kinds: Vec<_> = items.iter().map(|i| i.kind()).collect();
    assert_eq!(
        &kinds[1..7],
        &[
            ItemKind::ToolCall,
            ItemKind::ToolCall,
            ItemKind::ToolCall,
            ItemKind::ToolResult,
            ItemKind::ToolResult,
            ItemKind::ToolResult
        ]
    );
    assert_eq!(w.host.total_runs(), 3);
    // One tool message answers the three calls.
    let second = provider.invocation(1).unwrap();
    assert_eq!(second.request.messages[2].content.len(), 3);
}

#[tokio::test]
async fn tool_failure_is_fed_back_to_the_model_and_the_turn_continues() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "build")])
        .scenario()
        .respond_with_text("the build failed, I will report it")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "build",
        Behavior::Error("error[E0308]: mismatched types".into()),
        SideEffectClass::SideEffecting,
    );
    let w = World::new(provider.clone(), host).await;
    w.user_says("build it").await;
    assert_eq!(w.run().await, TurnEnd::Completed);

    let second = provider.invocation(1).unwrap();
    let ContentBlock::ToolResult {
        content, is_error, ..
    } = &second.request.messages[2].content[0]
    else {
        panic!("expected a tool result");
    };
    assert!(*is_error);
    assert!(content.contains("mismatched types"));
    let items = w.items().await;
    let result = items
        .iter()
        .find_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r.clone()),
            _ => None,
        })
        .unwrap();
    assert!(result.is_error);
}

#[tokio::test]
async fn text_before_tool_calls_is_one_assistant_message_with_the_calls() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with(
            MockResponse::text("Let me look.")
                .with_tool_call(MockToolCall::new("c1", "read").arguments(json!({}))),
        )
        .scenario()
        .respond_with_text("done")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("x".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider.clone(), host).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);

    let items = w.items().await;
    let kinds: Vec<_> = items.iter().map(|i| i.kind()).collect();
    assert_eq!(
        kinds,
        vec![
            ItemKind::UserMessage,
            ItemKind::AssistantMessage,
            ItemKind::ToolCall,
            ItemKind::ToolResult,
            ItemKind::AssistantMessage
        ]
    );
    // The model sees text + call in one assistant message.
    let msgs = provider.invocation(1).unwrap().request.messages;
    assert_eq!(msgs[1].role, Role::Assistant);
    assert_eq!(msgs[1].content.len(), 2);
}

#[tokio::test(start_paused = true)]
async fn long_streams_are_coalesced_and_snapshotted_not_per_token() {
    let text = "x".repeat(1000);
    let provider = MockedProvider::builder()
        .respond_with(MockResponse::text(text.clone()).chunk_size(1))
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    // Persist snapshots every 300 chars.
    w.source.configure(|i| {
        i.partial_stream_policy = craft_domain::entities::PartialStreamPolicy::Periodic {
            every_chars: 300,
            every_millis: 60_000,
        };
    });
    w.user_says("go").await;
    assert_eq!(w.run().await, TurnEnd::Completed);

    // 1000 one-character chunks became a handful of events.
    let deltas = w.count_events(EventType::ItemDelta);
    assert!((1..=10).contains(&deltas), "deltas: {deltas}");
    // Deltas are contiguous from 1 and reproduce the text.
    let mut joined = String::new();
    let mut expected_index = 1;
    for e in w.stream_events() {
        if let EventPayload::ItemDelta(d) = &e.payload {
            assert_eq!(d.delta_index, expected_index);
            expected_index += 1;
            joined.push_str(&d.text);
        }
    }
    assert_eq!(joined, text);
    // Periodic snapshots were written (message.updated), far fewer than deltas
    // would be per token.
    let snapshots = w.count_events(EventType::MessageUpdated);
    assert!((1..=4).contains(&snapshots), "snapshots: {snapshots}");
    let items = w.items().await;
    assert_eq!(assistant_texts(&items), vec![text]);
}

#[tokio::test]
async fn runner_options_can_disable_checkpoints() {
    let provider = MockedProvider::builder()
        .respond_with_text("ok")
        .build()
        .unwrap();
    let w = World::with_options(
        provider,
        ScriptedToolHost::new(),
        WorldOptions {
            configure: Box::new(|c| {
                c.checkpoint = craft_runtime::agent::CheckpointPolicy::none();
            }),
            ..WorldOptions::default()
        },
    )
    .await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);
    assert!(w.checkpoints().await.is_empty());
    assert_eq!(w.count_events(EventType::CheckpointCreated), 0);
}

#[tokio::test]
async fn checkpoints_reflect_an_event_sequence_and_pending_work() {
    let provider = MockedProvider::builder()
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "read")])
        .scenario()
        .respond_with_text("done")
        .build()
        .unwrap();
    let host = ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("x".into()),
        SideEffectClass::PureReadOnly,
    );
    let w = World::new(provider, host).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);

    let cps = w.checkpoints().await;
    let kinds: Vec<_> = cps.iter().map(|c| c.kind).collect();
    assert_eq!(
        kinds,
        vec![
            CheckpointKind::BeforeTurn,
            CheckpointKind::AfterModelResponse,
            CheckpointKind::BeforeTool,
            CheckpointKind::AfterTool,
            CheckpointKind::AfterModelResponse,
            CheckpointKind::AfterTurn,
        ]
    );
    for c in &cps {
        let p = c.payload().unwrap();
        p.verify_integrity().unwrap();
        assert!(p.event_sequence.get() >= 1);
        assert_eq!(p.execution_id, Some(w.execution_id));
    }
    // Sequences never go backwards.
    let seqs: Vec<_> = cps.iter().map(|c| c.last_event_sequence.unwrap()).collect();
    assert!(seqs.windows(2).all(|w| w[0] <= w[1]));
    // The before-tool checkpoint names the pending tool execution.
    let before_tool = cps[2].payload().unwrap();
    assert_eq!(before_tool.pending_work.len(), 1);
}
