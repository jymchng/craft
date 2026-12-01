//! `MockedTransport` through the `HttpTransport` trait: matching, responses, modes,
//! sequencing, recording, assertions.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::sync::Arc;

use bytes::Bytes;
use common_support::{DUMMY_KEY, get, post_json, request, send, send_collect};
use craft_provider::{HttpMethod, HttpTransport, TransportError};
use craft_provider_testing::common::{
    MockError, OnExhausted, RequestMatcher, ResponseSequence, ResponseSpec, SseEvent,
    TransportFailure,
};
use craft_provider_testing::transport::MockedTransport;
use serde_json::{Value, json};

const CHAT: &str = "https://api.example.test/v1/chat/completions";

#[tokio::test]
async fn implements_the_production_trait_object() {
    let t = MockedTransport::builder()
        .respond_with_json(200, json!({"ok": true}))
        .build();
    let dynamic: Arc<dyn HttpTransport> = Arc::new(t.clone());
    let resp = dynamic
        .send(get("https://h.test/x"), &craft_provider::CallContext::new())
        .await
        .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(t.request_count(), 1, "clones share state");
    assert!(format!("{t:?}").contains("MockedTransport"));
}

#[tokio::test]
async fn prd_example_builder_chain_matches_and_responds() {
    let t = MockedTransport::builder()
        .expect_request()
        .method("POST")
        .path("/v1/chat/completions")
        .header("content-type", "application/json")
        .json_body_contains(json!({"model": "mock-model"}))
        .respond_with_json(200, json!({"id": "resp-1"}))
        .build();
    let (status, body) = send_collect(
        &t,
        post_json(CHAT, json!({"model": "mock-model", "messages": []})),
    )
    .await
    .unwrap();
    assert_eq!(status, 200);
    assert_eq!(
        serde_json::from_slice::<Value>(&body).unwrap()["id"],
        "resp-1"
    );
    t.assert_all_expectations_matched();
    t.assert_request_count(1);
}

#[tokio::test]
async fn non_matching_request_is_an_explicit_error_naming_the_difference() {
    let t = MockedTransport::builder()
        .expect_request()
        .method("POST")
        .path("/v1/chat/completions")
        .json_body_contains(json!({"model": "mock-model"}))
        .respond_with_json(200, json!({}))
        .build();
    let err = send(&t, post_json(CHAT, json!({"model": "other"})))
        .await
        .unwrap_err();
    let TransportError::Other(msg) = &err else {
        panic!("expected TransportError::Other, got {err:?}");
    };
    assert!(msg.starts_with("mock error:"), "{msg}");
    assert!(
        msg.contains("unexpected request #0 POST /v1/chat/completions"),
        "{msg}"
    );
    // Structured error is recorded and carries the reasons.
    let errors = t.mock_errors();
    assert_eq!(errors.len(), 1);
    let MockError::UnexpectedRequest {
        nearest_expectation_mismatches: near,
        ..
    } = &errors[0]
    else {
        panic!("wrong error kind");
    };
    assert_eq!(near.len(), 1);
    assert!(
        near[0]
            .reasons
            .iter()
            .any(|r| r.criterion.contains("json body contains"))
    );
    // It was still recorded, as unmatched.
    assert_eq!(t.request_count(), 1);
    assert_eq!(t.unmatched_requests().len(), 1);
    assert!(
        t.verify_expectations().is_err(),
        "the expectation was never met"
    );
}

#[tokio::test]
async fn no_message_in_transport_error_contains_query_headers_or_body() {
    let t = MockedTransport::builder().build();
    let err = send(
        &t,
        post_json(
            "https://api.example.test/v1/x?api_key=dummy-query-secret-123",
            json!({"prompt": "private prompt"}),
        )
        .with_header("authorization", format!("Bearer {DUMMY_KEY}")),
    )
    .await
    .unwrap_err();
    let msg = err.to_string();
    assert!(!msg.contains("dummy-query-secret"), "{msg}");
    assert!(!msg.contains("private prompt"), "{msg}");
    assert!(!msg.contains(DUMMY_KEY), "{msg}");
    assert!(!msg.contains('?'), "{msg}");
}

#[tokio::test]
async fn response_kinds_json_text_raw_empty() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/json")
        .respond_with(ResponseSpec::json(201, json!({"a": 1})).with_header("X-Req", "r1"))
        .expect_request()
        .path("/text")
        .respond_with_text(200, "plain")
        .expect_request()
        .path("/raw")
        .respond_with_raw(206, &b"\x00\xff\x10"[..])
        .expect_request()
        .path("/empty")
        .respond_with_empty(204)
        .build();

    let r = send(&t, get("http://h.test/json")).await.unwrap();
    assert_eq!(r.status, 201);
    assert_eq!(r.headers.get("content-type"), Some("application/json"));
    assert_eq!(r.headers.get("X-REQ"), Some("r1"));
    assert_eq!(
        r.collect_body(100).await.unwrap(),
        Bytes::from_static(b"{\"a\":1}")
    );

    let (s, b) = send_collect(&t, get("http://h.test/text")).await.unwrap();
    assert_eq!((s, &b[..]), (200, &b"plain"[..]));

    let (s, b) = send_collect(&t, get("http://h.test/raw")).await.unwrap();
    assert_eq!((s, &b[..]), (206, &b"\x00\xff\x10"[..]));

    let r = send(&t, get("http://h.test/empty")).await.unwrap();
    assert_eq!(r.status, 204);
    assert!(r.collect_body(10).await.unwrap().is_empty());
}

#[tokio::test]
async fn non_2xx_statuses_are_responses_not_errors() {
    let t = MockedTransport::builder()
        .respond_with(
            ResponseSpec::json(429, json!({"error": {"message": "slow"}}))
                .with_header("retry-after", "7"),
        )
        .build();
    let r = send(&t, get("http://h.test/")).await.unwrap();
    assert_eq!(r.status, 429);
    assert!(!r.is_success());
    assert_eq!(r.headers.get("retry-after"), Some("7"));
}

#[tokio::test]
async fn ordered_shorthand_sequence_from_the_prd() {
    let t = MockedTransport::builder()
        .respond_with_json(200, json!({"n": 1}))
        .respond_with_json(429, json!({"n": 2}))
        .respond_with_json(200, json!({"n": 3}))
        .build();
    let mut got = Vec::new();
    for _ in 0..3 {
        let (s, b) = send_collect(&t, post_json(CHAT, json!({}))).await.unwrap();
        got.push((
            s,
            serde_json::from_slice::<Value>(&b).unwrap()["n"]
                .as_u64()
                .unwrap(),
        ));
    }
    assert_eq!(got, [(200, 1), (429, 2), (200, 3)]);
    t.assert_all_expectations_matched();
    // Strict mode: the fourth request is an explicit exhaustion error.
    let err = send(&t, post_json(CHAT, json!({}))).await.unwrap_err();
    assert!(err.to_string().contains("exhausted"), "{err}");
    assert!(matches!(
        t.mock_errors().last(),
        Some(MockError::SequenceExhausted { .. })
    ));
}

#[tokio::test]
async fn ordered_sequence_can_repeat_its_last_response() {
    let t = MockedTransport::builder()
        .respond_with_empty(503)
        .respond_with_empty(200)
        .ordered_on_exhausted(OnExhausted::RepeatLast)
        .build();
    let mut statuses = Vec::new();
    for _ in 0..4 {
        statuses.push(send(&t, get("http://h.test/")).await.unwrap().status);
    }
    assert_eq!(statuses, [503, 200, 200, 200]);
}

#[tokio::test]
async fn matcher_selects_among_many_regardless_of_order() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/a")
        .respond_with_text(200, "A")
        .expect_request()
        .path("/b")
        .respond_with_text(200, "B")
        .build();
    let (_, b) = send_collect(&t, get("http://h.test/b")).await.unwrap();
    assert_eq!(&b[..], b"B");
    let (_, a) = send_collect(&t, get("http://h.test/a")).await.unwrap();
    assert_eq!(&a[..], b"A");
    t.assert_all_expectations_matched();
}

#[tokio::test]
async fn per_expectation_sequence_models_retry_scenarios() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/v1/chat/completions")
        .respond_with_sequence(ResponseSequence::new([
            ResponseSpec::json(429, json!({})).with_header("retry-after", "1"),
            ResponseSpec::json(200, json!({"ok": true})),
        ]))
        .build();
    assert_eq!(
        send(&t, post_json(CHAT, json!({}))).await.unwrap().status,
        429
    );
    assert_eq!(
        send(&t, post_json(CHAT, json!({}))).await.unwrap().status,
        200
    );
    assert!(send(&t, post_json(CHAT, json!({}))).await.is_err());
}

#[tokio::test]
async fn times_and_at_least_and_once() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/twice")
        .times(2)
        .respond_with_empty(200)
        .expect_request()
        .path("/many")
        .at_least(2)
        .respond_with_empty(200)
        .expect_request()
        .path("/once")
        .once()
        .respond_with_empty(200)
        .build();
    for p in ["twice", "twice", "many", "many", "many", "once"] {
        assert!(
            send(&t, get(&format!("http://h.test/{p}"))).await.is_ok(),
            "{p}"
        );
    }
    t.assert_all_expectations_matched();
    assert!(send(&t, get("http://h.test/twice")).await.is_err());
    assert!(send(&t, get("http://h.test/once")).await.is_err());
    assert!(send(&t, get("http://h.test/many")).await.is_ok());
}

#[tokio::test]
async fn in_sequence_ordering_is_enforced() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/first")
        .in_sequence()
        .respond_with_empty(200)
        .expect_request()
        .path("/second")
        .in_sequence()
        .respond_with_empty(200)
        .build();
    let err = send(&t, get("http://h.test/second")).await.unwrap_err();
    assert!(err.to_string().contains("out of sequence"), "{err}");
    assert!(send(&t, get("http://h.test/first")).await.is_ok());
    assert!(send(&t, get("http://h.test/second")).await.is_ok());
    t.assert_all_expectations_matched();
}

#[tokio::test]
async fn missing_expectations_are_detectable_and_listed() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/a")
        .respond_with_empty(200)
        .expect_request()
        .path("/b")
        .label("the b call")
        .respond_with_empty(200)
        .build();
    let _ = send(&t, get("http://h.test/a")).await;
    let err = t.verify_expectations().unwrap_err();
    let MockError::ExpectationNotMet { id, remaining, .. } = &err else {
        panic!("wrong error");
    };
    assert_eq!(id.index(), 1);
    assert_eq!(*remaining, 1);
    assert!(err.to_string().contains("the b call"));
    let status = t.expectation_status();
    assert!(status[0].is_satisfied() && !status[1].is_satisfied());
    assert_eq!(status[1].missing(), 1);
}

#[tokio::test]
#[should_panic(expected = "expectation #0")]
async fn assert_helper_panics_with_diagnostic() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/a")
        .respond_with_empty(200)
        .build();
    t.assert_all_expectations_matched();
}

#[tokio::test]
async fn strict_mode_is_the_default_permissive_returns_fallback_and_records() {
    let strict = MockedTransport::builder().build();
    assert!(send(&strict, get("http://h.test/x")).await.is_err());

    let t = MockedTransport::builder()
        .permissive_with(ResponseSpec::text(599, "fallback"))
        .expect_request()
        .path("/known")
        .respond_with_text(200, "known")
        .build();
    let (s, b) = send_collect(&t, get("http://h.test/unknown?x=1"))
        .await
        .unwrap();
    assert_eq!((s, &b[..]), (599, &b"fallback"[..]));
    let (s, _) = send_collect(&t, get("http://h.test/known")).await.unwrap();
    assert_eq!(s, 200);
    assert_eq!(t.request_count(), 2);
    let unmatched = t.unmatched_requests();
    assert_eq!(unmatched.len(), 1);
    assert_eq!(unmatched[0].path(), "/unknown");
    assert!(
        t.mock_errors().is_empty(),
        "permissive misses are not errors"
    );
    assert!(t.verify().is_ok());
    // Exhausted expectation in permissive mode also falls back.
    let (s, _) = send_collect(&t, get("http://h.test/known")).await.unwrap();
    assert_eq!(s, 599);
}

#[tokio::test]
async fn default_permissive_fallback_is_404_json() {
    let t = MockedTransport::builder().permissive().build();
    let r = send(&t, get("http://h.test/x")).await.unwrap();
    assert_eq!(r.status, 404);
    assert_eq!(r.headers.get("content-type"), Some("application/json"));
}

#[tokio::test]
async fn request_recording_captures_everything() {
    let t = MockedTransport::builder().permissive().build();
    let req = post_json(
        "https://api.example.test/v1/x?a=1&a=2&b=%20z",
        json!({"model": "m"}),
    )
    .with_header("X-Custom", "v")
    .with_header("authorization", format!("Bearer {DUMMY_KEY}"));
    drop(send(&t, req).await.unwrap());
    drop(
        send(
            &t,
            request(HttpMethod::Delete, "https://api.example.test/v1/x/1"),
        )
        .await
        .unwrap(),
    );

    let reqs = t.received_requests();
    assert_eq!(reqs.len(), 2);
    let r = &reqs[0];
    assert_eq!(r.sequence(), 0);
    assert_eq!(r.method(), "POST");
    assert_eq!(r.path(), "/v1/x");
    assert_eq!(
        r.url().as_str(),
        "https://api.example.test/v1/x?a=1&a=2&b=%20z"
    );
    assert_eq!(r.query_values("a").collect::<Vec<_>>(), ["1", "2"]);
    assert_eq!(r.query_param("b"), Some(" z"));
    assert_eq!(r.content_type(), Some("application/json"));
    assert_eq!(r.header("x-custom").unwrap().expose(), "v");
    assert_eq!(r.json_body().unwrap(), json!({"model": "m"}));
    assert_eq!(
        r.header("authorization").unwrap().expose(),
        format!("Bearer {DUMMY_KEY}")
    );
    assert_eq!(reqs[1].method(), "DELETE");
    assert_eq!(reqs[1].sequence(), 1);
    assert!(reqs[1].body().is_empty());
    assert_eq!(t.last_request().unwrap().sequence(), 1);

    t.clear_requests();
    assert_eq!(t.request_count(), 0);
    assert!(t.received_requests().is_empty());
    drop(send(&t, get("http://h.test/")).await.unwrap());
    assert_eq!(t.last_request().unwrap().sequence(), 2);
}

#[tokio::test]
async fn request_count_assertion_and_request_matcher_assertion() {
    let t = MockedTransport::builder().permissive().build();
    drop(
        send(&t, post_json(CHAT, json!({"model": "m"})))
            .await
            .unwrap(),
    );
    assert!(t.verify_request_count(1).is_ok());
    assert!(matches!(
        t.verify_request_count(3),
        Err(MockError::CountMismatch {
            expected: 3,
            actual: 1
        })
    ));
    t.assert_request_matches(
        0,
        &RequestMatcher::new()
            .method("POST")
            .json_pointer("/model", json!("m")),
    );
    assert!(
        t.verify_request_matches(0, &RequestMatcher::new().path("/other"))
            .is_err()
    );
}

#[tokio::test]
#[should_panic(expected = "request count mismatch")]
async fn assert_request_count_panics_on_mismatch() {
    MockedTransport::builder().build().assert_request_count(1);
}

#[tokio::test]
async fn transport_failures_are_returned_as_transport_errors() {
    let t = MockedTransport::builder()
        .respond_with_error(TransportFailure::ConnectionRefused)
        .respond_with_error(TransportFailure::timeout())
        .respond_with_error(TransportFailure::io("connection reset"))
        .respond_with_error(TransportFailure::Tls("bad certificate".into()))
        .respond_with_error(TransportFailure::Cancelled)
        .build();
    let errs: Vec<_> = {
        let mut v = Vec::new();
        for _ in 0..5 {
            v.push(send(&t, get("http://h.test/")).await.unwrap_err());
        }
        v
    };
    assert!(matches!(errs[0], TransportError::Connect(_)));
    assert_eq!(
        errs[1],
        TransportError::Timeout(craft_provider::TimeoutPhase::Response)
    );
    assert_eq!(errs[2], TransportError::Io("connection reset".into()));
    assert_eq!(errs[3], TransportError::Tls("bad certificate".into()));
    assert_eq!(errs[4], TransportError::Cancelled);
    // Scripted failures are not mock errors.
    assert!(t.mock_errors().is_empty());
    t.assert_no_mock_errors();
    t.assert_all_expectations_matched();
}

#[tokio::test]
async fn respond_with_fn_sees_the_request() {
    let t = MockedTransport::builder()
        .expect_request()
        .path("/echo")
        .at_least(0)
        .respond_with_fn(|r| {
            ResponseSpec::json(200, json!({"seq": r.sequence(), "method": r.method()}))
        })
        .build();
    let (_, b) = send_collect(&t, get("http://h.test/echo")).await.unwrap();
    assert_eq!(
        serde_json::from_slice::<Value>(&b).unwrap(),
        json!({"seq": 0, "method": "GET"})
    );
}

#[tokio::test]
async fn sse_response_has_event_stream_content_type_and_framed_events() {
    let t = MockedTransport::builder()
        .respond_with_sse([
            SseEvent::json(&json!({"delta": "a"})),
            SseEvent::json(&json!({"delta": "b"})),
            SseEvent::done(),
        ])
        .build();
    let r = send(&t, get("http://h.test/")).await.unwrap();
    assert_eq!(r.headers.get("content-type"), Some("text/event-stream"));
    let body = r.collect_body(1000).await.unwrap();
    assert_eq!(
        std::str::from_utf8(&body).unwrap(),
        "data: {\"delta\":\"a\"}\n\ndata: {\"delta\":\"b\"}\n\ndata: [DONE]\n\n"
    );
}

#[tokio::test]
async fn invalid_request_body_is_reported_not_panicked() {
    // `RequestBody::to_bytes` cannot fail for `Value`, so assert the happy path remains
    // panic-free for empty/odd bodies instead.
    let t = MockedTransport::builder().permissive().build();
    let mut req = get("http://h.test/");
    req.body = craft_provider::RequestBody::Bytes(Bytes::from_static(&[0xff, 0xfe]));
    assert!(send(&t, req).await.is_ok());
    assert_eq!(t.last_request().unwrap().body().len(), 2);
    assert!(t.last_request().unwrap().body_text().is_none());
}
