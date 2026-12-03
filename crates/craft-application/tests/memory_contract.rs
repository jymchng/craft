//! Runs the backend-independent contract suites against the in-memory
//! implementation. `craft-storage` runs the same suites against SQLite.

use std::sync::Arc;

use craft_application::contract::{self, Fixture};
use craft_application::memory::MemoryStore;
use craft_domain::clock::ManualClock;

async fn memory(clock: Arc<ManualClock>) -> Fixture {
    let store = MemoryStore::with_clock(clock.clone());
    Fixture::from_single(clock, store)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn event_store_contract() {
    contract::event_store::run(&memory).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn session_repo_contract() {
    contract::session::run(&memory).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn turn_repo_contract() {
    contract::turn::run(&memory).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_repo_contract() {
    contract::approval::run(&memory).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn idempotency_store_contract() {
    contract::idempotency::run(&memory).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn background_store_contract() {
    contract::background::run(|| async {
        Arc::new(craft_application::memory::MemoryBackgroundStore::new())
            as Arc<dyn craft_application::ports::BackgroundStore>
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn agentic_memory_repo_contract() {
    contract::memory::run(&|clock: Arc<ManualClock>| async move {
        contract::memory::MemoryFixture {
            repo: Arc::new(MemoryStore::with_clock(clock.clone())),
            clock,
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn all_suites_via_run_all() {
    contract::run_all(memory).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hub_state_contract() {
    contract::hub_state::run(&|clock: Arc<ManualClock>| async move {
        Arc::new(MemoryStore::with_clock(clock)) as Arc<dyn craft_application::ports::HubStateStore>
    })
    .await;
}
