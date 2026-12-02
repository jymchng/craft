//! Artifact metadata rows (`SqliteStore::{put,get,list}_artifact(s)`) and the
//! redaction scrub of an artifact reference: content-identifying fields are
//! withdrawn while the row (and the transcript references to it) survive.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use chrono::Duration;
use common::{file_env, new_session};
use craft_application::ports::{PageRequest, PortErrorKind};
use craft_domain::clock::Clock;
use craft_domain::entities::{Artifact, RedactionMode, RedactionRecord, RedactionTarget};
use craft_domain::ids::{ArtifactId, SessionId};
use sqlx::Connection;

fn sha(byte: char) -> String {
    std::iter::repeat_n(byte, 64).collect()
}

fn artifact(session: SessionId, name: &str, now: chrono::DateTime<chrono::Utc>) -> Artifact {
    Artifact::new(
        session,
        name,
        "text/plain",
        42,
        Some(sha('a')),
        format!("blobs/aa/{name}"),
        now,
    )
    .unwrap()
}

#[tokio::test]
async fn artifact_metadata_round_trips_and_lists_per_session_oldest_first() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "artifacts").await;
    let other = new_session(&store, &clock, "other").await;

    let first = artifact(s.id, "first.txt", clock.now());
    clock.advance(Duration::seconds(1));
    let second = artifact(s.id, "second.txt", clock.now());
    let foreign = artifact(other.id, "foreign.txt", clock.now());
    for a in [&second, &first, &foreign] {
        store.put_artifact(a).await.unwrap();
    }
    assert_eq!(store.get_artifact(&first.id).await.unwrap(), first);

    // Replacing the metadata row is allowed (upsert).
    let mut renamed = first.clone();
    renamed.name = "renamed.txt".into();
    store.put_artifact(&renamed).await.unwrap();
    assert_eq!(
        store.get_artifact(&first.id).await.unwrap().name,
        "renamed.txt"
    );

    let page = store
        .list_artifacts(&s.id, &PageRequest::default())
        .await
        .unwrap();
    let names: Vec<&str> = page.items.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        ["renamed.txt", "second.txt"],
        "oldest first, own session only"
    );
    assert!(page.next_cursor.is_none());

    // Keyset pagination walks the same order one row at a time.
    let one = store
        .list_artifacts(&s.id, &PageRequest::first(1))
        .await
        .unwrap();
    assert_eq!(one.items.len(), 1);
    let rest = store
        .list_artifacts(
            &s.id,
            &PageRequest::after(one.next_cursor.clone().expect("a second page"), 1),
        )
        .await
        .unwrap();
    assert_eq!(rest.items[0].id, second.id);

    let missing = store.get_artifact(&ArtifactId::new()).await.unwrap_err();
    assert_eq!(missing.kind(), PortErrorKind::NotFound);
}

#[tokio::test]
async fn redacting_an_artifact_withdraws_its_name_and_hash_but_keeps_the_row() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "redact artifact").await;
    let a = artifact(s.id, "customer-export.csv", clock.now());
    store.put_artifact(&a).await.unwrap();

    let record = RedactionRecord::new(
        s.id,
        RedactionTarget::Artifact(a.id),
        RedactionMode::Erase,
        "personal data",
        None,
        clock.now(),
    )
    .unwrap();
    common::ports(&store)
        .redactions
        .append(record.clone())
        .await
        .unwrap();

    let scrubbed = store.get_artifact(&a.id).await.unwrap();
    assert_eq!(scrubbed.id, a.id);
    assert_eq!(scrubbed.session_id, a.session_id);
    assert_eq!(scrubbed.name, "[redacted]");
    assert_eq!(scrubbed.sha256, None);
    assert_eq!(scrubbed.storage_key, "");
    assert_eq!(scrubbed.size_bytes, a.size_bytes, "size is not content");

    // The indexed hash column is cleared too, so the blob can no longer be
    // located by content address.
    let mut c = sqlx::SqliteConnection::connect(&format!("sqlite://{}", env.path.display()))
        .await
        .unwrap();
    let hash: Option<String> = sqlx::query_scalar("SELECT sha256 FROM artifacts")
        .fetch_one(&mut c)
        .await
        .unwrap();
    assert_eq!(hash, None);

    let records = common::ports(&store)
        .redactions
        .list_by_session(&s.id)
        .await
        .unwrap();
    assert_eq!(records, vec![record]);
}

#[tokio::test]
async fn redacting_a_missing_artifact_still_records_the_redaction() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "redact nothing").await;
    let record = RedactionRecord::new(
        s.id,
        RedactionTarget::Artifact(ArtifactId::new()),
        RedactionMode::Withhold,
        "pre-emptive",
        None,
        clock.now(),
    )
    .unwrap();
    common::ports(&store)
        .redactions
        .append(record.clone())
        .await
        .unwrap();
    assert_eq!(
        common::ports(&store)
            .redactions
            .list_by_session(&s.id)
            .await
            .unwrap(),
        vec![record]
    );
}
