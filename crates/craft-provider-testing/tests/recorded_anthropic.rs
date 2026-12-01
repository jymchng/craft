//! Offline replay of the committed live recordings (`fixtures/recorded/anthropic/`).
//!
//! Default suite: no network beyond loopback, no environment variables, fully
//! deterministic. For **every** committed cassette the production `AnthropicProvider`
//! is run against the recording through each replay layer and must produce exactly
//! what it produced live (the golden next to the cassette):
//!
//! * `MockedTransport`, at the recorded chunk boundaries;
//! * `MockedTransport`, re-cut at 1, 7 and 64 bytes (the SSE and JSON parsers must not
//!   care where the network split the bytes);
//! * `MockedProviderServer` + `ReqwestTransport` over a real loopback socket;
//! * `MockedProvider`, from the normalised results (no HTTP at all).
//!
//! The cassettes are recorded by `tests/live_anthropic.rs`; see
//! `docs/development/live-testing.md` for how to re-record.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod recorded_support;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use craft_domain::names::ProviderId;
use craft_observability::{Redactor, RetryPolicy};
use craft_provider::{
    AttemptOutcome, AttemptRecord, CallContext, ChatResponse, ContentBlock, FinishReason,
    InvocationObserver, Provider, ProviderBinding, ProviderRegistry, ProviderRouter, Role,
    StreamEvent, UsageSource,
};
use craft_provider_testing::common::{ResponseSpec, StreamStep};
use craft_provider_testing::recording::sanitize::{leaks, request_headers};
use craft_provider_testing::recording::shape::{
    SseFrame, key_paths, run_length, sse_frames, without_counts,
};
use craft_provider_testing::recording::{
    CASSETTE_FORMAT_VERSION, CallKind, Golden, GoldenOutcome, Origin, RecordedBody,
    RecordedRequestBody, RecordedResponse, ReplayOptions, ReplayTiming, RequestMatching, StreamEnd,
    TransportErrorKind,
};
use craft_provider_testing::server::emulation::{self, Reply, StreamOptions};
use craft_provider_testing::server::{ExchangeOutcome, MockedProviderServer};
use futures::StreamExt;
use recorded_support::{Fixture, SCENARIOS, TRANSPORT_ONLY, adapter, http_adapter, load_all};
use serde_json::Value;

/// Fails the test instead of hanging.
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
    assert_eq!(fixtures.len(), SCENARIOS.len());
    for f in &fixtures {
        let c = &f.cassette;
        assert_eq!(c.format_version, CASSETTE_FORMAT_VERSION, "{}", f.name);
        assert_eq!(c.meta.scenario, f.name);
        assert_eq!(f.golden.scenario, f.name);
        assert_eq!(c.meta.provider, "anthropic");
        assert_eq!(
            c.meta.origin,
            Origin::Live,
            "{}: only live recordings live here",
            f.name
        );
        assert_eq!(c.meta.endpoint_kind, "local-proxy");
        assert!(!c.meta.model.is_empty());
        assert!(
            c.meta.recorded_at.len() == 20 && c.meta.recorded_at.ends_with('Z'),
            "{}: recorded_at {:?} is not an RFC 3339 UTC second",
            f.name,
            c.meta.recorded_at
        );
        assert!(!c.is_empty(), "{}: no exchanges", f.name);
        assert_eq!(
            c.len(),
            f.golden.steps.len(),
            "{}: one exchange per provider call",
            f.name
        );
        // The files are in canonical form: re-recording gives reviewable diffs.
        assert_eq!(c.to_json().unwrap(), f.cassette_text, "{}", f.name);
        assert_eq!(f.golden.to_json().unwrap(), f.golden_text, "{}", f.name);
        // Small enough to review.
        assert!(
            f.cassette_text.len() < 48 * 1024,
            "{}: cassette is {} bytes",
            f.name,
            f.cassette_text.len()
        );
        for (ex, step) in c.exchanges.iter().zip(&f.golden.steps) {
            assert_eq!(ex.request.method, "POST");
            assert!(ex.request.path.ends_with("/messages"));
            assert_eq!(
                ex.request.wants_stream(),
                step.call == CallKind::Stream,
                "{}: the stream flag follows the entry point",
                f.name
            );
            assert!(!ex.meta.body_truncated);
        }
    }
    // The transport-only list is exactly the cassettes with client-side failures.
    let with_failures: Vec<&str> = fixtures
        .iter()
        .filter(|f| f.cassette.has_transport_errors())
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(with_failures, TRANSPORT_ONLY);
}

/// No credential, no endpoint address and nothing secret-shaped in any committed file.
#[test]
fn committed_recordings_are_sanitised() {
    let redactor = Redactor::new().unwrap();
    // The dummy key of the endpoint the cassettes were recorded against.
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
            for address in ["127.0.0.1", "localhost", "18765"] {
                assert!(!text.contains(address), "{}: {address} leaked", f.name);
            }
            assert!(
                !text.to_ascii_lowercase().contains("bearer "),
                "{}: an Authorization value leaked",
                f.name
            );
        }
        for ex in &f.cassette.exchanges {
            // The adapter authenticated; the value is gone, the fact is kept.
            assert_eq!(ex.request.headers["x-api-key"], "[REDACTED]", "{}", f.name);
            assert!(!ex.request.headers.contains_key("authorization"));
            if let RecordedResponse::Http { headers, .. } = &ex.response {
                for (name, value) in headers {
                    if name == "request-id" {
                        assert!(value.starts_with("req_recorded_"), "{}", f.name);
                    }
                }
            }
        }
        // The golden went through the same opaque-token scrub as the cassette.
        let mut golden_value = serde_json::to_value(&f.golden).unwrap();
        assert_eq!(
            craft_provider_testing::recording::sanitize::scrub_opaque_json(&mut golden_value),
            0,
            "{}: the golden holds an opaque token",
            f.name
        );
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

/// Recorded inter-chunk delays replayed under virtual time: the adapter's own timers
/// (idle timeout 60 s by default) must not fire on real-world pacing.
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
            let provider = http_adapter(&f.cassette, &server);
            let replayed = within(f.golden.replay(provider)).await;
            assert_eq!(replayed, f.golden, "{} with {opts:?}", f.name);
            server.assert_request_count(f.cassette.len());
            server.assert_all_expectations_matched();
            server.assert_no_mock_errors();
            server.assert_no_unmatched_requests();
            let report = within(server.shutdown()).await;
            assert_eq!(report.connection_panics, 0, "{}", f.name);
        }
    }
}

/// The third layer: a `MockedProvider` derived from the normalised results replays the
/// same conversation without any HTTP.
#[tokio::test]
async fn mocked_provider_replays_the_normalised_results() {
    for f in load_all() {
        let mock = f.cassette.to_mocked_provider().await.unwrap();
        assert_eq!(mock.provider_id().as_str(), "anthropic");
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

// ----- request shape: what craft sends is what was recorded ---------------------------

/// The adapter must still put on the wire exactly what it sent when the cassettes were
/// recorded: same path, same headers (credentials by name only), same JSON body. Any
/// accidental change to the adapter's serialisation fails here and has to be either
/// fixed or confirmed by re-recording.
#[tokio::test]
async fn the_adapter_still_sends_the_recorded_wire_requests() {
    for f in load_all() {
        // Loose matching on purpose: let a drifted request through so the comparison
        // below can say precisely what changed.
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
            // The cassette holds the headers the adapter handed to the transport. The
            // mock additionally shows the `content-type` every transport adds for a
            // JSON body (the `HttpTransport` contract); it is not the adapter's.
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

/// Strict replay refuses a conversation that differs from the recording instead of
/// answering it with recorded data.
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
    assert!(
        transport.verify_expectations().is_err(),
        "nothing was consumed"
    );
}

// ----- what the recordings contain ---------------------------------------------------

fn assert_reported_usage(r: &ChatResponse, what: &str) {
    let usage = r
        .usage
        .as_ref()
        .unwrap_or_else(|| panic!("{what}: no usage"));
    assert_eq!(usage.source, UsageSource::Reported, "{what}");
    assert!(usage.input_tokens > 0 && usage.output_tokens > 0, "{what}");
    assert_eq!(
        usage.total_tokens,
        usage.input_tokens + usage.output_tokens,
        "{what}"
    );
    // The endpoint reports both cache counters (as zero); the adapter keeps them.
    assert!(usage.cache_read_tokens.is_some(), "{what}");
}

/// Structural facts of every successful recorded response: the same properties the
/// live tests assert, now pinned to the recorded data.
#[test]
fn every_recorded_response_is_fully_normalised() {
    for f in load_all() {
        for (i, step) in f.golden.steps.iter().enumerate() {
            let what = format!("{} step {i}", f.name);
            let GoldenOutcome::Response { response: r } = &step.outcome else {
                continue;
            };
            assert!(
                r.id.as_deref().is_some_and(|id| id.starts_with("msg_")),
                "{what}"
            );
            assert_eq!(r.model, f.cassette.meta.model, "{what}");
            assert!(
                r.request_id.is_some(),
                "{what}: request id header not mapped"
            );
            assert_reported_usage(r, &what);
            match r.finish_reason {
                FinishReason::Stop => {
                    assert_eq!(r.raw_finish_reason.as_deref(), Some("end_turn"), "{what}");
                    assert!(!r.text().trim().is_empty(), "{what}: empty answer");
                    assert!(r.tool_calls().is_empty(), "{what}");
                }
                FinishReason::ToolCalls => {
                    assert_eq!(r.raw_finish_reason.as_deref(), Some("tool_use"), "{what}");
                    assert!(!r.tool_calls().is_empty(), "{what}");
                    for (id, name, args) in r.tool_calls() {
                        assert!(!id.is_empty(), "{what}");
                        assert_eq!(name, "get_weather", "{what}");
                        assert!(
                            args.get("city").and_then(Value::as_str).is_some(),
                            "{what}: arguments {args} do not match the tool schema"
                        );
                    }
                }
                other => panic!("{what}: unexpected finish reason {other:?}"),
            }
            if step.call == CallKind::Stream {
                assert_eq!(
                    step.events.first().map(String::as_str),
                    Some("start"),
                    "{what}"
                );
                assert_eq!(
                    step.events.last().map(String::as_str),
                    Some("finish"),
                    "{what}"
                );
                assert_eq!(
                    step.events
                        .iter()
                        .filter(|e| *e == "start" || *e == "finish")
                        .count(),
                    2,
                    "{what}: exactly one start and one finish: {:?}",
                    step.events
                );
                assert!(step.events.iter().any(|e| e.starts_with("usage")), "{what}");
            } else {
                assert!(step.events.is_empty(), "{what}");
            }
        }
    }
}

#[test]
fn tool_conversations_carry_the_call_id_back() {
    for name in [
        "tool_call_roundtrip",
        "tool_call_stream",
        "multi_tool_calls",
    ] {
        let f = Fixture::load(name);
        assert_eq!(
            response(&f.golden, 0).finish_reason,
            FinishReason::ToolCalls,
            "{name}"
        );
        let mut tool_turns = 0;
        for (i, step) in f.golden.steps.iter().enumerate() {
            let reply = response(&f.golden, i);
            if reply.finish_reason != FinishReason::ToolCalls {
                continue;
            }
            tool_turns += 1;
            let ids: Vec<&str> = reply.tool_calls().iter().map(|c| c.0).collect();
            // The next request ends with one result per call of this turn, by id.
            let follow_up = &f.golden.steps[i + 1].request;
            let last = follow_up.messages.last().unwrap();
            assert_eq!(last.role, Role::Tool, "{name} step {i}");
            let answered: Vec<&str> = last
                .content
                .iter()
                .filter_map(|b| match b {
                    ContentBlock::ToolResult { id, .. } => Some(id.as_str()),
                    _ => None,
                })
                .collect();
            assert_eq!(answered, ids, "{name} step {i}");
            // On the wire the results are `tool_result` blocks in the final user
            // message, naming the `tool_use_id`s the model issued.
            let RecordedRequestBody::Json { json } = &f.cassette.exchanges[i + 1].request.body
            else {
                panic!("{name}: JSON body expected")
            };
            let wire_last = json["messages"].as_array().unwrap().last().unwrap();
            assert_eq!(wire_last["role"], "user", "{name} step {i}");
            let wire_ids: Vec<&str> = wire_last["content"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|b| b["type"] == "tool_result")
                .filter_map(|b| b["tool_use_id"].as_str())
                .collect();
            assert_eq!(wire_ids, ids, "{name} step {i}");
            assert_eq!(
                step.request.tools.len(),
                1,
                "{name}: the tool stays declared"
            );
        }
        assert!(tool_turns >= 1, "{name}");
        // And the conversation ends in a text answer.
        let last = response(&f.golden, f.golden.steps.len() - 1);
        assert_eq!(last.finish_reason, FinishReason::Stop, "{name}");
    }
    // What the model did when asked for two cities at once: recorded, not forced. In
    // this recording it called the tool once per turn, twice in a row.
    let multi = Fixture::load("multi_tool_calls");
    let calls_per_turn: Vec<usize> = multi
        .golden
        .steps
        .iter()
        .filter_map(|s| s.outcome.response())
        .map(|r| r.tool_calls().len())
        .collect();
    assert_eq!(
        calls_per_turn.iter().sum::<usize>(),
        2,
        "{calls_per_turn:?}"
    );
    // A forced single tool yields exactly one call.
    assert_eq!(
        response(&Fixture::load("tool_call_roundtrip").golden, 0)
            .tool_calls()
            .len(),
        1
    );
}

#[test]
fn streamed_tool_arguments_arrived_as_partial_json() {
    let f = Fixture::load("tool_call_stream");
    let step = &f.golden.steps[0];
    let deltas = step
        .events
        .iter()
        .find(|e| e.starts_with("tool_call_delta"))
        .unwrap_or_else(|| panic!("no tool call delta in {:?}", step.events));
    let count: usize = deltas
        .rsplit_once(" x")
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(1);
    assert!(
        count > 2,
        "the arguments were streamed in fragments, not in one piece: {deltas}"
    );
    // On the wire: `input_json_delta` events whose fragments are not JSON one by one.
    let body = f.cassette.exchanges[0]
        .response
        .body()
        .unwrap()
        .concat()
        .unwrap();
    let frames = craft_provider_testing::recording::shape::sse_frames(&body);
    let fragments: Vec<String> = frames
        .iter()
        .filter_map(|fr| fr.json())
        .filter(|v| v["delta"]["type"] == "input_json_delta")
        .map(|v| v["delta"]["partial_json"].as_str().unwrap().to_owned())
        .collect();
    assert!(fragments.len() > 1);
    assert!(
        fragments
            .iter()
            .any(|p| serde_json::from_str::<Value>(p).is_err())
    );
    let whole: Value = serde_json::from_str(&fragments.concat()).unwrap();
    assert_eq!(&whole, response(&f.golden, 0).tool_calls()[0].2);
}

#[test]
fn the_multi_turn_conversation_keeps_its_system_prompt_and_history() {
    let f = Fixture::load("multi_turn_system");
    for ex in &f.cassette.exchanges {
        let RecordedRequestBody::Json { json } = &ex.request.body else {
            panic!("JSON body expected")
        };
        // The system prompt travels in the top-level `system` field, never as a message.
        assert!(json["system"].is_string() || json["system"].is_array());
        assert!(
            json["messages"]
                .as_array()
                .unwrap()
                .iter()
                .all(|m| m["role"] != "system")
        );
    }
    let RecordedRequestBody::Json { json } = &f.cassette.exchanges[1].request.body else {
        panic!("JSON body expected")
    };
    let roles: Vec<&str> = json["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "assistant", "user"]);
    let (first, second) = (response(&f.golden, 0), response(&f.golden, 1));
    assert!(
        second.usage.as_ref().unwrap().input_tokens > first.usage.as_ref().unwrap().input_tokens
    );
}

#[test]
fn recorded_errors_map_to_non_retryable_client_errors() {
    // Unknown model: the same error whether the call streams or not.
    let f = Fixture::load("error_unknown_model");
    assert_eq!(f.golden.steps.len(), 2);
    assert_eq!(f.golden.steps[0].call, CallKind::Complete);
    assert_eq!(f.golden.steps[1].call, CallKind::Stream);
    assert_eq!(
        f.golden.steps[0].outcome, f.golden.steps[1].outcome,
        "stream and complete disagree on the same failure"
    );
    for ex in &f.cassette.exchanges {
        // This endpoint answers 400 `invalid_request_error` where Anthropic documents
        // 404 `not_found_error`, so the adapter reports `invalid_request`, not
        // `model_not_found`: a lenient proxy's answer stays a client error and a router
        // fallback configured for `model_not_found` does not fire against it. See
        // docs/development/provider-compatibility.md.
        assert_eq!(ex.response.status(), Some(400));
        let RecordedBody::Json { json } = ex.response.body().unwrap() else {
            panic!("JSON error body expected")
        };
        assert_eq!(json["type"], "error");
        assert_eq!(json["error"]["type"], "invalid_request_error");
        assert!(
            ex.meta.error_message_truncated,
            "the model inventory was cut"
        );
        assert!(ex.response.header("request-id").is_some());
    }
    assert_eq!(
        f.golden.steps[0].outcome,
        GoldenOutcome::Error {
            kind: "invalid_request".into(),
            status: Some(400),
            retryable: false
        }
    );

    // Wrong path: the endpoint's 404 has an Anthropic-shaped envelope with a
    // non-Anthropic error type.
    let f = Fixture::load("error_wrong_path");
    let ex = &f.cassette.exchanges[0];
    assert_eq!(ex.response.status(), Some(404));
    let RecordedBody::Json { json } = ex.response.body().unwrap() else {
        panic!("JSON error body expected")
    };
    assert_eq!(json["error"]["type"], "not_found");
    let GoldenOutcome::Error {
        kind,
        status,
        retryable,
    } = &f.golden.steps[0].outcome
    else {
        panic!("an error expected")
    };
    assert_eq!((*status, *retryable), (Some(404), false));
    // A wrong `base_url` path is a configuration error whatever the 404 body holds:
    // only Anthropic's `not_found_error` naming the model means a missing model.
    assert_eq!(kind, "configuration");
}

/// The two recorded "not found" situations through the production adapter: kind,
/// status, no echo of the provider's message, and the request id (this endpoint's
/// unknown-route answer carries none).
#[tokio::test]
async fn recorded_not_found_answers_map_to_the_documented_kinds() {
    for (name, kind, status, has_request_id) in [
        ("error_unknown_model", "invalid_request", 400, true),
        ("error_wrong_path", "configuration", 404, false),
    ] {
        let f = Fixture::load(name);
        let transport = f.cassette.clone().into_mocked_transport().unwrap();
        let provider = adapter(
            f.cassette.placeholder_base_url(),
            Arc::new(transport.clone()),
        );
        for step in &f.golden.steps {
            let e = match step.call {
                CallKind::Complete => provider
                    .complete(step.request.clone(), &CallContext::new())
                    .await
                    .unwrap_err(),
                CallKind::Stream => provider
                    .stream(step.request.clone(), &CallContext::new())
                    .await
                    .unwrap_err(),
            };
            assert_eq!(e.kind().label(), kind, "{name}");
            assert_eq!(e.status(), Some(status), "{name}");
            assert!(!e.is_retryable(), "{name}");
            assert_eq!(e.request_id().is_some(), has_request_id, "{name}");
            if kind == "configuration" {
                let shown = e.to_string();
                assert!(shown.contains("base_url"), "{shown}");
                assert!(!shown.contains("No route"), "the body was echoed: {shown}");
            }
        }
        transport.assert_request_count(f.cassette.len());
    }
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
    let body = f2.cassette.exchanges[0].response.body().unwrap();
    assert_eq!(f2.cassette.exchanges[0].response.status(), Some(200));
    assert_eq!(
        body.end(),
        StreamEnd::Error(TransportErrorKind::TimeoutIdle)
    );
    for golden in [&f.golden, &f2.golden] {
        assert_eq!(
            golden.steps[0].outcome,
            GoldenOutcome::Error {
                kind: "timeout".into(),
                status: None,
                retryable: true
            },
            "{}",
            golden.scenario
        );
    }
    assert!(
        !f2.golden.steps[0].events.iter().any(|e| e == "finish"),
        "a timed-out stream has no finish event"
    );
}

/// Stream and complete are two views of one response model: the same fields are
/// populated whichever entry point produced the response.
#[test]
fn streamed_and_buffered_responses_have_the_same_shape() {
    let shape = |r: &ChatResponse| {
        let mut v = serde_json::to_value(r).unwrap();
        // Content varies by answer; compare the envelope.
        v.as_object_mut().unwrap().remove("content");
        key_paths(&v)
    };
    let text_complete = Fixture::load("text_complete");
    let text_stream = Fixture::load("text_stream");
    assert_eq!(
        shape(response(&text_complete.golden, 0)),
        shape(response(&text_stream.golden, 0))
    );
    let tool_complete = Fixture::load("tool_call_roundtrip");
    let tool_stream = Fixture::load("tool_call_stream");
    assert_eq!(
        shape(response(&tool_complete.golden, 0)),
        shape(response(&tool_stream.golden, 0))
    );
    let block_kinds = |r: &ChatResponse| -> Vec<&'static str> {
        r.content
            .iter()
            .filter_map(|b| match b {
                ContentBlock::Text { .. } => Some("text"),
                ContentBlock::ToolCall { .. } => Some("tool_call"),
                // Reasoning is at the model's discretion; not part of the comparison.
                _ => None,
            })
            .collect()
    };
    assert_eq!(
        block_kinds(response(&tool_complete.golden, 0)),
        block_kinds(response(&tool_stream.golden, 0))
    );
}

// ----- the built-in emulation against live payloads ----------------------------------

fn diff_paths(
    what: &str,
    live: &BTreeSet<String>,
    emulated: &BTreeSet<String>,
    findings: &mut BTreeSet<String>,
) {
    for p in live.difference(emulated) {
        findings.insert(format!("{what}: live has {p}, the emulation does not"));
    }
    for p in emulated.difference(live) {
        findings.insert(format!("{what}: the emulation has {p}, live does not"));
    }
}

fn frames_of(body: &[u8]) -> Vec<SseFrame> {
    sse_frames(body)
}

/// Key paths per event name, over all frames of that name.
fn paths_by_event(frames: &[SseFrame]) -> BTreeMap<String, BTreeSet<String>> {
    let mut out: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for f in frames {
        let paths = f.json().map(|v| key_paths(&v)).unwrap_or_default();
        out.entry(f.name()).or_default().extend(paths);
    }
    out
}

/// `MockedProviderServer`'s Anthropic emulation renders the same answers the live
/// endpoint gave; the two payloads must be **structurally** equivalent: same JSON key
/// paths, same SSE event names in the same order (repeat counts aside).
///
/// Every difference is listed in `KNOWN_DIVERGENCES` with its explanation in
/// `docs/development/live-testing.md`. The test fails when the set changes in either
/// direction, so a divergence can neither appear nor disappear unnoticed.
#[test]
fn the_anthropic_emulation_is_structurally_equivalent_to_live_payloads() {
    let mut findings = BTreeSet::new();

    for (name, what) in [
        ("text_complete", "message (text)"),
        ("tool_call_roundtrip", "message (tool_use)"),
    ] {
        let f = Fixture::load(name);
        let RecordedBody::Json { json: live } = f.cassette.exchanges[0].response.body().unwrap()
        else {
            panic!("{name}: JSON body expected")
        };
        let reply = Reply::from_chat_response(response(&f.golden, 0));
        let emulated = emulation::anthropic::message_body(&reply, &f.cassette.meta.model);
        assert_eq!(emulated["type"], live["type"], "{name}");
        assert_eq!(emulated["role"], live["role"], "{name}");
        assert_eq!(emulated["stop_reason"], live["stop_reason"], "{name}");
        diff_paths(what, &key_paths(live), &key_paths(&emulated), &mut findings);
    }

    for (name, what) in [
        ("text_stream", "stream (text)"),
        ("tool_call_stream", "stream (tool_use)"),
    ] {
        let f = Fixture::load(name);
        let body = f.cassette.exchanges[0]
            .response
            .body()
            .unwrap()
            .concat()
            .unwrap();
        let live = frames_of(&body);
        let reply = Reply::from_chat_response(response(&f.golden, 0));
        let rendered: String = emulation::anthropic::message_stream_events(
            &reply,
            &f.cassette.meta.model,
            &StreamOptions::new(),
        )
        .iter()
        .map(craft_provider_testing::common::SseEvent::render)
        .collect();
        let emulated = frames_of(rendered.as_bytes());

        // Every live frame names its event twice, consistently: the `event:` field and
        // the `type` member of the data.
        for frame in &live {
            let ty = frame
                .json()
                .and_then(|v| v["type"].as_str().map(str::to_owned));
            assert_eq!(
                frame.event, ty,
                "{name}: event field and type member differ"
            );
        }

        let order =
            |frames: &[SseFrame]| without_counts(&run_length(frames.iter().map(SseFrame::name)));
        let (live_order, emulated_order) = (order(&live), order(&emulated));
        if live_order != emulated_order {
            findings.insert(format!(
                "{what}: event order differs: live {live_order:?}, emulation {emulated_order:?}"
            ));
        }
        let (live_paths, emulated_paths) = (paths_by_event(&live), paths_by_event(&emulated));
        let empty = BTreeSet::new();
        let events: BTreeSet<&String> = live_paths.keys().chain(emulated_paths.keys()).collect();
        for event in events {
            diff_paths(
                &format!("{what} {event}"),
                live_paths.get(event).unwrap_or(&empty),
                emulated_paths.get(event).unwrap_or(&empty),
                &mut findings,
            );
        }
    }

    let known: BTreeSet<String> = KNOWN_DIVERGENCES.iter().map(|s| (*s).to_owned()).collect();
    assert_eq!(
        findings, known,
        "the emulation's divergence from live payloads changed; update KNOWN_DIVERGENCES and docs/development/live-testing.md"
    );
}

/// Differences between the emulation and the recorded live payloads, as reported by
/// the test above. None of them changes what the adapter produces (the replay tests
/// prove it), and in each the **emulation follows Anthropic's documented stream** while
/// the recorded endpoint, a local proxy, deviates:
///
/// * usage placement: the proxy sends only `input_tokens` / `output_tokens` in
///   `message_start` (an estimate) and the final `input_tokens` plus both cache
///   counters in `message_delta`; the emulation, like the documented API, sends the
///   cache counters in `message_start` and only `output_tokens` in `message_delta`;
/// * `ping` placement: the proxy sends its pings right after `message_start`; the
///   emulation sends one after the first `content_block_start`.
///
/// Non-streaming message bodies have identical key paths.
#[rustfmt::skip]
const KNOWN_DIVERGENCES: &[&str] = &[
    "stream (text) message_delta: live has /usage/cache_creation_input_tokens, the emulation does not",
    "stream (text) message_delta: live has /usage/cache_read_input_tokens, the emulation does not",
    "stream (text) message_delta: live has /usage/input_tokens, the emulation does not",
    "stream (text) message_start: the emulation has /message/usage/cache_creation_input_tokens, live does not",
    "stream (text) message_start: the emulation has /message/usage/cache_read_input_tokens, live does not",
    "stream (text): event order differs: live [\"message_start\", \"ping\", \"content_block_start\", \"content_block_delta\", \"content_block_stop\", \"message_delta\", \"message_stop\"], emulation [\"message_start\", \"content_block_start\", \"ping\", \"content_block_delta\", \"content_block_stop\", \"message_delta\", \"message_stop\"]",
    "stream (tool_use) message_delta: live has /usage/cache_creation_input_tokens, the emulation does not",
    "stream (tool_use) message_delta: live has /usage/cache_read_input_tokens, the emulation does not",
    "stream (tool_use) message_delta: live has /usage/input_tokens, the emulation does not",
    "stream (tool_use) message_start: the emulation has /message/usage/cache_creation_input_tokens, live does not",
    "stream (tool_use) message_start: the emulation has /message/usage/cache_read_input_tokens, live does not",
    "stream (tool_use): event order differs: live [\"message_start\", \"ping\", \"content_block_start\", \"content_block_delta\", \"content_block_stop\", \"message_delta\", \"message_stop\"], emulation [\"message_start\", \"content_block_start\", \"ping\", \"content_block_delta\", \"content_block_stop\", \"message_delta\", \"message_stop\"]",
];

// ----- the recordings through the router --------------------------------------------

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
            .default_binding(ProviderBinding::new(ProviderId::new("anthropic").unwrap()))
            .retry_policy(
                RetryPolicy::new(3)
                    .with_backoff(Duration::from_millis(1), Duration::from_millis(2)),
            )
            .observer(observer.clone())
            .build()
            .unwrap();
        let replayed = within(f.golden.replay(Arc::new(router))).await;
        // The router does not retry client errors and changes nothing in a reported
        // response, except that it tags it with the route it took, buffered or
        // streamed alike (a stream carries the tag as one `ProviderMetadata` event
        // just before `Finish`).
        for (i, (got, want)) in replayed.steps.iter().zip(&f.golden.steps).enumerate() {
            let mut got_outcome = got.outcome.clone();
            let mut want_events = want.events.clone();
            if let GoldenOutcome::Response { response } = &mut got_outcome {
                assert_eq!(
                    response.provider_metadata.remove("routed_provider"),
                    Some(Value::from("anthropic")),
                    "{name} step {i}"
                );
                assert_eq!(
                    response.provider_metadata.remove("routed_attempt"),
                    Some(Value::from(1)),
                    "{name} step {i}"
                );
                if got.call == CallKind::Stream {
                    assert_eq!(want_events.last().map(String::as_str), Some("finish"));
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
            assert_eq!(attempt.start.attempt, 1, "{name}");
            assert_eq!(attempt.start.provider.as_str(), "anthropic");
            assert_eq!(attempt.start.streaming, step.call == CallKind::Stream);
            match (&attempt.outcome, &step.outcome) {
                (
                    AttemptOutcome::Succeeded {
                        finish_reason,
                        usage,
                    },
                    GoldenOutcome::Response { response },
                ) => {
                    assert_eq!(*finish_reason, response.finish_reason, "{name}");
                    assert_eq!(usage, &response.usage, "{name}");
                }
                (AttemptOutcome::Failed { error }, GoldenOutcome::Error { kind, .. }) => {
                    assert_eq!(error.kind().label(), kind, "{name}");
                }
                other => panic!("{name}: attempt and golden disagree: {other:?}"),
            }
        }
        transport.assert_request_count(f.cassette.len());
        transport.assert_no_mock_errors();
    }
}

// ----- cancellation against recorded traffic ----------------------------------------

/// The offline counterpart of the live cancellation test: the first two thirds of a
/// recorded stream are served over a real socket, then the server stalls (so the
/// stream cannot end before the cancellation); the consumer cancels after the first
/// text and the server sees the connection close.
#[tokio::test]
async fn cancelling_a_replayed_stream_closes_the_connection() {
    let f = Fixture::load("text_stream");
    let body = f.cassette.exchanges[0]
        .response
        .body()
        .unwrap()
        .concat()
        .unwrap();
    let mut steps = StreamStep::chunked(&body[..body.len() * 2 / 3], 16);
    steps.push(StreamStep::Hang);
    let server = MockedProviderServer::builder()
        .route("POST", "/v1/messages")
        .respond_with(ResponseSpec::stream(200, steps).with_content_type("text/event-stream"))
        .build()
        .await
        .unwrap();
    let provider = http_adapter(&f.cassette, &server);
    let mut stream = provider
        .stream(f.golden.steps[0].request.clone(), &CallContext::new())
        .await
        .unwrap();
    let mut saw_text = false;
    while let Some(item) = within(stream.next()).await {
        if matches!(item.unwrap(), StreamEvent::TextDelta { .. }) {
            saw_text = true;
            break;
        }
    }
    assert!(
        saw_text,
        "the recorded stream has text in its first two thirds"
    );
    stream.cancel();
    assert!(
        within(stream.next())
            .await
            .unwrap()
            .unwrap_err()
            .is_cancelled()
    );
    assert!(within(stream.next()).await.is_none());
    drop(stream);
    let exchange = within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    assert_eq!(exchange.outcome, ExchangeOutcome::ClientDisconnected);
    within(server.shutdown()).await;
}
