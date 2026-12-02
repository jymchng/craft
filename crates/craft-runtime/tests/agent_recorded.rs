//! The agent loop against **recorded live traffic**.
//!
//! One multi-step conversation (user question, model tool call, tool result, model
//! answer) was recorded once by driving the real `AgentRunner` through the production
//! `AnthropicProvider` against a live endpoint. The default-suite test replays that
//! cassette through a loopback `MockedProviderServer`, so the runner, the adapter and
//! the production HTTP client (`ReqwestTransport`) all run for real, offline and
//! deterministically.
//!
//! * `the_agent_loop_replays_a_recorded_tool_conversation`: default suite, no network
//!   beyond loopback, no environment needed.
//! * `live_record_agent_tool_conversation`: `#[ignore]` **and** gated on
//!   `CRAFT_LIVE_ANTHROPIC_BASE_URL`; with `CRAFT_RECORD=1` it rewrites the cassette.
//!   See `docs/development/live-testing.md`.
//!
//! # Request matching
//!
//! The replay server answers a request only if it equals the recorded one after
//! normalisation (model, stream flag, system prompt, message roles and content, tool
//! names and arguments); **tool-call ids are not compared**, and here they cannot be:
//! the runner keys a tool call by its own `ToolExecutionId` (`tex_<uuid>`, minted per
//! run) and sends *that* to the provider as the `tool_use` id, not the id the model
//! issued. Every replay therefore sends a different id than the one in the cassette.
//! The test asserts exactly that, so the normalisation is known to be load-bearing.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::path::PathBuf;
use std::sync::Arc;

use craft_domain::entities::{ItemKind, ItemPayload, SideEffectClass};
use craft_domain::names::ModelId;
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use craft_provider::{AnthropicProvider, HttpTransport, Provider, ReqwestTransport};
use craft_provider_testing::provider::MockedProvider;
use craft_provider_testing::recording::sanitize::leaks;
use craft_provider_testing::recording::{
    Cassette, CassetteMeta, Origin, REPLAY_API_KEY, RecordingTransport, ReplayOptions,
};
use craft_runtime::seam::TurnEnd;
use serde_json::Value;
use support_agent::{Behavior, ScriptedToolHost, World, WorldOptions};

const SCENARIO: &str = "agent_get_time";
const USER_PROMPT: &str = "What time is it right now? Call the get_time tool to find out, then answer in one short sentence.";
/// What the harmless in-memory tool returns.
const TOOL_OUTPUT: &str = "2026-12-01T12:00:00Z";
/// Output limit sent with every request (the adapter default is far larger).
const MAX_TOKENS: u32 = 256;

fn cassette_path() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/recorded")
        .join(format!("{SCENARIO}.cassette.json"))
}

fn tool_host() -> ScriptedToolHost {
    ScriptedToolHost::new().with_tool(
        "get_time",
        Behavior::Text(TOOL_OUTPUT.into()),
        SideEffectClass::PureReadOnly,
    )
}

fn adapter(base_url: String, key: &str, transport: Arc<dyn HttpTransport>) -> Arc<dyn Provider> {
    Arc::new(
        AnthropicProvider::builder()
            .api_key(key)
            .base_url(base_url)
            .default_max_tokens(MAX_TOKENS)
            .transport(transport)
            .build()
            .unwrap(),
    )
}

/// The same world for recording and replay: only the provider's transport differs.
async fn world(provider: Arc<dyn Provider>, model: &str) -> World {
    let model = ModelId::new(model).unwrap();
    // The scripted provider is never called: `provider_override` replaces it.
    let unused_mock = MockedProvider::builder().build().unwrap();
    World::with_options(
        unused_mock,
        tool_host(),
        WorldOptions {
            provider_override: Some(provider),
            configure: Box::new(move |config| config.default_model = model),
            ..WorldOptions::default()
        },
    )
    .await
}

/// What both the live run and the replay must show.
async fn assert_conversation(w: &World, end: TurnEnd, provider_calls: usize) {
    assert_eq!(end, TurnEnd::Completed);
    // The recorded tool call was executed exactly once, with object arguments.
    assert_eq!(w.host.runs("get_time"), 1);
    assert_eq!(w.host.total_runs(), 1);
    let begins = w.host.begins();
    assert_eq!(begins.len(), 1);
    assert_eq!(begins[0].0, "get_time");
    assert!(begins[0].1.is_object(), "arguments: {}", begins[0].1);

    // user -> tool call -> tool result -> assistant text. A model may narrate before
    // calling the tool or think aloud, so assistant text and reasoning summaries are
    // tolerated around the fixed skeleton.
    let items = w.items().await;
    let skeleton: Vec<ItemKind> = items
        .iter()
        .map(craft_domain::entities::Item::kind)
        .filter(|k| !matches!(k, ItemKind::ReasoningSummary))
        .collect();
    let without_narration: Vec<ItemKind> = skeleton
        .iter()
        .enumerate()
        .filter(|(i, k)| !(**k == ItemKind::AssistantMessage && *i + 1 != skeleton.len()))
        .map(|(_, k)| *k)
        .collect();
    assert_eq!(
        without_narration,
        [
            ItemKind::UserMessage,
            ItemKind::ToolCall,
            ItemKind::ToolResult,
            ItemKind::AssistantMessage
        ],
        "all items: {skeleton:?}"
    );
    assert!(items.iter().all(|i| i.status == ItemStatus::Completed));
    let result = items
        .iter()
        .find_map(|i| match &i.payload {
            ItemPayload::ToolResult(r) => Some(r),
            _ => None,
        })
        .unwrap();
    assert_eq!(result.output, TOOL_OUTPUT);
    assert!(!result.is_error);
    let answer = items
        .iter()
        .rev()
        .find_map(|i| match &i.payload {
            ItemPayload::AssistantMessage(m) => Some(m.content.text().to_owned()),
            _ => None,
        })
        .unwrap();
    assert!(!answer.trim().is_empty(), "the final answer is empty");

    // One provider invocation per model round trip, each a first attempt.
    let invocations = w.invocations().await;
    assert_eq!(invocations.len(), provider_calls);
    assert!(invocations.iter().all(|i| i.attempt == 1));
    assert!(
        invocations
            .iter()
            .all(|i| i.status == ProviderInvocationStatus::Completed)
    );
    assert!(
        invocations
            .iter()
            .all(|i| i.provider_id.as_str() == "anthropic")
    );
    assert!(
        invocations.iter().all(|i| i
            .usage
            .reported
            .as_ref()
            .is_some_and(|u| u.output_tokens > 0)),
        "the recorded usage reached the invocation records"
    );
}

#[tokio::test]
async fn the_agent_loop_replays_a_recorded_tool_conversation() {
    let cassette = Cassette::load(cassette_path()).unwrap();
    assert_eq!(cassette.meta.scenario, SCENARIO);
    assert_eq!(cassette.meta.origin, Origin::Live);
    assert_eq!(cassette.len(), 2, "tool-call turn and answer turn");
    assert!(
        cassette
            .exchanges
            .iter()
            .all(|e| e.response.status() == Some(200))
    );

    let server = cassette.mocked_server(&ReplayOptions::new()).await.unwrap();
    let provider = adapter(
        cassette.server_base_url(&server),
        REPLAY_API_KEY,
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let w = world(provider, &cassette.meta.model).await;
    w.user_says(USER_PROMPT).await;

    let end = w.run().await;
    // Diagnose a matching failure before asserting on its consequences.
    server.assert_no_mock_errors();
    assert_conversation(&w, end, cassette.len()).await;

    // Every recorded exchange was requested exactly once, in order, and nothing else.
    server.assert_request_count(cassette.len());
    server.assert_all_expectations_matched();
    server.assert_no_unmatched_requests();
    // The second request carried the tool result back to the model.
    server
        .request(1)
        .assert_messages_contain("user", TOOL_OUTPUT);
    // It names the call by the runner's own execution id, new on every run: the id
    // differs from the recorded one, and the result refers to the same id.
    let sent = server.received_requests()[1].json_body().unwrap();
    let recorded = cassette.exchanges[1].request.body.json().unwrap();
    let call_id = |body: &Value| body["messages"][1]["content"][0]["id"].clone();
    let result_id = |body: &Value| body["messages"][2]["content"][0]["tool_use_id"].clone();
    assert!(call_id(&sent).as_str().unwrap().starts_with("tex_"));
    assert_eq!(call_id(&sent), result_id(&sent));
    assert_eq!(call_id(recorded), result_id(recorded));
    assert_ne!(
        call_id(&sent),
        call_id(recorded),
        "tool-call ids are per run; the replay matcher must not compare them"
    );
    let report = server.shutdown().await;
    assert_eq!(report.connection_panics, 0);
}

/// The same conversation replayed at hostile chunk boundaries: the runner's streaming
/// path must not depend on how the network split the bytes.
#[tokio::test]
async fn the_replay_is_independent_of_chunk_boundaries() {
    let cassette = Cassette::load(cassette_path()).unwrap();
    for size in [1, 13] {
        let server = cassette
            .mocked_server(&ReplayOptions::new().rechunk(size))
            .await
            .unwrap();
        let provider = adapter(
            cassette.server_base_url(&server),
            REPLAY_API_KEY,
            Arc::new(ReqwestTransport::new().unwrap()),
        );
        let w = world(provider, &cassette.meta.model).await;
        w.user_says(USER_PROMPT).await;
        let end = w.run().await;
        server.assert_no_mock_errors();
        assert_conversation(&w, end, cassette.len()).await;
        server.shutdown().await;
    }
}

#[tokio::test]
async fn the_agent_cassette_is_sanitised() {
    let text = std::fs::read_to_string(cassette_path()).unwrap();
    let cassette = Cassette::from_json(&text).unwrap();
    assert_eq!(cassette.to_json().unwrap(), text, "canonical on disk");
    let redactor = craft_observability::Redactor::new().unwrap();
    assert_eq!(
        leaks(&cassette, &redactor, &["unused"]),
        Vec::<String>::new()
    );
    for forbidden in ["127.0.0.1", "localhost", "18765"] {
        assert!(!text.contains(forbidden), "{forbidden} leaked");
    }
    for ex in &cassette.exchanges {
        assert_eq!(ex.request.headers["x-api-key"], "[REDACTED]");
    }
}

/// Records the cassette. Never runs in the default suite: ignored, and skipped unless
/// the endpoint is named.
#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_ANTHROPIC_BASE_URL"]
async fn live_record_agent_tool_conversation() {
    let Ok(base) = std::env::var("CRAFT_LIVE_ANTHROPIC_BASE_URL") else {
        println!("skipped: set CRAFT_LIVE_ANTHROPIC_BASE_URL to run the live tests");
        return;
    };
    let base = base.trim().trim_end_matches('/').to_owned();
    assert!(
        base.starts_with("http://127.0.0.1:") || base.starts_with("http://localhost:"),
        "this recorder only talks to a loopback endpoint"
    );
    let base_url = if base.ends_with("/v1") {
        base
    } else {
        format!("{base}/v1")
    };
    let model = std::env::var("CRAFT_LIVE_MODEL").unwrap_or_else(|_| "gpt-6-luna".to_owned());
    let key = std::env::var("CRAFT_LIVE_API_KEY").unwrap_or_else(|_| "unused".to_owned());
    let record = std::env::var("CRAFT_RECORD").is_ok_and(|v| v == "1");

    let recorder = RecordingTransport::new(Arc::new(ReqwestTransport::new().unwrap())).unwrap();
    recorder.register_secret(&key);
    let w = world(adapter(base_url, &key, Arc::new(recorder.clone())), &model).await;
    w.user_says(USER_PROMPT).await;
    let end = w.run().await;
    assert_eq!(recorder.in_flight(), 0);
    assert_conversation(&w, end, recorder.exchange_count()).await;

    let cassette = recorder.cassette(
        CassetteMeta::live(SCENARIO, "anthropic", &model).notes(
            "AgentRunner driven through AnthropicProvider: the model calls get_time, the scripted tool host answers, the model replies.",
        ),
    );
    assert_eq!(
        leaks(&cassette, recorder.redactor(), &[key.as_str()]),
        Vec::<String>::new()
    );
    if record {
        cassette.save(cassette_path()).unwrap();
        println!(
            "LIVE {SCENARIO}: recorded {} exchange(s), {} bytes",
            cassette.len(),
            cassette.to_json().unwrap().len()
        );
    } else {
        println!(
            "LIVE {SCENARIO}: passed, {} exchange(s), not recorded (set CRAFT_RECORD=1)",
            cassette.len()
        );
    }
}
