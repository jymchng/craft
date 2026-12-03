//! Contract of [`ApiTokenRepo`](crate::ports::ApiTokenRepo).

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::Arc;

use chrono::Duration;
use craft_domain::clock::{Clock, ManualClock};
use craft_domain::ids::UserId;

use super::{Fixture, new_clock};
use crate::ports::{ApiTokenRecord, ApiTokenSource, PortErrorKind};

/// Run every API token contract test on a fresh backend each.
pub async fn run<F, Fut>(factory: &F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Fixture>,
{
    records_round_trip_and_ids_are_unique(factory(new_clock()).await).await;
    revocation_is_idempotent_and_permanent(factory(new_clock()).await).await;
    last_use_only_moves_forward(factory(new_clock()).await).await;
    put_replaces_configuration_tokens(factory(new_clock()).await).await;
}

/// A record as the server would store it (fake digest material).
#[must_use]
pub fn token_record(
    id: &str,
    user: UserId,
    now: chrono::DateTime<chrono::Utc>,
    source: ApiTokenSource,
) -> ApiTokenRecord {
    ApiTokenRecord {
        id: id.to_owned(),
        user_id: user,
        name: format!("{id}-name"),
        scopes: BTreeSet::from(["transcript.read".to_owned(), "admin".to_owned()]),
        source,
        salt: vec![7; 16],
        digest: vec![9; 32],
        created_at: now,
        expires_at: Some(now + Duration::days(30)),
        revoked_at: None,
        last_used_at: None,
    }
}

/// create / get / list round-trip every field; ids are unique.
pub async fn records_round_trip_and_ids_are_unique(fx: Fixture) {
    let now = fx.clock.now();
    let user = UserId::new();
    let a = token_record("tok_a", user, now, ApiTokenSource::Api);
    let mut b = token_record(
        "tok_b",
        UserId::new(),
        now - Duration::seconds(5),
        ApiTokenSource::Api,
    );
    b.expires_at = None;
    b.scopes = BTreeSet::new();
    fx.api_tokens.create(a.clone()).await.unwrap();
    fx.api_tokens.create(b.clone()).await.unwrap();
    assert_eq!(fx.api_tokens.get("tok_a").await.unwrap(), a);
    assert_eq!(fx.api_tokens.get("tok_b").await.unwrap(), b);

    let dup = fx
        .api_tokens
        .create(token_record("tok_a", user, now, ApiTokenSource::Api))
        .await
        .unwrap_err();
    assert_eq!(dup.kind(), PortErrorKind::AlreadyExists, "{dup}");
    assert_eq!(fx.api_tokens.get("tok_a").await.unwrap(), a, "unchanged");

    let missing = fx.api_tokens.get("tok_missing").await.unwrap_err();
    assert_eq!(missing.kind(), PortErrorKind::NotFound);

    // Ordered by (created_at, id).
    let listed = fx.api_tokens.list().await.unwrap();
    assert_eq!(listed, vec![b, a]);
    // Debug never prints credential material.
    let shown = format!("{:?}", listed[0]);
    assert!(
        !shown.contains("salt") && !shown.contains("digest"),
        "{shown}"
    );
}

/// Revocation sets `revoked_at` once and is never undone by `revoke`.
pub async fn revocation_is_idempotent_and_permanent(fx: Fixture) {
    let now = fx.clock.now();
    let record = token_record("tok_r", UserId::new(), now, ApiTokenSource::Api);
    fx.api_tokens.create(record.clone()).await.unwrap();
    assert!(record.is_active(now));

    let at = now + Duration::seconds(3);
    assert!(fx.api_tokens.revoke("tok_r", at).await.unwrap());
    assert!(
        !fx.api_tokens
            .revoke("tok_r", at + Duration::seconds(1))
            .await
            .unwrap(),
        "second revoke is a no-op"
    );
    let stored = fx.api_tokens.get("tok_r").await.unwrap();
    assert_eq!(
        stored.revoked_at,
        Some(at),
        "the first revocation time stays"
    );
    assert!(!stored.is_active(now));

    let err = fx.api_tokens.revoke("tok_none", at).await.unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::NotFound);
}

/// `record_use` moves `last_used_at` forward only.
pub async fn last_use_only_moves_forward(fx: Fixture) {
    let now = fx.clock.now();
    fx.api_tokens
        .create(token_record(
            "tok_u",
            UserId::new(),
            now,
            ApiTokenSource::Api,
        ))
        .await
        .unwrap();
    let later = now + Duration::minutes(5);
    fx.api_tokens.record_use("tok_u", later).await.unwrap();
    fx.api_tokens
        .record_use("tok_u", now + Duration::minutes(1))
        .await
        .unwrap();
    assert_eq!(
        fx.api_tokens.get("tok_u").await.unwrap().last_used_at,
        Some(later)
    );
    let err = fx
        .api_tokens
        .record_use("tok_none", later)
        .await
        .unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::NotFound);
}

/// `put` creates and replaces whole records (configuration tokens whose
/// secret changed between starts).
pub async fn put_replaces_configuration_tokens(fx: Fixture) {
    let now = fx.clock.now();
    let source = ApiTokenSource::Config {
        reference: "server.auth.token".to_owned(),
    };
    let mut record = token_record("tok_c", UserId::new(), now, source.clone());
    record.expires_at = None;
    fx.api_tokens.put(record.clone()).await.unwrap();
    assert_eq!(fx.api_tokens.get("tok_c").await.unwrap(), record);

    fx.api_tokens
        .revoke("tok_c", now + Duration::seconds(1))
        .await
        .unwrap();
    let mut rotated = record.clone();
    rotated.salt = vec![1; 16];
    rotated.digest = vec![2; 32];
    rotated.revoked_at = None;
    fx.api_tokens.put(rotated.clone()).await.unwrap();
    let stored = fx.api_tokens.get("tok_c").await.unwrap();
    assert_eq!(stored, rotated);
    assert_eq!(stored.source, source);
    assert_eq!(fx.api_tokens.list().await.unwrap().len(), 1);
}
