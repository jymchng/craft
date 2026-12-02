//! Offline replay of the committed OpenAI-compatible live recordings
//! (`fixtures/recorded/openai/`).
//!
//! Default suite: loopback only, no environment, deterministic. Every committed cassette
//! is replayed through the production `OpenAiCompatibleProvider` at each layer and must
//! reproduce its golden:
//!
//! * `MockedTransport`, at the recorded chunk boundaries and re-cut at 1, 7 and 64 bytes;
//! * `MockedProviderServer` + `ReqwestTransport` over a real loopback socket;
//! * `MockedProvider`, from the normalised results.
//!
//! The endpoint was a LiteLLM proxy in front of an Anthropic-format upstream, so the
//! wire format pinned here is LiteLLM's translation of OpenAI's. Recorded by
//! `tests/live_openai.rs`; see `docs/development/live-testing.md`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_domain::names::ProviderId;
use craft_observability::{Redactor, RetryPolicy};
use craft_provider::{
    AttemptOutcome, AttemptRecord, CallContext, ChatResponse, FinishReason, HttpTransport,
    InvocationObserver, OpenAiCompatibleProvider, Provider, ProviderBinding, ProviderRegistry,
    ProviderRouter, ReqwestTransport, UsageSource,
};
use craft_provider_testing::recording::sanitize::{leaks, request_headers};
use craft_provider_testing::recording::shape::{
    SseFrame, key_paths, run_length, sse_frames, without_counts,
};
use craft_provider_testing::recording::{
    CASSETTE_FORMAT_VERSION, CallKind, Cassette, Golden, GoldenOutcome, Origin, REPLAY_API_KEY,
    RecordedBody, RecordedRequestBody, RecordedResponse, ReplayOptions, ReplayTiming,
    RequestMatching, StreamEnd, TransportErrorKind,
};
use craft_provider_testing::server::emulation::{self, Reply, StreamOptions};
use serde_json::Value;

/// Every scenario under `fixtures/recorded/openai/`, sorted.
const SCENARIOS: [&str; 13] = [
    "error_malformed_request",
    "error_unknown_model",
    "error_wrong_path",
    "lenient_validation",
    "max_tokens",
    "multi_tool_calls",
    "multi_turn_system",
    "text_complete",
    "text_stream",
    "timeout_idle",
    "timeout_response",
    "tool_call_roundtrip",
    "tool_call_stream",
];

/// Client-side transport failures: replayed through `MockedTransport` only.
const TRANSPORT_ONLY: [&str; 2] = ["timeout_idle", "timeout_response"];

/// Structural differences between the built-in OpenAI emulation of
/// `MockedProviderServer` and the recorded LiteLLM payloads. Explained in
/// `docs/development/live-testing.md` ("OpenAI-compatible endpoint"); the test fails
/// when this set changes in either direction.
const KNOWN_DIVERGENCES: &[&str] = &[
    // LiteLLM-specific: per-message extension object (citations, thinking blocks).
    "completion: live has /choices/[]/message/provider_specific_fields, the emulation does not",
    // LiteLLM numbers buffered tool calls like streamed ones.
    "completion: live has /choices/[]/message/tool_calls/[]/index, the emulation does not",
    // OpenAI's own fields the proxy does not produce.
    "completion: the emulation has /choices/[]/logprobs, live does not",
    "completion: the emulation has /choices/[]/message/refusal, live does not",
    "completion: the emulation has /service_tier, live does not",
    "completion: the emulation has /system_fingerprint, live does not",
    "stream content_delta: the emulation has /choices/[]/delta/refusal, live does not",
    "stream content_delta: the emulation has /system_fingerprint, live does not",
    // The emulation sends `finish_reason: null` on every delta; LiteLLM omits the key.
    "stream content_delta: the emulation has /choices/[]/finish_reason, live does not",
    "stream tool_call_delta: the emulation has /choices/[]/finish_reason, live does not",
    // LiteLLM's first tool-call chunk carries role, empty content and the call together;
    // OpenAI (and the emulation) send a role-only chunk first.
    "stream order (tool_calls): live [\"tool_call_delta\", \"finish\", \"usage\", \"[DONE]\"], emulation [\"content_delta\", \"tool_call_delta\", \"finish\", \"usage\", \"[DONE]\"]",
    "stream tool_call_delta: live has /choices/[]/delta/content, the emulation does not",
    "stream tool_call_delta: live has /choices/[]/delta/role, the emulation does not",
    // Usage: LiteLLM adds Anthropic-style cache counters and text-token details; OpenAI
    // reports audio tokens.
    "usage: live has /cache_creation_input_tokens, the emulation does not",
    "usage: live has /cache_read_input_tokens, the emulation does not",
    "usage: live has /completion_tokens_details/text_tokens, the emulation does not",
    "usage: live has /prompt_tokens_details/cache_creation_tokens, the emulation does not",
    "usage: live has /prompt_tokens_details/cache_write_tokens, the emulation does not",
    "usage: live has /prompt_tokens_details/text_tokens, the emulation does not",
    "usage: the emulation has /completion_tokens_details/audio_tokens, live does not",
    "usage: the emulation has /prompt_tokens_details/audio_tokens, live does not",
];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("fixtures/recorded/openai")
}

struct Fixture {
    name: String,
    cassette: Cassette,
    golden: Golden,
    cassette_text: String,
    golden_text: String,
}

impl Fixture {
    fn load(name: &str) -> Self {
        let dir = fixture_dir();
        let cassette_text =
            std::fs::read_to_string(dir.join(format!("{name}.cassette.json"))).unwrap();
        let golden_text =
            std::fs::read_to_string(dir.join(format!("{name}.expected.json"))).unwrap();
        Self {
            name: name.to_owned(),
            cassette: Cassette::from_json(&cassette_text).unwrap(),
            golden: Golden::from_json(&golden_text).unwrap(),
            cassette_text,
            golden_text,
        }
    }

    fn replays_over_http(&self) -> bool {
        !TRANSPORT_ONLY.contains(&self.name.as_str())
    }
}

fn load_all() -> Vec<Fixture> {
    let mut on_disk: Vec<String> = std::fs::read_dir(fixture_dir())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    on_disk.sort();
    let mut expected: Vec<String> = SCENARIOS
        .iter()
        .flat_map(|s| [format!("{s}.cassette.json"), format!("{s}.expected.json")])
        .collect();
    expected.sort();
    assert_eq!(
        on_disk, expected,
        "fixtures/recorded/openai does not hold exactly the expected scenarios"
    );
    SCENARIOS.iter().map(|s| Fixture::load(s)).collect()
}

fn adapter(base_url: String, transport: Arc<dyn HttpTransport>) -> Arc<OpenAiCompatibleProvider> {
    Arc::new(
        OpenAiCompatibleProvider::builder()
            .api_key(REPLAY_API_KEY)
            .base_url(base_url)
            .transport(transport)
            .build()
            .unwrap(),
    )
}

async fn within<T>(fut: impl std::future::Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(60), fut)
        .await
        .expect("operation did not finish within 60 s")
}

fn response(golden: &Golden, step: usize) -> &ChatResponse {
    golden.steps[step]
        .outcome
        .response()
        .unwrap_or_else(|| panic!("{} step {step} is not a response", golden.scenario))
}

async fn replay_through_transport(f: &Fixture, opts: &ReplayOptions) {
    let transport = f.cassette.mocked_transport(opts).unwrap();
    let provider = adapter(
        f.cassette.placeholder_base_url(),
        Arc::new(transport.clone()),
    );
    let replayed = within(f.golden.replay(provider)).await;
    assert_eq!(replayed, f.golden, "{} with {opts:?}", f.name);
    transport.assert_request_count(f.cassette.len());
    transport.assert_all_expectations_matched();
    transport.assert_no_mock_errors();
    transport.assert_no_unmatched_requests();
    assert_eq!(
        transport.open_streams(),
        0,
        "{}: a body is still open",
        f.name
    );
}

// ----- the fixture set ---------------------------------------------------------------

#[test]
fn the_fixture_set_is_complete_and_well_formed() {
    let fixtures = load_all();
    for f in &fixtures {
        let c = &f.cassette;
        assert_eq!(c.format_version, CASSETTE_FORMAT_VERSION, "{}", f.name);
        assert_eq!(c.meta.scenario, f.name);
        assert_eq!(f.golden.scenario, f.name);
        assert_eq!(c.meta.provider, "openai");
        assert_eq!(c.meta.origin, Origin::Live, "{}", f.name);
        assert_eq!(c.meta.endpoint_kind, "local-proxy");
        assert!(
            c.meta.notes.contains("LiteLLM"),
            "{}: notes name the proxy",
            f.name
        );
        assert!(!c.is_empty());
        assert_eq!(c.len(), f.golden.steps.len(), "{}", f.name);
        assert_eq!(c.to_json().unwrap(), f.cassette_text, "{}", f.name);
        assert_eq!(f.golden.to_json().unwrap(), f.golden_text, "{}", f.name);
        assert!(
            f.cassette_text.len() < 48 * 1024,
            "{}: cassette is {} bytes",
            f.name,
            f.cassette_text.len()
        );
        for (ex, step) in c.exchanges.iter().zip(&f.golden.steps) {
            assert_eq!(ex.request.method, "POST");
            assert!(ex.request.path.ends_with("/chat/completions"));
            assert_eq!(ex.request.wants_stream(), step.call == CallKind::Stream);
            assert!(!ex.meta.body_truncated);
        }
    }
    let with_failures: Vec<&str> = fixtures
        .iter()
        .filter(|f| f.cassette.has_transport_errors())
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(with_failures, TRANSPORT_ONLY);
}

#[test]
fn committed_recordings_are_sanitised() {
    let redactor = Redactor::new().unwrap();
    let dummy_key = "unused";
    for f in load_all() {
        assert_eq!(
            leaks(&f.cassette, &redactor, &[dummy_key]),
            Vec::<String>::new(),
            "{}",
            f.name
        );
        for text in [&f.cassette_text, &f.golden_text] {
            assert!(!text.contains(dummy_key), "{}: the API key leaked", f.name);
            // The proxy's own address and its upstream's (LiteLLM names it in a header).
            for address in ["127.0.0.1", "localhost", ":4000", "18765"] {
                assert!(!text.contains(address), "{}: {address} leaked", f.name);
            }
            assert!(!text.to_ascii_lowercase().contains("bearer "), "{}", f.name);
        }
        for ex in &f.cassette.exchanges {
            assert_eq!(
                ex.request.headers["authorization"], "[REDACTED]",
                "{}",
                f.name
            );
            assert!(!ex.request.headers.contains_key("x-api-key"));
            if let RecordedResponse::Http { headers, .. } = &ex.response {
                assert!(
                    headers.keys().all(|k| !k.starts_with("x-litellm")),
                    "{}: proxy headers are dropped",
                    f.name
                );
                for (name, value) in headers {
                    if name == "request-id" {
                        assert!(value.starts_with("req_recorded_"), "{}", f.name);
                    }
                }
            }
        }
    }
}

// ----- replay: every cassette x every layer ------------------------------------------

#[tokio::test]
async fn transport_replay_reproduces_the_live_results() {
    for f in load_all() {
        replay_through_transport(&f, &ReplayOptions::new()).await;
    }
}

#[tokio::test]
async fn rechunked_replay_reproduces_the_live_results() {
    for f in load_all() {
        for size in [1, 7, 64] {
            replay_through_transport(&f, &ReplayOptions::new().rechunk(size)).await;
        }
    }
}

#[tokio::test(start_paused = true)]
async fn replay_with_recorded_timing_reproduces_the_live_results() {
    for f in load_all() {
        replay_through_transport(&f, &ReplayOptions::new().timing(ReplayTiming::Recorded)).await;
    }
}

#[tokio::test]
async fn server_replay_reproduces_the_live_results_over_real_http() {
    for f in load_all().into_iter().filter(Fixture::replays_over_http) {
        for opts in [ReplayOptions::new(), ReplayOptions::new().rechunk(7)] {
            let server = f.cassette.mocked_server(&opts).await.unwrap();
            let provider = adapter(
                f.cassette.server_base_url(&server),
                Arc::new(ReqwestTransport::new().unwrap()),
            );
            let replayed = within(f.golden.replay(provider)).await;
            assert_eq!(replayed, f.golden, "{} with {opts:?}", f.name);
            server.assert_request_count(f.cassette.len());
            server.assert_all_expectations_matched();
            server.assert_no_mock_errors();
            server.assert_no_unmatched_requests();
            // One connection for the whole conversation: every body, streamed or not,
            // was read to its end.
            assert_eq!(server.accepted_connections(), 1, "{} with {opts:?}", f.name);
            let report = within(server.shutdown()).await;
            assert_eq!(report.connection_panics, 0, "{}", f.name);
        }
    }
}

#[tokio::test]
async fn mocked_provider_replays_the_normalised_results() {
    for f in load_all() {
        let mock = f.cassette.to_mocked_provider().await.unwrap();
        assert_eq!(mock.provider_id().as_str(), "openai");
        let ctx = CallContext::new();
        for (i, step) in f.golden.steps.iter().enumerate() {
            let result = match step.call {
                CallKind::Complete => mock.complete(step.request.clone(), &ctx).await,
                CallKind::Stream => match mock.stream(step.request.clone(), &ctx).await {
                    Ok(stream) => stream.collect_response().await,
                    Err(e) => Err(e),
                },
            };
            assert_eq!(
                GoldenOutcome::of(&result),
                step.outcome,
                "{} step {i}",
                f.name
            );
        }
        mock.assert_invocation_count(f.golden.steps.len());
        mock.assert_all_scenarios_consumed();
    }
}

#[tokio::test]
async fn the_adapter_still_sends_the_recorded_wire_requests() {
    for f in load_all() {
        let opts = ReplayOptions::new().matching(RequestMatching::MethodAndPath);
        let transport = f.cassette.mocked_transport(&opts).unwrap();
        let provider = adapter(
            f.cassette.placeholder_base_url(),
            Arc::new(transport.clone()),
        );
        let _ = within(f.golden.replay(provider)).await;
        let sent = transport.received_requests();
        assert_eq!(sent.len(), f.cassette.len(), "{}", f.name);
        for (i, (sent, recorded)) in sent.iter().zip(&f.cassette.exchanges).enumerate() {
            let recorded = &recorded.request;
            assert_eq!(sent.method(), recorded.method, "{} #{i}", f.name);
            assert_eq!(sent.path(), recorded.path, "{} #{i}", f.name);
            assert_eq!(sent.query(), recorded.query, "{} #{i}", f.name);
            let mut sent_headers = request_headers(sent.headers_raw());
            if !recorded.headers.contains_key("content-type") {
                assert_eq!(
                    sent_headers.remove("content-type").as_deref(),
                    Some("application/json"),
                    "{} #{i}",
                    f.name
                );
            }
            assert_eq!(
                sent_headers, recorded.headers,
                "{} #{i}: headers drifted",
                f.name
            );
            let RecordedRequestBody::Json { json } = &recorded.body else {
                panic!("{} #{i}: recorded body is not JSON", f.name)
            };
            assert_eq!(
                &sent.json_body().unwrap(),
                json,
                "{} #{i}: the request body drifted from the recording",
                f.name
            );
        }
    }
}

#[tokio::test]
async fn a_different_conversation_is_not_answered_from_a_cassette() {
    let f = Fixture::load("text_complete");
    let transport = f.cassette.clone().into_mocked_transport().unwrap();
    let provider = adapter(
        f.cassette.placeholder_base_url(),
        Arc::new(transport.clone()),
    );
    let mut request = f.golden.steps[0].request.clone();
    request.messages = vec![craft_provider::Message::user("a prompt nobody recorded")];
    let err = provider
        .complete(request, &CallContext::new())
        .await
        .unwrap_err();
    assert!(err.detail().contains("mock error"), "{err}");
    assert_eq!(transport.mock_errors().len(), 1);
}

// ----- what the recordings contain ---------------------------------------------------

/// Every successful response is fully normalised: ids, request id, reported usage
/// including LiteLLM's cache counters, a mapped finish reason.
#[test]
fn every_recorded_response_is_fully_normalised() {
    let mut responses = 0;
    for f in load_all() {
        for (i, step) in f.golden.steps.iter().enumerate() {
            let Some(r) = step.outcome.response() else {
                continue;
            };
            responses += 1;
            let what = format!("{} step {i}", f.name);
            assert!(
                r.id.as_deref()
                    .is_some_and(|id| id.starts_with("chatcmpl-")),
                "{what}"
            );
            assert_eq!(r.model, f.cassette.meta.model, "{what}");
            assert!(r.request_id.is_some(), "{what}: request-id header");
            let u = r.usage.as_ref().unwrap();
            assert_eq!(u.source, UsageSource::Reported, "{what}");
            assert!(u.input_tokens > 0 && u.output_tokens > 0, "{what}");
            assert_eq!(u.total_tokens, u.input_tokens + u.output_tokens, "{what}");
            // LiteLLM reports both cache counters (as 0 against this upstream).
            assert_eq!(
                (u.cache_read_tokens, u.cache_write_tokens),
                (Some(0), Some(0)),
                "{what}"
            );
            assert_eq!(u.reasoning_tokens, Some(0), "{what}");
            assert!(
                matches!(
                    r.finish_reason,
                    FinishReason::Stop | FinishReason::ToolCalls
                ),
                "{what}"
            );
            assert!(r.raw_finish_reason.is_some(), "{what}");
            // LiteLLM's `provider_specific_fields` do not leak into the response.
            assert!(
                !serde_json::to_string(r)
                    .unwrap()
                    .contains("provider_specific_fields"),
                "{what}"
            );
            for (id, name, args) in r.tool_calls() {
                assert!(id.starts_with("call_"), "{what}: {id}");
                assert_eq!(name, "get_weather");
                assert!(
                    args["city"].as_str().is_some_and(|c| !c.is_empty()),
                    "{what}"
                );
            }
        }
    }
    assert!(responses >= 12, "{responses}");
}

/// A successful stream was read to its end: the body ended cleanly after `[DONE]`
/// (with the old adapter it was dropped at `[DONE]`), and the usage chunk came between
/// the finish chunk and `[DONE]`.
#[test]
fn recorded_streams_end_cleanly_after_done() {
    for f in load_all() {
        for (ex, step) in f.cassette.exchanges.iter().zip(&f.golden.steps) {
            if step.call != CallKind::Stream || step.outcome.response().is_none() {
                continue;
            }
            let body = ex.response.body().unwrap();
            assert_eq!(body.end(), StreamEnd::Clean, "{}", f.name);
            let frames = sse_frames(&body.concat().unwrap());
            let kinds: Vec<String> = frames.iter().map(frame_kind).collect();
            let order = without_counts(&run_length(kinds));
            assert_eq!(
                order[order.len() - 3..],
                ["finish".to_owned(), "usage".to_owned(), "[DONE]".to_owned()],
                "{}: {order:?}",
                f.name
            );
        }
    }
}

#[test]
fn recorded_errors_map_to_non_retryable_client_errors() {
    for (name, kind, status) in [
        ("error_unknown_model", "invalid_request", 400),
        ("error_malformed_request", "invalid_request", 400),
        ("error_wrong_path", "configuration", 404),
    ] {
        let f = Fixture::load(name);
        for (i, step) in f.golden.steps.iter().enumerate() {
            assert_eq!(
                step.outcome,
                GoldenOutcome::Error {
                    kind: kind.into(),
                    status: Some(status),
                    retryable: false
                },
                "{name} step {i}"
            );
        }
        for ex in &f.cassette.exchanges {
            assert_eq!(ex.response.status(), Some(status), "{name}");
        }
    }
    // LiteLLM answers an unknown model with 400 invalid_request_error (OpenAI: 404
    // model_not_found), so a router fallback on `model_not_found` does not fire.
    let f = Fixture::load("error_unknown_model");
    let RecordedBody::Json { json } = f.cassette.exchanges[0].response.body().unwrap() else {
        panic!("JSON error body expected")
    };
    assert_eq!(json["error"]["type"], "invalid_request_error");
    assert_eq!(json["error"]["code"], "400");
    // An unknown route is FastAPI's `{"detail": "Not Found"}`.
    let f = Fixture::load("error_wrong_path");
    let RecordedBody::Json { json } = f.cassette.exchanges[0].response.body().unwrap() else {
        panic!("JSON error body expected")
    };
    assert_eq!(json["detail"], "Not Found");
}

#[test]
fn recorded_timeouts_are_transport_failures() {
    let f = Fixture::load("timeout_response");
    assert_eq!(
        f.cassette.exchanges[0].response,
        RecordedResponse::TransportError {
            error: TransportErrorKind::TimeoutResponse
        }
    );
    let f2 = Fixture::load("timeout_idle");
    assert_eq!(
        f2.cassette.exchanges[0].response.body().unwrap().end(),
        StreamEnd::Error(TransportErrorKind::TimeoutIdle)
    );
    for golden in [&f.golden, &f2.golden] {
        assert_eq!(
            golden.steps[0].outcome,
            GoldenOutcome::Error {
                kind: "timeout".into(),
                status: None,
                retryable: true
            }
        );
    }
}

#[test]
fn deviations_of_the_endpoint_are_pinned() {
    // max_completion_tokens is not enforced (the upstream ignores it).
    let r = response(&Fixture::load("max_tokens").golden, 0).clone();
    assert_eq!(r.finish_reason, FinishReason::Stop);
    assert!(r.usage.unwrap().output_tokens > 5);
    // temperature=9 is accepted.
    let r = response(&Fixture::load("lenient_validation").golden, 0).clone();
    assert!(!r.text().is_empty());
}

// ----- the built-in emulation against live payloads ----------------------------------

fn frame_kind(f: &SseFrame) -> String {
    let Some(v) = f.json() else {
        return f.data.clone();
    };
    let choices = v["choices"].as_array().cloned().unwrap_or_default();
    if choices.is_empty() && v.get("usage").is_some_and(|u| !u.is_null()) {
        return "usage".into();
    }
    if choices.iter().any(|c| !c["finish_reason"].is_null()) {
        return "finish".into();
    }
    if choices.iter().any(|c| {
        c["delta"]["tool_calls"]
            .as_array()
            .is_some_and(|t| !t.is_empty())
    }) {
        return "tool_call_delta".into();
    }
    "content_delta".into()
}

/// Key paths per comparison section. Usage objects are compared on their own
/// (section `usage`, same in buffered and streamed answers); everything else by
/// `section`.
fn add_paths(sections: &mut BTreeMap<String, BTreeSet<String>>, section: &str, v: &Value) {
    for path in key_paths(v) {
        match path.strip_prefix("/usage") {
            Some(rest) if !rest.is_empty() => {
                sections
                    .entry("usage".into())
                    .or_default()
                    .insert(rest.to_owned());
            }
            _ => {
                sections.entry(section.to_owned()).or_default().insert(path);
            }
        }
    }
}

/// `live` minus `other`, without paths whose parent already differs.
fn only_in(live: &BTreeSet<String>, other: &BTreeSet<String>) -> Vec<String> {
    let diff: Vec<&String> = live.difference(other).collect();
    diff.iter()
        .filter(|p| {
            !diff
                .iter()
                .any(|q| q != *p && p.starts_with(&format!("{q}/")))
        })
        .map(|p| (*p).clone())
        .collect()
}

fn compare(
    live: &BTreeMap<String, BTreeSet<String>>,
    emulated: &BTreeMap<String, BTreeSet<String>>,
    findings: &mut BTreeSet<String>,
) {
    let empty = BTreeSet::new();
    let sections: BTreeSet<&String> = live.keys().chain(emulated.keys()).collect();
    for section in sections {
        let (l, e) = (
            live.get(section).unwrap_or(&empty),
            emulated.get(section).unwrap_or(&empty),
        );
        if l.is_empty() || e.is_empty() {
            let side = if l.is_empty() {
                "the emulation"
            } else {
                "live"
            };
            findings.insert(format!("{section}: only {side} sends such chunks"));
            continue;
        }
        for p in only_in(l, e) {
            findings.insert(format!("{section}: live has {p}, the emulation does not"));
        }
        for p in only_in(e, l) {
            findings.insert(format!("{section}: the emulation has {p}, live does not"));
        }
    }
}

/// `MockedProviderServer`'s OpenAI emulation renders the recorded answers; the two must
/// be structurally equivalent (JSON key paths, chunk kinds in order) up to
/// `KNOWN_DIVERGENCES`.
#[test]
fn the_openai_emulation_is_structurally_equivalent_to_live_payloads() {
    let mut findings = BTreeSet::new();
    let (mut live_paths, mut emulated_paths) = (BTreeMap::new(), BTreeMap::new());
    for name in ["text_complete", "tool_call_roundtrip"] {
        let f = Fixture::load(name);
        let RecordedBody::Json { json: live } = f.cassette.exchanges[0].response.body().unwrap()
        else {
            panic!("{name}: JSON body expected")
        };
        let reply = Reply::from_chat_response(response(&f.golden, 0));
        let emulated = emulation::openai::chat_completion_body(&reply, &f.cassette.meta.model);
        assert_eq!(emulated["object"], live["object"], "{name}");
        assert_eq!(
            emulated["choices"][0]["finish_reason"], live["choices"][0]["finish_reason"],
            "{name}"
        );
        add_paths(&mut live_paths, "completion", live);
        add_paths(&mut emulated_paths, "completion", &emulated);
    }
    for (name, what) in [("text_stream", "text"), ("tool_call_stream", "tool_calls")] {
        let f = Fixture::load(name);
        let body = f.cassette.exchanges[0]
            .response
            .body()
            .unwrap()
            .concat()
            .unwrap();
        let live = sse_frames(&body);
        let reply = Reply::from_chat_response(response(&f.golden, 0));
        let rendered: String = emulation::openai::chat_stream_events(
            &reply,
            &f.cassette.meta.model,
            &StreamOptions::new(),
        )
        .iter()
        .map(craft_provider_testing::common::SseEvent::render)
        .collect();
        let emulated = sse_frames(rendered.as_bytes());
        let order =
            |frames: &[SseFrame]| without_counts(&run_length(frames.iter().map(frame_kind)));
        let (live_order, emulated_order) = (order(&live), order(&emulated));
        if live_order != emulated_order {
            findings.insert(format!(
                "stream order ({what}): live {live_order:?}, emulation {emulated_order:?}"
            ));
        }
        for (frames, paths) in [(&live, &mut live_paths), (&emulated, &mut emulated_paths)] {
            for frame in frames.iter() {
                if let Some(v) = frame.json() {
                    add_paths(paths, &format!("stream {}", frame_kind(frame)), &v);
                }
            }
        }
    }
    compare(&live_paths, &emulated_paths, &mut findings);
    let known: BTreeSet<String> = KNOWN_DIVERGENCES.iter().map(|s| (*s).to_owned()).collect();
    for f in findings.difference(&known) {
        println!("    \"{f}\",");
    }
    assert_eq!(
        findings, known,
        "the emulation's divergence from live payloads changed; update KNOWN_DIVERGENCES and docs/development/live-testing.md"
    );
}

// ----- the router over recorded traffic ----------------------------------------------

#[derive(Debug, Default)]
struct Attempts(Mutex<Vec<AttemptRecord>>);

impl InvocationObserver for Attempts {
    fn attempt_finished(&self, record: &AttemptRecord) {
        self.0.lock().unwrap().push(record.clone());
    }
}

#[tokio::test]
async fn recordings_replay_through_the_provider_router() {
    for name in [
        "text_complete",
        "text_stream",
        "tool_call_stream",
        "error_unknown_model",
    ] {
        let f = Fixture::load(name);
        let transport = f.cassette.clone().into_mocked_transport().unwrap();
        let registry = Arc::new(ProviderRegistry::new());
        registry
            .register(adapter(
                f.cassette.placeholder_base_url(),
                Arc::new(transport.clone()),
            ))
            .unwrap();
        let observer = Arc::new(Attempts::default());
        let router = ProviderRouter::builder(registry)
            .id(ProviderId::new("router").unwrap())
            .default_binding(ProviderBinding::new(ProviderId::new("openai").unwrap()))
            .retry_policy(
                RetryPolicy::new(3)
                    .with_backoff(Duration::from_millis(1), Duration::from_millis(2)),
            )
            .observer(observer.clone())
            .build()
            .unwrap();
        let replayed = within(f.golden.replay(Arc::new(router))).await;
        for (i, (got, want)) in replayed.steps.iter().zip(&f.golden.steps).enumerate() {
            let mut got_outcome = got.outcome.clone();
            let mut want_events = want.events.clone();
            if let GoldenOutcome::Response { response } = &mut got_outcome {
                assert_eq!(
                    response.provider_metadata.remove("routed_provider"),
                    Some(Value::from("openai")),
                    "{name} step {i}"
                );
                assert_eq!(
                    response.provider_metadata.remove("routed_attempt"),
                    Some(Value::from(1)),
                    "{name} step {i}"
                );
                if got.call == CallKind::Stream {
                    let at = want_events.len() - 1;
                    want_events.insert(at, "provider_metadata".to_owned());
                }
            }
            assert_eq!(got_outcome, want.outcome, "{name} step {i}");
            assert_eq!(got.events, want_events, "{name} step {i}");
        }
        let attempts = observer.0.lock().unwrap().clone();
        assert_eq!(
            attempts.len(),
            f.golden.steps.len(),
            "{name}: one attempt per call"
        );
        for (attempt, step) in attempts.iter().zip(&f.golden.steps) {
            match (&attempt.outcome, &step.outcome) {
                (AttemptOutcome::Succeeded { usage, .. }, GoldenOutcome::Response { response }) => {
                    assert_eq!(usage, &response.usage, "{name}");
                }
                (AttemptOutcome::Failed { error }, GoldenOutcome::Error { kind, .. }) => {
                    assert_eq!(error.kind().label(), kind, "{name}");
                }
                other => panic!("{name}: attempt and golden disagree: {other:?}"),
            }
        }
        transport.assert_request_count(f.cassette.len());
    }
}
