//! The reusable request assertions (PRD 03 §6.7): they pass for correct requests, fail with
//! actionable diagnostics for wrong ones, and never print secrets or bodies.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use craft_provider_testing::common::RequestMatcher;
use craft_provider_testing::server::{MockedProviderServer, RequestAssertions};
use serde_json::json;
use server_support::{get_request, raw_exchange};

/// A permissive server that has recorded one POST with the given JSON body and headers.
async fn server_with_request(
    body: &serde_json::Value,
    extra_headers: &str,
) -> MockedProviderServer {
    let server = MockedProviderServer::builder()
        .permissive()
        .redact_secret("hunter2-secret")
        .build()
        .await
        .unwrap();
    let text = body.to_string();
    let req = format!(
        "POST /v1/chat/completions?stream=true&api_key=hunter2-secret HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Type: application/json; charset=utf-8\r\n{extra_headers}Content-Length: {}\r\n\r\n{text}",
        text.len()
    );
    raw_exchange(server.local_addr(), &req).await;
    server
}

fn openai_body() -> serde_json::Value {
    json!({
        "model": "gpt-4o",
        "stream": true,
        "temperature": 0.25,
        "max_completion_tokens": 100,
        "messages": [
            {"role": "system", "content": "You are terse."},
            {"role": "user", "content": [{"type": "text", "text": "What is the weather in Oslo?"}]},
            {"role": "assistant", "content": null, "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "get_weather", "arguments": "{}"}}]},
            {"role": "tool", "tool_call_id": "c1", "content": "12C, cloudy"}
        ],
        "tools": [{"type": "function", "function": {"name": "get_weather", "parameters": {}}}]
    })
}

fn anthropic_body() -> serde_json::Value {
    json!({
        "model": "claude-x",
        "max_tokens": 64,
        "system": [{"type": "text", "text": "You are terse."}],
        "messages": [
            {"role": "user", "content": "What is the weather in Oslo?"},
            {"role": "assistant", "content": [{"type": "tool_use", "id": "c1", "name": "get_weather", "input": {}}]},
            {"role": "user", "content": [{"type": "tool_result", "tool_use_id": "c1", "content": "12C, cloudy"}]}
        ],
        "tools": [{"name": "get_weather", "description": "d", "input_schema": {}}]
    })
}

#[tokio::test]
async fn passing_assertions_chain() {
    let server = server_with_request(
        &openai_body(),
        "Authorization: Bearer test-key\r\nX-Trace: t1\r\n",
    )
    .await;
    server.assert_request_count(1);
    server
        .request(0)
        .assert_method("post")
        .assert_path("/v1/chat/completions")
        .assert_query("stream", "true")
        .assert_header("x-trace", "t1")
        .assert_header_present("authorization")
        .assert_bearer_token("test-key")
        .assert_content_type("application/json")
        .assert_model("gpt-4o")
        .assert_streaming(true)
        .assert_messages_contain("system", "terse")
        .assert_messages_contain("user", "weather in Oslo")
        .assert_messages_contain("tool", "12C")
        .assert_tools(&["get_weather"])
        .assert_param("temperature", &json!(0.25))
        .assert_param("/max_completion_tokens", &json!(100))
        .assert_json_contains(&json!({"messages": [{"role": "system"}, {"role": "user"}]}))
        .assert_json_pointer("/messages/3/tool_call_id", &json!("c1"))
        .assert_matches(
            &RequestMatcher::new()
                .method("POST")
                .header_present("x-trace"),
        );
    server.last().assert_model("gpt-4o");
    server.shutdown().await;
}

#[tokio::test]
async fn anthropic_shapes_are_understood() {
    let server = server_with_request(&anthropic_body(), "x-api-key: test-key\r\n").await;
    server
        .request(0)
        .assert_api_key("x-api-key", "test-key")
        .assert_model("claude-x")
        .assert_messages_contain("system", "terse") // top-level `system` blocks
        .assert_messages_contain("user", "weather in Oslo")
        .assert_messages_contain("tool", "12C, cloudy") // tool_result blocks
        .assert_tools(&["get_weather"])
        .assert_param("max_tokens", &json!(64));
    server.shutdown().await;
}

#[tokio::test]
async fn failures_are_structured_and_actionable() {
    let server = server_with_request(&openai_body(), "Authorization: Bearer test-key\r\n").await;
    let r = server.request(0);

    let e = r.check_method("GET").unwrap_err();
    assert!(e.message().contains("expected method GET, got POST"), "{e}");
    assert!(
        e.message()
            .contains("request #0 (POST /v1/chat/completions)"),
        "{e}"
    );

    let e = r.check_path("/v1/messages").unwrap_err();
    assert!(e.message().contains("/v1/messages") && e.message().contains("/v1/chat/completions"));

    let e = r.check_model("other").unwrap_err();
    assert!(
        e.message().contains("expected model `other`, got `gpt-4o`"),
        "{e}"
    );

    let e = r
        .check_messages_contain("user", "never said this")
        .unwrap_err();
    assert!(e.message().contains("no `user` message contains"), "{e}");
    assert!(e.message().contains("roles"), "lists structure: {e}");
    assert!(
        !e.message().contains("weather in Oslo"),
        "message content is never printed: {e}"
    );

    let e = r.check_tools(&["get_weather", "get_time"]).unwrap_err();
    assert!(
        e.message().contains("get_time") && e.message().contains("declared"),
        "{e}"
    );

    let e = r.check_param("temperature", &json!(0.9)).unwrap_err();
    assert!(
        e.message().contains("0.9") && e.message().contains("0.25"),
        "numbers are echoed: {e}"
    );

    let e = r.check_content_type("text/plain").unwrap_err();
    assert!(e.message().contains("text/plain") && e.message().contains("application/json"));

    let e = r.check_header_present("x-missing").unwrap_err();
    assert!(e.message().contains("x-missing"));
    let e = r.check_query("stream", "false").unwrap_err();
    assert!(e.message().contains("stream"));
    server.shutdown().await;
}

#[tokio::test]
async fn secrets_and_bodies_never_appear_in_failure_messages() {
    let body = json!({"model": "gpt-4o", "messages": [{"role": "user", "content": "hunter2-secret is my password"}]});
    let server = server_with_request(
        &body,
        "Authorization: Bearer test-key\r\nX-Api-Key: hunter2-secret\r\n",
    )
    .await;
    let r = server.request(0);

    let failures = [
        r.check_bearer_token("not-the-key").unwrap_err(),
        r.check_api_key("x-api-key", "not-the-key").unwrap_err(),
        r.check_header("authorization", "Bearer not-the-key")
            .unwrap_err(),
        r.check_header("x-api-key", "not-the-key").unwrap_err(),
        r.check_query("api_key", "other").unwrap_err(),
        r.check_json_contains(&json!({"messages": [{"role": "assistant"}]}))
            .unwrap_err(),
        r.check_json_pointer("/messages/0/content", &json!("a different password"))
            .unwrap_err(),
        r.check_messages_contain("user", "hunter2-secret and more")
            .unwrap_err(),
    ];
    for f in &failures {
        for secret in [
            "test-key",
            "not-the-key",
            "hunter2-secret",
            "different password",
        ] {
            assert!(!f.message().contains(secret), "leaked `{secret}` in: {f}");
        }
    }
    // Credentials are compared without being printed, and the diagnostic says so.
    assert!(
        failures[0].message().contains("[REDACTED]"),
        "{}",
        failures[0]
    );
    server.shutdown().await;
}

#[tokio::test]
async fn missing_request_and_invalid_json_are_reported() {
    let server = MockedProviderServer::builder()
        .permissive()
        .build()
        .await
        .unwrap();
    let none = server.request(0);
    assert!(none.request().is_none());
    let e = none.check_model("x").unwrap_err();
    assert!(
        e.message()
            .contains("no recorded request at index 0 (0 recorded)"),
        "{e}"
    );

    raw_exchange(
        server.local_addr(),
        "POST /x HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 5\r\n\r\n{nope",
    )
    .await;
    let e = server.request(0).check_model("x").unwrap_err();
    assert!(e.message().contains("not valid JSON"), "{e}");
    assert!(!e.message().contains("{nope"), "{e}");
    server.shutdown().await;
}

#[tokio::test]
#[should_panic(expected = "expected model `other`, got `gpt-4o`")]
async fn the_assert_forms_panic_with_the_diagnostic() {
    let server = server_with_request(&openai_body(), "").await;
    server.request(0).assert_model("other");
}

#[tokio::test]
async fn request_ordering_and_counting() {
    let server = MockedProviderServer::builder()
        .permissive()
        .build()
        .await
        .unwrap();
    for path in ["/a", "/b", "/a", "/c"] {
        raw_exchange(server.local_addr(), &get_request(path)).await;
    }
    let at = |p: &str| RequestMatcher::new().path(p);
    server.assert_requests_in_order(&[at("/a"), at("/b"), at("/c")]);
    server.assert_requests_in_order(&[at("/b"), at("/a")]);
    server.assert_requests_in_order(&[]);
    // `/c` came last: nothing may follow it.
    let e = server
        .check_requests_in_order(&[at("/c"), at("/a")])
        .unwrap_err();
    assert!(
        e.message().contains("ordering violated") && e.message().contains("arrived before"),
        "{e}"
    );
    let e = server.check_requests_in_order(&[at("/nope")]).unwrap_err();
    assert!(e.message().contains("matches no recorded request"), "{e}");
    server.assert_request_count_matching(&at("/a"), 2);
    server.assert_request_count_matching(&at("/b"), 1);
    server.assert_request_count_matching(&RequestMatcher::new().method("DELETE"), 0);
    server.shutdown().await;
}

#[tokio::test]
#[should_panic(expected = "request count mismatch: expected 2, actual 1")]
async fn request_count_failure_is_the_engine_diagnostic() {
    let server = server_with_request(&json!({}), "").await;
    server.assert_request_count(2);
}

#[tokio::test]
async fn debug_output_of_the_server_and_assertions_is_safe() {
    let server = MockedProviderServer::builder()
        .openai()
        .require_api_key("test-key-0123456789")
        .respond_with_text("x")
        .build()
        .await
        .unwrap();
    assert!(!format!("{server:?}").contains("test-key-0123456789"));
    let builder = MockedProviderServer::builder()
        .openai()
        .require_api_key("test-key-0123456789");
    let dump = format!("{builder:?}");
    assert!(!dump.contains("test-key-0123456789"), "{dump}");
    assert!(dump.contains("[REDACTED]"));
    let view: RequestAssertions = server.request(0);
    assert!(!format!("{view:?}").contains("test-key-0123456789"));
    server.shutdown().await;
}
