//! Secret redaction in Debug, Display and diagnostics.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::time::Duration;

use common_support::DUMMY_KEY;
use craft_provider::Headers;
use craft_provider_testing::common::{
    Diagnostics, IncomingRequest, MockEngine, MockError, RequestMatcher, ResponseSpec,
    is_sensitive_name, redacted_url, truncate_chars,
};
use serde_json::json;

fn secret_request() -> craft_provider_testing::common::RecordedRequest {
    let mut headers = Headers::new();
    headers.insert("Authorization", format!("Bearer {DUMMY_KEY}"));
    headers.insert("x-api-key", DUMMY_KEY);
    headers.insert("Cookie", format!("session={DUMMY_KEY}"));
    headers.insert("X-Custom-Token", DUMMY_KEY);
    headers.insert("x-note", "plain-note");
    headers.insert_sensitive("x-opaque", DUMMY_KEY);
    IncomingRequest::parse(
        "POST",
        &format!("https://user:{DUMMY_KEY}@api.example.test/v1/x?api_key={DUMMY_KEY}&q=visible"),
    )
    .unwrap()
    .with_headers(headers)
    .with_json_body(&json!({"prompt": "very private prompt text"}))
    .record(3, Duration::from_millis(12))
}

fn assert_clean(label: &str, text: &str) {
    assert!(!text.contains(DUMMY_KEY), "{label} leaked the key: {text}");
    assert!(
        !text.contains("very private prompt"),
        "{label} leaked the body: {text}"
    );
}

#[test]
fn name_rules() {
    for n in [
        "authorization",
        "Proxy-Authorization",
        "x-api-key",
        "api-key",
        "cookie",
        "set-cookie",
        "x-auth-token",
        "client_secret",
        "x-goog-api-key",
        "apikey",
    ] {
        assert!(is_sensitive_name(n), "{n}");
    }
    for n in [
        "content-type",
        "accept",
        "x-request-id",
        "user-agent",
        "stream",
    ] {
        assert!(!is_sensitive_name(n), "{n}");
    }
}

#[test]
fn recorded_request_debug_and_display_never_leak() {
    let r = secret_request();
    assert_clean("Debug", &format!("{r:?}"));
    assert_clean("Debug#", &format!("{r:#?}"));
    assert_clean("Display", &r.to_string());
    assert_clean("redacted_url", &r.redacted_url());
    let dbg = format!("{r:?}");
    assert!(dbg.contains("q"), "non-sensitive query stays visible");
    assert!(dbg.contains("visible"));
    assert!(dbg.contains("plain-note"));
    assert!(dbg.contains("[REDACTED]"));
    assert!(
        !r.redacted_url().contains("user:"),
        "URL credentials removed"
    );
}

#[test]
fn raw_access_is_explicit() {
    let r = secret_request();
    let h = r.header("authorization").unwrap();
    assert!(h.is_sensitive());
    assert_clean("HeaderValue Display", &h.to_string());
    assert_clean("HeaderValue Debug", &format!("{h:?}"));
    assert_eq!(h.expose(), format!("Bearer {DUMMY_KEY}"));
    assert!(
        r.header("x-opaque").unwrap().is_sensitive(),
        "insert_sensitive is honoured"
    );
    assert!(!r.header("x-note").unwrap().is_sensitive());
    assert_eq!(r.header("x-note").unwrap().to_string(), "plain-note");
    // Raw getters stay raw.
    assert!(r.url().as_str().contains(DUMMY_KEY));
    assert_eq!(r.headers_raw().get("x-api-key"), Some(DUMMY_KEY));
    assert_clean("redacted_headers", &format!("{:?}", r.redacted_headers()));
}

#[test]
fn diagnostics_render_request_hides_body_by_default() {
    let r = secret_request();
    let d = Diagnostics::new();
    d.register_secret(DUMMY_KEY);
    let text = d.render_request(&r);
    assert_clean("render_request", &text);
    assert!(text.contains("body:") && text.contains("bytes (not shown)"));
    assert!(text.contains("x-note: plain-note"));
}

#[test]
fn diagnostics_bodies_are_opt_in_redacted_and_truncated() {
    let key = DUMMY_KEY;
    let r = IncomingRequest::parse("POST", "http://x.test/p")
        .unwrap()
        .with_body(format!(
            "prompt text containing {key} and more {}",
            "x".repeat(2000)
        ))
        .record(0, Duration::ZERO);
    let d = Diagnostics::new().with_bodies().with_max_body_chars(60);
    d.register_secret(key);
    let text = d.render_request(&r);
    assert!(text.contains("prompt text"));
    assert!(!text.contains(key), "{text}");
    assert!(text.contains("...(+"), "truncated: {text}");
    assert!(text.len() < 600);
}

#[test]
fn builtin_rules_scrub_credential_shapes_without_registration() {
    let d = Diagnostics::new();
    let out = d.redact("Authorization: Bearer abcdefghijklmnopqrstuvwxyz0123456789");
    assert!(!out.contains("abcdefghijklmnop"), "{out}");
}

#[test]
fn mock_error_display_and_transport_message_never_leak() {
    let engine = MockEngine::builder()
        .expect_request()
        .method("GET")
        .path("/models")
        .header("x-api-key", DUMMY_KEY)
        .respond_with_empty(200)
        .build();
    let incoming = IncomingRequest::parse(
        "POST",
        &format!("https://api.example.test/v1/x?api_key={DUMMY_KEY}"),
    )
    .unwrap()
    .with_header("authorization", format!("Bearer {DUMMY_KEY}"))
    .with_header("x-api-key", DUMMY_KEY)
    .with_json_body(&json!({"prompt": "very private prompt text"}));
    let err = engine.handle(incoming).outcome.unwrap_err();
    assert!(matches!(err, MockError::UnexpectedRequest { .. }));
    assert_clean("MockError Display", &err.to_string());
    assert_clean("MockError Debug", &format!("{err:?}"));
    assert_clean("summary", &err.summary());
    assert_clean("engine Debug", &format!("{engine:?}"));
    assert_clean("render_error", &engine.diagnostics().render_error(&err));
    // The expected (test-authored) sensitive header value is redacted too.
    assert!(err.to_string().contains("[REDACTED]"), "{err}");
}

#[test]
fn matcher_describe_redacts_expected_secret_values() {
    let m = RequestMatcher::new()
        .header("Authorization", format!("Bearer {DUMMY_KEY}"))
        .query("api_key", DUMMY_KEY)
        .url(format!("https://h.test/p?api_key={DUMMY_KEY}"));
    assert_clean("describe", &m.describe());
    assert_clean("Debug", &format!("{m:?}"));
}

#[test]
fn panic_message_of_assert_helpers_is_redacted() {
    let engine = MockEngine::builder()
        .expect_request()
        .header("authorization", format!("Bearer {DUMMY_KEY}"))
        .respond_with_empty(200)
        .build();
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        engine.assert_all_expectations_matched();
    }));
    let payload = r.unwrap_err();
    let msg = payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(ToString::to_string))
        .unwrap();
    assert_clean("panic", &msg);
    assert!(msg.contains("not met"));
}

#[test]
fn redacted_url_handles_odd_urls() {
    let u = url::Url::parse("http://h.test").unwrap();
    assert_eq!(redacted_url(&u), "http://h.test/");
    let u = url::Url::parse("http://h.test/a?token=abc&x=1&token=def#frag").unwrap();
    assert_eq!(
        redacted_url(&u),
        "http://h.test/a?token=[REDACTED]&x=1&token=[REDACTED]"
    );
    assert_eq!(truncate_chars("héllo", 2), "hé...(+3 chars)");
    assert_eq!(truncate_chars("hi", 2), "hi");
}

#[test]
fn response_spec_debug_hides_body_content() {
    let s = ResponseSpec::json(200, json!({"secret": "response-body-secret-value"}))
        .with_header("x-api-key", "response-header-secret");
    let dbg = format!("{s:?}");
    assert!(!dbg.contains("response-body-secret-value"));
    assert!(!dbg.contains("response-header-secret"));
}
