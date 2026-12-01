//! Per-call mutual exclusion.
//!
//! `begin` and `resume` for one [`ToolExecutionId`] run under that id's lock.
//! This is what makes 32 concurrent `resume` calls execute the tool exactly
//! once: the first holder claims and runs the call, every other caller waits,
//! then re-reads the durable record, finds it terminal and returns the stored
//! outcome.
//!
//! The lock is process-local. Exclusion *between processes* comes from the
//! session's execution lease: stores reject writes of a worker whose fencing
//! token is stale, so a second daemon cannot commit a competing transition.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use craft_domain::ids::ToolExecutionId;
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

/// A set of async mutexes keyed by [`ToolExecutionId`]; entries disappear when
/// nobody holds or waits for them.
#[derive(Debug, Default)]
pub(crate) struct KeyedLocks {
    map: Mutex<HashMap<ToolExecutionId, Arc<AsyncMutex<()>>>>,
}

/// Holds the lock for one id until dropped.
#[derive(Debug)]
pub(crate) struct KeyGuard {
    guard: Option<OwnedMutexGuard<()>>,
    id: ToolExecutionId,
    locks: Arc<KeyedLocks>,
}

impl KeyedLocks {
    pub(crate) async fn lock(self: &Arc<Self>, id: ToolExecutionId) -> KeyGuard {
        let entry = {
            let mut map = self.map.lock().unwrap_or_else(PoisonError::into_inner);
            Arc::clone(map.entry(id).or_default())
        };
        let guard = entry.lock_owned().await;
        KeyGuard {
            guard: Some(guard),
            id,
            locks: Arc::clone(self),
        }
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

impl Drop for KeyGuard {
    fn drop(&mut self) {
        // Release first: the guard owns an `Arc` clone of the mutex.
        drop(self.guard.take());
        let mut map = self
            .locks
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = map.get(&self.id)
            && Arc::strong_count(entry) == 1
        {
            map.remove(&self.id);
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use super::*;

    #[tokio::test]
    async fn serialises_same_key_and_cleans_up() {
        let locks = Arc::new(KeyedLocks::default());
        let id = ToolExecutionId::new();
        let running = Arc::new(AtomicUsize::new(0));
        let max = Arc::new(AtomicUsize::new(0));
        let mut tasks = Vec::new();
        for _ in 0..16 {
            let (locks, running, max) = (locks.clone(), running.clone(), max.clone());
            tasks.push(tokio::spawn(async move {
                let _g = locks.lock(id).await;
                let now = running.fetch_add(1, Ordering::SeqCst) + 1;
                max.fetch_max(now, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(2)).await;
                running.fetch_sub(1, Ordering::SeqCst);
            }));
        }
        for t in tasks {
            t.await.unwrap();
        }
        assert_eq!(max.load(Ordering::SeqCst), 1);
        assert_eq!(locks.len(), 0, "entries must not leak");
    }

    #[tokio::test]
    async fn different_keys_do_not_block_each_other() {
        let locks = Arc::new(KeyedLocks::default());
        let a = locks.lock(ToolExecutionId::new()).await;
        let b =
            tokio::time::timeout(Duration::from_secs(1), locks.lock(ToolExecutionId::new())).await;
        assert!(b.is_ok());
        drop(a);
    }
}
