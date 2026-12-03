//! Unit-of-work operations not exercised by the atomicity tests in
//! `storage.rs`: runtime writes fenced by generation inside a batch, and item
//! writes that roll back with the batch.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::{file_env, new_session, queued_turn};
use craft_application::ports::{PortErrorKind, RuntimeRepo, WriteBatch};
use craft_domain::clock::Clock;
use craft_domain::entities::{Item, ItemPayload, Runtime, StatusUpdatePayload};
use craft_domain::ids::WorkerId;
use craft_domain::sequence::{Generation, Ordinal};

fn status_item(turn: &craft_domain::entities::Turn, now: chrono::DateTime<chrono::Utc>) -> Item {
    let mut item = Item::new(
        turn.session_id,
        turn.id,
        Ordinal::FIRST,
        ItemPayload::StatusUpdate(StatusUpdatePayload {
            message: "recovering".into(),
            phase: None,
        }),
        now,
    );
    item.complete(None, now).unwrap();
    item
}

#[tokio::test]
async fn a_stale_runtime_generation_fails_the_whole_batch() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let now = clock.now();
    let s = new_session(&store, &clock, "fenced").await;
    let turn = queued_turn(s.id, 1, None, now);
    common::ports(&store)
        .turns
        .create(turn.clone())
        .await
        .unwrap();

    // A runtime that has already been replaced once (generation 2).
    let mut rt = Runtime::new(s.id, None, now);
    rt.assign_worker(WorkerId::new()).unwrap();
    rt.begin_start().unwrap();
    rt.mark_running(now).unwrap();
    rt.begin_recovery().unwrap();
    rt.restart(WorkerId::new()).unwrap();
    assert_eq!(rt.generation.get(), 2);
    RuntimeRepo::create(&store, rt.clone()).await.unwrap();

    // A writer still holding generation 1 tries to write the runtime and an
    // item in one batch: the fence rejects it and the item is not written.
    let mut stale = rt.clone();
    stale.set_checkpoint(craft_domain::ids::CheckpointId::new());
    let item = status_item(&turn, now);
    let batch = WriteBatch::new()
        .item(item.clone())
        .runtime(stale.clone(), Some(Generation::INITIAL));
    let err = common::ports(&store).uow.commit(batch).await.unwrap_err();
    assert_eq!(err.kind(), PortErrorKind::Conflict, "{err}");
    assert_eq!(
        common::ports(&store)
            .items
            .get(&item.id)
            .await
            .unwrap_err()
            .kind(),
        PortErrorKind::NotFound,
        "the item rolled back with the batch"
    );
    assert_eq!(
        RuntimeRepo::get(&store, &rt.id)
            .await
            .unwrap()
            .checkpoint_id,
        None
    );

    // The current generation passes the fence; both writes land.
    let batch = WriteBatch::new()
        .item(item.clone())
        .runtime(stale.clone(), Some(rt.generation));
    common::ports(&store).uow.commit(batch).await.unwrap();
    assert_eq!(
        common::ports(&store)
            .items
            .get(&item.id)
            .await
            .unwrap()
            .value,
        item
    );
    assert_eq!(
        RuntimeRepo::get(&store, &rt.id)
            .await
            .unwrap()
            .checkpoint_id,
        stale.checkpoint_id
    );
}

#[tokio::test]
async fn an_unfenced_runtime_write_creates_or_replaces_the_row() {
    let env = file_env().await;
    let (store, clock) = (env.store.clone(), env.clock.clone());
    let s = new_session(&store, &clock, "unfenced").await;
    let rt = Runtime::new(s.id, None, clock.now());
    common::ports(&store)
        .uow
        .commit(WriteBatch::new().runtime(rt.clone(), None))
        .await
        .unwrap();
    assert_eq!(RuntimeRepo::get(&store, &rt.id).await.unwrap(), rt);

    // A fenced write of a runtime that does not exist yet has nothing to
    // compare against and is accepted.
    let other = new_session(&store, &clock, "fresh").await;
    let fresh = Runtime::new(other.id, None, clock.now());
    common::ports(&store)
        .uow
        .commit(WriteBatch::new().runtime(fresh.clone(), Some(Generation::INITIAL)))
        .await
        .unwrap();
    assert_eq!(RuntimeRepo::get(&store, &fresh.id).await.unwrap(), fresh);
}
