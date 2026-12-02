//! Request matching: method, URL, path, query, headers, JSON, raw body, sequence, custom.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::time::Duration;

use common_support::{recorded, recorded_json};
use craft_provider_testing::common::{
    IncomingRequest, MatchOutcome, RequestMatcher, glob_match, json_subset_diff,
};
use serde_json::json;

fn full() -> craft_provider_testing::common::RecordedRequest {
    IncomingRequest::parse(
        "POST",
        "https://api.example.test/v1/chat/completions?a=1&b=2&a=3",
    )
    .unwrap()
    .with_header("Content-Type", "application/json")
    .with_header("X-Team", "craft-blue")
    .with_json_body(&json!({
        "model": "mock-model",
        "stream": true,
        "messages": [
            {"role": "system", "content": "be brief"},
            {"role": "user", "content": "hi"}
        ],
        "tools": [{"type": "function", "function": {"name": "get_weather"}}]
    }))
    .record(7, Duration::from_millis(5))
}

#[test]
fn empty_matcher_matches_everything() {
    assert!(RequestMatcher::new().matches(&recorded("GET", "http://x.test/")));
    assert!(RequestMatcher::any().is_empty());
    assert_eq!(RequestMatcher::new().describe(), "any request");
}

#[test]
fn method_is_case_insensitive() {
    let r = full();
    assert!(RequestMatcher::new().method("POST").matches(&r));
    assert!(RequestMatcher::new().method("post").matches(&r));
    assert!(!RequestMatcher::new().method("GET").matches(&r));
}

#[test]
fn full_url_matching() {
    let r = full();
    assert!(
        RequestMatcher::new()
            .url("https://api.example.test/v1/chat/completions?a=1&b=2&a=3")
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .url("https://api.example.test/v1/chat/completions")
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .url("https://other.test/v1/chat/completions?a=1&b=2&a=3")
            .matches(&r)
    );
}

#[test]
fn path_exact_prefix_glob() {
    let r = full();
    assert!(
        RequestMatcher::new()
            .path("/v1/chat/completions")
            .matches(&r)
    );
    assert!(!RequestMatcher::new().path("/v1/chat").matches(&r));
    assert!(
        !RequestMatcher::new()
            .path("/v1/chat/completions/")
            .matches(&r)
    );
    assert!(RequestMatcher::new().path_prefix("/v1/chat").matches(&r));
    assert!(!RequestMatcher::new().path_prefix("/v2").matches(&r));
    assert!(
        RequestMatcher::new()
            .path_glob("/v1/*/completions")
            .matches(&r)
    );
    assert!(RequestMatcher::new().path_glob("/v1/**").matches(&r));
    assert!(!RequestMatcher::new().path_glob("/v1/*").matches(&r));
    assert!(!RequestMatcher::new().path_glob("/v2/**").matches(&r));
}

#[test]
fn glob_edge_cases() {
    assert!(glob_match("", ""));
    assert!(!glob_match("", "a"));
    assert!(glob_match("*", ""));
    assert!(glob_match("**", "/a/b/c"));
    assert!(glob_match("/a/*/c/*", "/a/b/c/d"));
    assert!(!glob_match("/a/*/c", "/a/b/x/c"));
    assert!(glob_match("/a/**/c", "/a/b/x/c"));
    assert!(glob_match("/v?/x", "/v1/x"));
    assert!(!glob_match("/v?/x", "/v//x"));
    assert!(glob_match("/models/*:generate", "/models/gemini:generate"));
    assert!(glob_match("a*b*c", "aXXbYYc"));
    assert!(!glob_match("a*b*c", "aXXbYY"));
    // Regex metacharacters are literal.
    assert!(glob_match("/a.b(c)", "/a.b(c)"));
    assert!(!glob_match("/a.b", "/aXb"));
}

#[test]
fn query_exact_present_absent_and_repeated() {
    let r = full();
    assert!(RequestMatcher::new().query("b", "2").matches(&r));
    assert!(RequestMatcher::new().query("a", "1").matches(&r));
    assert!(
        RequestMatcher::new().query("a", "3").matches(&r),
        "repeated names: any value"
    );
    assert!(!RequestMatcher::new().query("a", "2").matches(&r));
    assert!(RequestMatcher::new().query_present("a").matches(&r));
    assert!(!RequestMatcher::new().query_present("z").matches(&r));
    assert!(RequestMatcher::new().query_absent("z").matches(&r));
    assert!(!RequestMatcher::new().query_absent("a").matches(&r));
    assert_eq!(
        r.query(),
        &[
            ("a".to_owned(), "1".to_owned()),
            ("b".to_owned(), "2".to_owned()),
            ("a".to_owned(), "3".to_owned())
        ],
        "query order and repetition are preserved"
    );
}

#[test]
fn query_values_are_percent_decoded() {
    let r = recorded("GET", "http://x.test/p?q=hello%20world&e=a%2Bb");
    assert!(RequestMatcher::new().query("q", "hello world").matches(&r));
    assert!(RequestMatcher::new().query("e", "a+b").matches(&r));
}

#[test]
fn header_exact_present_absent_contains_case_insensitive_names() {
    let r = full();
    assert!(
        RequestMatcher::new()
            .header("content-type", "application/json")
            .matches(&r)
    );
    assert!(
        RequestMatcher::new()
            .header("CONTENT-TYPE", "application/json")
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .header("content-type", "text/plain")
            .matches(&r)
    );
    assert!(RequestMatcher::new().header_present("x-team").matches(&r));
    assert!(!RequestMatcher::new().header_present("x-none").matches(&r));
    assert!(RequestMatcher::new().header_absent("x-none").matches(&r));
    assert!(!RequestMatcher::new().header_absent("X-Team").matches(&r));
    assert!(
        RequestMatcher::new()
            .header_contains("x-team", "blue")
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .header_contains("x-team", "red")
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .header_contains("x-none", "")
            .matches(&r)
    );
}

#[test]
fn json_body_equality_is_exact() {
    let r = recorded_json("POST", "http://x.test/", &json!({"a": 1, "b": [1, 2]}));
    assert!(
        RequestMatcher::new()
            .json_body(json!({"b": [1, 2], "a": 1}))
            .matches(&r)
    );
    assert!(!RequestMatcher::new().json_body(json!({"a": 1})).matches(&r));
    assert!(
        !RequestMatcher::new()
            .json_body(json!({"a": 1, "b": [2, 1]}))
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_body(json!({"a": 1, "b": [1, 2], "c": 0}))
            .matches(&r)
    );
}

#[test]
fn json_body_contains_objects_subset() {
    let r = full();
    assert!(
        RequestMatcher::new()
            .json_body_contains(json!({}))
            .matches(&r)
    );
    assert!(
        RequestMatcher::new()
            .json_body_contains(json!({"model": "mock-model"}))
            .matches(&r)
    );
    assert!(
        RequestMatcher::new()
            .json_body_contains(json!({"model": "mock-model", "stream": true}))
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_body_contains(json!({"model": "other"}))
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_body_contains(json!({"absent": null}))
            .matches(&r)
    );
    assert!(
        RequestMatcher::new()
            .json_body_contains(json!({"tools": [{"function": {"name": "get_weather"}}]}))
            .matches(&r)
    );
}

#[test]
fn json_body_contains_arrays_are_ordered_subsequences() {
    let r = full();
    // One element of several.
    assert!(
        RequestMatcher::new()
            .json_body_contains(json!({"messages": [{"role": "user"}]}))
            .matches(&r)
    );
    // In order, non contiguous.
    assert!(
        RequestMatcher::new()
            .json_body_contains(json!({"messages": [{"role": "system"}, {"role": "user"}]}))
            .matches(&r)
    );
    // Out of order does not match.
    assert!(
        !RequestMatcher::new()
            .json_body_contains(json!({"messages": [{"role": "user"}, {"role": "system"}]}))
            .matches(&r)
    );
    // Too many expected elements.
    assert!(
        !RequestMatcher::new()
            .json_body_contains(json!({"messages": [{"role": "user"}, {"role": "user"}]}))
            .matches(&r)
    );
    // Empty array matches any array.
    assert!(
        RequestMatcher::new()
            .json_body_contains(json!({"messages": []}))
            .matches(&r)
    );
    // Type confusion.
    assert!(
        !RequestMatcher::new()
            .json_body_contains(json!({"messages": {}}))
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_body_contains(json!({"model": ["mock-model"]}))
            .matches(&r)
    );
}

#[test]
fn json_body_contains_null_requires_the_key() {
    let with_null = recorded_json("POST", "http://x.test/", &json!({"a": null}));
    let without = recorded_json("POST", "http://x.test/", &json!({}));
    let m = RequestMatcher::new().json_body_contains(json!({"a": null}));
    assert!(m.matches(&with_null));
    assert!(!m.matches(&without));
}

#[test]
fn json_pointer_and_presence() {
    let r = full();
    assert!(
        RequestMatcher::new()
            .json_pointer("/model", json!("mock-model"))
            .matches(&r)
    );
    assert!(
        RequestMatcher::new()
            .json_pointer("/messages/1/role", json!("user"))
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_pointer("/messages/1/role", json!("tool"))
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_pointer("/messages/9/role", json!("user"))
            .matches(&r)
    );
    assert!(
        RequestMatcher::new()
            .json_pointer_present("/stream")
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_pointer_present("/nope")
            .matches(&r)
    );
    assert!(
        !RequestMatcher::new()
            .json_pointer("not-a-pointer", json!(1))
            .matches(&r)
    );
}

#[test]
fn json_criteria_on_non_json_body_mismatch_with_reason() {
    let r = IncomingRequest::parse("POST", "http://x.test/")
        .unwrap()
        .with_body("not json at all")
        .record(0, Duration::ZERO);
    for m in [
        RequestMatcher::new().json_body(json!({})),
        RequestMatcher::new().json_body_contains(json!({})),
        RequestMatcher::new().json_pointer("/a", json!(1)),
        RequestMatcher::new().json_pointer_present("/a"),
    ] {
        let outcome = m.explain(&r);
        assert!(!outcome.is_match());
        assert!(outcome.reasons()[0].detail.contains("not valid JSON"));
    }
}

#[test]
fn raw_body_equality_contains_empty() {
    let r = IncomingRequest::parse("POST", "http://x.test/")
        .unwrap()
        .with_body(&b"hello world"[..])
        .record(0, Duration::ZERO);
    assert!(RequestMatcher::new().body(&b"hello world"[..]).matches(&r));
    assert!(!RequestMatcher::new().body(&b"hello"[..]).matches(&r));
    assert!(RequestMatcher::new().body_contains(&b"o w"[..]).matches(&r));
    assert!(RequestMatcher::new().body_contains(&b""[..]).matches(&r));
    assert!(!RequestMatcher::new().body_contains(&b"xyz"[..]).matches(&r));
    assert!(!RequestMatcher::new().body_empty().matches(&r));
    assert!(
        RequestMatcher::new()
            .body_empty()
            .matches(&recorded("GET", "http://x.test/"))
    );
}

#[test]
fn request_sequence_matching() {
    let r = full();
    assert!(RequestMatcher::new().request_sequence(7).matches(&r));
    assert!(!RequestMatcher::new().request_sequence(0).matches(&r));
}

#[test]
fn custom_predicates_compose_with_and() {
    let r = full();
    let big = RequestMatcher::new().predicate("body > 10 bytes", |req| req.body().len() > 10);
    let tiny = RequestMatcher::new().predicate("body < 2 bytes", |req| req.body().len() < 2);
    assert!(big.matches(&r));
    assert!(!tiny.matches(&r));
    let both = RequestMatcher::new().method("POST").and(big.clone());
    assert!(both.matches(&r));
    assert_eq!(both.len(), 2);
    assert!(!both.and(tiny).matches(&r));
}

#[test]
fn explain_reports_every_failed_criterion_without_short_circuit() {
    let r = full();
    let m = RequestMatcher::new()
        .method("GET")
        .path("/other")
        .header("x-team", "craft-red")
        .json_pointer("/model", json!("x"))
        .query_present("a"); // satisfied
    let MatchOutcome::Mismatch { reasons } = m.explain(&r) else {
        panic!("expected mismatch");
    };
    assert_eq!(reasons.len(), 4);
    assert!(reasons[0].criterion.contains("method"));
    assert!(reasons[0].detail.contains("POST"));
    assert!(reasons[1].detail.contains("/v1/chat/completions"));
    assert!(reasons[2].detail.contains("craft-blue"));
}

#[test]
fn explain_never_leaks_json_values_or_sensitive_headers() {
    let secret = "super-secret-bearer-value-123";
    let r = IncomingRequest::parse("POST", "http://x.test/p?api_key=querysecret-123456")
        .unwrap()
        .with_header("Authorization", format!("Bearer {secret}"))
        .with_header("x-api-key", secret)
        .with_json_body(&json!({"prompt": "my confidential prompt"}))
        .record(0, Duration::ZERO);
    let m = RequestMatcher::new()
        .header("authorization", "Bearer something-else")
        .header("x-api-key", "other")
        .query("api_key", "other-query")
        .json_body(json!({"prompt": "different"}))
        .json_body_contains(json!({"prompt": "different"}))
        .json_pointer("/prompt", json!("different"));
    let text = format!("{:?} | {}", m.explain(&r), m.describe());
    assert!(!text.contains(secret), "{text}");
    assert!(!text.contains("querysecret"), "{text}");
    assert!(!text.contains("something-else"), "{text}");
    assert!(!text.contains("confidential"), "{text}");
    assert!(!text.contains("different"), "{text}");
    assert!(text.contains("[REDACTED]"));
}

#[test]
fn json_subset_diff_reports_pointer_and_kind_only() {
    let actual = json!({"a": {"b": [1, 2, 3]}, "s": "str"});
    assert_eq!(
        json_subset_diff(&json!({"a": {"b": [1, 3]}}), &actual, ""),
        None
    );
    let d = json_subset_diff(&json!({"a": {"c": 1}}), &actual, "").unwrap();
    assert!(d.contains("/a/c"), "{d}");
    let d = json_subset_diff(&json!({"s": 5}), &actual, "").unwrap();
    assert!(d.contains("type differs") && d.contains("/s"), "{d}");
    let d = json_subset_diff(&json!({"s": "other"}), &actual, "").unwrap();
    assert!(d.contains("value differs") && !d.contains("other"), "{d}");
    // Pointer tokens are escaped.
    let d = json_subset_diff(&json!({"a/b": 1}), &actual, "").unwrap();
    assert!(d.contains("/a~1b"), "{d}");
}
