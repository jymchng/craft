//! Property: for any scripted completion, `complete()` and `stream()` + accumulation
//! produce the same `ChatResponse` (or fail with the same error kind).
#![allow(clippy::unwrap_used, clippy::expect_used)]

use craft_domain::names::ModelId;
use craft_provider::{
    CallContext, ChatRequest, FinishReason, Message, Provider, StreamAccumulator, Usage,
};
use craft_provider_testing::provider::{MockResponse, MockToolCall, MockedProvider};
use futures::StreamExt;
use proptest::prelude::*;
use serde_json::{Value, json};

#[derive(Debug, Clone)]
enum BlockSpec {
    Text(String),
    Reasoning(String, Option<String>),
    Redacted(String),
    Tool { name: String, args: Value },
    RawTool { name: String, raw: String },
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i32>().prop_map(|n| json!(n)),
        "\\PC{0,8}".prop_map(Value::String),
    ];
    leaf.prop_recursive(2, 8, 3, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..3).prop_map(Value::Array),
            prop::collection::btree_map("[a-z]{1,4}", inner, 0..3)
                .prop_map(|m| Value::Object(m.into_iter().collect())),
        ]
    })
}

fn block() -> impl Strategy<Value = BlockSpec> {
    prop_oneof![
        3 => "\\PC{0,24}".prop_map(BlockSpec::Text),
        1 => ("\\PC{0,12}", prop::option::of("[a-z]{1,6}")).prop_map(|(t, s)| BlockSpec::Reasoning(t, s)),
        1 => "[a-z0-9]{1,8}".prop_map(BlockSpec::Redacted),
        3 => ("[a-z_]{1,8}", json_value()).prop_map(|(name, args)| BlockSpec::Tool { name, args }),
        1 => ("[a-z_]{1,8}", "[{}\\[\\]a-z\":, ]{0,10}").prop_map(|(name, raw)| BlockSpec::RawTool { name, raw }),
    ]
}

fn finish() -> impl Strategy<Value = Option<FinishReason>> {
    prop::option::of(prop_oneof![
        Just(FinishReason::Stop),
        Just(FinishReason::Length),
        Just(FinishReason::ToolCalls),
        Just(FinishReason::ContentFilter),
        Just(FinishReason::Refusal),
        Just(FinishReason::Other),
    ])
}

fn build_response(
    blocks: &[BlockSpec],
    finish: Option<FinishReason>,
    usage: Option<Option<(u64, u64)>>,
    chunk: Option<usize>,
    meta: bool,
) -> MockResponse {
    let mut r = MockResponse::empty();
    for (i, b) in blocks.iter().enumerate() {
        r = match b {
            BlockSpec::Text(t) => r.with_text(t.clone()),
            BlockSpec::Reasoning(t, None) => r.with_reasoning(t.clone()),
            BlockSpec::Reasoning(t, Some(s)) => r.with_signed_reasoning(t.clone(), s.clone()),
            BlockSpec::Redacted(d) => r.with_redacted_reasoning(d.clone()),
            BlockSpec::Tool { name, args } => r.with_tool_call(
                MockToolCall::new(format!("call-{i}"), name.clone()).arguments(args.clone()),
            ),
            BlockSpec::RawTool { name, raw } => r.with_tool_call(
                MockToolCall::new(format!("call-{i}"), name.clone()).raw_arguments(raw.clone()),
            ),
        };
    }
    if let Some(f) = finish {
        r = r.finish_reason(f);
    }
    match usage {
        None => {}
        Some(None) => r = r.no_usage(),
        Some(Some((i, o))) => r = r.usage(Usage::reported(i, o)),
    }
    if let Some(c) = chunk {
        r = r.chunk_size(c);
    }
    if meta {
        r = r.metadata("k", json!({"n": 1}));
    }
    r
}

fn provider(response: MockResponse) -> MockedProvider {
    MockedProvider::builder()
        .respond_with(response)
        .build()
        .unwrap()
}

fn request() -> ChatRequest {
    ChatRequest::new(
        ModelId::new("mock-model").unwrap(),
        vec![Message::user("hi")],
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn complete_and_stream_accumulate_to_the_same_response(
        blocks in prop::collection::vec(block(), 0..6),
        finish in finish(),
        usage in prop::option::of(prop::option::of((0u64..1000, 0u64..1000))),
        chunk in prop::option::of(1usize..9),
        meta in any::<bool>(),
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            // Fresh providers so invocation indexes (and thus generated ids) line up.
            let spec = build_response(&blocks, finish, usage, chunk, meta);
            let completed = provider(spec.clone()).complete(request(), &CallContext::new()).await;

            let streaming = provider(spec);
            let mut stream = streaming.stream(request(), &CallContext::new()).await.unwrap();
            let mut acc = StreamAccumulator::new();
            let mut stream_err = None;
            while let Some(item) = stream.next().await {
                match item.and_then(|e| acc.push(e)) {
                    Ok(()) => {}
                    Err(e) => { stream_err = Some(e); break; }
                }
            }
            let streamed = match stream_err {
                Some(e) => Err(e),
                None => acc.finish(),
            };

            match (completed, streamed) {
                (Ok(a), Ok(b)) => prop_assert_eq!(a, b),
                (Err(a), Err(b)) => prop_assert_eq!(a.kind(), b.kind()),
                (a, b) => prop_assert!(false, "diverged: complete={:?} stream={:?}", a.map(|_| ()), b.map(|_| ())),
            }
            Ok(())
        })?;
    }

    #[test]
    fn chunking_never_changes_the_accumulated_response(
        text in "\\PC{0,40}",
        args in json_value(),
        a in 1usize..7,
        b in 1usize..7,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().enable_time().build().unwrap();
        rt.block_on(async {
            let run = |size: usize| {
                let spec = MockResponse::text(text.clone())
                    .with_tool_call(MockToolCall::new("c", "t").arguments(args.clone()))
                    .chunk_size(size);
                async move {
                    provider(spec)
                        .stream(request(), &CallContext::new())
                        .await
                        .unwrap()
                        .collect_response()
                        .await
                        .unwrap()
                }
            };
            prop_assert_eq!(run(a).await, run(b).await);
            Ok(())
        })?;
    }
}
