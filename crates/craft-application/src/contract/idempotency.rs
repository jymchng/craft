//! Contract of [`IdempotencyStore`].

use std::future::Future;
use std::sync::Arc;

use chrono::Duration;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::idempotency::IdempotencyKey;
use serde_json::json;

use super::{Fixture, new_clock};
use crate::ports::{IdempotencyScope, IdempotencyState};

/// Run every idempotency contract test on a fresh backend each.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Fixture>,
{
    lifecycle_replays_the_recorded_response(factory(new_clock()).await).await;
    exactly_one_concurrent_caller_starts(factory(new_clock()).await).await;
    keys_expire_and_are_scoped(factory(new_clock()).await).await;
}

fn key(s: &str) -> IdempotencyKey {
    IdempotencyKey::new(s).expect("valid key")
}

/// begin -> in flight -> complete -> replay; mismatches and abandonment.
pub async fn lifecycle_replays_the_recorded_response(fx: Fixture) {
    let now = fx.clock.now();
    let ttl = Duration::hours(24);
    let scope = IdempotencyScope::new("user-1", "turn.create");
    let k = key("req-1");

    assert_eq!(
        fx.idempotency
            .begin(&scope, &k, "fp-a", now, ttl)
            .await
            .unwrap(),
        IdempotencyState::Started
    );
    assert_eq!(
        fx.idempotency
            .begin(&scope, &k, "fp-a", now, ttl)
            .await
            .unwrap(),
        IdempotencyState::InFlight,
        "a retry while the first request runs must wait"
    );
    assert!(
        fx.idempotency
            .get(&scope, &k, now)
            .await
            .unwrap()
            .unwrap()
            .response
            .is_none()
    );

    fx.idempotency
        .complete(&scope, &k, json!({"turn_id": "trn_1"}), now)
        .await
        .unwrap();
    assert_eq!(
        fx.idempotency
            .begin(&scope, &k, "fp-a", now, ttl)
            .await
            .unwrap(),
        IdempotencyState::Replay(json!({"turn_id": "trn_1"}))
    );
    assert_eq!(
        fx.idempotency
            .begin(&scope, &k, "fp-b", now, ttl)
            .await
            .unwrap(),
        IdempotencyState::FingerprintMismatch,
        "same key, different request"
    );

    // Abandoning an in-flight key lets the client retry; completed keys stay.
    let k2 = key("req-2");
    fx.idempotency
        .begin(&scope, &k2, "fp", now, ttl)
        .await
        .unwrap();
    fx.idempotency.abandon(&scope, &k2).await.unwrap();
    assert_eq!(
        fx.idempotency
            .begin(&scope, &k2, "fp", now, ttl)
            .await
            .unwrap(),
        IdempotencyState::Started
    );
    fx.idempotency
        .complete(&scope, &k2, json!(1), now)
        .await
        .unwrap();
    fx.idempotency.abandon(&scope, &k2).await.unwrap();
    assert_eq!(
        fx.idempotency
            .begin(&scope, &k2, "fp", now, ttl)
            .await
            .unwrap(),
        IdempotencyState::Replay(json!(1))
    );
    // Completing a key that was never begun is an error.
    assert!(
        fx.idempotency
            .complete(&scope, &key("never"), json!(null), now)
            .await
            .is_err()
    );
}

/// Of N concurrent callers with the same key exactly one starts.
pub async fn exactly_one_concurrent_caller_starts(fx: Fixture) {
    let now = fx.clock.now();
    let scope = IdempotencyScope::new("user-1", "permission.decide");
    let k = key("race");
    let mut handles = Vec::new();
    for _ in 0..16 {
        let store = Arc::clone(&fx.idempotency);
        let (scope, k) = (scope.clone(), k.clone());
        handles.push(tokio::spawn(async move {
            store.begin(&scope, &k, "fp", now, Duration::hours(1)).await
        }));
    }
    let mut started = 0;
    let mut in_flight = 0;
    for h in handles {
        match h.await.expect("task").expect("begin") {
            IdempotencyState::Started => started += 1,
            IdempotencyState::InFlight => in_flight += 1,
            other => panic!("unexpected state {other:?}"),
        }
    }
    assert_eq!(started, 1);
    assert_eq!(in_flight, 15);
}

/// TTL expiry frees the key; scopes isolate principals and operations.
pub async fn keys_expire_and_are_scoped(fx: Fixture) {
    let now = fx.clock.now();
    let ttl = Duration::minutes(10);
    let alice = IdempotencyScope::new("alice", "turn.create");
    let bob = IdempotencyScope::new("bob", "turn.create");
    let alice_other_op = IdempotencyScope::new("alice", "session.fork");
    let k = key("shared");

    for scope in [&alice, &bob, &alice_other_op] {
        assert_eq!(
            fx.idempotency
                .begin(scope, &k, "fp", now, ttl)
                .await
                .unwrap(),
            IdempotencyState::Started,
            "scopes do not collide"
        );
    }
    fx.idempotency
        .complete(&alice, &k, json!("a"), now)
        .await
        .unwrap();
    assert_eq!(
        fx.idempotency
            .begin(&bob, &k, "fp", now, ttl)
            .await
            .unwrap(),
        IdempotencyState::InFlight,
        "bob never sees alice's response"
    );

    fx.clock.advance(Duration::minutes(10));
    let later = fx.clock.now();
    assert!(
        fx.idempotency
            .get(&alice, &k, later)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        fx.idempotency
            .begin(&alice, &k, "fp", later, ttl)
            .await
            .unwrap(),
        IdempotencyState::Started,
        "an expired key is free again"
    );
    // Two scopes were still stored but expired; purge removes them (and the
    // one that was just re-begun stays).
    let purged = fx.idempotency.purge_expired(later).await.unwrap();
    assert_eq!(purged, 2);
    assert_eq!(fx.idempotency.purge_expired(later).await.unwrap(), 0);
    assert!(
        fx.idempotency
            .get(&alice, &k, later)
            .await
            .unwrap()
            .is_some()
    );
}
