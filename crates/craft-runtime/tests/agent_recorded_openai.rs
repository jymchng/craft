//! The agent loop over an **OpenAI-compatible Chat Completions** endpoint, end to end:
//! the real `AgentRunner` -> `ProviderRouter` (configured as the daemon configures it:
//! no router retries, the loop owns them) -> `OpenAiCompatibleProvider` ->
//! `ReqwestTransport`.
//!
//! * Default suite (offline, loopback only): the recorded multi-step tool conversation
//!   (`fixtures/recorded/openai_agent_get_time.cassette.json`) replayed through a
//!   `MockedProviderServer`, at recorded and hostile chunk boundaries; a mid-stream
//!   cancellation over a stalled replay; an error turn from a recorded proxy error.
//! * `live_openai_agent_*`: `#[ignore]` **and** gated on `CRAFT_LIVE_OPENAI_BASE_URL`
//!   (`CRAFT_LIVE_OPENAI_MODEL`, default `gpt-6-luna`; `CRAFT_LIVE_OPENAI_API_KEY`,
//!   default `unused`); with `CRAFT_RECORD=1` the tool conversation rewrites the
//!   cassette. See `docs/development/live-testing.md`.
//!
//! Tool-call ids are not compared by the replay matcher: the runner sends its own
//! per-run `ToolExecutionId` as the call id (see `agent_recorded.rs`).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_domain::entities::{ItemKind, ItemPayload, SideEffectClass};
use craft_domain::events::EventType;
use craft_domain::names::{ModelId, ProviderId};
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use craft_observability::RetryPolicy;
use craft_provider::{
    HttpTransport, OpenAiCompatibleProvider, Provider, ProviderBinding, ProviderRegistry,
    ProviderRouter, ReqwestTransport,
};
use craft_provider_testing::common::{ResponseSpec, StreamStep};
use craft_provider_testing::provider::MockedProvider;
use craft_provider_testing::recording::sanitize::leaks;
use craft_provider_testing::recording::{
    Cassette, CassetteMeta, Origin, REPLAY_API_KEY, RecordedBody, RecordingTransport,
    ReplayOptions, RequestMatching,
};
use craft_provider_testing::server::MockedProviderServer;
use craft_runtime::seam::TurnEnd;
use serde_json::Value;
use support_agent::{Behavior, ScriptedToolHost, World, WorldOptions};
use tokio_util::sync::CancellationToken;

const SCENARIO: &str = "openai_agent_get_time";
const USER_PROMPT: &str = "What time is it right now? Call the get_time tool to find out, then answer in one short sentence.";
const TOOL_OUTPUT: &str = "2026-12-01T12:00:00Z";
const PROVIDER: &str = "openai";

fn recorded_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/recorded")
}

fn cassette_path() -> PathBuf {
    recorded_dir().join(format!("{SCENARIO}.cassette.json"))
}

/// A recorded proxy error of the provider-level suite (unknown model, HTTP 400).
fn error_cassette() -> Cassette {
    Cassette::load(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(
        "../craft-provider-testing/fixtures/recorded/openai/error_unknown_model.cassette.json",
    ))
    .unwrap()
}

fn tool_host() -> ScriptedToolHost {
    ScriptedToolHost::new().with_tool(
        "get_time",
        Behavior::Text(TOOL_OUTPUT.into()),
        SideEffectClass::PureReadOnly,
    )
}

/// The OpenAI-compatible adapter behind a `ProviderRouter`, wired as the daemon wires a
/// `kind = "openai_compatible"` provider entry.
fn routed(base_url: String, key: &str, transport: Arc<dyn HttpTransport>) -> Arc<dyn Provider> {
    let adapter = OpenAiCompatibleProvider::builder()
        .id(PROVIDER)
        .api_key(key)
        .base_url(base_url)
        .transport(transport)
        .build()
        .unwrap();
    let registry = Arc::new(ProviderRegistry::new());
    registry.register(Arc::new(adapter)).unwrap();
    Arc::new(
        ProviderRouter::builder(registry)
            .id(ProviderId::new("router").unwrap())
            .default_binding(ProviderBinding::new(ProviderId::new(PROVIDER).unwrap()))
            .retry_policy(RetryPolicy::none())
            .build()
            .unwrap(),
    )
}

async fn world(provider: Arc<dyn Provider>, model: &str) -> World {
    let model = ModelId::new(model).unwrap();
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

/// What the live run and every replay must show.
async fn assert_conversation(w: &World, end: TurnEnd, provider_calls: usize) {
    assert_eq!(end, TurnEnd::Completed);
    assert_eq!(w.host.runs("get_time"), 1);
    assert_eq!(w.host.total_runs(), 1);
    let begins = w.host.begins();
    assert_eq!(begins[0].0, "get_time");
    assert!(begins[0].1.is_object(), "arguments: {}", begins[0].1);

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
    let answer = items
        .iter()
        .rev()
        .find_map(|i| match &i.payload {
            ItemPayload::AssistantMessage(m) => Some(m.content.text().to_owned()),
            _ => None,
        })
        .unwrap();
    assert!(!answer.trim().is_empty(), "the final answer is empty");

    // Streaming: the answer arrived as text deltas.
    assert!(
        w.count_events(EventType::ItemDelta) >= 1,
        "no streamed text delta reached the gateway"
    );

    // Usage accounting: one completed first attempt per model round trip, each with
    // the usage the endpoint reported.
    let invocations = w.invocations().await;
    assert_eq!(invocations.len(), provider_calls);
    for inv in &invocations {
        assert_eq!(inv.attempt, 1);
        assert_eq!(inv.status, ProviderInvocationStatus::Completed);
        let usage = inv.usage.reported.as_ref().expect("reported usage");
        assert!(
            usage.input_tokens > 0 && usage.output_tokens > 0,
            "{usage:?}"
        );
    }
    // The second round trip carried the whole conversation: more input.
    let input = |i: usize| invocations[i].usage.reported.as_ref().unwrap().input_tokens;
    assert!(input(1) > input(0));
}

/// The request bodies, by role: the assistant's tool-call id and the tool message's
/// `tool_call_id` agree.
fn tool_ids(body: &Value) -> (Value, Value) {
    let messages = body["messages"].as_array().unwrap();
    let call = messages
        .iter()
        .find(|m| m["role"] == "assistant" && m.get("tool_calls").is_some())
        .unwrap();
    let result = messages.iter().find(|m| m["role"] == "tool").unwrap();
    (
        call["tool_calls"][0]["id"].clone(),
        result["tool_call_id"].clone(),
    )
}

#[tokio::test]
async fn the_agent_loop_replays_a_recorded_openai_tool_conversation() {
    let cassette = Cassette::load(cassette_path()).unwrap();
    assert_eq!(cassette.meta.scenario, SCENARIO);
    assert_eq!(cassette.meta.provider, PROVIDER);
    assert_eq!(cassette.meta.origin, Origin::Live);
    assert_eq!(cassette.len(), 2, "tool-call turn and answer turn");
    for ex in &cassette.exchanges {
        assert_eq!(ex.response.status(), Some(200));
        assert!(ex.request.path.ends_with("/chat/completions"));
        assert!(ex.request.wants_stream(), "the loop streams");
    }

    let server = cassette.mocked_server(&ReplayOptions::new()).await.unwrap();
    let provider = routed(
        cassette.server_base_url(&server),
        REPLAY_API_KEY,
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let w = world(provider, &cassette.meta.model).await;
    w.user_says(USER_PROMPT).await;
    let end = w.run().await;
    server.assert_no_mock_errors();
    assert_conversation(&w, end, cassette.len()).await;

    server.assert_request_count(cassette.len());
    server.assert_all_expectations_matched();
    server.assert_no_unmatched_requests();
    server
        .request(1)
        .assert_messages_contain("tool", TOOL_OUTPUT);
    let sent = server.received_requests()[1].json_body().unwrap();
    let recorded = cassette.exchanges[1].request.body.json().unwrap();
    let (sent_call, sent_result) = tool_ids(&sent);
    let (recorded_call, recorded_result) = tool_ids(recorded);
    assert!(sent_call.as_str().unwrap().starts_with("tex_"));
    assert_eq!(sent_call, sent_result);
    assert_eq!(recorded_call, recorded_result);
    assert_ne!(sent_call, recorded_call, "tool-call ids are per run");
    // Both streamed bodies were read to their end: one pooled connection.
    assert_eq!(server.accepted_connections(), 1);
    let report = server.shutdown().await;
    assert_eq!(report.connection_panics, 0);
}

#[tokio::test]
async fn the_openai_replay_is_independent_of_chunk_boundaries() {
    let cassette = Cassette::load(cassette_path()).unwrap();
    for size in [1, 13] {
        let server = cassette
            .mocked_server(&ReplayOptions::new().rechunk(size))
            .await
            .unwrap();
        let provider = routed(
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
async fn the_openai_agent_cassette_is_sanitised() {
    let text = std::fs::read_to_string(cassette_path()).unwrap();
    let cassette = Cassette::from_json(&text).unwrap();
    assert_eq!(cassette.to_json().unwrap(), text, "canonical on disk");
    let redactor = craft_observability::Redactor::new().unwrap();
    assert_eq!(
        leaks(&cassette, &redactor, &["unused"]),
        Vec::<String>::new()
    );
    for forbidden in ["127.0.0.1", "localhost", "18765", ":4000"] {
        assert!(!text.contains(forbidden), "{forbidden} leaked");
    }
    for ex in &cassette.exchanges {
        assert_eq!(ex.request.headers["authorization"], "[REDACTED]");
    }
}

/// Cancellation while the answer streams: the first half of the recorded tool-call
/// stream is served, then the server stalls; the turn is cancelled once a delta has
/// arrived and ends `Interrupted` promptly, with a cancelled invocation record.
#[tokio::test]
async fn cancelling_the_turn_mid_stream_over_openai() {
    let cassette = Cassette::load(cassette_path()).unwrap();
    // The answer turn streams text; serve its first part, then stall.
    let RecordedBody::Chunks { .. } = cassette.exchanges[1].response.body().unwrap() else {
        panic!("a streamed body was recorded")
    };
    let body = cassette.exchanges[1]
        .response
        .body()
        .unwrap()
        .concat()
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    let cut = text.find("\"content\":\"").map_or(body.len() / 2, |i| {
        // End of the first data event that carries text.
        text[i..].find("\n\n").map_or(body.len() / 2, |j| i + j + 2)
    });
    let mut steps = StreamStep::chunked(&body[..cut], 32);
    steps.push(StreamStep::Hang);
    let server = MockedProviderServer::builder()
        .route("POST", "/v1/chat/completions")
        .respond_with(ResponseSpec::stream(200, steps).with_content_type("text/event-stream"))
        .build()
        .await
        .unwrap();
    let provider = routed(
        server.openai_base_url(),
        REPLAY_API_KEY,
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let w = world(provider, &cassette.meta.model).await;
    w.user_says("Say hello.").await;
    let cancel = CancellationToken::new();
    let (end, cancelled_at) =
        tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
            tokio::time::timeout(Duration::from_secs(30), async {
                while w.count_events(EventType::ItemDelta) == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("a delta arrives before the stall");
            cancel.cancel();
            Instant::now()
        });
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(cancelled_at.elapsed() < Duration::from_secs(2), "prompt");
    let items = w.items().await;
    let assistant = items
        .iter()
        .find(|i| i.kind() == ItemKind::AssistantMessage)
        .unwrap();
    assert_eq!(assistant.status, ItemStatus::Interrupted);
    let invocations = w.invocations().await;
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].status, ProviderInvocationStatus::Cancelled);
    server.shutdown().await;
}

/// An error turn: the endpoint answers the first call with its recorded "unknown
/// model" error (HTTP 400). The turn fails, not retryable, after one attempt.
#[tokio::test]
async fn an_openai_error_answer_fails_the_turn_without_retry() {
    let cassette = error_cassette();
    let opts = ReplayOptions::new().matching(RequestMatching::MethodAndPath);
    let server = cassette.mocked_server(&opts).await.unwrap();
    let provider = routed(
        cassette.server_base_url(&server),
        REPLAY_API_KEY,
        Arc::new(ReqwestTransport::new().unwrap()),
    );
    let w = world(provider, "craft-live-test-no-such-model").await;
    w.user_says("hi").await;
    let end = w.run().await;
    assert!(
        matches!(
            &end,
            TurnEnd::Failed {
                retryable: false,
                ..
            }
        ),
        "{end:?}"
    );
    let invocations = w.invocations().await;
    assert_eq!(invocations.len(), 1, "a client error is not retried");
    assert_eq!(invocations[0].status, ProviderInvocationStatus::Failed);
    assert_eq!(server.request_count(), 1);
    server.shutdown().await;
}

// ----- live ----------------------------------------------------------------------------

struct Live {
    base_url: String,
    model: String,
    key: String,
    record: bool,
}

fn live() -> Option<Live> {
    let Ok(base) = std::env::var("CRAFT_LIVE_OPENAI_BASE_URL") else {
        println!("skipped: set CRAFT_LIVE_OPENAI_BASE_URL to run the live tests");
        return None;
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
    Some(Live {
        base_url,
        model: std::env::var("CRAFT_LIVE_OPENAI_MODEL").unwrap_or_else(|_| "gpt-6-luna".into()),
        key: std::env::var("CRAFT_LIVE_OPENAI_API_KEY").unwrap_or_else(|_| "unused".into()),
        record: std::env::var("CRAFT_RECORD").is_ok_and(|v| v == "1"),
    })
}

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Multi-step tool use, streaming text deltas and usage accounting; recorded with
/// `CRAFT_RECORD=1`.
#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn live_openai_agent_tool_conversation() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let recorder = RecordingTransport::new(Arc::new(ReqwestTransport::new().unwrap())).unwrap();
    recorder.register_secret(&live.key);
    let w = world(
        routed(live.base_url.clone(), &live.key, Arc::new(recorder.clone())),
        &live.model,
    )
    .await;
    w.user_says(USER_PROMPT).await;
    let end = w.run().await;
    assert_eq!(recorder.in_flight(), 0);
    assert_conversation(&w, end, recorder.exchange_count()).await;
    println!(
        "LIVE {SCENARIO}: {} round trips, {} item.delta events, invocations via provider {:?}",
        recorder.exchange_count(),
        w.count_events(EventType::ItemDelta),
        w.invocations()
            .await
            .iter()
            .map(|i| i.provider_id.to_string())
            .collect::<Vec<_>>()
    );

    let cassette = recorder.cassette(CassetteMeta::live(SCENARIO, PROVIDER, &live.model).notes(
        "AgentRunner -> ProviderRouter -> OpenAiCompatibleProvider: the model calls get_time, the scripted tool host answers, the model replies. Endpoint: LiteLLM proxy in front of an Anthropic-format upstream.",
    ));
    assert_eq!(
        leaks(&cassette, recorder.redactor(), &[live.key.as_str()]),
        Vec::<String>::new()
    );
    if live.record {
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

/// Cancellation mid-stream against the live endpoint (not recorded).
#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn live_openai_agent_cancel_mid_stream() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let w = world(
        routed(
            live.base_url.clone(),
            &live.key,
            Arc::new(ReqwestTransport::new().unwrap()),
        ),
        &live.model,
    )
    .await;
    w.user_says("Count from 1 to 300, one number per line. Do not call any tool.")
        .await;
    let cancel = CancellationToken::new();
    let (end, cancelled_at) =
        tokio::join!(w.run_with(w.assignment(false), cancel.clone()), async {
            tokio::time::timeout(Duration::from_secs(60), async {
                while w.count_events(EventType::ItemDelta) == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("text started streaming");
            cancel.cancel();
            Instant::now()
        });
    assert_eq!(end, TurnEnd::Interrupted);
    assert!(cancelled_at.elapsed() < Duration::from_secs(2), "prompt");
    let invocations = w.invocations().await;
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].status, ProviderInvocationStatus::Cancelled);
    println!("LIVE openai agent cancel: passed");
}

/// An error turn against the live endpoint: an unknown model (not recorded here; the
/// provider-level suite records the same answer).
#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn live_openai_agent_error_turn() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let w = world(
        routed(
            live.base_url.clone(),
            &live.key,
            Arc::new(ReqwestTransport::new().unwrap()),
        ),
        "craft-live-test-no-such-model",
    )
    .await;
    w.user_says("hi").await;
    let end = w.run().await;
    println!("LIVE openai agent error turn: {end:?}");
    assert!(
        matches!(
            &end,
            TurnEnd::Failed {
                retryable: false,
                ..
            }
        ),
        "{end:?}"
    );
    let invocations = w.invocations().await;
    assert_eq!(invocations.len(), 1);
    assert_eq!(invocations[0].status, ProviderInvocationStatus::Failed);
}
