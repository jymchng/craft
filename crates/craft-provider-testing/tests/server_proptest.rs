//! Property: for arbitrary scripted answers, the streamed and the non-streamed form of the
//! same answer, both served over HTTP and parsed by the real adapters, accumulate to the same
//! response (PRD 03 §8.4; the server-side counterpart of `provider_equivalence`).
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use craft_provider::{ChatResponse, FinishReason, Provider};
use craft_provider_testing::server::MockedProviderServer;
use craft_provider_testing::server::emulation::{Reply, StreamOptions, ToolCall};
use proptest::prelude::*;
use serde_json::{Value, json};
use server_support::{KEY, anthropic_provider, chat_request, ctx, openai_provider, within};

#[derive(Debug, Clone)]
enum Piece {
    Text(String),
    Tool(String, Value),
}

fn json_value() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        any::<i32>().prop_map(|n| json!(n)),
        "[a-zA-Z0-9 _.,\\-]{0,12}".prop_map(|s| json!(s)),
        any::<bool>().prop_map(|b| json!(b)),
    ];
    prop::collection::btree_map("[a-z]{1,6}", leaf, 0..4)
        .prop_map(|m| Value::Object(m.into_iter().collect()))
}

fn piece() -> impl Strategy<Value = Piece> {
    prop_oneof![
        "[a-zA-Z0-9 ,.!?\\n]{0,30}".prop_map(Piece::Text),
        ("[a-z_]{1,10}", json_value()).prop_map(|(n, a)| Piece::Tool(n, a)),
    ]
}

fn reply_of(pieces: &[Piece], finish: Option<FinishReason>, usage: (u64, u64)) -> Reply {
    let mut r = Reply::empty().usage_tokens(usage.0, usage.1);
    for (i, p) in pieces.iter().enumerate() {
        r = match p {
            Piece::Text(t) => r.with_text(t.clone()),
            Piece::Tool(n, a) => {
                r.with_tool_call(ToolCall::new(format!("call_{i}"), n.clone()).arguments(a.clone()))
            }
        };
    }
    match finish {
        Some(f) => r.finish_reason(f),
        None => r,
    }
}

/// Text, tool calls (id, name, arguments), finish reason, usage (input, output).
type Summary = (
    String,
    Vec<(String, String, Value)>,
    FinishReason,
    Option<(u64, u64)>,
);

fn summary(r: &ChatResponse) -> Summary {
    (
        r.text(),
        r.tool_calls()
            .into_iter()
            .map(|(i, n, a)| (i.to_owned(), n.to_owned(), a.clone()))
            .collect(),
        r.finish_reason,
        r.usage.as_ref().map(|u| (u.input_tokens, u.output_tokens)),
    )
}

async fn check(anthropic: bool, reply: Reply, options: StreamOptions) {
    let builder = MockedProviderServer::builder().require_api_key(KEY);
    let builder = if anthropic {
        builder.anthropic()
    } else {
        builder.openai()
    };
    let server = builder
        .respond_with_reply(reply.clone())
        .stream_reply_with(reply, options)
        .build()
        .await
        .unwrap();
    let provider: Box<dyn Provider> = if anthropic {
        Box::new(anthropic_provider(&server))
    } else {
        Box::new(openai_provider(&server))
    };
    let completed = within(provider.complete(chat_request("go"), &ctx()))
        .await
        .unwrap();
    let streamed = within(async {
        provider
            .stream(chat_request("go"), &ctx())
            .await
            .unwrap()
            .collect_response()
            .await
    })
    .await
    .unwrap();
    assert_eq!(
        summary(&completed),
        summary(&streamed),
        "anthropic={anthropic}"
    );
    server.assert_all_expectations_matched();
    server.shutdown().await;
}

fn finish() -> impl Strategy<Value = Option<FinishReason>> {
    prop_oneof![
        Just(None),
        Just(Some(FinishReason::Stop)),
        Just(Some(FinishReason::Length)),
        Just(Some(FinishReason::ToolCalls)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 12, failure_persistence: None, ..ProptestConfig::default() })]

    #[test]
    fn stream_and_complete_agree_for_arbitrary_scripts(
        pieces in prop::collection::vec(piece(), 0..5),
        finish in finish(),
        usage in (0u64..5000, 0u64..5000),
        chunk in prop::option::of(1usize..9),
        split in prop::option::of(1usize..13),
    ) {
        let reply = reply_of(&pieces, finish, usage);
        let mut options = StreamOptions::new();
        if let Some(c) = chunk { options = options.chunk_size(c); }
        if let Some(s) = split { options = options.split_bytes(s); }
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        rt.block_on(async {
            check(false, reply.clone(), options.clone()).await;
            check(true, reply, options).await;
        });
    }
}
