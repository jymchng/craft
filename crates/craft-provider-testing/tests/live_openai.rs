//! Live tests of the production `OpenAiCompatibleProvider` against a real
//! OpenAI-compatible Chat Completions endpoint, and the recorder of the cassettes under
//! `fixtures/recorded/openai/`.
//!
//! **These tests never run in the default suite.** Each one is `#[ignore]` *and*
//! returns early unless `CRAFT_LIVE_OPENAI_BASE_URL` is set. See
//! `docs/development/live-testing.md`.
//!
//! ```text
//! CRAFT_LIVE_OPENAI_BASE_URL=http://127.0.0.1:4000/v1 CRAFT_RECORD=1 \
//!   cargo test -p craft-provider-testing --test live_openai -- --ignored --nocapture
//! ```
//!
//! | Variable | Meaning | Default |
//! |---|---|---|
//! | `CRAFT_LIVE_OPENAI_BASE_URL` | endpoint, with or without `/v1` | unset: every test is skipped |
//! | `CRAFT_LIVE_OPENAI_MODEL` | model id | `gpt-6-luna` |
//! | `CRAFT_LIVE_OPENAI_API_KEY` | API key, sent as a bearer token | the endpoint's dummy key |
//! | `CRAFT_RECORD` | `1` writes or overwrites the cassettes and goldens | off: assert only |
//! | `CRAFT_LIVE_ALLOW_NON_LOOPBACK` | `1` permits a non-loopback endpoint | off |
//!
//! The endpoint the committed cassettes come from is a LiteLLM proxy in front of an
//! Anthropic-format upstream: the OpenAI wire format recorded here is LiteLLM's
//! translation, not OpenAI's own service.
//!
//! Same rules as `live_anthropic.rs`: tiny synthetic prompts, one request at a time,
//! small `max_tokens`, structural assertions only.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_domain::names::{ModelId, ProviderId};
use craft_observability::RetryPolicy;
use craft_provider::{
    AttemptOutcome, AttemptRecord, AttemptStart, CallContext, ChatRequest, ChatResponse,
    ContentBlock, FinishReason, InvocationObserver, Message, OpenAiCompatibleProvider,
    OpenAiCompatibleProviderBuilder, Provider, ProviderBinding, ProviderErrorKind,
    ProviderRegistry, ProviderRouter, ReqwestTransport, StreamEvent, Timeouts, ToolChoice,
    ToolDefinition, UsageSource,
};
use craft_provider_testing::recording::sanitize::{leaks, truncate_error_messages};
use craft_provider_testing::recording::{
    Cassette, CassetteMeta, GoldenRecorder, REPLAY_API_KEY, RecordingTransport, StreamEnd,
};
use futures::StreamExt;
use serde_json::{Value, json};

const ENV_BASE_URL: &str = "CRAFT_LIVE_OPENAI_BASE_URL";
const DEFAULT_MODEL: &str = "gpt-6-luna";
/// The local proxy accepts any key; this is its documented dummy, not a secret.
const DEFAULT_KEY: &str = "unused";
const MAX_ERROR_MESSAGE_CHARS: usize = 120;
const UNKNOWN_MODEL: &str = "craft-live-test-no-such-model";
const PROXY_NOTE: &str = "Endpoint: LiteLLM proxy in front of an Anthropic-format upstream; the OpenAI wire format is LiteLLM's translation.";

static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Debug, Clone)]
struct Live {
    base_url: String,
    model: String,
    key: String,
    record: bool,
}

fn live() -> Option<Live> {
    let Ok(raw) = std::env::var(ENV_BASE_URL) else {
        println!("skipped: set {ENV_BASE_URL} to run the live tests");
        return None;
    };
    let raw = raw.trim().trim_end_matches('/').to_owned();
    if raw.is_empty() {
        println!("skipped: set {ENV_BASE_URL} to run the live tests");
        return None;
    }
    let url = url::Url::parse(&raw).expect("CRAFT_LIVE_OPENAI_BASE_URL is not a URL");
    let loopback = match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(d)) => d == "localhost",
        None => false,
    };
    let allow_remote = std::env::var("CRAFT_LIVE_ALLOW_NON_LOOPBACK").is_ok_and(|v| v == "1");
    assert!(
        loopback || allow_remote,
        "refusing a non-loopback live endpoint; set CRAFT_LIVE_ALLOW_NON_LOOPBACK=1 to allow it"
    );
    let base_url = if raw.ends_with("/v1") {
        raw
    } else {
        format!("{raw}/v1")
    };
    Some(Live {
        base_url,
        model: std::env::var("CRAFT_LIVE_OPENAI_MODEL")
            .unwrap_or_else(|_| DEFAULT_MODEL.to_owned()),
        key: std::env::var("CRAFT_LIVE_OPENAI_API_KEY").unwrap_or_else(|_| DEFAULT_KEY.to_owned()),
        record: std::env::var("CRAFT_RECORD").is_ok_and(|v| v == "1"),
    })
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/recorded/openai")
}

fn git_rev() -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .filter(|s| !s.is_empty())
}

struct Session {
    scenario: &'static str,
    live: Live,
    recorder: RecordingTransport,
    calls: GoldenRecorder,
}

impl Session {
    fn open(live: &Live, scenario: &'static str) -> Self {
        Self::open_with(live, scenario, "", |b| b)
    }

    fn open_with(
        live: &Live,
        scenario: &'static str,
        base_suffix: &str,
        customize: impl FnOnce(OpenAiCompatibleProviderBuilder) -> OpenAiCompatibleProviderBuilder,
    ) -> Self {
        let recorder = RecordingTransport::new(Arc::new(ReqwestTransport::new().unwrap())).unwrap();
        recorder.register_secret(&live.key);
        let builder = OpenAiCompatibleProvider::builder()
            .api_key(live.key.clone())
            .base_url(format!("{}{base_suffix}", live.base_url))
            .transport(Arc::new(recorder.clone()));
        let provider = customize(builder).build().unwrap();
        Self {
            scenario,
            live: live.clone(),
            recorder,
            calls: GoldenRecorder::new(Arc::new(provider)),
        }
    }

    fn request(&self, text: &str, max_tokens: u32) -> ChatRequest {
        let mut r = ChatRequest::new(
            ModelId::new(self.live.model.clone()).unwrap(),
            vec![Message::user(text)],
        );
        r.params.max_tokens = Some(max_tokens);
        r
    }

    async fn finish(self, notes: &str) -> Cassette {
        self.finish_with(notes, MAX_ERROR_MESSAGE_CHARS).await
    }

    async fn finish_with(self, notes: &str, max_error_chars: usize) -> Cassette {
        assert_eq!(
            self.recorder.in_flight(),
            0,
            "{}: a response body is still open",
            self.scenario
        );
        let meta = CassetteMeta::live(self.scenario, "openai", &self.live.model)
            .git_rev(git_rev())
            .notes(format!("{notes} {PROXY_NOTE}"));
        let mut cassette = self.recorder.cassette(meta);
        truncate_error_messages(&mut cassette, max_error_chars);
        let golden = self.calls.finish(self.scenario);
        assert_eq!(
            cassette.len(),
            golden.steps.len(),
            "{}: one HTTP exchange per provider call",
            self.scenario
        );
        let findings = leaks(
            &cassette,
            self.recorder.redactor(),
            &[self.live.key.as_str()],
        );
        assert!(findings.is_empty(), "{}: {findings:?}", self.scenario);
        assert!(
            !golden.to_json().unwrap().contains(&self.live.key),
            "{}: the golden mentions the API key",
            self.scenario
        );

        let on_disk = Cassette::from_json(&cassette.to_json().unwrap()).unwrap();
        let transport = on_disk.clone().into_mocked_transport().unwrap();
        let replay = OpenAiCompatibleProvider::builder()
            .api_key(REPLAY_API_KEY)
            .base_url(on_disk.placeholder_base_url())
            .transport(Arc::new(transport.clone()))
            .build()
            .unwrap();
        let replayed = golden.replay(Arc::new(replay)).await;
        assert_eq!(
            replayed, golden,
            "{}: the replay does not reproduce the live run",
            self.scenario
        );
        transport.assert_all_expectations_matched();
        transport.assert_no_mock_errors();

        let statuses: Vec<String> = cassette
            .exchanges
            .iter()
            .map(|e| {
                e.response
                    .status()
                    .map_or_else(|| "transport-error".to_owned(), |s| s.to_string())
            })
            .collect();
        let ends: Vec<String> = cassette
            .exchanges
            .iter()
            .filter_map(|e| e.response.body().map(|b| format!("{:?}", b.end())))
            .collect();
        let size = cassette.to_json().unwrap().len();
        if self.live.record {
            let dir = fixture_dir();
            std::fs::create_dir_all(&dir).unwrap();
            cassette
                .save(dir.join(format!("{}.cassette.json", self.scenario)))
                .unwrap();
            golden
                .save(dir.join(format!("{}.expected.json", self.scenario)))
                .unwrap();
            println!(
                "LIVE {}: recorded {} exchange(s) [{}], body ends {ends:?}, {size} bytes",
                self.scenario,
                cassette.len(),
                statuses.join(", ")
            );
        } else {
            println!(
                "LIVE {}: passed, {} exchange(s) [{}], body ends {ends:?}, not recorded (set CRAFT_RECORD=1)",
                self.scenario,
                cassette.len(),
                statuses.join(", ")
            );
        }
        cassette
    }
}

fn weather_tool() -> ToolDefinition {
    ToolDefinition::new(
        "get_weather",
        "Returns the current weather for a city.",
        json!({
            "type": "object",
            "properties": {"city": {"type": "string", "description": "City name"}},
            "required": ["city"]
        }),
    )
}

// ----- structural assertions --------------------------------------------------------

fn assert_usage_reported(response: &ChatResponse) {
    let usage = response
        .usage
        .as_ref()
        .expect("the endpoint reports usage on every response");
    assert_eq!(usage.source, UsageSource::Reported);
    assert!(usage.input_tokens > 0, "input tokens: {usage:?}");
    assert!(usage.output_tokens > 0, "output tokens: {usage:?}");
    assert_eq!(usage.total_tokens, usage.input_tokens + usage.output_tokens);
}

fn assert_envelope(response: &ChatResponse) {
    assert!(response.id.as_deref().is_some_and(|id| !id.is_empty()));
    assert!(!response.model.is_empty());
    assert!(response.raw_finish_reason.is_some());
    assert!(
        response.request_id.is_some(),
        "the request id header was not picked up"
    );
    assert_usage_reported(response);
}

fn assert_text_answer(response: &ChatResponse) {
    assert_envelope(response);
    assert!(!response.text().trim().is_empty(), "empty answer");
    assert!(response.tool_calls().is_empty());
}

fn assert_well_ordered(events: &[StreamEvent]) {
    assert!(events.len() >= 2, "a stream has at least Start and Finish");
    assert!(matches!(events.first(), Some(StreamEvent::Start { .. })));
    assert!(matches!(events.last(), Some(StreamEvent::Finish { .. })));
    let starts = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::Start { .. }))
        .count();
    let finishes = events
        .iter()
        .filter(|e| matches!(e, StreamEvent::Finish { .. }))
        .count();
    assert_eq!((starts, finishes), (1, 1));
    assert!(!events.iter().any(|e| matches!(e, StreamEvent::Error(_))));
}

fn assert_weather_calls(response: &ChatResponse) -> Vec<(String, String)> {
    let calls = response.tool_calls();
    assert!(!calls.is_empty(), "no tool call in {response:?}");
    assert_eq!(response.finish_reason, FinishReason::ToolCalls);
    let mut out = Vec::new();
    let mut ids = std::collections::BTreeSet::new();
    for (id, name, args) in calls {
        assert!(!id.is_empty());
        assert!(ids.insert(id.to_owned()), "duplicate tool call id");
        assert_eq!(name, "get_weather");
        let city = args
            .as_object()
            .and_then(|o| o.get("city"))
            .and_then(Value::as_str)
            .unwrap_or_else(|| panic!("arguments do not match the schema: {args}"));
        assert!(!city.trim().is_empty());
        out.push((id.to_owned(), city.to_owned()));
    }
    out
}

fn with_tool_results(
    mut request: ChatRequest,
    reply: &ChatResponse,
    calls: &[(String, String)],
) -> ChatRequest {
    request.tool_choice = ToolChoice::Auto;
    request
        .messages
        .push(Message::assistant_blocks(reply.content.clone()));
    request.messages.push(Message::tool_results(
        calls
            .iter()
            .map(|(id, city)| ContentBlock::tool_result(id.clone(), format!("{city}: 18 C, sunny")))
            .collect(),
    ));
    request
}

// ----- (a) plain text completion ----------------------------------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn a_text_complete() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "text_complete");
    let response = s
        .calls
        .complete(
            s.request("Reply with one short greeting.", 64),
            &CallContext::new(),
        )
        .await
        .unwrap();
    assert_text_answer(&response);
    assert_eq!(response.finish_reason, FinishReason::Stop);
    s.finish("Plain non-streaming completion.").await;
}

// ----- (b) streaming text -----------------------------------------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn b_text_stream() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "text_stream");
    let run = s
        .calls
        .stream(
            s.request(
                "List the numbers one to eight as words, comma separated.",
                96,
            ),
            &CallContext::new(),
        )
        .await;
    let response = run.result.unwrap();
    assert_well_ordered(&run.events);
    assert!(
        run.events
            .iter()
            .any(|e| matches!(e, StreamEvent::TextDelta { .. }))
    );
    assert_text_answer(&response);
    assert_eq!(response.finish_reason, FinishReason::Stop);
    // The adapter read the body to its end after [DONE]: the connection is reusable.
    assert_eq!(s.recorder.stream_end(0), Some(StreamEnd::Clean));
    s.finish(
        "Streaming text completion with stream_options.include_usage; chunk boundaries and timing as delivered.",
    )
    .await;
}

// ----- (c) single tool call, result sent back ---------------------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn c_tool_call_roundtrip() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "tool_call_roundtrip");
    let ctx = CallContext::new();
    let mut first = s.request("What is the weather in Oslo right now?", 128);
    first.tools = vec![weather_tool()];
    first.tool_choice = ToolChoice::Tool {
        name: "get_weather".into(),
    };
    let reply = s.calls.complete(first.clone(), &ctx).await.unwrap();
    assert_envelope(&reply);
    let calls = assert_weather_calls(&reply);
    assert_eq!(calls.len(), 1, "a forced single tool yields one call");
    let answer = s
        .calls
        .complete(with_tool_results(first, &reply, &calls), &ctx)
        .await
        .unwrap();
    assert_text_answer(&answer);
    assert_eq!(answer.finish_reason, FinishReason::Stop);
    s.finish("Forced tool call (tool_choice=function), tool result sent back, final answer.")
        .await;
}

// ----- (d) streaming tool call with partial JSON arguments --------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn d_tool_call_stream() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "tool_call_stream");
    let ctx = CallContext::new();
    let mut first = s.request("What is the weather in Reykjavik right now?", 128);
    first.tools = vec![weather_tool()];
    first.tool_choice = ToolChoice::Required;
    let run = s.calls.stream(first.clone(), &ctx).await;
    let reply = run.result.unwrap();
    assert_well_ordered(&run.events);
    let deltas: Vec<_> = run
        .events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolCallDelta {
                id,
                name,
                arguments_delta,
                ..
            } => Some((id.clone(), name.clone(), arguments_delta.clone())),
            _ => None,
        })
        .collect();
    assert!(!deltas.is_empty(), "no tool call delta");
    assert!(
        deltas[0].0.is_some() && deltas[0].1.as_deref() == Some("get_weather"),
        "the first delta carries id and name: {:?}",
        deltas[0]
    );
    let fragments: Vec<&str> = deltas
        .iter()
        .map(|d| d.2.as_str())
        .filter(|f| !f.is_empty())
        .collect();
    println!(
        "LIVE tool_call_stream: arguments arrived in {} fragment(s)",
        fragments.len()
    );
    let joined: String = fragments.concat();
    assert!(serde_json::from_str::<Value>(&joined).is_ok(), "{joined}");
    assert_envelope(&reply);
    let calls = assert_weather_calls(&reply);

    let answer = s
        .calls
        .stream(with_tool_results(first, &reply, &calls), &ctx)
        .await;
    assert_well_ordered(&answer.events);
    assert_text_answer(&answer.result.unwrap());
    s.finish(
        "Streaming tool call (tool_choice=required) with partial JSON arguments, then the streamed final answer.",
    )
    .await;
}

// ----- (e) two tool calls in one turn, if the model cooperates ----------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn e_multi_tool_calls() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "multi_tool_calls");
    let ctx = CallContext::new();
    let mut first = s.request(
        "Compare the weather in Oslo and in Lima. Call get_weather once per city, both calls in the same turn.",
        192,
    );
    first.tools = vec![weather_tool()];
    let reply = s.calls.complete(first.clone(), &ctx).await.unwrap();
    assert_envelope(&reply);
    let calls = assert_weather_calls(&reply);
    println!(
        "LIVE multi_tool_calls: the model issued {} call(s) in one turn",
        calls.len()
    );
    let mut next = with_tool_results(first, &reply, &calls);
    let mut answer = s.calls.complete(next.clone(), &ctx).await.unwrap();
    let mut rounds = 1;
    while answer.finish_reason == FinishReason::ToolCalls && rounds < 3 {
        let more = assert_weather_calls(&answer);
        next = with_tool_results(next, &answer, &more);
        answer = s.calls.complete(next.clone(), &ctx).await.unwrap();
        rounds += 1;
    }
    assert_text_answer(&answer);
    let notes = format!(
        "Two cities requested with tool_choice=auto; the model issued {} call(s) in its first turn and needed {rounds} follow-up request(s).",
        calls.len()
    );
    s.finish(&notes).await;
}

// ----- (f) multi-turn conversation with a system prompt -----------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn f_multi_turn_system() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "multi_turn_system");
    let ctx = CallContext::new();
    let mut request = s.request("My favourite colour is teal. Please remember it.", 64);
    request.system = Some("You are a terse assistant. Answer in one short sentence.".into());
    let first = s.calls.complete(request.clone(), &ctx).await.unwrap();
    assert_text_answer(&first);
    request
        .messages
        .push(Message::assistant_blocks(first.content.clone()));
    request
        .messages
        .push(Message::user("Which colour did I say was my favourite?"));
    let second = s.calls.complete(request, &ctx).await.unwrap();
    assert_text_answer(&second);
    assert!(
        second.usage.as_ref().unwrap().input_tokens > first.usage.as_ref().unwrap().input_tokens
    );
    s.finish("Two turns with a system message; the second request replays the first answer.")
        .await;
}

// ----- (g) max_tokens truncation ----------------------------------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn g_max_tokens() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "max_tokens");
    let response = s
        .calls
        .complete(
            s.request("Count from 1 to 40, separated by spaces.", 5),
            &CallContext::new(),
        )
        .await
        .unwrap();
    assert_envelope(&response);
    let out = response.usage.as_ref().unwrap().output_tokens;
    let notes = match response.finish_reason {
        FinishReason::Length => {
            assert_eq!(response.raw_finish_reason.as_deref(), Some("length"));
            assert!(out <= 5, "truncated at the limit");
            "max_completion_tokens=5 honoured: finish_reason length maps to FinishReason::Length."
                .to_owned()
        }
        FinishReason::Stop => {
            assert!(
                out > 5,
                "stop within the limit would be a different finding"
            );
            format!(
                "DEVIATION: max_completion_tokens=5 was ignored ({out} output tokens, finish_reason {:?}); the length mapping is not exercised by this recording.",
                response.raw_finish_reason.as_deref().unwrap_or("")
            )
        }
        other => panic!("unexpected finish reason {other:?}"),
    };
    println!("LIVE max_tokens: {notes}");
    s.finish(&notes).await;
}

// ----- (h) error paths the endpoint really produces ---------------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn h1_error_unknown_model() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "error_unknown_model");
    let mut request = s.request("hi", 16);
    request.model = ModelId::new(UNKNOWN_MODEL).unwrap();
    let complete = s
        .calls
        .complete(request.clone(), &CallContext::new())
        .await
        .unwrap_err();
    let stream = s
        .calls
        .stream(request, &CallContext::new())
        .await
        .result
        .unwrap_err();
    for e in [&complete, &stream] {
        println!(
            "LIVE error_unknown_model: kind={} status={:?} retryable={} request_id={}",
            e.kind().label(),
            e.status(),
            e.is_retryable(),
            e.request_id().is_some()
        );
        // OpenAI documents 404 model_not_found; a proxy may answer 400. Either way a
        // non-retryable client error.
        assert!(
            matches!(
                e.kind(),
                ProviderErrorKind::ModelNotFound | ProviderErrorKind::InvalidRequest
            ),
            "{e}"
        );
        assert!(!e.is_retryable());
        assert_eq!(e.provider(), Some("openai"));
    }
    assert_eq!(complete.kind().label(), stream.kind().label());
    s.finish("Unknown model, non-streaming and streaming.")
        .await;
}

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn h2_error_wrong_path() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open_with(
        &live,
        "error_wrong_path",
        "/craft-live-test-no-such-route",
        |b| b,
    );
    let e = s
        .calls
        .complete(s.request("hi", 16), &CallContext::new())
        .await
        .unwrap_err();
    println!(
        "LIVE error_wrong_path: kind={} status={:?} retryable={}",
        e.kind().label(),
        e.status(),
        e.is_retryable()
    );
    assert_eq!(e.status(), Some(404));
    assert!(!e.is_retryable());
    assert!(matches!(e.kind(), ProviderErrorKind::Configuration), "{e}");
    s.finish(
        "A base_url with a wrong path prefix: what the endpoint answers for an unknown route.",
    )
    .await;
}

/// A request the API documents as invalid (`temperature` outside 0..=2): recorded as
/// the endpoint answers it.
#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn h3_lenient_validation() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "lenient_validation");
    let mut request = s.request("Reply with one short greeting.", 32);
    request.params.temperature = Some(9.0);
    let result = s.calls.complete(request, &CallContext::new()).await;
    let notes = match &result {
        Ok(response) => {
            assert_text_answer(response);
            "DEVIATION: temperature=9 (outside OpenAI's documented 0..=2) was accepted with HTTP 200.".to_owned()
        }
        Err(e) => {
            println!(
                "LIVE lenient_validation: kind={} status={:?}",
                e.kind().label(),
                e.status()
            );
            assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest), "{e}");
            assert!(!e.is_retryable());
            format!(
                "temperature=9 rejected with HTTP {:?} ({}).",
                e.status(),
                e.kind().label()
            )
        }
    };
    println!("LIVE lenient_validation: {notes}");
    s.finish(&notes).await;
}

/// A request the upstream rejects: a tool result that answers no tool call.
#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn h4_error_malformed_request() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "error_malformed_request");
    let mut request = s.request("hi", 16);
    request
        .messages
        .push(Message::tool_results(vec![ContentBlock::tool_result(
            "call_craft_live_test_orphan",
            "18 C",
        )]));
    let e = s
        .calls
        .complete(request, &CallContext::new())
        .await
        .unwrap_err();
    println!(
        "LIVE error_malformed_request: kind={} status={:?} retryable={} request_id={}",
        e.kind().label(),
        e.status(),
        e.is_retryable(),
        e.request_id().is_some()
    );
    assert!(matches!(e.kind(), ProviderErrorKind::InvalidRequest), "{e}");
    assert_eq!(e.status(), Some(400));
    assert!(!e.is_retryable());
    s.finish("A tool result that answers no tool call: the upstream's 400, as LiteLLM wraps it.")
        .await;
}

// ----- (i) client-side cancellation mid-stream (not recorded) -----------------------

async fn open_long_stream(s: &Session, ctx: &CallContext) -> craft_provider::ChatStream {
    let request = s.request("Count from 1 to 300, one number per line.", 1024);
    let mut stream = s.calls.provider().stream(request, ctx).await.unwrap();
    loop {
        match stream.next().await {
            Some(Ok(StreamEvent::TextDelta { .. })) => return stream,
            Some(Ok(StreamEvent::Finish { .. })) | None => {
                panic!("the stream ended before it could be cancelled")
            }
            Some(Ok(_)) => {}
            Some(Err(e)) => panic!("stream failed: {e}"),
        }
    }
}

/// The recorded body stops before the model's answer did: no `finish_reason`, no
/// `[DONE]`.
fn assert_cut_short(s: &Session) {
    let cassette = s.recorder.cassette(CassetteMeta::live(
        "cancel_mid_stream",
        "openai",
        &s.live.model,
    ));
    let body = cassette.exchanges[0]
        .response
        .body()
        .expect("the response head arrived")
        .concat()
        .unwrap();
    let text = String::from_utf8_lossy(&body);
    assert!(
        text.contains("chat.completion.chunk"),
        "the stream had begun"
    );
    assert!(
        !text.contains("[DONE]") && !text.contains("\"finish_reason\":\""),
        "the body was read to its end although the call was cancelled"
    );
}

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn i_cancel_mid_stream() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;

    let s = Session::open(&live, "cancel_mid_stream");
    let mut stream = open_long_stream(&s, &CallContext::new()).await;
    assert_eq!(s.recorder.in_flight(), 1);
    let cancelled_at = std::time::Instant::now();
    stream.cancel();
    let item = stream.next().await.expect("cancellation is reported once");
    assert!(item.unwrap_err().is_cancelled());
    assert!(stream.next().await.is_none());
    drop(stream);
    assert!(cancelled_at.elapsed() < Duration::from_secs(2));
    assert_eq!(s.recorder.in_flight(), 0);
    assert_eq!(s.recorder.stream_end(0), Some(StreamEnd::Dropped));
    assert_cut_short(&s);

    let s = Session::open(&live, "cancel_mid_stream");
    let ctx = CallContext::new();
    let mut stream = open_long_stream(&s, &ctx).await;
    ctx.cancel.cancel();
    let mut saw_cancel = false;
    while let Some(item) = stream.next().await {
        if let Err(e) = item {
            assert!(e.is_cancelled(), "{e}");
            saw_cancel = true;
        }
    }
    assert!(saw_cancel);
    drop(stream);
    assert_eq!(s.recorder.in_flight(), 0);
    assert!(matches!(
        s.recorder.stream_end(0),
        Some(StreamEnd::Dropped | StreamEnd::Error(_))
    ));
    assert_cut_short(&s);
    println!("LIVE cancel_mid_stream: passed (stream handle and call-context cancellation)");
}

// ----- (j) timeouts -----------------------------------------------------------------

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn j_timeouts() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;

    let s = Session::open_with(&live, "timeout_response", "", |b| {
        b.timeouts(Timeouts {
            response: Duration::from_millis(1),
            ..Timeouts::default()
        })
    });
    let started = std::time::Instant::now();
    let e = s
        .calls
        .complete(
            s.request("Reply with one short greeting.", 32),
            &CallContext::new(),
        )
        .await
        .unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout), "{e}");
    assert!(e.is_retryable());
    assert!(started.elapsed() < Duration::from_secs(5));
    s.finish("Client response-head timeout of 1 ms: a transport failure, no HTTP response.")
        .await;

    let s = Session::open_with(&live, "timeout_idle", "", |b| {
        b.timeouts(Timeouts {
            stream_idle: Duration::from_millis(1),
            ..Timeouts::default()
        })
    });
    let run = s
        .calls
        .stream(
            s.request("Count from 1 to 150, one number per line.", 768),
            &CallContext::new(),
        )
        .await;
    let e = run.result.unwrap_err();
    assert!(matches!(e.kind(), ProviderErrorKind::Timeout), "{e}");
    assert!(e.is_retryable());
    assert!(
        !run.events
            .iter()
            .any(|e| matches!(e, StreamEvent::Finish { .. }))
    );
    s.finish("Client idle timeout of 1 ms: the response head arrived, the body failed mid-stream.")
        .await;
}

// ----- the same endpoint through the ProviderRouter ---------------------------------

#[derive(Debug, Default)]
struct Attempts {
    started: Mutex<Vec<AttemptStart>>,
    finished: Mutex<Vec<AttemptRecord>>,
}

impl InvocationObserver for Attempts {
    fn attempt_started(&self, start: &AttemptStart) {
        self.started.lock().unwrap().push(start.clone());
    }

    fn attempt_finished(&self, record: &AttemptRecord) {
        self.finished.lock().unwrap().push(record.clone());
    }
}

#[tokio::test]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn k_router() {
    let Some(live) = live() else { return };
    let _serial = SERIAL.lock().await;
    let s = Session::open(&live, "router");
    let registry = Arc::new(ProviderRegistry::new());
    registry.register(Arc::clone(s.calls.provider())).unwrap();
    let observer = Arc::new(Attempts::default());
    let router = ProviderRouter::builder(registry)
        .id(ProviderId::new("router").unwrap())
        .default_binding(ProviderBinding::new(ProviderId::new("openai").unwrap()))
        .retry_policy(
            RetryPolicy::new(3).with_backoff(Duration::from_millis(50), Duration::from_millis(200)),
        )
        .observer(observer.clone())
        .build()
        .unwrap();
    let ctx = CallContext::new().with_invocation_id("live-router-1");

    let complete = router
        .complete(s.request("Reply with one short greeting.", 64), &ctx)
        .await
        .unwrap();
    assert_text_answer(&complete);
    let streamed = router
        .stream(s.request("Reply with one short greeting.", 64), &ctx)
        .await
        .unwrap()
        .collect_response()
        .await
        .unwrap();
    assert_text_answer(&streamed);
    for r in [&complete, &streamed] {
        assert_eq!(r.provider_metadata["routed_provider"], "openai");
        assert_eq!(r.provider_metadata["routed_attempt"], 1);
    }
    let mut bad = s.request("hi", 16);
    bad.model = ModelId::new(UNKNOWN_MODEL).unwrap();
    let e = router.complete(bad, &ctx).await.unwrap_err();
    assert!(!e.is_retryable());

    let started = observer.started.lock().unwrap().clone();
    let finished = observer.finished.lock().unwrap().clone();
    assert_eq!(
        started.len(),
        3,
        "one attempt per call, no retries: {started:?}"
    );
    assert_eq!(finished.len(), 3);
    assert_eq!(s.recorder.exchange_count(), 3);
    for (i, record) in finished.iter().enumerate() {
        assert_eq!(record.start.attempt, 1);
        assert_eq!(record.start.provider.as_str(), "openai");
        match (i, &record.outcome) {
            (
                0 | 1,
                AttemptOutcome::Succeeded {
                    finish_reason,
                    usage,
                },
            ) => {
                assert_eq!(*finish_reason, FinishReason::Stop);
                assert!(usage.as_ref().is_some_and(|u| u.output_tokens > 0));
            }
            (2, AttemptOutcome::Failed { error }) => assert!(!error.is_retryable()),
            other => panic!("unexpected attempt outcome {other:?}"),
        }
    }
    println!("LIVE router: passed, 3 calls, 3 attempts, no retries (not recorded)");
}
