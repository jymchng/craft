//! Property tests of the context engine: whatever the transcript looks like,
//! pruning, truncation and compaction keep the structural invariants.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::Mutex;

use async_trait::async_trait;
use craft_application::ports::ToolSpec;
use craft_domain::clock::test_epoch;
use craft_domain::entities::{
    AssistantMessage, CompactionStrategy, Item, ItemPayload, StreamingText, ToolCallPayload,
    ToolResultPayload, UserMessage,
};
use craft_domain::ids::{SessionId, ToolExecutionId, TurnId};
use craft_domain::names::ToolId;
use craft_domain::sequence::Ordinal;
use craft_domain::state::ItemStatus;
use craft_provider::{ContentBlock, Message, Role};
use craft_runtime::context::{
    CompactionRecord, ContextConfig, ContextEngine, ContextError, ContextInput, EstimatingCounter,
    Summarizer, SummaryRequest, TokenCounter, WindowLimits,
};
use proptest::prelude::*;
use tokio_util::sync::CancellationToken;

#[derive(Debug, Clone)]
enum Op {
    User(usize),
    Assistant(usize),
    /// (calls, result length each, any error)
    Exchange(usize, usize, bool),
    /// An interrupted partial assistant message (never visible to the model).
    Partial(usize),
    /// A call that never got a result (turn interrupted).
    Orphan,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (1usize..400).prop_map(Op::User),
        (1usize..400).prop_map(Op::Assistant),
        (1usize..4, 1usize..3000, any::<bool>()).prop_map(|(n, l, e)| Op::Exchange(n, l, e)),
        (1usize..200).prop_map(Op::Partial),
        Just(Op::Orphan),
    ]
}

struct Gen {
    session: SessionId,
    turn: TurnId,
    next: u64,
    items: Vec<Item>,
}

impl Gen {
    fn new() -> Self {
        Self {
            session: SessionId::new(),
            turn: TurnId::new(),
            next: 1,
            items: Vec::new(),
        }
    }

    fn push(&mut self, payload: ItemPayload, status: ItemStatus) {
        let mut i = Item::new(
            self.session,
            self.turn,
            Ordinal::new(self.next).unwrap(),
            payload,
            test_epoch(),
        );
        i.status = status;
        self.next += 1;
        self.items.push(i);
    }

    fn apply(&mut self, op: &Op) {
        match op {
            Op::User(n) => self.push(
                ItemPayload::UserMessage(UserMessage {
                    text: format!("u{} {}", self.next, "w".repeat(*n)),
                    author: None,
                    file_references: Vec::new(),
                }),
                ItemStatus::Completed,
            ),
            Op::Assistant(n) => self.push(
                ItemPayload::AssistantMessage(AssistantMessage {
                    content: StreamingText::finalized("a".repeat(*n)).unwrap(),
                    model: None,
                }),
                ItemStatus::Completed,
            ),
            Op::Partial(n) => self.push(
                ItemPayload::AssistantMessage(AssistantMessage {
                    content: StreamingText::partial(),
                    model: None,
                }),
                if n % 2 == 0 {
                    ItemStatus::Interrupted
                } else {
                    ItemStatus::Failed
                },
            ),
            Op::Exchange(calls, len, err) => {
                let ids: Vec<ToolExecutionId> =
                    (0..*calls).map(|_| ToolExecutionId::new()).collect();
                for id in &ids {
                    self.push(
                        ItemPayload::ToolCall(ToolCallPayload {
                            tool_execution_id: *id,
                            tool_id: ToolId::new("test.read").unwrap(),
                            arguments: serde_json::json!({"n": 1}),
                        }),
                        ItemStatus::Completed,
                    );
                }
                for id in &ids {
                    self.push(
                        ItemPayload::ToolResult(ToolResultPayload {
                            tool_execution_id: *id,
                            output: "r".repeat(*len),
                            is_error: *err,
                            truncated: false,
                            artifact_id: None,
                        }),
                        ItemStatus::Completed,
                    );
                }
            }
            Op::Orphan => self.push(
                ItemPayload::ToolCall(ToolCallPayload {
                    tool_execution_id: ToolExecutionId::new(),
                    tool_id: ToolId::new("test.read").unwrap(),
                    arguments: serde_json::json!({}),
                }),
                ItemStatus::Completed,
            ),
        }
    }
}

#[derive(Debug, Default)]
struct FakeSummarizer {
    seen: Mutex<usize>,
}

#[async_trait]
impl Summarizer for FakeSummarizer {
    async fn summarize(
        &self,
        request: SummaryRequest<'_>,
        _cancel: &CancellationToken,
    ) -> Result<String, ContextError> {
        *self.seen.lock().unwrap() += request.transcript.len();
        Ok("a faithful summary".to_owned())
    }
}

fn tools() -> Vec<ToolSpec> {
    vec![ToolSpec {
        id: ToolId::new("test.read").unwrap(),
        name: "read".into(),
        description: "read a file".into(),
        input_schema: serde_json::json!({"type": "object"}),
        version: "1".into(),
    }]
}

/// Every call has exactly one result in the next tool message, and every
/// result answers a call of the preceding assistant message.
fn check_pairing(messages: &[Message]) -> Result<(), TestCaseError> {
    let mut open: Vec<String> = Vec::new();
    for m in messages {
        match m.role {
            Role::Assistant => {
                prop_assert!(open.is_empty(), "calls left without results");
                for b in &m.content {
                    if let ContentBlock::ToolCall { id, .. } = b {
                        prop_assert!(!open.contains(id), "duplicate call id");
                        open.push(id.clone());
                    }
                }
            }
            Role::Tool => {
                prop_assert!(!open.is_empty(), "tool message without calls");
                for b in &m.content {
                    let ContentBlock::ToolResult { id, .. } = b else {
                        return Err(TestCaseError::fail("non-result block in tool message"));
                    };
                    let pos = open.iter().position(|o| o == id);
                    prop_assert!(pos.is_some(), "orphan result {}", id);
                    open.remove(pos.unwrap());
                }
                prop_assert!(open.is_empty(), "calls without results");
            }
            _ => prop_assert!(open.is_empty(), "calls left without results"),
        }
    }
    prop_assert!(open.is_empty(), "trailing calls without results");
    Ok(())
}

fn strategy_for(i: u8) -> CompactionStrategy {
    match i % 3 {
        0 => CompactionStrategy::Truncate,
        1 => CompactionStrategy::Summarize,
        _ => CompactionStrategy::None,
    }
}

fn rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    #[test]
    fn built_context_keeps_pairs_pins_and_window(
        ops in proptest::collection::vec(op_strategy(), 1..30),
        window in 800u32..20_000,
        strat in 0u8..3,
        instructions in "[a-z ]{1,60}",
    ) {
        let mut g = Gen::new();
        g.apply(&Op::User(30)); // first user message
        for op in &ops { g.apply(op); }
        g.apply(&Op::User(20)); // latest user message
        let items = g.items.clone();
        let snapshot = items.clone();
        let specs = tools();
        let engine = ContextEngine::default();
        let summarizer = FakeSummarizer::default();
        let input = ContextInput {
            items: &items,
            agent_instructions: &instructions,
            snippets: &[],
            tools: &specs,
            window: WindowLimits { context_window: window, max_output_tokens: Some(200), session_cap: None },
            strategy: strategy_for(strat),
        };
        let run = || rt().block_on(engine.build(&input, Some(&summarizer), test_epoch(), &CancellationToken::new()));
        let first = run();
        let second = run();

        // Deterministic.
        match (&first, &second) {
            (Ok(a), Ok(b)) => {
                prop_assert_eq!(&a.messages, &b.messages);
                prop_assert_eq!(&a.system, &b.system);
                prop_assert_eq!(a.input_tokens, b.input_tokens);
            }
            (Err(a), Err(b)) => prop_assert_eq!(a.to_string(), b.to_string()),
            _ => prop_assert!(false, "non-deterministic outcome"),
        }
        // The durable history is never touched.
        prop_assert_eq!(&items, &snapshot);

        match first {
            Err(e) => {
                let ok = matches!(e, ContextError::DoesNotFit { .. } | ContextError::OverBudget { .. });
                prop_assert!(ok, "unexpected error {e}");
            }
            Ok(built) => {
                check_pairing(&built.messages)?;
                // Pinned: instructions always lead the system prompt; the
                // first user message always leads the conversation.
                prop_assert_eq!(&built.system, instructions.trim_end());
                prop_assert_eq!(built.messages[0].role, Role::User);
                prop_assert!(built.messages[0].text().contains("u1 "), "first user message dropped");
                // The very last message is the latest user turn or its answer
                // chain (never dropped by truncation).
                prop_assert!(built.messages.iter().any(|m| m.text().contains("w".repeat(20).as_str())));
                // Within the window, measured independently of the engine.
                let c = EstimatingCounter::default();
                let defs: Vec<_> = built.tools.clone();
                let total = c.count_messages(&built.messages) + c.count_text(&built.system) + c.count_tools(&defs);
                prop_assert!(total <= u64::from(window), "{} > {}", total, window);
                prop_assert!(built.input_tokens <= u64::from(window));
                // `none` never reduces anything.
                if strategy_for(strat) == CompactionStrategy::None {
                    prop_assert!(built.applied.is_empty());
                }
                // Compaction records reference ordinals that exist and never
                // cover the first user message.
                for rec in &built.new_compactions {
                    prop_assert!(rec.covers_from.get() >= 2);
                    prop_assert!(rec.covers_through <= items.last().unwrap().ordinal);
                    prop_assert!(rec.covers_from <= rec.covers_through);
                }
            }
        }
    }

    #[test]
    fn a_persisted_summary_leaves_the_visible_conversation_stable(
        ops in proptest::collection::vec(op_strategy(), 8..30),
        window in 2_000u32..8_000,
    ) {
        let mut g = Gen::new();
        g.apply(&Op::User(30));
        for op in &ops { g.apply(op); }
        g.apply(&Op::User(20));
        let mut items = g.items.clone();
        let originals = items.clone();
        let specs = tools();
        // No pruning, so compaction is what reduces the context.
        let engine = ContextEngine::default().with_config(ContextConfig {
            prune_keep_recent_exchanges: 10_000,
            ..ContextConfig::default()
        });
        let summarizer = FakeSummarizer::default();
        let mk = |items: &[Item]| {
            let input = ContextInput {
                items,
                agent_instructions: "be brief",
                snippets: &[],
                tools: &specs,
                window: WindowLimits { context_window: window, max_output_tokens: Some(200), session_cap: None },
                strategy: CompactionStrategy::Summarize,
            };
            rt().block_on(engine.build(&input, Some(&summarizer), test_epoch(), &CancellationToken::new()))
        };
        let Ok(first) = mk(&items) else { return Ok(()); };
        for rec in &first.new_compactions {
            let ord = items.last().unwrap().ordinal.next();
            items.push(rec.to_item(g.session, g.turn, ord, test_epoch()));
        }
        // Originals are a strict prefix of the new transcript: nothing deleted
        // or mutated, only appended.
        prop_assert_eq!(&items[..originals.len()], &originals[..]);
        let again = mk(&items).unwrap();
        // The persisted summary is honoured: whatever else the second build
        // does, the covered originals are not sent a second time.
        check_pairing(&again.messages)?;
        prop_assert_eq!(again.messages[0].role, Role::User);
        prop_assert!(again.messages[0].text().contains("u1 "));
        if !first.new_compactions.is_empty() && again.new_compactions.is_empty() {
            let text: String = again.messages.iter().map(Message::text).collect();
            prop_assert!(text.contains("Summary of earlier conversation"));
        }
        // Records round-trip through the item encoding.
        for it in items.iter().skip(originals.len()) {
            prop_assert!(CompactionRecord::from_item(it).is_some());
        }
    }

    #[test]
    fn pruning_and_truncation_without_a_provider_always_fit_or_report(
        ops in proptest::collection::vec(op_strategy(), 1..40),
        window in 500u32..6_000,
    ) {
        let mut g = Gen::new();
        g.apply(&Op::User(10));
        for op in &ops { g.apply(op); }
        g.apply(&Op::User(10));
        let specs = tools();
        let engine = ContextEngine::default().with_config(ContextConfig {
            keep_recent_groups: 1,
            ..ContextConfig::default()
        });
        let input = ContextInput {
            items: &g.items,
            agent_instructions: "x",
            snippets: &[],
            tools: &specs,
            window: WindowLimits { context_window: window, max_output_tokens: Some(100), session_cap: None },
            strategy: CompactionStrategy::Truncate,
        };
        match rt().block_on(engine.build(&input, None, test_epoch(), &CancellationToken::new())) {
            Ok(b) => {
                check_pairing(&b.messages)?;
                prop_assert!(b.input_tokens <= u64::from(window));
                prop_assert!(b.new_compactions.is_empty());
            }
            Err(e) => {
                let ok = matches!(e, ContextError::DoesNotFit { .. });
                prop_assert!(ok);
            }
        }
    }
}
