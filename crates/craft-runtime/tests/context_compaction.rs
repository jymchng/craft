//! Compaction through the real loop: the original history is never deleted or
//! mutated, the summary is a NEW durable record, pinned facts survive.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::time::Duration;

use craft_domain::entities::{ItemKind, ItemPayload, SideEffectClass, StatusUpdatePayload};
use craft_domain::events::{EventKind, EventPayload};
use craft_domain::ids::TurnId;
use craft_domain::state::ItemStatus;
use craft_provider::Role;
use craft_provider_testing::provider::{MockResponse, MockedProvider};
use craft_runtime::context::{CompactionRecord, ContextConfig, ContextEngine};
use craft_runtime::seam::TurnEnd;
use serde_json::json;
use support_agent::{Behavior, ScriptedToolHost, World, WorldOptions};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

fn provider(summary_latency: Option<Duration>) -> MockedProvider {
    let summary = MockResponse::text("The user wants a refactor. Work so far: read files.");
    let summary = match summary_latency {
        Some(l) => summary.latency(l),
        None => summary,
    };
    MockedProvider::builder()
        .context_window(6_000)
        .max_output_tokens(500)
        // The summarization request is recognisable by its transcript block.
        .scenario()
        .label("summarizer")
        .when_last_user_message_contains("<transcript>")
        .respond_with(summary)
        .repeat_forever()
        .scenario()
        .label("agent")
        .respond_with_text("understood")
        .repeat_forever()
        .build()
        .unwrap()
}

/// Never prune, so the long history triggers compaction.
fn no_prune() -> WorldOptions {
    WorldOptions {
        customize: Box::new(|b| {
            b.context(ContextEngine::default().with_config(ContextConfig {
                prune_keep_recent_exchanges: 10_000,
                ..ContextConfig::default()
            }))
        }),
        ..WorldOptions::default()
    }
}

fn host() -> ScriptedToolHost {
    ScriptedToolHost::new().with_tool(
        "read",
        Behavior::Text("ok".into()),
        SideEffectClass::PureReadOnly,
    )
}

/// A long history: a first request with a constraint, then many large tool
/// exchanges (one failed), all in earlier turns.
async fn seed_history(w: &World) {
    w.user_says("Refactor the parser. Never touch the vendor directory.")
        .await;
    for i in 0..14 {
        if i == 2 {
            w.user_says("From now on, never modify anything under vendor/.")
                .await;
        }
        let id = w.seed_tool_call("read", json!({"i": i})).await;
        w.seed_item(
            ItemPayload::ToolResult(craft_domain::entities::ToolResultPayload {
                tool_execution_id: id,
                output: format!("{i}: {}", "z".repeat(2_400)),
                is_error: i == 3,
                truncated: false,
                artifact_id: None,
            }),
            ItemStatus::Completed,
        )
        .await;
        w.seed_completed_assistant(&format!("step {i} done")).await;
    }
}

#[tokio::test]
async fn compaction_adds_a_summary_record_and_never_touches_history() {
    let w = World::with_options(provider(None), host(), no_prune()).await;
    seed_history(&w).await;
    let before = w.items().await;
    let before_json: Vec<String> = before
        .iter()
        .map(|i| serde_json::to_string(i).unwrap())
        .collect();

    let turn = TurnId::new();
    w.user_says_in(turn, "Now continue.").await;
    assert_eq!(w.run_turn(turn).await, TurnEnd::Completed);

    // 1. The full transcript is intact: every original item is byte-identical.
    let after = w.items().await;
    for (i, original) in before_json.iter().enumerate() {
        assert_eq!(
            &serde_json::to_string(&after[i]).unwrap(),
            original,
            "item {i} changed"
        );
    }
    // 2. Exactly one NEW summary record was appended after the originals.
    let new_items = &after[before.len()..];
    let records: Vec<_> = new_items
        .iter()
        .filter_map(CompactionRecord::from_item)
        .collect();
    assert_eq!(records.len(), 1, "one compaction expected");
    let rec = &records[0];
    assert!(
        rec.covers_from.get() >= 2,
        "the first user message is never covered"
    );
    assert!(rec.covers_through.get() < before.len() as u64 + 1);
    assert!(rec.summary.contains("refactor"));
    // 3. Pinned facts are re-asserted in the stored summary.
    assert!(
        rec.summary.contains("never modify anything under vendor/"),
        "{}",
        rec.summary
    );
    assert!(
        rec.pinned
            .tool_failures
            .iter()
            .any(|f| f.contains("test.read"))
    );
    // 4. A `context.compacted` event records it (extension event type).
    let compacted = w
        .events()
        .into_iter()
        .filter(|e| e.envelope.event_type == EventKind::Unknown("context.compacted".into()))
        .count();
    assert_eq!(compacted, 1);
    let ev = w
        .events()
        .into_iter()
        .find(|e| e.envelope.event_type == EventKind::Unknown("context.compacted".into()))
        .unwrap();
    let EventPayload::Unknown(body) = &ev.envelope.payload else {
        panic!("unknown payload expected");
    };
    assert_eq!(body["covers_from"], json!(rec.covers_from.get()));

    // 5. Only the model-visible view changed: the agent's request carries the
    // summary right after the first user message and far fewer messages.
    let agent_call = w
        .provider
        .invocations()
        .into_iter()
        .find(|i| !i.request.messages[0].text().contains("<transcript>"))
        .unwrap();
    let msgs = &agent_call.request.messages;
    assert!(msgs.len() < before.len() / 2, "{} messages", msgs.len());
    assert_eq!(msgs[0].role, Role::User);
    let first_text = msgs[0].text();
    assert!(first_text.contains("Refactor the parser"));
    assert!(first_text.contains("Summary of earlier conversation"));
    assert!(first_text.contains("never modify anything under vendor/"));
    assert_eq!(msgs.last().unwrap().text(), "Now continue.");
    // The summary item is a status update; it is not shown to the model as a
    // message of its own.
    assert!(new_items.iter().any(|i| matches!(
        &i.payload,
        ItemPayload::StatusUpdate(StatusUpdatePayload { .. })
    )));
    assert!(
        !msgs
            .iter()
            .any(|m| m.text().contains("craft.context.summary"))
    );
}

#[tokio::test]
async fn a_second_turn_reuses_the_persisted_summary() {
    let w = World::with_options(provider(None), host(), no_prune()).await;
    seed_history(&w).await;
    let t1 = TurnId::new();
    w.user_says_in(t1, "Now continue.").await;
    assert_eq!(w.run_turn(t1).await, TurnEnd::Completed);
    let summaries_after_first = w
        .items()
        .await
        .iter()
        .filter(|i| CompactionRecord::from_item(i).is_some())
        .count();
    assert_eq!(summaries_after_first, 1);

    let summarizer_calls_before = w
        .provider
        .invocations()
        .iter()
        .filter(|i| i.request.messages[0].text().contains("<transcript>"))
        .count();
    let t2 = TurnId::new();
    w.user_says_in(t2, "And one more thing.").await;
    assert_eq!(w.run_turn(t2).await, TurnEnd::Completed);
    let summarizer_calls_after = w
        .provider
        .invocations()
        .iter()
        .filter(|i| i.request.messages[0].text().contains("<transcript>"))
        .count();
    assert_eq!(
        summarizer_calls_before, summarizer_calls_after,
        "the persisted summary is reused, not recomputed"
    );
    let last = w.provider.last_invocation().unwrap();
    assert!(
        last.request.messages[0]
            .text()
            .contains("Summary of earlier conversation")
    );
    // Nothing from the covered range was deleted along the way.
    assert!(w.items().await.len() > 14 * 3);
}

#[tokio::test(start_paused = true)]
async fn cancelling_during_summarization_returns_promptly_and_records_nothing() {
    let w = World::with_options(provider(Some(Duration::from_secs(120))), host(), no_prune()).await;
    seed_history(&w).await;
    let turn = TurnId::new();
    w.user_says_in(turn, "Now continue.").await;
    let mut a = w.assignment(false);
    a.turn_id = turn;
    let cancel = CancellationToken::new();
    let started = Instant::now();
    let (end, ()) = tokio::join!(w.run_with(a, cancel.clone()), async {
        tokio::time::sleep(Duration::from_millis(100)).await;
        cancel.cancel();
    });
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert!(
        w.items()
            .await
            .iter()
            .all(|i| CompactionRecord::from_item(i).is_none())
    );
    // Nothing was appended after the user's message.
    assert_eq!(
        w.items().await.last().unwrap().kind(),
        ItemKind::UserMessage
    );
}

#[tokio::test]
async fn failed_summarization_falls_back_to_truncation_and_the_turn_still_completes() {
    // The summarizer scenario fails; the agent scenario answers.
    let provider = MockedProvider::builder()
        .context_window(6_000)
        .max_output_tokens(500)
        .scenario()
        .when_last_user_message_contains("<transcript>")
        .fail_with(craft_provider_testing::provider::MockError::Authentication)
        .repeat_forever()
        .scenario()
        .respond_with_text("understood")
        .repeat_forever()
        .build()
        .unwrap();
    let w = World::with_options(provider, host(), no_prune()).await;
    seed_history(&w).await;
    let turn = TurnId::new();
    w.user_says_in(turn, "Now continue.").await;
    assert_eq!(w.run_turn(turn).await, TurnEnd::Completed);
    assert!(
        w.items()
            .await
            .iter()
            .all(|i| CompactionRecord::from_item(i).is_none())
    );
    let agent_call = w
        .provider
        .invocations()
        .into_iter()
        .find(|i| !i.request.messages[0].text().contains("<transcript>"))
        .unwrap();
    // Truncated view: first user message kept, latest message last.
    assert!(
        agent_call.request.messages[0]
            .text()
            .contains("Refactor the parser")
    );
    assert_eq!(
        agent_call.request.messages.last().unwrap().text(),
        "Now continue."
    );
}
