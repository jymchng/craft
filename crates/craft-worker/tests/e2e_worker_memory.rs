//! End to end with a real `craft-worker` process (WP12 T4): the `memory`
//! tool and the memory index run in the worker and reach the daemon's memory
//! service over the worker channel (`WorkerRequest::Memory`). The daemon
//! resolves scopes and provenance from the fenced session and the recorded
//! tool call, never from what the worker sends. Same scenario as the
//! in-process test (`craft-daemon/tests/e2e_memory_tool.rs`).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../../craft-daemon/tests/support/mod.rs"]
mod support;

use std::path::PathBuf;

use craft_config::WorkerMode;
use support::memory::{rules, save_then_view_in_a_fresh_session};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_memory_tool_and_index_work_from_a_worker_process() {
    let root = tempfile::tempdir().unwrap();
    save_then_view_in_a_fresh_session(root.path(), |root, url| {
        let mut config = support::config(root, url, rules());
        config.execution.workers.mode = WorkerMode::Process;
        config.execution.workers.count = 1;
        config.execution.workers.capacity = 2;
        config.execution.workers.binary = Some(PathBuf::from(env!("CARGO_BIN_EXE_craft-worker")));
        config
    })
    .await;
}
