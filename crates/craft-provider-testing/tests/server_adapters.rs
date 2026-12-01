//! The real adapters (`OpenAiCompatibleProvider`, `AnthropicProvider`) through the real
//! `ReqwestTransport` against `MockedProviderServer` (PRD 03 §7, §8.4, §14.4). Each scenario
//! runs once per provider, so the compatibility matrix is explicit.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use std::sync::Arc;
use std::time::Duration;

use craft_provider::{
    CallContext, ChatRequest, FinishReason, Provider, ProviderErrorKind, StreamEvent, Timeouts,
    ToolDefinition, Usage,
};
use craft_provider_testing::common::{ResponseSpec, StreamStep};
use craft_provider_testing::server::emulation::{ApiError, Reply, StreamOptions, ToolCall};
use craft_provider_testing::server::{
    ExchangeOutcome, MockedProviderServer, MockedProviderServerBuilder,
};
use futures::StreamExt;
use serde_json::json;
use server_support::{
    KEY, anthropic_provider, anthropic_provider_with, chat_request, ctx, eventually,
    openai_provider, openai_provider_with, within,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flavor {
    OpenAi,
    Anthropic,
}

const FLAVORS: [Flavor; 2] = [Flavor::OpenAi, Flavor::Anthropic];

fn builder(f: Flavor) -> MockedProviderServerBuilder {
    let b = MockedProviderServer::builder().require_api_key(KEY);
    match f {
        Flavor::OpenAi => b.openai(),
        Flavor::Anthropic => b.anthropic(),
    }
}

fn provider(f: Flavor, server: &MockedProviderServer) -> Arc<dyn Provider> {
    match f {
        Flavor::OpenAi => Arc::new(openai_provider(server)),
        Flavor::Anthropic => Arc::new(anthropic_provider(server)),
    }
}

fn provider_with(
    f: Flavor,
    server: &MockedProviderServer,
    key: &str,
    timeouts: Timeouts,
) -> Arc<dyn Provider> {
    match f {
        Flavor::OpenAi => Arc::new(openai_provider_with(server, key, timeouts)),
        Flavor::Anthropic => Arc::new(anthropic_provider_with(server, key, timeouts)),
    }
}

fn chat_path(f: Flavor) -> &'static str {
    match f {
        Flavor::OpenAi => "/v1/chat/completions",
        Flavor::Anthropic => "/v1/messages",
    }
}

fn weather() -> ToolCall {
    ToolCall::new("call_weather_1", "get_weather")
        .arguments(json!({"city": "Singapore", "unit": "celsius"}))
}

fn time() -> ToolCall {
    ToolCall::new("call_time_2", "get_time").arguments(json!({"tz": "UTC"}))
}

fn tool_request(text: &str) -> ChatRequest {
    let mut r = chat_request(text);
    r.tools = vec![ToolDefinition::new(
        "get_weather",
        "Weather for a city",
        json!({"type": "object", "properties": {"city": {"type": "string"}}, "required": ["city"]}),
    )];
    r
}

/// Declares `#[tokio::test] async fn $name()` running `$body` once per provider.
macro_rules! scenario {
    ($name:ident, |$f:ident| $body:block) => {
        #[tokio::test]
        async fn $name() {
            for $f in FLAVORS {
                eprintln!("--- provider {:?}", $f);
                $body
            }
        }
    };
}

async fn collect_events(stream: &mut craft_provider::ChatStream) -> Vec<StreamEvent> {
    let mut out = Vec::new();
    while let Some(item) = within(stream.next()).await {
        out.push(item.unwrap());
    }
    out
}

// ---------------------------------------------------------------------------------------
// Successful completions
// ---------------------------------------------------------------------------------------

scenario!(text_completion_round_trip, |f| {
    let server = builder(f)
        .respond_with_text("Hello from the mock!")
        .build()
        .await
        .unwrap();
    let mut req = chat_request("Say hello");
    req.system = Some("be brief".into());
    req.params.temperature = Some(0.5);
    req.params.max_tokens = Some(64);
    let r = within(provider(f, &server).complete(req, &ctx()))
        .await
        .unwrap();

    assert_eq!(r.text(), "Hello from the mock!");
    assert_eq!(r.finish_reason, FinishReason::Stop);
    let usage = r.usage.unwrap();
    assert_eq!((usage.input_tokens, usage.output_tokens), (10, 5));
    assert!(r.id.is_some());

    // What the adapter actually put on the wire.
    server.assert_request_count(1);
    let max_tokens = match f {
        Flavor::OpenAi => "max_completion_tokens",
        Flavor::Anthropic => "max_tokens",
    };
    server
        .request(0)
        .assert_method("POST")
        .assert_path(chat_path(f))
        .assert_content_type("application/json")
        .assert_model("mock-model")
        .assert_streaming(false)
        .assert_messages_contain("user", "Say hello")
        .assert_messages_contain("system", "be brief")
        .assert_param("temperature", &json!(0.5))
        .assert_param(max_tokens, &json!(64));
    match f {
        Flavor::OpenAi => server.request(0).assert_bearer_token(KEY),
        Flavor::Anthropic => server
            .request(0)
            .assert_api_key("x-api-key", KEY)
            .assert_header_present("anthropic-version"),
    };
    server.assert_all_expectations_matched();
    server.assert_no_mock_errors();
    server.shutdown().await;
});

scenario!(empty_completion, |f| {
    let server = builder(f)
        .respond_with_reply(Reply::empty())
        .build()
        .await
        .unwrap();
    let r = within(provider(f, &server).complete(chat_request("x"), &ctx()))
        .await
        .unwrap();
    assert_eq!(r.text(), "");
    assert!(r.tool_calls().is_empty());
    assert_eq!(r.finish_reason, FinishReason::Stop);
    server.shutdown().await;
});

scenario!(tool_call_completion, |f| {
    let server = builder(f)
        .respond_with_tool_calls([weather()])
        .build()
        .await
        .unwrap();
    let r = within(provider(f, &server).complete(tool_request("weather?"), &ctx()))
        .await
        .unwrap();
    assert_eq!(r.finish_reason, FinishReason::ToolCalls);
    let calls = r.tool_calls();
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0].0, "call_weather_1");
    assert_eq!(calls[0].1, "get_weather");
    assert_eq!(calls[0].2, &json!({"city": "Singapore", "unit": "celsius"}));
    // The tool definition reached the server in the provider's own format.
    server.request(0).assert_tools(&["get_weather"]);
    server.shutdown().await;
});

scenario!(multiple_and_mixed_tool_calls, |f| {
    let server = builder(f)
        .respond_with_reply(
            Reply::text("Checking both.")
                .with_tool_call(weather())
                .with_tool_call(time()),
        )
        .build()
        .await
        .unwrap();
    let r = within(provider(f, &server).complete(tool_request("both"), &ctx()))
        .await
        .unwrap();
    assert_eq!(r.text(), "Checking both.");
    let names: Vec<_> = r
        .tool_calls()
        .iter()
        .map(|c| (c.0.to_owned(), c.1.to_owned()))
        .collect();
    assert_eq!(
        names,
        [
            ("call_weather_1".into(), "get_weather".into()),
            ("call_time_2".into(), "get_time".into())
        ]
    );
    server.shutdown().await;
});

scenario!(usage_is_extracted, |f| {
    let mut usage = Usage::reported(100, 20);
    usage.cache_read_tokens = Some(30);
    let server = builder(f)
        .respond_with_reply(Reply::text("x").usage(usage))
        .build()
        .await
        .unwrap();
    let r = within(provider(f, &server).complete(chat_request("x"), &ctx()))
        .await
        .unwrap();
    let u = r.usage.unwrap();
    assert_eq!((u.input_tokens, u.output_tokens), (100, 20), "{f:?}");
    assert_eq!(u.cache_read_tokens, Some(30));
    server.shutdown().await;
});

scenario!(finish_reasons_map_to_the_normalised_enum, |f| {
    let cases = [
        (Reply::text("a"), FinishReason::Stop),
        (
            Reply::text("a").finish_reason(FinishReason::Length),
            FinishReason::Length,
        ),
        (Reply::tool_calls([weather()]), FinishReason::ToolCalls),
        (
            Reply::text("no").finish_reason(FinishReason::Refusal),
            FinishReason::Refusal,
        ),
        (
            Reply::text("a").finish_reason(FinishReason::ContentFilter),
            match f {
                Flavor::OpenAi => FinishReason::ContentFilter,
                // Anthropic has no content-filter stop reason; the raw value maps to `Other`.
                Flavor::Anthropic => FinishReason::Other,
            },
        ),
        (
            Reply::text("a").raw_finish_reason("novel_reason"),
            FinishReason::Other,
        ),
    ];
    let mut b = builder(f);
    for (reply, _) in &cases {
        b = b.respond_with_reply(reply.clone());
    }
    let server = b.build().await.unwrap();
    let p = provider(f, &server);
    for (i, (_, expected)) in cases.iter().enumerate() {
        let r = within(p.complete(chat_request("x"), &ctx())).await.unwrap();
        assert_eq!(&r.finish_reason, expected, "case {i} of {f:?}");
    }
    server.assert_all_expectations_matched();
    server.shutdown().await;
});

scenario!(list_models_goes_through_the_models_route, |f| {
    let server = builder(f)
        .models(["model-a", "model-b", "model-c"])
        .build()
        .await
        .unwrap();
    let models = within(provider(f, &server).list_models(&ctx()))
        .await
        .unwrap();
    let ids: Vec<_> = models.iter().map(|m| m.id.to_string()).collect();
    assert!(ids.iter().any(|i| i.ends_with("model-a")), "{ids:?}");
    assert_eq!(models.len(), 3);
    server
        .request(0)
        .assert_method("GET")
        .assert_path("/v1/models");
    server.shutdown().await;
});

// ---------------------------------------------------------------------------------------
// Streaming
// ---------------------------------------------------------------------------------------

scenario!(streaming_text, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("Hello, streaming world!").usage_tokens(11, 6),
            StreamOptions::new().chunk_size(5),
        )
        .build()
        .await
        .unwrap();
    let mut stream = within(provider(f, &server).stream(chat_request("hi"), &ctx()))
        .await
        .unwrap();
    let events = collect_events(&mut stream).await;
    let deltas: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::TextDelta { text } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(
        deltas.len() > 2,
        "text arrives in several deltas: {deltas:?}"
    );
    assert_eq!(deltas.concat(), "Hello, streaming world!");
    assert!(matches!(events.first(), Some(StreamEvent::Start { .. })));
    let usage = events.iter().find_map(|e| match e {
        StreamEvent::Usage(u) => Some(u.clone()),
        _ => None,
    });
    assert_eq!(
        usage.map(|u| (u.input_tokens, u.output_tokens)),
        Some((11, 6))
    );
    assert!(matches!(
        events.last(),
        Some(StreamEvent::Finish {
            reason: FinishReason::Stop,
            ..
        })
    ));
    server
        .request(0)
        .assert_streaming(true)
        .assert_content_type("application/json");
    server.assert_streams_completed();
    server.shutdown().await;
});

scenario!(streaming_tool_call_with_partial_arguments, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("Checking.").with_tool_call(weather()),
            StreamOptions::new().chunk_size(6),
        )
        .build()
        .await
        .unwrap();
    let mut stream = within(provider(f, &server).stream(tool_request("w"), &ctx()))
        .await
        .unwrap();
    let events = collect_events(&mut stream).await;
    let fragments: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            StreamEvent::ToolCallDelta {
                arguments_delta, ..
            } if !arguments_delta.is_empty() => Some(arguments_delta.clone()),
            _ => None,
        })
        .collect();
    assert!(fragments.len() >= 3, "arguments are split: {fragments:?}");
    assert!(
        serde_json::from_str::<serde_json::Value>(&fragments[0]).is_err(),
        "the first fragment alone is not valid JSON"
    );
    server.shutdown().await;
});

scenario!(
    streaming_tool_call_accumulates_to_the_complete_response,
    |f| {
        let reply = Reply::text("Checking.")
            .with_tool_call(weather())
            .with_tool_call(time());
        let server = builder(f)
            .stream_reply_with(reply, StreamOptions::new().chunk_size(4))
            .build()
            .await
            .unwrap();
        let stream = within(provider(f, &server).stream(tool_request("w"), &ctx()))
            .await
            .unwrap();
        let r = within(stream.collect_response()).await.unwrap();
        assert_eq!(r.text(), "Checking.");
        let calls = r.tool_calls();
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].2, &json!({"city": "Singapore", "unit": "celsius"}));
        assert_eq!(calls[1].1, "get_time");
        assert_eq!(r.finish_reason, FinishReason::ToolCalls);
        server.shutdown().await;
    }
);

scenario!(events_split_across_tcp_writes_still_parse, |f| {
    for split in [3usize, 7, 16] {
        let server = builder(f)
            .stream_reply_with(
                Reply::text("Hello, world").with_tool_call(weather()),
                StreamOptions::new()
                    .chunk_size(5)
                    .split_bytes(split)
                    .without_pings(),
            )
            .build()
            .await
            .unwrap();
        let stream = within(provider(f, &server).stream(tool_request("w"), &ctx()))
            .await
            .unwrap();
        let r = within(stream.collect_response()).await.unwrap();
        assert_eq!(r.text(), "Hello, world", "split {split} {f:?}");
        assert_eq!(r.tool_calls().len(), 1);
        server.shutdown().await;
    }
});

scenario!(delayed_events_are_delivered_over_time, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("abcdef"),
            StreamOptions::new()
                .chunk_size(2)
                .event_delay(Duration::from_millis(40)),
        )
        .build()
        .await
        .unwrap();
    let started = std::time::Instant::now();
    let stream = within(provider(f, &server).stream(chat_request("x"), &ctx()))
        .await
        .unwrap();
    let r = within(stream.collect_response()).await.unwrap();
    assert_eq!(r.text(), "abcdef");
    assert!(
        started.elapsed() >= Duration::from_millis(200),
        "8+ events x 40 ms"
    );
    server.shutdown().await;
});

// ---------------------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------------------

scenario!(rate_limit_carries_retry_after, |f| {
    let server = builder(f)
        .respond_with_error(ApiError::rate_limited().retry_after(Duration::from_secs(2)))
        .build()
        .await
        .unwrap();
    let e = within(provider(f, &server).complete(chat_request("x"), &ctx()))
        .await
        .unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::RateLimited { .. }),
        "{e:?}"
    );
    assert_eq!(e.retry_after(), Some(Duration::from_secs(2)));
    assert_eq!(e.status(), Some(429));
    assert!(e.is_retryable());
    server.shutdown().await;
});

scenario!(error_responses_map_to_error_kinds, |f| {
    type KindCheck = fn(&ProviderErrorKind) -> bool;
    let cases: Vec<(ApiError, KindCheck, u16)> = vec![
        (
            ApiError::invalid_request("bad"),
            |k| matches!(k, ProviderErrorKind::InvalidRequest),
            400,
        ),
        (
            ApiError::permission(),
            |k| matches!(k, ProviderErrorKind::Authorization),
            403,
        ),
        (
            ApiError::model_not_found("nope"),
            |k| matches!(k, ProviderErrorKind::ModelNotFound),
            404,
        ),
        (
            ApiError::context_length_exceeded(),
            |k| matches!(k, ProviderErrorKind::ContextLengthExceeded),
            400,
        ),
        (
            ApiError::server(500),
            |k| matches!(k, ProviderErrorKind::Server { status: 500 }),
            500,
        ),
        (
            ApiError::server(503),
            |k| matches!(k, ProviderErrorKind::Server { status: 503 }),
            503,
        ),
    ];
    let mut b = builder(f);
    for (e, _, _) in &cases {
        b = b.respond_with_error(e.clone());
    }
    let server = b.build().await.unwrap();
    let p = provider(f, &server);
    for (i, (_, is_kind, status)) in cases.iter().enumerate() {
        let e = within(p.complete(chat_request("x"), &ctx()))
            .await
            .unwrap_err();
        assert!(is_kind(e.kind()), "case {i} {f:?}: {e:?}");
        assert_eq!(e.status(), Some(*status), "case {i} {f:?}");
    }
    server.shutdown().await;
});

scenario!(overloaded_is_a_retryable_server_error, |f| {
    let server = builder(f)
        .respond_with_error(ApiError::overloaded())
        .build()
        .await
        .unwrap();
    let e = within(provider(f, &server).complete(chat_request("x"), &ctx()))
        .await
        .unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Server { .. }),
        "{e:?}"
    );
    assert!(e.is_retryable());
    server.shutdown().await;
});

scenario!(
    wrong_api_key_is_a_native_401_that_maps_to_authentication,
    |f| {
        let server = builder(f)
            .respond_with_text("never delivered")
            .build()
            .await
            .unwrap();
        let wrong = provider_with(f, &server, "wrong-key", Timeouts::default());
        let e = within(wrong.complete(chat_request("x"), &ctx()))
            .await
            .unwrap_err();
        assert_eq!(e.kind(), &ProviderErrorKind::Authentication, "{f:?}: {e:?}");
        assert_eq!(e.status(), Some(401));
        assert!(!e.is_retryable());
        // The guard answered; the scripted answer was not consumed.
        server.request(0).assert_method("POST");
        assert_eq!(server.request_count(), 1);
        assert!(
            server.verify_expectations().is_err(),
            "the scripted answer is still waiting"
        );
        // The right key still gets it.
        let right = provider(f, &server);
        assert_eq!(
            within(right.complete(chat_request("x"), &ctx()))
                .await
                .unwrap()
                .text(),
            "never delivered"
        );
        server.assert_all_expectations_matched();
        // The key never shows up in diagnostics.
        let diag = server
            .engine()
            .diagnostics()
            .render_request(&server.received_requests()[0]);
        assert!(!diag.contains("wrong-key") && !diag.contains(KEY), "{diag}");
        server.shutdown().await;
    }
);

scenario!(malformed_json_is_a_response_parse_error, |f| {
    let server = builder(f)
        .respond_with_spec(
            ResponseSpec::raw(200, "{not json").with_content_type("application/json"),
        )
        .build()
        .await
        .unwrap();
    let e = within(provider(f, &server).complete(chat_request("x"), &ctx()))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::ResponseParse, "{e:?}");
    server.shutdown().await;
});

scenario!(unparsable_tool_arguments_fail_the_response, |f| {
    let broken = ToolCall::new("c1", "get_weather").raw_arguments("{\"city\": ");
    let server = builder(f)
        .stream_reply(Reply::tool_calls([broken]))
        .build()
        .await
        .unwrap();
    let stream = within(provider(f, &server).stream(tool_request("w"), &ctx()))
        .await
        .unwrap();
    let e = within(stream.collect_response()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::ResponseParse, "{e:?}");
    server.shutdown().await;
});

scenario!(mid_stream_connection_abort_is_a_retryable_failure, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("one two three four"),
            StreamOptions::new().chunk_size(4).abort_after(4),
        )
        .build()
        .await
        .unwrap();
    let mut stream = within(provider(f, &server).stream(chat_request("x"), &ctx()))
        .await
        .unwrap();
    let mut got_text = false;
    let err = loop {
        match within(stream.next()).await {
            Some(Ok(StreamEvent::TextDelta { .. })) => got_text = true,
            Some(Ok(_)) => {}
            Some(Err(e)) => break e,
            None => panic!("{f:?}: a dropped connection must not look like a clean end"),
        }
    };
    assert!(got_text, "some text arrived before the failure");
    assert!(
        matches!(
            err.kind(),
            ProviderErrorKind::Network | ProviderErrorKind::StreamInterrupted
        ),
        "{f:?}: {err:?}"
    );
    assert!(err.is_retryable());
    assert_eq!(
        within(server.wait_until_finished(0)).await.outcome,
        ExchangeOutcome::ScriptedAbort
    );
    server.shutdown().await;
});

scenario!(provider_native_error_event_mid_stream, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("partial text here"),
            StreamOptions::new()
                .chunk_size(4)
                .error_after(3, ApiError::overloaded()),
        )
        .build()
        .await
        .unwrap();
    let stream = within(provider(f, &server).stream(chat_request("x"), &ctx()))
        .await
        .unwrap();
    let e = within(stream.collect_response()).await.unwrap_err();
    assert!(
        matches!(e.kind(), ProviderErrorKind::Server { .. }),
        "{f:?}: {e:?}"
    );
    server.shutdown().await;
});

scenario!(truncated_stream_is_an_interrupted_stream, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("one two three four"),
            StreamOptions::new().chunk_size(4).truncate_after(3),
        )
        .build()
        .await
        .unwrap();
    let stream = within(provider(f, &server).stream(chat_request("x"), &ctx()))
        .await
        .unwrap();
    let e = within(stream.collect_response()).await.unwrap_err();
    assert_eq!(
        e.kind(),
        &ProviderErrorKind::StreamInterrupted,
        "{f:?}: {e:?}"
    );
    server.shutdown().await;
});

scenario!(event_cut_mid_way_is_an_interrupted_stream, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("abcdefgh"),
            StreamOptions::new().chunk_size(2).truncate_mid_event(3, 10),
        )
        .build()
        .await
        .unwrap();
    let stream = within(provider(f, &server).stream(chat_request("x"), &ctx()))
        .await
        .unwrap();
    let e = within(stream.collect_response()).await.unwrap_err();
    assert_eq!(
        e.kind(),
        &ProviderErrorKind::StreamInterrupted,
        "{f:?}: {e:?}"
    );
    server.shutdown().await;
});

scenario!(missing_terminal_marker, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("complete"),
            StreamOptions::new().without_terminal_marker(),
        )
        .build()
        .await
        .unwrap();
    let stream = within(provider(f, &server).stream(chat_request("x"), &ctx()))
        .await
        .unwrap();
    let outcome = within(stream.collect_response()).await;
    match f {
        // OpenAI: a clean close after the finish_reason chunk is accepted (some servers omit [DONE]).
        Flavor::OpenAi => assert_eq!(outcome.unwrap().text(), "complete"),
        // Anthropic: a body that ends before message_stop is an interrupted stream.
        Flavor::Anthropic => {
            assert_eq!(
                outcome.unwrap_err().kind(),
                &ProviderErrorKind::StreamInterrupted
            );
        }
    }
    server.shutdown().await;
});

// ---------------------------------------------------------------------------------------
// Timeouts and cancellation
// ---------------------------------------------------------------------------------------

scenario!(response_timeout_when_the_server_answers_too_late, |f| {
    let server = builder(f)
        .respond_with_spec(ResponseSpec::json(200, json!({})).delayed(Duration::from_secs(30)))
        .build()
        .await
        .unwrap();
    // Long enough that the request surely reached the server first, even on a loaded machine.
    let timeouts = Timeouts {
        response: Duration::from_secs(1),
        stream_idle: Duration::from_secs(5),
        total: None,
    };
    let p = provider_with(f, &server, KEY, timeouts);
    let e = within(p.complete(chat_request("x"), &ctx()))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Timeout, "{f:?}: {e:?}");
    // The abandoned request is noticed; shutdown does not have to wait for the 30 s delay.
    within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    let report = within(server.shutdown()).await;
    assert!(report.graceful, "{report:?}");
});

scenario!(stream_idle_timeout_when_the_server_goes_quiet, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("abcdefgh"),
            StreamOptions::new().chunk_size(2).hang_after(3),
        )
        .build()
        .await
        .unwrap();
    let timeouts = Timeouts {
        response: Duration::from_secs(5),
        stream_idle: Duration::from_millis(200),
        total: None,
    };
    let p = provider_with(f, &server, KEY, timeouts);
    let stream = within(p.stream(chat_request("x"), &ctx())).await.unwrap();
    let e = within(stream.collect_response()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Timeout, "{f:?}: {e:?}");
    within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    server.shutdown().await;
});

scenario!(dropping_the_stream_cancels_the_server_side, |f| {
    // 5 events: Anthropic needs message_start, content_block_start, ping before the first delta.
    let server = builder(f)
        .stream_reply_with(
            Reply::text("abcdefgh"),
            StreamOptions::new().chunk_size(2).hang_after(5),
        )
        .build()
        .await
        .unwrap();
    let mut stream = within(provider(f, &server).stream(chat_request("x"), &ctx()))
        .await
        .unwrap();
    // Read until some text arrived, then walk away.
    loop {
        if let StreamEvent::TextDelta { .. } = within(stream.next()).await.unwrap().unwrap() {
            break;
        }
    }
    drop(stream);
    within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    eventually(|| server.open_streams() == 0).await;
    assert_eq!(server.interrupted_streams(), vec![0]);
    server.shutdown().await;
});

scenario!(cancelling_the_call_context_aborts_the_request, |f| {
    let server = builder(f)
        .stream_reply_with(
            Reply::text("abcdefgh"),
            StreamOptions::new().chunk_size(2).hang_after(5),
        )
        .build()
        .await
        .unwrap();
    let call = CallContext::new();
    let mut stream = within(provider(f, &server).stream(chat_request("x"), &call))
        .await
        .unwrap();
    within(stream.next()).await.unwrap().unwrap();
    call.cancel.cancel();
    let err = loop {
        match within(stream.next()).await {
            Some(Err(e)) => break e,
            Some(Ok(_)) => {}
            None => panic!("cancellation must surface as an error item"),
        }
    };
    assert_eq!(err.kind(), &ProviderErrorKind::Cancelled, "{f:?}: {err:?}");
    // A cancelled stream reports the cancellation; the connection closes when it is dropped.
    drop(stream);
    within(server.wait_for_outcome(0, ExchangeOutcome::ClientDisconnected)).await;
    server.shutdown().await;
});

// ---------------------------------------------------------------------------------------
// Concurrency and the strict-mode contract seen through an adapter
// ---------------------------------------------------------------------------------------

scenario!(
    concurrent_completions_each_get_their_own_scripted_answer,
    |f| {
        const N: usize = 16;
        let mut b = builder(f);
        for i in 0..N {
            b = b.respond_with_text(format!("answer-{i}"));
        }
        let server = b.build().await.unwrap();
        let p = provider(f, &server);
        let results = within(futures::future::join_all((0..N).map(|i| {
            let p = Arc::clone(&p);
            async move {
                p.complete(chat_request(&format!("q{i}")), &CallContext::new())
                    .await
                    .unwrap()
                    .text()
            }
        })))
        .await;
        let mut texts = results.clone();
        texts.sort();
        let mut expected: Vec<String> = (0..N).map(|i| format!("answer-{i}")).collect();
        expected.sort();
        assert_eq!(
            texts, expected,
            "every scripted answer delivered exactly once"
        );
        // Each request got the answer matching its arrival position.
        for r in server.received_requests() {
            let q = r.json_body().unwrap()["messages"]
                .as_array()
                .unwrap()
                .iter()
                .rev()
                .find_map(|m| {
                    m["content"]
                        .as_str()
                        .or_else(|| m["content"][0]["text"].as_str())
                })
                .unwrap()
                .to_owned();
            let client: usize = q.trim_start_matches('q').parse().unwrap();
            assert_eq!(results[client], format!("answer-{}", r.sequence()));
        }
        server.assert_all_expectations_matched();
        server.shutdown().await;
    }
);

scenario!(an_unscripted_request_surfaces_as_a_mock_error, |f| {
    let server = builder(f)
        .respond_with_text("only one")
        .build()
        .await
        .unwrap();
    let p = provider(f, &server);
    within(p.complete(chat_request("a"), &ctx())).await.unwrap();
    let e = within(p.complete(chat_request("b"), &ctx()))
        .await
        .unwrap_err();
    // The mock answers 501 with a mock_error body; the adapter reports a server error.
    assert!(
        matches!(e.kind(), ProviderErrorKind::Server { status: 501 }),
        "{f:?}: {e:?}"
    );
    assert_eq!(server.mock_errors().len(), 1);
    assert!(
        server.mock_errors()[0].to_string().contains("exhausted"),
        "{}",
        server.mock_errors()[0]
    );
    server.shutdown().await;
});

// ---------------------------------------------------------------------------------------
// Provider-specific behaviour
// ---------------------------------------------------------------------------------------

#[tokio::test]
async fn openai_missing_and_malformed_authorization_get_native_401s() {
    let server = builder(Flavor::OpenAi)
        .respond_with_text("x")
        .build()
        .await
        .unwrap();
    for header in [
        "",
        "Authorization: Basic abc\r\n",
        "Authorization: Bearer wrong-key\r\n",
    ] {
        let req =
            format!("GET /v1/models HTTP/1.1\r\nHost: x\r\n{header}Connection: close\r\n\r\n");
        let r = server_support::raw_exchange(server.local_addr(), &req).await;
        assert_eq!(r.status(), 401, "{header:?}");
        let body: serde_json::Value = serde_json::from_str(&r.body_text()).unwrap();
        assert_eq!(body["error"]["type"], "invalid_request_error");
        assert_eq!(body["error"]["code"], "invalid_api_key");
        assert!(!r.body_text().contains("wrong-key") && !r.body_text().contains(KEY));
    }
    server.shutdown().await;
}

#[tokio::test]
async fn anthropic_requires_the_key_and_the_version_header() {
    let server = builder(Flavor::Anthropic)
        .respond_with_text("x")
        .build()
        .await
        .unwrap();
    let send = |headers: &str| {
        let req =
            format!("GET /v1/models HTTP/1.1\r\nHost: x\r\n{headers}Connection: close\r\n\r\n");
        let addr = server.local_addr();
        async move { server_support::raw_exchange(addr, &req).await }
    };
    let none = send("").await;
    assert_eq!(none.status(), 401);
    let body: serde_json::Value = serde_json::from_str(&none.body_text()).unwrap();
    assert_eq!(
        (body["type"].as_str(), body["error"]["type"].as_str()),
        (Some("error"), Some("authentication_error"))
    );
    assert_eq!(
        send("x-api-key: wrong\r\nanthropic-version: 2023-06-01\r\n")
            .await
            .status(),
        401
    );
    // Right key, no version: a 400 invalid_request_error, like the real API.
    let no_version = send("x-api-key: test-key\r\n").await;
    assert_eq!(no_version.status(), 400);
    assert!(no_version.body_text().contains("anthropic-version"));
    assert_eq!(
        send("x-api-key: test-key\r\nanthropic-version: 2023-06-01\r\n")
            .await
            .status(),
        200
    );
    server.shutdown().await;
}

#[tokio::test]
async fn anthropic_models_are_paginated_through_the_adapter() {
    let ids: Vec<String> = (0..7).map(|i| format!("claude-model-{i}")).collect();
    let server = builder(Flavor::Anthropic)
        .models(ids.clone())
        .build()
        .await
        .unwrap();
    // The adapter asks for limit=1000; force several pages by checking the route directly.
    let page = server_support::raw_exchange(
        server.local_addr(),
        "GET /v1/models?limit=3 HTTP/1.1\r\nHost: x\r\nx-api-key: test-key\r\nanthropic-version: 2023-06-01\r\nConnection: close\r\n\r\n",
    )
    .await;
    let body: serde_json::Value = serde_json::from_str(&page.body_text()).unwrap();
    assert_eq!(body["data"].as_array().unwrap().len(), 3);
    assert_eq!(body["has_more"], true);
    assert_eq!(body["last_id"], "claude-model-2");
    let all = within(anthropic_provider(&server).list_models(&ctx()))
        .await
        .unwrap();
    assert_eq!(all.len(), 7);
    server.shutdown().await;
}

#[tokio::test]
async fn openai_model_lookup_by_path_parameter() {
    let server = builder(Flavor::OpenAi)
        .models(["gpt-4o"])
        .build()
        .await
        .unwrap();
    let get = |path: &str| {
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer test-key\r\nConnection: close\r\n\r\n"
        );
        let addr = server.local_addr();
        async move { server_support::raw_exchange(addr, &req).await }
    };
    let found = get("/v1/models/gpt-4o").await;
    assert_eq!(found.status(), 200);
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&found.body_text()).unwrap()["id"],
        "gpt-4o"
    );
    let missing = get("/v1/models/nope").await;
    assert_eq!(missing.status(), 404);
    assert!(missing.body_text().contains("model_not_found"));
    server.shutdown().await;
}

#[tokio::test]
async fn openai_without_a_key_requirement_accepts_anonymous_requests() {
    let server = MockedProviderServer::builder()
        .openai()
        .respond_with_text("open")
        .build()
        .await
        .unwrap();
    let p = craft_provider::OpenAiCompatibleProvider::local_builder()
        .base_url(server.openai_base_url())
        .transport(server_support::transport())
        .build()
        .unwrap();
    assert_eq!(
        within(p.complete(chat_request("x"), &ctx()))
            .await
            .unwrap()
            .text(),
        "open"
    );
    assert!(
        server
            .request(0)
            .request()
            .unwrap()
            .header("authorization")
            .is_none()
    );
    server.shutdown().await;
}

#[tokio::test]
async fn repeat_last_answer_keeps_serving() {
    let server = builder(Flavor::OpenAi)
        .respond_with_text("again")
        .repeat_last_answer()
        .build()
        .await
        .unwrap();
    let p = provider(Flavor::OpenAi, &server);
    for _ in 0..3 {
        assert_eq!(
            within(p.complete(chat_request("x"), &ctx()))
                .await
                .unwrap()
                .text(),
            "again"
        );
    }
    server.shutdown().await;
}

#[tokio::test]
async fn streaming_against_a_json_answer_fails_like_a_misbehaving_provider() {
    let server = builder(Flavor::OpenAi)
        .respond_with_text("not a stream")
        .build()
        .await
        .unwrap();
    let p = provider(Flavor::OpenAi, &server);
    let outcome = within(async {
        let s = p.stream(chat_request("x"), &ctx()).await?;
        s.collect_response().await
    })
    .await;
    assert!(outcome.is_err(), "a JSON body is not an SSE stream");
    server.shutdown().await;
}

#[tokio::test]
async fn hang_step_in_a_raw_spec_is_cut_by_the_adapter_s_idle_timeout() {
    let server = builder(Flavor::OpenAi)
        .respond_with_spec(
            ResponseSpec::stream(
                200,
                vec![
                    StreamStep::chunk("data: {\"choices\":[]}\n\n"),
                    StreamStep::Hang,
                ],
            )
            .with_content_type("text/event-stream"),
        )
        .build()
        .await
        .unwrap();
    let timeouts = Timeouts {
        response: Duration::from_secs(5),
        stream_idle: Duration::from_millis(150),
        total: None,
    };
    let p = provider_with(Flavor::OpenAi, &server, KEY, timeouts);
    let stream = within(p.stream(chat_request("x"), &ctx())).await.unwrap();
    let e = within(stream.collect_response()).await.unwrap_err();
    assert_eq!(e.kind(), &ProviderErrorKind::Timeout, "{e:?}");
    server.shutdown().await;
}

#[tokio::test]
async fn one_scenario_script_drives_both_mocked_provider_and_the_server() {
    use craft_provider_testing::provider::{MockResponse, MockToolCall, MockedProvider};
    use craft_provider_testing::server::emulation::Reply as ServerReply;

    let script = MockResponse::text("Checking.")
        .with_tool_call(
            MockToolCall::new("call_1", "get_weather").arguments(json!({"city": "Oslo"})),
        )
        .usage_tokens(40, 12);

    // Runtime level: MockedProvider answers directly.
    let mock = MockedProvider::builder()
        .respond_with(script.clone())
        .build()
        .unwrap();
    let direct = within(mock.complete(chat_request("w"), &ctx()))
        .await
        .unwrap();

    // HTTP level: the same script, rendered as each provider's wire format.
    let reply = within(ServerReply::from_mock_response(&script))
        .await
        .unwrap();
    for f in FLAVORS {
        let server = builder(f)
            .respond_with_reply(reply.clone())
            .stream_reply(reply.clone())
            .build()
            .await
            .unwrap();
        let p = provider(f, &server);
        let complete = within(p.complete(chat_request("w"), &ctx())).await.unwrap();
        let streamed = within(async {
            p.stream(chat_request("w"), &ctx())
                .await
                .unwrap()
                .collect_response()
                .await
        })
        .await
        .unwrap();
        for over_http in [&complete, &streamed] {
            assert_eq!(over_http.text(), direct.text(), "{f:?}");
            assert_eq!(over_http.tool_calls(), direct.tool_calls(), "{f:?}");
            assert_eq!(over_http.finish_reason, direct.finish_reason, "{f:?}");
            let (a, b) = (
                over_http.usage.as_ref().unwrap(),
                direct.usage.as_ref().unwrap(),
            );
            assert_eq!(
                (a.input_tokens, a.output_tokens),
                (b.input_tokens, b.output_tokens)
            );
        }
        server.shutdown().await;
    }
}

#[tokio::test]
async fn custom_routes_override_the_preset_but_not_the_api_key_guard() {
    let server = builder(Flavor::OpenAi)
        .route("GET", "/v1/models")
        .any_times()
        .respond_with_json(
            200,
            json!({"object": "list", "data": [{"id": "custom-model"}]}),
        )
        .build()
        .await
        .unwrap();
    let get = |auth: &str| {
        let req = format!("GET /v1/models HTTP/1.1\r\nHost: x\r\n{auth}Connection: close\r\n\r\n");
        let addr = server.local_addr();
        async move { server_support::raw_exchange(addr, &req).await }
    };
    let anonymous = get("").await;
    assert_eq!(anonymous.status(), 401, "the guard comes first");
    let authed = get("Authorization: Bearer test-key\r\n").await;
    assert!(
        authed.body_text().contains("custom-model"),
        "custom route beats the preset"
    );
    server.shutdown().await;
}
