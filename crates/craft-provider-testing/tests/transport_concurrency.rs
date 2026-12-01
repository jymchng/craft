//! Concurrent use: deterministic assignment, unique gap-free sequence numbers, isolation.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common_support;

use std::collections::BTreeSet;
use std::time::Duration;

use common_support::{get, post_json, send_collect};
use craft_provider_testing::common::{ResponseSequence, ResponseSpec};
use craft_provider_testing::transport::MockedTransport;
use serde_json::{Value, json};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sixty_four_concurrent_requests_with_distinct_matchers_each_get_their_own_response() {
    const N: usize = 64;
    let mut builder = MockedTransport::builder();
    for i in 0..N {
        builder = builder
            .expect_request()
            .method("POST")
            .json_pointer("/n", json!(i))
            .respond_with_json(200, json!({"echo": i}));
    }
    let t = builder.build();

    let tasks: Vec<_> = (0..N)
        .map(|i| {
            let t = t.clone();
            tokio::spawn(async move {
                let (status, body) =
                    send_collect(&t, post_json("http://h.test/v1/x", json!({"n": i})))
                        .await
                        .unwrap();
                let v: Value = serde_json::from_slice(&body).unwrap();
                (i, status, v["echo"].as_u64().unwrap() as usize)
            })
        })
        .collect();
    for task in tasks {
        let (i, status, echo) = task.await.unwrap();
        assert_eq!(status, 200);
        assert_eq!(echo, i, "request {i} received another request's response");
    }

    // Recording: sequence numbers unique and gap-free.
    let seqs: Vec<u64> = t.received_requests().iter().map(|r| r.sequence()).collect();
    assert_eq!(seqs.len(), N);
    assert_eq!(seqs, (0..N as u64).collect::<Vec<_>>());
    assert_eq!(seqs.iter().copied().collect::<BTreeSet<_>>().len(), N);
    t.assert_all_expectations_matched();
    t.assert_no_mock_errors();
    // Every request is linked to exactly its own expectation.
    let matched: BTreeSet<usize> = t
        .received_requests()
        .iter()
        .map(|r| r.matched_expectation().unwrap().index())
        .collect();
    assert_eq!(matched.len(), N);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn ordered_sequence_under_thirty_two_senders_is_consumed_exactly_once() {
    const N: usize = 32;
    let mut builder = MockedTransport::builder();
    for i in 0..N {
        builder = builder.respond_with_json(200, json!({"i": i}));
    }
    let t = builder.build();
    let tasks: Vec<_> = (0..N)
        .map(|_| {
            let t = t.clone();
            tokio::spawn(async move {
                let (_, body) = send_collect(&t, get("http://h.test/")).await.unwrap();
                serde_json::from_slice::<Value>(&body).unwrap()["i"]
                    .as_u64()
                    .unwrap()
            })
        })
        .collect();
    let mut got = Vec::new();
    for task in tasks {
        got.push(task.await.unwrap());
    }
    got.sort_unstable();
    assert_eq!(
        got,
        (0..N as u64).collect::<Vec<_>>(),
        "each response exactly once"
    );
    t.assert_all_expectations_matched();
    t.assert_no_mock_errors();
    // The (N+1)th request is exhausted, even concurrently.
    assert!(send_collect(&t, get("http://h.test/")).await.is_err());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn assignment_follows_arrival_order_not_completion_order() {
    // Response 0 is slow, response 1 fast. Whoever arrives first gets response 0.
    let t = MockedTransport::builder()
        .respond_with(ResponseSpec::json(200, json!({"i": 0})).delayed(Duration::from_millis(80)))
        .respond_with(ResponseSpec::json(200, json!({"i": 1})))
        .build();
    let first = {
        let t = t.clone();
        tokio::spawn(async move { send_collect(&t, get("http://h.test/")).await.unwrap() })
    };
    t.wait_for_request_count(1).await;
    let second = {
        let t = t.clone();
        tokio::spawn(async move { send_collect(&t, get("http://h.test/")).await.unwrap() })
    };
    let (_, b1) = first.await.unwrap();
    let (_, b2) = second.await.unwrap();
    assert_eq!(serde_json::from_slice::<Value>(&b1).unwrap()["i"], 0);
    assert_eq!(serde_json::from_slice::<Value>(&b2).unwrap()["i"], 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn per_expectation_sequence_is_fifo_under_concurrency() {
    const N: usize = 16;
    let seq = ResponseSequence::new((0..N).map(|i| ResponseSpec::json(200, json!({"i": i}))));
    let t = MockedTransport::builder()
        .expect_request()
        .path("/s")
        .respond_with_sequence(seq)
        .build();
    let tasks: Vec<_> = (0..N)
        .map(|_| {
            let t = t.clone();
            tokio::spawn(async move {
                let (_, b) = send_collect(&t, get("http://h.test/s")).await.unwrap();
                serde_json::from_slice::<Value>(&b).unwrap()["i"]
                    .as_u64()
                    .unwrap()
            })
        })
        .collect();
    let mut got = Vec::new();
    for task in tasks {
        got.push(task.await.unwrap());
    }
    got.sort_unstable();
    assert_eq!(got, (0..N as u64).collect::<Vec<_>>());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn independent_mocks_do_not_share_state() {
    let a = MockedTransport::builder().permissive().build();
    let b = MockedTransport::builder().permissive().build();
    let (ta, tb) = (a.clone(), b.clone());
    let ha = tokio::spawn(async move {
        for _ in 0..20 {
            send_collect(&ta, get("http://h.test/a")).await.unwrap();
        }
    });
    let hb = tokio::spawn(async move {
        for _ in 0..5 {
            send_collect(&tb, get("http://h.test/b")).await.unwrap();
        }
    });
    ha.await.unwrap();
    hb.await.unwrap();
    assert_eq!(a.request_count(), 20);
    assert_eq!(b.request_count(), 5);
    assert!(a.received_requests().iter().all(|r| r.path() == "/a"));
}
