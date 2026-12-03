//! Compaction turns (`session.compact`): the worker recognises the request
//! item, summarizes regardless of the threshold, appends a NEW summary item
//! and a `context.compacted` event (trigger `manual`, tokens before / after),
//! never touches history, and is idempotent on resume. Request and summary
//! are typed items; the legacy `status_update` markers of older sessions are
//! still understood. A compaction with nothing to summarize leaves a durable
//! `compaction_skipped` record.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use craft_application::ports::ItemRepo;
use craft_application::services::CompactionRequest;
use craft_domain::clock::Clock;
use craft_domain::entities::{
    Item, ItemKind, ItemPayload, STATUS_PHASE_COMPACTION_SKIPPED, StatusUpdatePayload,
};
use craft_domain::events::{EventKind, EventPayload};
use craft_domain::ids::TurnId;
use craft_domain::state::ItemStatus;
use craft_provider_testing::provider::{MockResponse, MockedProvider};
use craft_runtime::context::{CompactionRecord, TRIGGER_MANUAL};
use craft_runtime::seam::TurnEnd;
use serde_json::Value;
use support_agent::{ScriptedToolHost, World};

fn provider() -> MockedProvider {
    MockedProvider::builder()
        .context_window(200_000)
        .max_output_tokens(2_000)
        .scenario()
        .label("summarizer")
        .when_last_user_message_contains("<transcript>")
        .respond_with(MockResponse::text(
            "Summary: the user is building a parser.",
        ))
        .repeat_forever()
        .scenario()
        .label("agent")
        .respond_with_text("the agent must not be called by a compaction turn")
        .repeat_forever()
        .build()
        .unwrap()
}

/// A short history far below the automatic threshold.
async fn seed_history(w: &World) {
    w.user_says("Build a parser. Never touch vendor/.").await;
    for i in 0..5 {
        w.seed_completed_assistant(&format!("step {i} done")).await;
        w.user_says(&format!("continue with step {}", i + 1)).await;
    }
    w.seed_completed_assistant("all done").await;
}

async fn request_compaction(w: &World, turn: TurnId, instructions: Option<&str>) {
    let request = CompactionRequest {
        instructions: instructions.map(str::to_owned),
    };
    append_request(w, turn, request.to_payload()).await;
}

/// The request as an older daemon wrote it: a marked `status_update`.
async fn request_legacy_compaction(w: &World, turn: TurnId) {
    let message = CompactionRequest::default().to_legacy_message();
    append_request(
        w,
        turn,
        ItemPayload::StatusUpdate(StatusUpdatePayload::message(message)),
    )
    .await;
}

async fn append_request(w: &World, turn: TurnId, payload: ItemPayload) {
    let ordinal = ItemRepo::next_ordinal(&w.store, &w.session.id)
        .await
        .unwrap();
    let mut item = Item::new(
        w.session.id,
        turn,
        ordinal,
        payload,
        Clock::now(w.clock.as_ref()),
    );
    item.status = ItemStatus::Completed;
    ItemRepo::append(&w.store, item).await.unwrap();
}

fn event_body(w: &World, name: &str) -> Option<Value> {
    w.events().into_iter().find_map(|e| {
        if e.envelope.event_type != EventKind::Unknown(name.into()) {
            return None;
        }
        match e.envelope.payload {
            EventPayload::Unknown(body) => Some(body),
            _ => None,
        }
    })
}

#[tokio::test]
async fn a_compaction_turn_summarizes_without_calling_the_agent() {
    let w = World::new(provider(), ScriptedToolHost::new()).await;
    seed_history(&w).await;
    let before = w.items().await;

    let turn = TurnId::new();
    request_compaction(&w, turn, Some("keep the parser decisions")).await;
    assert_eq!(w.run_turn(turn).await, TurnEnd::Completed);

    // Exactly one summarizer call; the agent scenario was never used.
    let calls = w.provider.invocations();
    assert_eq!(calls.len(), 1, "only the summarizer runs");
    let prompt = calls[0].request.messages[0].text();
    assert!(prompt.contains("<transcript>"));
    assert!(prompt.contains("<summary_focus>\nkeep the parser decisions"));

    // History is intact, one summary item was appended to this turn.
    let after = w.items().await;
    for (i, original) in before.iter().enumerate() {
        assert_eq!(&after[i], original, "item {i} changed");
    }
    let records: Vec<(Item, CompactionRecord)> = after
        .iter()
        .filter_map(|i| CompactionRecord::from_item(i).map(|r| (i.clone(), r)))
        .collect();
    assert_eq!(records.len(), 1);
    let (item, rec) = &records[0];
    assert_eq!(item.turn_id, turn);
    assert_eq!(item.kind(), ItemKind::CompactionSummary, "a typed item");
    assert_eq!(rec.trigger.as_deref(), Some(TRIGGER_MANUAL));
    assert!(rec.covers_from.get() >= 2, "the first user message is kept");
    let (before_t, after_t) = (rec.tokens_before.unwrap(), rec.tokens_after.unwrap());
    assert!(after_t < before_t, "{after_t} < {before_t}");

    // The event carries the trigger and the token estimates.
    let body = event_body(&w, "context.compacted").expect("context.compacted");
    assert_eq!(body["trigger"], TRIGGER_MANUAL);
    assert_eq!(body["tokens_before"], before_t);
    assert_eq!(body["tokens_after"], after_t);
    assert_eq!(body["item_id"], serde_json::to_value(item.id).unwrap());

    // Resuming the finished compaction turn writes nothing new.
    let mut a = w.assignment(true);
    a.turn_id = turn;
    assert_eq!(
        w.run_with(a, tokio_util::sync::CancellationToken::new())
            .await,
        TurnEnd::Completed
    );
    let summaries = w
        .items()
        .await
        .iter()
        .filter(|i| CompactionRecord::from_item(i).is_some())
        .count();
    assert_eq!(summaries, 1);
    assert_eq!(w.provider.invocations().len(), 1);
}

#[tokio::test]
async fn the_next_turn_uses_the_manual_summary() {
    let w = World::new(provider(), ScriptedToolHost::new()).await;
    seed_history(&w).await;
    let turn = TurnId::new();
    request_compaction(&w, turn, None).await;
    assert_eq!(w.run_turn(turn).await, TurnEnd::Completed);

    let next = TurnId::new();
    w.user_says_in(next, "What next?").await;
    assert_eq!(w.run_turn(next).await, TurnEnd::Completed);
    let last = w.provider.last_invocation().unwrap();
    let first = last.request.messages[0].text();
    assert!(first.contains("Build a parser"));
    assert!(first.contains("Summary of earlier conversation"));
    assert!(first.contains("the user is building a parser"));
    assert_eq!(last.request.messages.last().unwrap().text(), "What next?");
    // The request marker is never shown to the model.
    assert!(
        !last
            .request
            .messages
            .iter()
            .any(|m| m.text().contains("compact_request"))
    );
}

#[tokio::test]
async fn nothing_to_compact_completes_with_a_durable_skip_record() {
    let w = World::new(provider(), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    let turn = TurnId::new();
    request_compaction(&w, turn, None).await;
    assert_eq!(w.run_turn(turn).await, TurnEnd::Completed);
    assert!(w.provider.invocations().is_empty());
    let body = event_body(&w, "context.compaction_skipped").expect("skipped event");
    assert_eq!(body["reason"], "nothing_to_compact");
    let items = w.items().await;
    assert!(
        items
            .iter()
            .all(|i| CompactionRecord::from_item(i).is_none())
    );

    // The skip is a durable item of the compaction turn (read back from the
    // store, as a reopened session sees it), and the event names it.
    let skips: Vec<&Item> = items
        .iter()
        .filter(|i| {
            matches!(&i.payload, ItemPayload::StatusUpdate(s)
                if s.phase.as_deref() == Some(STATUS_PHASE_COMPACTION_SKIPPED))
        })
        .collect();
    assert_eq!(skips.len(), 1);
    assert_eq!(skips[0].turn_id, turn);
    assert_eq!(skips[0].status, ItemStatus::Completed);
    assert_eq!(body["item_id"], serde_json::to_value(skips[0].id).unwrap());
    let ItemPayload::StatusUpdate(s) = &skips[0].payload else {
        unreachable!()
    };
    assert!(s.message.contains("too short to compact"), "{}", s.message);

    // Resuming the finished turn records nothing twice.
    let mut a = w.assignment(true);
    a.turn_id = turn;
    assert_eq!(
        w.run_with(a, tokio_util::sync::CancellationToken::new())
            .await,
        TurnEnd::Completed
    );
    assert_eq!(w.items().await.len(), items.len());
}

#[tokio::test]
async fn a_legacy_marker_request_still_compacts() {
    let w = World::new(provider(), ScriptedToolHost::new()).await;
    seed_history(&w).await;
    let turn = TurnId::new();
    request_legacy_compaction(&w, turn).await;
    assert_eq!(w.run_turn(turn).await, TurnEnd::Completed);
    assert_eq!(
        w.provider.invocations().len(),
        1,
        "only the summarizer runs"
    );
    let summaries: Vec<Item> = w
        .items()
        .await
        .into_iter()
        .filter(|i| CompactionRecord::from_item(i).is_some())
        .collect();
    assert_eq!(summaries.len(), 1);
    assert_eq!(summaries[0].kind(), ItemKind::CompactionSummary);
}
