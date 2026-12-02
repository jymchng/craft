//! The emulated payloads must look like the real ones: every renderer in
//! `server::emulation` is compared, key path by key path, with the realistic fixtures in
//! `craft-provider/tests/fixtures` (the single source of truth for provider wire formats),
//! and replayed fixtures must parse the same through the real adapters.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use std::collections::BTreeSet;
use std::time::Duration;

use craft_provider::{FinishReason, Provider, Usage};
use craft_provider_testing::common::SseEvent;
use craft_provider_testing::fixtures::transport_support::{
    provider_fixture_json, provider_fixture_text,
};
use craft_provider_testing::server::MockedProviderServer;
use craft_provider_testing::server::emulation::{
    ApiError, Reply, StreamOptions, ToolCall, anthropic, openai,
};
use serde_json::{Value, json};
use server_support::{chat_request, ctx, openai_provider, within};

/// JSON key paths with array indices collapsed: `choices[].message.content`.
fn paths(v: &Value) -> BTreeSet<String> {
    fn walk(v: &Value, prefix: &str, out: &mut BTreeSet<String>) {
        match v {
            Value::Object(o) => {
                for (k, x) in o {
                    let p = if prefix.is_empty() {
                        k.clone()
                    } else {
                        format!("{prefix}.{k}")
                    };
                    out.insert(p.clone());
                    walk(x, &p, out);
                }
            }
            Value::Array(a) => {
                let p = format!("{prefix}[]");
                for x in a {
                    out.insert(p.clone());
                    walk(x, &p, out);
                }
            }
            _ => {}
        }
    }
    let mut out = BTreeSet::new();
    walk(v, "", &mut out);
    out
}

/// Both payloads have the same key paths, except for the `optional` ones (keys a real
/// provider sometimes omits, which fixtures trim).
#[track_caller]
fn assert_shape(label: &str, emulated: &Value, fixture: &Value, optional: &[&str]) {
    let (e, f) = (paths(emulated), paths(fixture));
    let skip = |p: &&String| {
        !optional
            .iter()
            .any(|o| p == o || p.starts_with(&format!("{o}.")))
    };
    let missing: Vec<_> = f.difference(&e).filter(skip).collect();
    let extra: Vec<_> = e.difference(&f).filter(skip).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "{label}: shape differs from the fixture\n  missing from the emulation: {missing:?}\n  not in the fixture: {extra:?}"
    );
}

/// Parses SSE text into `(event name, data)` pairs; `[DONE]` becomes the string value.
fn parse_sse(text: &str) -> Vec<(Option<String>, Value)> {
    text.split("\n\n")
        .filter(|b| !b.trim().is_empty())
        .map(|block| {
            let mut event = None;
            let mut data = Vec::new();
            for line in block.lines() {
                if let Some(e) = line.strip_prefix("event: ") {
                    event = Some(e.to_owned());
                } else if let Some(d) = line.strip_prefix("data: ") {
                    data.push(d.to_owned());
                }
            }
            let joined = data.join("\n");
            let value = serde_json::from_str(&joined).unwrap_or(Value::String(joined));
            (event, value)
        })
        .collect()
}

fn emulated_sse(events: &[SseEvent]) -> Vec<(Option<String>, Value)> {
    parse_sse(&events.iter().map(SseEvent::render).collect::<String>())
}

fn fixture_sse(provider: &str, name: &str) -> Vec<(Option<String>, Value)> {
    parse_sse(&provider_fixture_text(provider, name).unwrap())
}

fn fx(provider: &str, name: &str) -> Value {
    provider_fixture_json(provider, name).unwrap()
}

// ---------------------------------------------------------------------------------------
// OpenAI
// ---------------------------------------------------------------------------------------

fn weather(id: &str) -> ToolCall {
    ToolCall::new(id, "get_weather").arguments(json!({"city": "Singapore", "unit": "celsius"}))
}

#[test]
fn openai_non_streaming_bodies_match_the_fixtures() {
    // chat_basic.json: text, cached prompt tokens and reasoning-token details.
    let mut usage = Usage::reported(13, 9);
    usage.cache_read_tokens = Some(4);
    usage.reasoning_tokens = Some(0);
    let basic = openai::chat_completion_body(&Reply::text("Hello!").usage(usage), "gpt-4o");
    assert_shape("chat_basic", &basic, &fx("openai", "chat_basic.json"), &[]);

    let optional = ["choices[].logprobs", "service_tier", "system_fingerprint"];
    let tool = openai::chat_completion_body(&Reply::tool_calls([weather("call_1")]), "gpt-4o");
    assert_shape(
        "chat_tool_call",
        &tool,
        &fx("openai", "chat_tool_call.json"),
        &optional,
    );
    assert_eq!(tool["choices"][0]["finish_reason"], "tool_calls");
    assert!(tool["choices"][0]["message"]["content"].is_null());

    let multi = openai::chat_completion_body(
        &Reply::text("Checking both.")
            .with_tool_call(weather("call_a"))
            .with_tool_call(ToolCall::new("call_b", "get_time").arguments(json!({"tz": "UTC"}))),
        "gpt-4o",
    );
    assert_shape(
        "chat_multi_tool_calls",
        &multi,
        &fx("openai", "chat_multi_tool_calls.json"),
        &optional,
    );
    // Arguments travel as a JSON *string*, as the real API sends them.
    assert!(multi["choices"][0]["message"]["tool_calls"][0]["function"]["arguments"].is_string());
}

#[test]
fn openai_stream_chunks_match_the_fixtures() {
    let text = emulated_sse(&openai::chat_stream_events(
        &Reply::text("Hello, world").usage_tokens(11, 4),
        "gpt-4o",
        &StreamOptions::new().chunk_size(5),
    ));
    let fixture = fixture_sse("openai", "stream_text.sse");
    // role chunk, delta chunk, finish chunk, usage chunk, [DONE]
    assert_shape("role chunk", &text[0].1, &fixture[0].1, &[]);
    assert_shape("delta chunk", &text[1].1, &fixture[1].1, &[]);
    let finish = text
        .iter()
        .find(|(_, v)| v["choices"][0]["finish_reason"] == "stop")
        .unwrap();
    assert_shape("finish chunk", &finish.1, &fixture[3].1, &[]);
    let usage = text.iter().find(|(_, v)| v.get("usage").is_some()).unwrap();
    assert_shape("usage chunk", &usage.1, &fixture[4].1, &[]);
    assert_eq!(usage.1["choices"], json!([]));
    assert_eq!(text.last().unwrap().1, json!("[DONE]"));

    let tools = emulated_sse(&openai::chat_stream_events(
        &Reply::tool_calls([weather("call_1")]),
        "gpt-4o",
        &StreamOptions::new().chunk_size(6),
    ));
    let fixture = fixture_sse("openai", "stream_tool_call.sse");
    let start = tools
        .iter()
        .find(|(_, v)| {
            v["choices"][0]["delta"]["tool_calls"][0]
                .get("id")
                .is_some()
        })
        .unwrap();
    // `stream_tool_call.sse` chunk 4 introduces the second call with id, name and arguments.
    assert_shape("tool call start", &start.1, &fixture[4].1, &[]);
    let fragment = tools
        .iter()
        .find(|(_, v)| {
            v["choices"][0]["delta"]["tool_calls"][0]["function"]
                .get("name")
                .is_none()
                && v["choices"][0]["delta"].get("tool_calls").is_some()
        })
        .unwrap();
    assert_shape("argument fragment", &fragment.1, &fixture[1].1, &[]);
    // Partial arguments: no single fragment is valid JSON on its own, together they are.
    let args: Vec<String> = tools
        .iter()
        .filter_map(|(_, v)| {
            v["choices"][0]["delta"]["tool_calls"][0]["function"]["arguments"]
                .as_str()
                .map(str::to_owned)
        })
        .collect();
    assert!(args.len() > 3, "{args:?}");
    assert!(serde_json::from_str::<Value>(&args[1]).is_err());
    assert_eq!(
        serde_json::from_str::<Value>(&args.concat()).unwrap(),
        json!({"city": "Singapore", "unit": "celsius"})
    );
}

#[test]
fn openai_errors_models_and_stream_errors_match_the_fixtures() {
    let cases = [
        (ApiError::rate_limited(), "error_rate_limit.json"),
        (ApiError::authentication(), "error_auth.json"),
        (
            ApiError::context_length_exceeded(),
            "error_context_length.json",
        ),
        (
            ApiError::invalid_request("bad"),
            "error_invalid_request.json",
        ),
        (ApiError::model_not_found("x"), "error_model_not_found.json"),
        (ApiError::server(500), "error_server.json"),
    ];
    for (err, name) in cases {
        assert_shape(name, &openai::error_body(&err), &fx("openai", name), &[]);
    }
    assert_shape(
        "models.json",
        &openai::models_body(&["gpt-4o".to_owned(), "o3-mini".to_owned()]),
        &fx("openai", "models.json"),
        &[],
    );
    let fixture = fixture_sse("openai", "stream_midstream_error.sse");
    let event = emulated_sse(&[openai::error_event(&ApiError::server(500))]);
    assert_shape(
        "mid-stream error",
        &event[0].1,
        &fixture[1].1,
        &["error.param"],
    );
}

#[test]
fn openai_error_responses_carry_status_and_retry_after() {
    let spec = openai::error(&ApiError::rate_limited().retry_after(Duration::from_millis(1500)));
    assert_eq!(spec.status(), Some(429));
    assert_eq!(
        spec.headers().unwrap().get("retry-after"),
        Some("2"),
        "rounded up to whole seconds"
    );
    for (err, status) in [
        (ApiError::authentication(), 401),
        (ApiError::permission(), 403),
        (ApiError::invalid_request("x"), 400),
        (ApiError::model_not_found("m"), 404),
        (ApiError::context_length_exceeded(), 400),
        (ApiError::server(503), 503),
        (ApiError::overloaded(), 503),
    ] {
        assert_eq!(openai::error(&err).status(), Some(status), "{err:?}");
    }
}

// ---------------------------------------------------------------------------------------
// Anthropic
// ---------------------------------------------------------------------------------------

#[test]
fn anthropic_non_streaming_bodies_match_the_fixtures() {
    let mut usage = Usage::reported(20, 8); // normalised: 12 fresh + 5 read + 3 written
    usage.cache_read_tokens = Some(5);
    usage.cache_write_tokens = Some(3);
    let basic = anthropic::message_body(&Reply::text("Hello!").usage(usage), "claude-x");
    assert_shape(
        "message_basic",
        &basic,
        &fx("anthropic", "message_basic.json"),
        &["usage.service_tier"],
    );
    assert_eq!(
        basic["usage"]["input_tokens"], 12,
        "wire input excludes cache reads and writes"
    );

    let tool = anthropic::message_body(
        &Reply::text("I'll check.").with_tool_call(weather("toolu_1")),
        "claude-x",
    );
    assert_shape(
        "message_tool_use",
        &tool,
        &fx("anthropic", "message_tool_use.json"),
        &[],
    );
    assert_eq!(tool["stop_reason"], "tool_use");

    let multi = anthropic::message_body(
        &Reply::tool_calls([
            ToolCall::new("toolu_a", "get_weather").arguments(json!({"city": "Singapore"})),
            ToolCall::new("toolu_b", "get_time").arguments(json!({"tz": "Asia/Singapore"})),
        ]),
        "claude-x",
    );
    assert_shape(
        "message_multi_tool_use",
        &multi,
        &fx("anthropic", "message_multi_tool_use.json"),
        &[],
    );

    // The thinking block is a subset of what message_thinking.json shows.
    let thinking = anthropic::message_body(
        &Reply::empty()
            .with_signed_reasoning("hmm", "c2ln")
            .with_text("42"),
        "claude-x",
    );
    let fixture = fx("anthropic", "message_thinking.json");
    let extra: Vec<_> = paths(&thinking)
        .difference(&paths(&fixture))
        .cloned()
        .collect();
    assert!(extra.is_empty(), "paths not in the fixture: {extra:?}");
}

#[test]
fn anthropic_stream_events_match_the_fixtures() {
    let text = emulated_sse(&anthropic::message_stream_events(
        &Reply::text("Hello, world").usage_tokens(25, 15),
        "claude-x",
        &StreamOptions::new().chunk_size(6),
    ));
    let names: Vec<_> = text.iter().map(|(e, _)| e.clone().unwrap()).collect();
    assert_eq!(
        names,
        [
            "message_start",
            "content_block_start",
            "ping",
            "content_block_delta",
            "content_block_delta",
            "content_block_stop",
            "message_delta",
            "message_stop"
        ],
        "the event order of stream_text.sse"
    );
    let fixture = fixture_sse("anthropic", "stream_text.sse");
    for (i, (name, data)) in text.iter().enumerate() {
        // Same event type in the fixture; compare structure.
        let (_, fx_data) = fixture
            .iter()
            .find(|(n, _)| n == name)
            .unwrap_or_else(|| panic!("fixture has no `{name:?}` event"));
        // The fixture's message_start also reports a cache read; the emulation only does when asked.
        assert_shape(
            &format!("event {i} {name:?}"),
            data,
            fx_data,
            &["message.usage.cache_read_input_tokens"],
        );
        assert_eq!(data["type"], name.as_deref().unwrap());
    }

    let tools = emulated_sse(&anthropic::message_stream_events(
        &Reply::text("Checking.").with_tool_call(weather("toolu_1")),
        "claude-x",
        &StreamOptions::new().chunk_size(7),
    ));
    let fixture = fixture_sse("anthropic", "stream_tool_use.sse");
    let tool_start = tools
        .iter()
        .find(|(_, v)| v["content_block"]["type"] == "tool_use")
        .unwrap();
    let fx_tool_start = fixture
        .iter()
        .find(|(_, v)| v["content_block"]["type"] == "tool_use")
        .unwrap();
    assert_shape("tool_use start", &tool_start.1, &fx_tool_start.1, &[]);
    let json_delta = tools
        .iter()
        .find(|(_, v)| v["delta"]["type"] == "input_json_delta")
        .unwrap();
    let fx_json_delta = fixture
        .iter()
        .find(|(_, v)| v["delta"]["type"] == "input_json_delta")
        .unwrap();
    assert_shape("input_json_delta", &json_delta.1, &fx_json_delta.1, &[]);
    let stop = tools
        .iter()
        .find(|(e, _)| e.as_deref() == Some("message_delta"))
        .unwrap();
    assert_eq!(stop.1["delta"]["stop_reason"], "tool_use");
}

#[test]
fn anthropic_errors_models_and_stream_errors_match_the_fixtures() {
    let cases = [
        (ApiError::rate_limited(), "error_rate_limit.json"),
        (ApiError::authentication(), "error_auth.json"),
        (ApiError::overloaded(), "error_overloaded.json"),
        (
            ApiError::context_length_exceeded(),
            "error_context_length.json",
        ),
        (
            ApiError::invalid_request("bad"),
            "error_invalid_request.json",
        ),
        (ApiError::model_not_found("x"), "error_not_found_model.json"),
        (ApiError::permission(), "error_permission.json"),
        (ApiError::server(500), "error_api.json"),
    ];
    for (err, name) in cases {
        assert_shape(
            name,
            &anthropic::error_body(&err),
            &fx("anthropic", name),
            &[],
        );
    }
    let ids: Vec<String> = ["claude-a", "claude-b"].map(str::to_owned).to_vec();
    assert_shape(
        "models.json",
        &anthropic::models_body(&ids, true),
        &fx("anthropic", "models.json"),
        &["first_id"],
    );
    let fixture = fixture_sse("anthropic", "stream_error.sse");
    let event = emulated_sse(&[anthropic::error_event(&ApiError::overloaded())]);
    assert_eq!(event[0].0.as_deref(), Some("error"));
    assert_shape(
        "stream error event",
        &event[0].1,
        &fixture.last().unwrap().1,
        &["request_id"],
    );
    assert_eq!(
        anthropic::error(&ApiError::overloaded()).status(),
        Some(529)
    );
}

#[test]
fn anthropic_model_pages_follow_limit_and_after_id() {
    use craft_provider_testing::common::IncomingRequest;
    let ids: Vec<String> = (0..5).map(|i| format!("m{i}")).collect();
    let page = |q: &str| {
        let req = IncomingRequest::parse("GET", &format!("http://x.test/v1/models{q}"))
            .unwrap()
            .record(0, Duration::ZERO);
        let spec = anthropic::models_page(&ids, &req);
        let craft_provider_testing::common::ResponseBody::Bytes(b) = spec.body().unwrap().clone()
        else {
            panic!("buffered body expected")
        };
        serde_json::from_slice::<Value>(&b).unwrap()
    };
    let first = page("?limit=2");
    assert_eq!(first["data"].as_array().unwrap().len(), 2);
    assert_eq!(first["has_more"], true);
    assert_eq!(first["last_id"], "m1");
    let second = page("?limit=2&after_id=m1");
    assert_eq!(second["data"][0]["id"], "m2");
    let last = page("?limit=10&after_id=m3");
    assert_eq!(last["has_more"], false);
    assert_eq!(last["data"].as_array().unwrap().len(), 1);
}

// ---------------------------------------------------------------------------------------
// Replaying the fixtures themselves through the server and the real adapters
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn replayed_openai_fixtures_parse_like_emulated_ones() {
    use craft_provider_testing::fixtures::transport_support::{
        json_fixture_response, sse_fixture_response,
    };
    let server = MockedProviderServer::builder()
        .route("POST", "/v1/chat/completions")
        .respond_with_sequence(craft_provider_testing::common::ResponseSequence::new([
            json_fixture_response("openai", "chat_tool_call.json", 200).unwrap(),
            // Chunk size 7: SSE events are split across body chunks at arbitrary byte offsets.
            sse_fixture_response("openai", "stream_text.sse", 7).unwrap(),
        ]))
        .build()
        .await
        .unwrap();
    let provider = openai_provider(&server);
    let r = within(provider.complete(chat_request("w?"), &ctx()))
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::ToolCalls);
    assert_eq!(r.tool_calls()[0].1, "get_weather");
    let s = within(async {
        let stream = provider.stream(chat_request("hi"), &ctx()).await.unwrap();
        stream.collect_response().await
    })
    .await
    .unwrap();
    assert_eq!(s.text(), "Hello, world");
    server.shutdown().await;
}
