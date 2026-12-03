//! The shared mock core without any transport: selection, sequencing, modes, errors.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::sync::Arc;
use std::time::Duration;

use craft_provider_testing::common::{
    Expectation, ExpectationBuilder, IncomingRequest, ManualClock, MockEngine, MockEngineBuilder,
    MockError, OnExhausted, RequestMatcher, Responder, ResponseSequence, ResponseSpec,
    SequenceViolation, Times,
};
use serde_json::json;

fn incoming(method: &str, path: &str) -> IncomingRequest {
    IncomingRequest::parse(method, &format!("http://x.test{path}")).unwrap()
}

fn status(engine: &MockEngine, method: &str, path: &str) -> Result<Option<u16>, MockError> {
    engine
        .handle(incoming(method, path))
        .outcome
        .map(|s| s.status())
}

fn builder() -> ExpectationBuilder<MockEngineBuilder> {
    ExpectationBuilder::new(MockEngineBuilder::new())
}

#[test]
fn first_matching_expectation_in_declaration_order_wins() {
    let engine = builder()
        .path("/a")
        .any_times()
        .respond_with_empty(201)
        .expect(Expectation::new(
            RequestMatcher::new().path_prefix("/"),
            Responder::Single(ResponseSpec::empty(202)),
        ))
        .build();
    assert_eq!(status(&engine, "GET", "/a").unwrap(), Some(201));
    assert_eq!(status(&engine, "GET", "/a").unwrap(), Some(201));
    // `/b` only matches the second expectation.
    assert_eq!(status(&engine, "GET", "/b").unwrap(), Some(202));
}

#[test]
fn exhausted_expectation_falls_through_to_next_match() {
    let engine = builder()
        .path("/a")
        .once()
        .respond_with_empty(201)
        .expect(
            Expectation::new(
                RequestMatcher::new().path("/a"),
                Responder::Single(ResponseSpec::empty(202)),
            )
            .times(Times::any()),
        )
        .build();
    assert_eq!(status(&engine, "GET", "/a").unwrap(), Some(201));
    assert_eq!(status(&engine, "GET", "/a").unwrap(), Some(202));
    assert_eq!(status(&engine, "GET", "/a").unwrap(), Some(202));
}

#[test]
fn default_times_is_exactly_once_and_extra_hit_is_exhausted_error() {
    let engine = builder().path("/a").respond_with_empty(200).build();
    assert!(status(&engine, "GET", "/a").is_ok());
    let err = status(&engine, "GET", "/a").unwrap_err();
    assert!(matches!(err, MockError::SequenceExhausted { .. }), "{err}");
    assert!(err.to_string().contains("exhausted"));
}

#[test]
fn unexpected_request_lists_nearest_expectations_closest_first() {
    let engine = builder()
        .method("POST")
        .path("/v1/chat")
        .header("x-a", "1")
        .respond_with_empty(200)
        .expect_second()
        .build();
    let err = status(&engine, "GET", "/v1/chat").unwrap_err();
    let MockError::UnexpectedRequest {
        request,
        nearest_expectation_mismatches: nearest,
    } = &err
    else {
        panic!("wrong error: {err}");
    };
    assert_eq!(request.path(), "/v1/chat");
    assert_eq!(nearest.len(), 2);
    // The second expectation (path only) differs in fewer criteria? Verify ordering.
    assert!(nearest[0].reasons.len() <= nearest[1].reasons.len());
    let text = err.to_string();
    assert!(text.contains("expectation #0"), "{text}");
    assert!(text.contains("expectation #1"), "{text}");
}

trait SecondExpectation {
    fn expect_second(self) -> Self;
}

impl SecondExpectation for MockEngineBuilder {
    fn expect_second(self) -> Self {
        ExpectationBuilder::new(self)
            .method("GET")
            .path("/models")
            .respond_with_empty(200)
    }
}

#[test]
fn no_expectations_at_all_is_still_an_explicit_error() {
    let engine = MockEngine::builder().build();
    let err = status(&engine, "GET", "/x").unwrap_err();
    assert!(err.to_string().contains("no expectations are configured"));
    assert_eq!(engine.mock_errors().len(), 1);
    assert_eq!(engine.unmatched_requests().len(), 1);
}

#[test]
fn ordered_shorthand_is_fifo_then_exhausted_error() {
    let engine = MockEngine::builder()
        .respond(ResponseSpec::empty(201))
        .respond(ResponseSpec::empty(202))
        .respond(ResponseSpec::empty(203))
        .build();
    let got: Vec<_> = (0..3)
        .map(|_| status(&engine, "POST", "/any").unwrap().unwrap())
        .collect();
    assert_eq!(got, [201, 202, 203]);
    let err = status(&engine, "POST", "/any").unwrap_err();
    let MockError::SequenceExhausted { expectation, .. } = err else {
        panic!("wrong error");
    };
    assert_eq!(expectation.index(), 0);
    engine.assert_all_expectations_matched();
}

#[test]
fn ordered_shorthand_can_repeat_last() {
    let engine = MockEngine::builder()
        .respond(ResponseSpec::empty(201))
        .respond(ResponseSpec::empty(500))
        .ordered_on_exhausted(OnExhausted::RepeatLast)
        .build();
    let got: Vec<_> = (0..5)
        .map(|_| status(&engine, "GET", "/").unwrap().unwrap())
        .collect();
    assert_eq!(got, [201, 500, 500, 500, 500]);
}

#[test]
fn matcher_expectations_take_precedence_over_ordered_shorthand() {
    let engine = builder()
        .path("/special")
        .respond_with_empty(299)
        .respond(ResponseSpec::empty(201))
        .build();
    assert_eq!(status(&engine, "GET", "/other").unwrap(), Some(201));
    assert_eq!(status(&engine, "GET", "/special").unwrap(), Some(299));
    // Special is exhausted: falls through to the (now exhausted) shorthand -> error.
    assert!(status(&engine, "GET", "/special").is_err());
}

#[test]
fn response_sequence_per_expectation_is_fifo_and_defaults_times_to_len() {
    let seq = ResponseSequence::new([
        ResponseSpec::empty(429),
        ResponseSpec::empty(429),
        ResponseSpec::empty(200),
    ]);
    let engine = builder().path("/r").respond_with_sequence(seq).build();
    let got: Vec<_> = (0..3)
        .map(|_| status(&engine, "GET", "/r").unwrap().unwrap())
        .collect();
    assert_eq!(got, [429, 429, 200]);
    assert!(status(&engine, "GET", "/r").is_err());
    let st = &engine.expectation_status()[0];
    assert_eq!(st.times, Times::exactly(3));
    assert!(st.exhausted && st.is_satisfied());
}

#[test]
fn response_sequence_repeat_last_policy() {
    let seq = ResponseSequence::new([ResponseSpec::empty(503), ResponseSpec::empty(200)])
        .on_exhausted(OnExhausted::RepeatLast);
    let engine = builder().path("/r").respond_with_sequence(seq).build();
    let got: Vec<_> = (0..4)
        .map(|_| status(&engine, "GET", "/r").unwrap().unwrap())
        .collect();
    assert_eq!(got, [503, 200, 200, 200]);
}

#[test]
fn times_bounds_and_missing_expectations_are_detectable() {
    let engine = builder()
        .path("/a")
        .at_least(2)
        .respond_with_empty(200)
        .expect_request()
        .path("/never-called")
        .respond_with_empty(200)
        .build();
    // The second builder call chain above ended the first expectation, so this is two.
    assert!(status(&engine, "GET", "/a").is_ok());
    let unmet = engine.unmet_expectations();
    assert_eq!(unmet.len(), 2);
    let MockError::ExpectationNotMet {
        remaining, actual, ..
    } = &unmet[0]
    else {
        panic!()
    };
    assert_eq!((*remaining, *actual), (1, 1));
    assert!(engine.verify_expectations().is_err());
    assert!(status(&engine, "GET", "/a").is_ok());
    let unmet = engine.unmet_expectations();
    assert_eq!(unmet.len(), 1);
    assert!(unmet[0].to_string().contains("never-called"));
}

#[test]
#[should_panic(expected = "not met")]
fn assert_all_expectations_matched_panics_with_diagnostic() {
    let engine = builder().path("/x").respond_with_empty(200).build();
    engine.assert_all_expectations_matched();
}

#[test]
fn at_most_allows_zero_and_caps() {
    let engine = builder()
        .path("/a")
        .at_most(1)
        .respond_with_empty(200)
        .build();
    assert!(engine.verify_expectations().is_ok());
    assert!(status(&engine, "GET", "/a").is_ok());
    assert!(status(&engine, "GET", "/a").is_err());
    assert_eq!(Times::between(3, 1), Times::between(3, 3));
    assert_eq!(Times::exactly(2).to_string(), "exactly 2");
    assert_eq!(Times::at_least(2).to_string(), "at least 2");
    assert_eq!(Times::any().to_string(), "any number of times");
}

#[test]
fn in_sequence_enforces_declaration_order() {
    let engine = builder()
        .path("/login")
        .in_sequence()
        .respond_with_empty(200)
        .expect_request()
        .path("/chat")
        .in_sequence()
        .at_least(1)
        .respond_with_empty(200)
        .expect_request()
        .path("/logout")
        .in_sequence()
        .respond_with_empty(200)
        .build();
    // Out of order: /chat before /login.
    let err = status(&engine, "GET", "/chat").unwrap_err();
    let MockError::OutOfSequence {
        violation,
        blocked_by,
        ..
    } = err
    else {
        panic!("wrong error: {err}");
    };
    assert_eq!(violation, SequenceViolation::PredecessorUnsatisfied);
    assert_eq!(blocked_by.index(), 0);
    assert!(status(&engine, "GET", "/login").is_ok());
    assert!(status(&engine, "GET", "/chat").is_ok());
    assert!(status(&engine, "GET", "/chat").is_ok());
    assert!(status(&engine, "GET", "/logout").is_ok());
    // /chat is closed now that /logout was hit.
    let err = status(&engine, "GET", "/chat").unwrap_err();
    assert!(
        matches!(
            err,
            MockError::OutOfSequence {
                violation: SequenceViolation::AlreadyAdvanced,
                ..
            }
        ),
        "{err}"
    );
    assert!(engine.verify_expectations().is_ok());
}

#[test]
fn permissive_mode_returns_fallback_records_unmatched_and_no_errors() {
    let engine = MockEngine::builder()
        .mode(craft_provider_testing::common::Mode::Permissive {
            fallback: ResponseSpec::json(418, json!({"fallback": true})),
        })
        .build();
    let h = engine.handle(incoming("GET", "/whatever"));
    assert_eq!(h.outcome.unwrap().status(), Some(418));
    assert_eq!(engine.request_count(), 1);
    assert_eq!(engine.unmatched_requests().len(), 1);
    assert!(engine.mock_errors().is_empty());
    assert!(engine.verify_no_unmatched_requests().is_err());
}

#[test]
fn permissive_mode_still_uses_expectations_when_they_match() {
    let engine = builder().path("/a").respond_with_empty(200).build();
    let engine2 = {
        // Rebuild permissive with the same shape.
        ExpectationBuilder::new(
            MockEngineBuilder::new().mode(craft_provider_testing::common::Mode::permissive()),
        )
        .path("/a")
        .respond_with_empty(200)
        .build()
    };
    drop(engine);
    assert_eq!(status(&engine2, "GET", "/a").unwrap(), Some(200));
    assert_eq!(
        status(&engine2, "GET", "/a").unwrap(),
        Some(404),
        "exhausted -> fallback"
    );
    assert_eq!(status(&engine2, "GET", "/zzz").unwrap(), Some(404));
    assert_eq!(engine2.unmatched_requests().len(), 2);
}

#[test]
fn recording_sequence_clock_matched_expectation_and_clear() {
    let clock = Arc::new(ManualClock::new());
    let engine = ExpectationBuilder::new(MockEngineBuilder::new().clock(clock.clone()))
        .path("/a")
        .any_times()
        .respond_with_empty(200)
        .build();
    let _ = engine.handle(incoming("GET", "/a"));
    clock.advance(Duration::from_secs(3));
    let _ = engine.handle(incoming("GET", "/a"));
    let _ = engine.handle(incoming("GET", "/nope"));
    let reqs = engine.received_requests();
    assert_eq!(
        reqs.iter().map(|r| r.sequence()).collect::<Vec<_>>(),
        [0, 1, 2]
    );
    assert_eq!(reqs[0].received_at(), Duration::ZERO);
    assert_eq!(reqs[1].received_at(), Duration::from_secs(3));
    assert_eq!(reqs[0].matched_expectation().unwrap().index(), 0);
    assert!(reqs[2].matched_expectation().is_none());
    engine.clear_requests();
    assert_eq!(engine.request_count(), 0);
    assert!(engine.mock_errors().is_empty());
    let _ = engine.handle(incoming("GET", "/a"));
    assert_eq!(
        engine.last_request().unwrap().sequence(),
        3,
        "sequence numbers keep counting after clear"
    );
    assert_eq!(
        engine.expectation_status()[0].calls,
        3,
        "progress is not reset"
    );
}

#[test]
fn dynamic_responder_sees_the_request() {
    let engine = builder()
        .path_prefix("/echo/")
        .any_times()
        .respond_with_fn(|req| ResponseSpec::text(200, req.path().to_owned()))
        .build();
    let out = engine.handle(incoming("GET", "/echo/abc")).outcome.unwrap();
    let Some(craft_provider_testing::common::ResponseBody::Bytes(b)) = out.body() else {
        panic!("expected bytes");
    };
    assert_eq!(&b[..], b"/echo/abc");
}

#[test]
fn delayed_applies_to_every_response_form() {
    let d = Duration::from_millis(40);
    let engine = builder()
        .path("/a")
        .delayed(d)
        .respond_with_json(200, json!({}))
        .expect_request()
        .path("/b")
        .delayed(d)
        .respond_with_sequence(ResponseSequence::new([ResponseSpec::empty(200)]))
        .expect_request()
        .path("/c")
        .delayed(d)
        .respond_with_fn(|_| ResponseSpec::empty(200))
        .build();
    for p in ["/a", "/b", "/c"] {
        assert_eq!(
            engine.handle(incoming("GET", p)).outcome.unwrap().delay(),
            d,
            "{p}"
        );
    }
}

#[test]
fn verify_request_matches_and_count_errors() {
    let engine = MockEngine::builder()
        .mode(craft_provider_testing::common::Mode::permissive())
        .build();
    let _ = engine.handle(incoming("POST", "/v1/x").with_json_body(&json!({"model": "m"})));
    assert!(
        engine
            .verify_request_matches(0, &RequestMatcher::new().json_pointer("/model", json!("m")))
            .is_ok()
    );
    let err = engine
        .verify_request_matches(0, &RequestMatcher::new().method("GET"))
        .unwrap_err();
    assert!(matches!(
        err,
        MockError::RequestNotMatched { sequence: 0, .. }
    ));
    assert!(matches!(
        engine.verify_request_matches(5, &RequestMatcher::new()),
        Err(MockError::NoSuchRequest {
            index: 5,
            recorded: 1
        })
    ));
    assert!(matches!(
        engine.verify_request_count(2),
        Err(MockError::CountMismatch {
            expected: 2,
            actual: 1
        })
    ));
    assert!(engine.verify_request_count(1).is_ok());
}

#[tokio::test]
async fn wait_for_request_count_resolves_for_past_and_future_requests() {
    let engine = MockEngine::builder()
        .mode(craft_provider_testing::common::Mode::permissive())
        .build();
    let _ = engine.handle(incoming("GET", "/1"));
    // Already satisfied: resolves immediately.
    tokio::time::timeout(Duration::from_secs(1), engine.wait_for_request_count(1))
        .await
        .unwrap();
    let waiter = {
        let engine = engine.clone();
        tokio::spawn(async move { engine.wait_for_request_count(3).await })
    };
    tokio::task::yield_now().await;
    assert!(!waiter.is_finished());
    let _ = engine.handle(incoming("GET", "/2"));
    let _ = engine.handle(incoming("GET", "/3"));
    tokio::time::timeout(Duration::from_secs(5), waiter)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_handle_assigns_each_response_exactly_once_and_gap_free_sequences() {
    const N: usize = 32;
    let responses: Vec<ResponseSpec> = (0..N)
        .map(|i| ResponseSpec::json(200, json!({"i": i})))
        .collect();
    let engine = responses
        .into_iter()
        .fold(MockEngine::builder(), MockEngineBuilder::respond)
        .build();
    let handles: Vec<_> = (0..N)
        .map(|_| {
            let engine = engine.clone();
            tokio::spawn(async move {
                let h = engine.handle(incoming("POST", "/x"));
                let body = match h.outcome.unwrap().body().unwrap() {
                    craft_provider_testing::common::ResponseBody::Bytes(b) => b.clone(),
                    other => panic!("unexpected body {other:?}"),
                };
                let v: serde_json::Value = serde_json::from_slice(&body).unwrap();
                (h.request.sequence(), v["i"].as_u64().unwrap())
            })
        })
        .collect();
    let mut seen = Vec::new();
    for h in handles {
        seen.push(h.await.unwrap());
    }
    seen.sort_unstable();
    // Sequence numbers gap-free, response consumed FIFO in arrival (= sequence) order.
    for (idx, (seq, resp)) in seen.iter().enumerate() {
        assert_eq!(*seq as usize, idx);
        assert_eq!(*resp as usize, idx, "response index follows arrival order");
    }
}

#[test]
fn engine_is_usable_after_a_panicking_predicate() {
    let engine = builder()
        .predicate("boom", |r| {
            assert!(r.path() != "/boom", "predicate panic");
            true
        })
        .any_times()
        .respond_with_empty(200)
        .build();
    let e2 = engine.clone();
    let res = std::thread::spawn(move || {
        let _ = e2.handle(incoming("GET", "/boom"));
    })
    .join();
    assert!(res.is_err());
    // Poisoned lock is recovered; later requests work.
    assert_eq!(status(&engine, "GET", "/fine").unwrap(), Some(200));
}
