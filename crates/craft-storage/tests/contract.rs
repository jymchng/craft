//! The `craft-application` contract suites, run against `SqliteStore` on a temp-file database
//! and on an in-memory database. These are the same suites the in-memory backend passes, which
//! is what keeps "services tested on memory behave the same on SQLite" honest (ADR 0011).

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use craft_application::contract::{self, Fixture};
use craft_domain::clock::ManualClock;
use craft_storage::{SqliteStore, StorageConfig};

static COUNTER: AtomicU32 = AtomicU32::new(0);

/// Factory for fresh temp-file databases; all files live in one temp dir that outlives the run.
fn file_factory(
    dir: Arc<tempfile::TempDir>,
) -> impl Fn(Arc<ManualClock>) -> std::pin::Pin<Box<dyn Future<Output = Fixture>>> {
    move |clock| {
        let dir = Arc::clone(&dir);
        Box::pin(async move {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = dir.path().join(format!("contract-{n}.db"));
            let store = SqliteStore::open_with_clock(StorageConfig::file(path), clock.clone())
                .await
                .expect("open file store");
            Fixture::from_single(clock, store)
        })
    }
}

fn memory_factory() -> impl Fn(Arc<ManualClock>) -> std::pin::Pin<Box<dyn Future<Output = Fixture>>>
{
    |clock| {
        Box::pin(async move {
            let store = SqliteStore::in_memory(clock.clone())
                .await
                .expect("open in-memory store");
            Fixture::from_single(clock, store)
        })
    }
}

macro_rules! contract_tests {
    ($($name:ident => $suite:ident),+ $(,)?) => {
        mod file {
            use super::*;
            $(
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn $name() {
                    let dir = Arc::new(tempfile::tempdir().expect("tempdir"));
                    contract::$suite::run(&file_factory(dir)).await;
                }
            )+

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn run_all() {
                let dir = Arc::new(tempfile::tempdir().expect("tempdir"));
                contract::run_all(file_factory(dir)).await;
            }
        }

        mod memory {
            use super::*;
            $(
                #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
                async fn $name() {
                    contract::$suite::run(&memory_factory()).await;
                }
            )+

            #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
            async fn run_all() {
                contract::run_all(memory_factory()).await;
            }
        }
    };
}

/// The hub store contract (migration `0011_hub`) on a temp file and in memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hub_state_suite() {
    use craft_application::ports::HubStateStore;
    let dir = Arc::new(tempfile::tempdir().expect("tempdir"));
    contract::hub_state::run(&|clock: Arc<ManualClock>| {
        let dir = Arc::clone(&dir);
        async move {
            let n = COUNTER.fetch_add(1, Ordering::SeqCst);
            let path = dir.path().join(format!("hub-{n}.db"));
            let store = SqliteStore::open_with_clock(StorageConfig::file(path), clock)
                .await
                .expect("open file store");
            Arc::new(store) as Arc<dyn HubStateStore>
        }
    })
    .await;
    contract::hub_state::run(&|clock: Arc<ManualClock>| async move {
        let store = SqliteStore::in_memory(clock)
            .await
            .expect("open in-memory store");
        Arc::new(store) as Arc<dyn HubStateStore>
    })
    .await;
}

contract_tests! {
    event_store_suite => event_store,
    session_suite => session,
    turn_suite => turn,
    approval_suite => approval,
    idempotency_suite => idempotency,
    api_token_suite => api_token,
}

/// `BackgroundStore` has its own suite (it is not part of the `Fixture`: background records do
/// not join a `WriteBatch`), with a plain store factory.
mod background {
    use super::*;
    use craft_application::ports::BackgroundStore;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn background_suite_file() {
        let dir = Arc::new(tempfile::tempdir().expect("tempdir"));
        contract::background::run(|| {
            let dir = Arc::clone(&dir);
            async move {
                let n = COUNTER.fetch_add(1, Ordering::SeqCst);
                let path = dir.path().join(format!("background-{n}.db"));
                let store = SqliteStore::open(StorageConfig::file(path))
                    .await
                    .expect("open file store");
                Arc::new(store) as Arc<dyn BackgroundStore>
            }
        })
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn background_suite_memory() {
        contract::background::run(|| async {
            let store = SqliteStore::open_in_memory()
                .await
                .expect("open in-memory store");
            Arc::new(store) as Arc<dyn BackgroundStore>
        })
        .await;
    }
}
