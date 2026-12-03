//! Routing, matching, responses, sequencing, concurrency and recording of
//! `MockedProviderServer` (PRD 03 §6.3, §6.6, §8.3), exercised with a raw TCP client so
//! every byte of the HTTP exchange is visible.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod server_support;

use std::time::{Duration, Instant};

use craft_provider_testing::common::{MockError, OnExhausted, ResponseSequence, ResponseSpec};
use craft_provider_testing::server::{ExchangeOutcome, MockedProviderServer};
use serde_json::{Value, json};
use server_support::{get_request, post_request, raw_exchange, within};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

async fn get(server: &MockedProviderServer, path: &str) -> server_support::Raw {
    raw_exchange(server.local_addr(), &get_request(path)).await
}

#[tokio::test]
async fn method_and_exact_path_matching() {
    let server = MockedProviderServer::builder()
        .route("GET", "/a")
        .any_times()
        .respond_with_text(200, "get a")
        .route("POST", "/a")
        .any_times()
        .respond_with_text(201, "post a")
        .build()
        .await
        .unwrap();
    assert_eq!(get(&server, "/a").await.body_text(), "get a");
    let post = raw_exchange(server.local_addr(), &post_request("/a", "{}")).await;
    assert_eq!(
        (post.status(), post.body_text()),
        (201, "post a".to_owned())
    );
    // A different path and a different method are unexpected.
    assert_eq!(get(&server, "/b").await.status(), 501);
    let put = raw_exchange(
        server.local_addr(),
        "PUT /a HTTP/1.1\r\nHost: x\r\nConnection: close\r\nContent-Length: 0\r\n\r\n",
    )
    .await;
    assert_eq!(put.status(), 501);
    assert_eq!(server.mock_errors().len(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn strict_mode_answers_with_a_redacted_mock_error_and_records_it() {
    let server = MockedProviderServer::builder()
        .route("GET", "/known")
        .respond_with_text(200, "x")
        .build()
        .await
        .unwrap();
    let r = raw_exchange(
        server.local_addr(),
        "GET /unknown?token=hunter2-secret HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer test-key\r\nConnection: close\r\n\r\n",
    )
    .await;
    assert_eq!(r.status(), 501);
    assert_eq!(
        r.header("x-mock-error").as_deref(),
        Some("unexpected_request")
    );
    let body: Value = serde_json::from_str(&r.body_text()).unwrap();
    assert_eq!(body["mock_error"]["kind"], "unexpected_request");
    assert_eq!(body["mock_error"]["request_sequence"], 0);
    let text = r.body_text();
    for forbidden in ["hunter2", "test-key", "token", "Authorization"] {
        assert!(
            !text.contains(forbidden),
            "mock error leaks {forbidden}: {text}"
        );
    }
    // Recorded as a structured MockError, and the request is visible as unmatched.
    assert!(matches!(
        server.mock_errors().as_slice(),
        [MockError::UnexpectedRequest { .. }]
    ));
    assert_eq!(server.unmatched_requests().len(), 1);
    assert_eq!(
        server.exchange(0).unwrap().outcome,
        ExchangeOutcome::MockError
    );
    assert_eq!(server.exchange(0).unwrap().status, Some(501));
    // The unanswered route is detectable too.
    assert!(server.verify_expectations().is_err());
    server.shutdown().await;
}

#[tokio::test]
async fn unmatched_status_is_configurable() {
    let server = MockedProviderServer::builder()
        .unmatched_status(599)
        .build()
        .await
        .unwrap();
    assert_eq!(get(&server, "/x").await.status(), 599);
    server.shutdown().await;
}

#[tokio::test]
async fn permissive_mode_serves_the_fallback_and_still_records() {
    let server = MockedProviderServer::builder()
        .permissive()
        .build()
        .await
        .unwrap();
    let r = get(&server, "/anything").await;
    assert_eq!(r.status(), 404);
    assert!(r.body_text().contains("no mock response configured"));
    assert_eq!(server.request_count(), 1);
    assert_eq!(server.unmatched_requests().len(), 1);
    assert!(
        server.mock_errors().is_empty(),
        "permissive mode records no error"
    );
    server.shutdown().await;

    let custom = MockedProviderServer::builder()
        .permissive_with(ResponseSpec::text(418, "teapot"))
        .build()
        .await
        .unwrap();
    let r = get(&custom, "/anything").await;
    assert_eq!((r.status(), r.body_text()), (418, "teapot".to_owned()));
    custom.shutdown().await;
}

#[tokio::test]
async fn header_query_and_body_matching() {
    let server = MockedProviderServer::builder()
        .route("GET", "/h")
        .header("x-tenant", "acme")
        .any_times()
        .respond_with_text(200, "tenant")
        .route("GET", "/q")
        .query("limit", "5")
        .query_absent("debug")
        .any_times()
        .respond_with_text(200, "limit")
        .route("POST", "/j")
        .json_body_contains(json!({"model": "m", "messages": [{"role": "user"}]}))
        .any_times()
        .respond_with_text(200, "json")
        .route("POST", "/r")
        .body_contains("needle")
        .any_times()
        .respond_with_text(200, "raw")
        .build()
        .await
        .unwrap();
    let addr = server.local_addr();

    let with = "GET /h HTTP/1.1\r\nHost: x\r\nX-Tenant: acme\r\nConnection: close\r\n\r\n";
    assert_eq!(raw_exchange(addr, with).await.body_text(), "tenant");
    assert_eq!(get(&server, "/h").await.status(), 501, "header missing");
    let wrong = "GET /h HTTP/1.1\r\nHost: x\r\nX-Tenant: other\r\nConnection: close\r\n\r\n";
    assert_eq!(
        raw_exchange(addr, wrong).await.status(),
        501,
        "header differs"
    );

    assert_eq!(get(&server, "/q?limit=5").await.body_text(), "limit");
    assert_eq!(get(&server, "/q?limit=6").await.status(), 501);
    assert_eq!(get(&server, "/q?limit=5&debug=1").await.status(), 501);

    let ok = post_request(
        "/j",
        r#"{"model":"m","extra":1,"messages":[{"role":"user","content":"x"}]}"#,
    );
    assert_eq!(raw_exchange(addr, &ok).await.body_text(), "json");
    let bad = post_request("/j", r#"{"model":"other","messages":[]}"#);
    assert_eq!(raw_exchange(addr, &bad).await.status(), 501);

    let raw_ok = post_request("/r", "hay needle stack");
    assert_eq!(raw_exchange(addr, &raw_ok).await.body_text(), "raw");
    assert_eq!(
        raw_exchange(addr, &post_request("/r", "hay"))
            .await
            .status(),
        501
    );
    server.shutdown().await;
}

#[tokio::test]
async fn response_forms_json_raw_text_empty_status_and_headers() {
    let server = MockedProviderServer::builder()
        .route("GET", "/json")
        .any_times()
        .respond_with_json(200, json!({"a": [1, 2]}))
        .route("GET", "/raw")
        .any_times()
        .respond_with_raw(200, b"\x00\x01binary".to_vec())
        .route("GET", "/text")
        .any_times()
        .respond_with_text(200, "héllo")
        .route("GET", "/empty")
        .any_times()
        .respond_with_empty(204)
        .route("GET", "/custom")
        .any_times()
        .respond_with(
            ResponseSpec::json(422, json!({"error": "nope"}))
                .with_header("x-custom", "yes")
                .with_header("retry-after", "7"),
        )
        .build()
        .await
        .unwrap();

    let j = get(&server, "/json").await;
    assert_eq!(
        j.header("content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&j.body).unwrap(),
        json!({"a": [1, 2]})
    );
    assert_eq!(j.header("content-length").as_deref(), Some("11"));

    let r = get(&server, "/raw").await;
    assert_eq!(r.body, b"\x00\x01binary");
    assert!(
        r.header("content-type").is_none(),
        "raw replies carry no content type"
    );

    let t = get(&server, "/text").await;
    assert_eq!(
        t.header("content-type").as_deref(),
        Some("text/plain; charset=utf-8")
    );
    assert_eq!(t.body_text(), "héllo");

    let e = get(&server, "/empty").await;
    assert_eq!(e.status(), 204);
    assert!(e.body.is_empty());

    let c = get(&server, "/custom").await;
    assert_eq!(c.status(), 422);
    assert_eq!(c.header("x-custom").as_deref(), Some("yes"));
    assert_eq!(c.header("retry-after").as_deref(), Some("7"));
    server.shutdown().await;
}

#[tokio::test]
async fn invalid_scripted_response_is_reported_not_sent() {
    let server = MockedProviderServer::builder()
        .route("GET", "/bad")
        .respond_with(ResponseSpec::text(200, "x").with_header("bad header name", "v"))
        .build()
        .await
        .unwrap();
    let r = get(&server, "/bad").await;
    assert_eq!(r.status(), 500);
    assert_eq!(
        r.header("x-mock-error").as_deref(),
        Some("invalid_response_spec")
    );
    server.shutdown().await;
}

#[tokio::test]
async fn sequential_responses_are_consumed_in_order_then_exhausted() {
    let server = MockedProviderServer::builder()
        .route("POST", "/seq")
        .respond_with_sequence(ResponseSequence::new([
            ResponseSpec::json(429, json!({"n": 1})),
            ResponseSpec::json(200, json!({"n": 2})),
        ]))
        .build()
        .await
        .unwrap();
    let request = post_request("/seq", "{}");
    let post = || raw_exchange(server.local_addr(), &request);
    assert_eq!(post().await.status(), 429);
    assert_eq!(post().await.status(), 200);
    let exhausted = post().await;
    assert_eq!(exhausted.status(), 501);
    assert_eq!(
        exhausted.header("x-mock-error").as_deref(),
        Some("sequence_exhausted")
    );
    server.assert_all_expectations_matched();
    assert_eq!(server.mock_errors().len(), 1);
    server.shutdown().await;
}

#[tokio::test]
async fn ordered_catch_all_and_repeat_last() {
    let server = MockedProviderServer::builder()
        .respond_to_any(ResponseSpec::text(200, "one"))
        .respond_to_any(ResponseSpec::text(200, "two"))
        .ordered_on_exhausted(OnExhausted::RepeatLast)
        .build()
        .await
        .unwrap();
    let bodies = [
        get(&server, "/x").await.body_text(),
        get(&server, "/y").await.body_text(),
        get(&server, "/z").await.body_text(),
    ];
    assert_eq!(bodies, ["one", "two", "two"]);
    server.shutdown().await;
}

#[tokio::test]
async fn delayed_responses_hold_the_head_back() {
    let server = MockedProviderServer::builder()
        .route("GET", "/slow")
        .respond_with(ResponseSpec::text(200, "late").delayed(Duration::from_millis(250)))
        .build()
        .await
        .unwrap();
    let start = Instant::now();
    let r = get(&server, "/slow").await;
    assert!(
        start.elapsed() >= Duration::from_millis(250),
        "the head was delayed"
    );
    assert_eq!(r.body_text(), "late");
    server.shutdown().await;
}

#[tokio::test]
async fn path_parameters_reach_the_handler() {
    let server = MockedProviderServer::builder()
        .route_with_params("GET", "/v1/models/{id}", |req, params| {
            ResponseSpec::json(
                200,
                json!({"id": params.get("id"), "seen_path": req.path(), "params": params.iter().count()}),
            )
        })
        .build()
        .await
        .unwrap();
    let r = get(&server, "/v1/models/gpt%2D4o").await;
    let body: Value = serde_json::from_str(&r.body_text()).unwrap();
    assert_eq!(body["id"], "gpt-4o");
    assert_eq!(body["params"], 1);
    assert_eq!(
        get(&server, "/v1/models").await.status(),
        501,
        "too few segments"
    );
    assert_eq!(
        get(&server, "/v1/models/a/b").await.status(),
        501,
        "too many segments"
    );
    server.shutdown().await;
}

#[tokio::test]
async fn custom_handler_sees_the_request() {
    let server = MockedProviderServer::builder()
        .route("POST", "/echo-model")
        .any_times()
        .respond_with_fn(|req| {
            let model = req
                .json_body()
                .ok()
                .and_then(|v| v["model"].as_str().map(str::to_owned))
                .unwrap_or_default();
            ResponseSpec::json(200, json!({"model": model, "q": req.query_param("q")}))
        })
        .build()
        .await
        .unwrap();
    let r = raw_exchange(
        server.local_addr(),
        &post_request("/echo-model?q=1", r#"{"model":"m-7"}"#),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&r.body_text()).unwrap(),
        json!({"model": "m-7", "q": "1"})
    );
    server.shutdown().await;
}

#[tokio::test]
async fn sixty_four_concurrent_requests_get_deterministic_responses() {
    const N: usize = 64;
    // Later responses are *faster*: delays must never change who received what.
    let responses = (0..N).map(|i| {
        ResponseSpec::text(200, format!("r{i}"))
            .delayed(Duration::from_millis(u64::try_from(N - i).unwrap()))
    });
    let server = MockedProviderServer::builder()
        .route("GET", "/c")
        .respond_with_sequence(ResponseSequence::new(responses))
        .build()
        .await
        .unwrap();
    let addr = server.local_addr();
    let clients: Vec<_> = (0..N)
        .map(|i| {
            tokio::spawn(async move {
                let r = raw_exchange(addr, &get_request(&format!("/c?client={i}"))).await;
                (i, r.body_text())
            })
        })
        .collect();
    let mut got = vec![String::new(); N];
    for c in clients {
        let (i, body) = within(c).await.unwrap();
        got[i] = body;
    }
    // Sequence numbers are unique and gap-free; each client got the response whose index
    // equals the sequence number its request was assigned (FIFO in arrival order).
    let recorded = server.received_requests();
    assert_eq!(recorded.len(), N);
    let mut seqs: Vec<u64> = recorded.iter().map(|r| r.sequence()).collect();
    seqs.sort_unstable();
    assert_eq!(seqs, (0..u64::try_from(N).unwrap()).collect::<Vec<_>>());
    for r in &recorded {
        let client: usize = r.query_param("client").unwrap().parse().unwrap();
        assert_eq!(got[client], format!("r{}", r.sequence()), "client {client}");
    }
    server.assert_all_expectations_matched();
    server.assert_no_mock_errors();
    server.shutdown().await;
}

#[tokio::test]
async fn recording_keeps_full_fidelity() {
    let server = MockedProviderServer::builder()
        .route("POST", "/rec")
        .any_times()
        .respond_with_json(200, json!({}))
        .build()
        .await
        .unwrap();
    let body = r#"{"model":"m"}"#;
    let request = format!(
        "POST /rec?a=1&a=2&b=%20x HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\nX-Test: first\r\nx-test: second\r\nAUTHORIZATION: Bearer test-key\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    raw_exchange(server.local_addr(), &request).await;
    get(&server, "/nothing-matches").await;

    let first = server.received_requests().remove(0);
    assert_eq!(first.sequence(), 0);
    assert_eq!(first.method(), "POST");
    assert_eq!(first.path(), "/rec");
    assert_eq!(
        first.query(),
        &[
            ("a".to_owned(), "1".to_owned()),
            ("a".to_owned(), "2".to_owned()),
            ("b".to_owned(), " x".to_owned())
        ]
    );
    assert_eq!(
        first.header("X-TEST").unwrap().expose(),
        "first",
        "names are case-insensitive"
    );
    assert_eq!(
        first.header_values("x-test").collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert_eq!(
        first.header("authorization").unwrap().expose(),
        "Bearer test-key"
    );
    assert_eq!(first.content_type(), Some("application/json"));
    assert_eq!(first.body().as_ref(), body.as_bytes());
    assert_eq!(first.json_body().unwrap(), json!({"model": "m"}));
    assert!(first.url().as_str().starts_with("http://127.0.0.1:"));
    // The route that answered it is identifiable; the unmatched one has none.
    let label = server.matched_route(&first).unwrap();
    assert!(label.contains("POST"), "{label}");
    // Debug output never leaks the credential or the body.
    let dump = format!("{first:?}");
    assert!(
        !dump.contains("test-key") && !dump.contains("\"model\""),
        "{dump}"
    );

    let all = server.received_requests();
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].sequence(), 1);
    assert!(all[1].received_at() >= all[0].received_at());
    assert!(server.matched_route(&all[1]).is_none());

    // clear_requests forgets recordings but keeps counting sequence numbers.
    server.clear_requests();
    assert_eq!(server.request_count(), 0);
    assert!(server.exchanges().is_empty());
    get(&server, "/nothing-matches").await;
    assert_eq!(server.received_requests()[0].sequence(), 2);
    server.shutdown().await;
}

#[tokio::test]
async fn wait_for_request_is_notification_based() {
    let server = MockedProviderServer::builder()
        .route("GET", "/w")
        .any_times()
        .respond_with_text(200, "w")
        .build()
        .await
        .unwrap();
    // Waiting before anything arrived: the waiter is woken by the request itself.
    let waiter = {
        let s = &server;
        async move { within(s.wait_for_request_count(3)).await }
    };
    let driver = async {
        for _ in 0..3 {
            get(&server, "/w").await;
        }
    };
    tokio::join!(waiter, driver);
    // Never misses a request that arrived earlier.
    let first = within(server.wait_for_request()).await.unwrap();
    assert_eq!(first.sequence(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn oversized_declared_bodies_are_refused_without_recording() {
    let server = MockedProviderServer::builder()
        .max_request_body_bytes(16)
        .permissive()
        .build()
        .await
        .unwrap();
    let r = raw_exchange(server.local_addr(), &post_request("/x", &"a".repeat(64))).await;
    assert_eq!(r.status(), 413);
    assert_eq!(server.request_count(), 0);
    server.shutdown().await;
}

#[tokio::test]
async fn keep_alive_serves_several_requests_on_one_connection() {
    let server = MockedProviderServer::builder()
        .route("GET", "/k")
        .any_times()
        .respond_with_text(200, "k")
        .build()
        .await
        .unwrap();
    let mut s = TcpStream::connect(server.local_addr()).await.unwrap();
    for _ in 0..3 {
        s.write_all(b"GET /k HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
    }
    within(server.wait_for_request_count(3)).await;
    let mut buf = vec![0u8; 4096];
    let mut text = String::new();
    while text.matches("HTTP/1.1 200").count() < 3 {
        let n = within(s.read(&mut buf)).await.unwrap();
        assert!(n > 0);
        text.push_str(&String::from_utf8_lossy(&buf[..n]));
    }
    server.shutdown().await;
}
