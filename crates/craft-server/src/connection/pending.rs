//! Pending table of server-initiated requests.
//!
//! The server may call the client (`permission.request`, `input.request`,
//! `client.ping`). Each call gets a fresh id (`srv-<n>`, a different id space
//! from client requests), a response slot, and a timeout owned by the caller.
//! The table is bounded; responses with unknown ids are ignored (late answers
//! after a timeout, or a confused peer).

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use craft_protocol::jsonrpc::{RequestId, Response};
use tokio::sync::oneshot;

/// Table of in-flight server-initiated requests of one connection.
#[derive(Debug)]
pub struct ServerCalls {
    next: AtomicU64,
    max: usize,
    pending: Mutex<HashMap<RequestId, oneshot::Sender<Response>>>,
}

impl ServerCalls {
    /// A table accepting at most `max` concurrent calls.
    #[must_use]
    pub fn new(max: usize) -> Self {
        Self {
            next: AtomicU64::new(1),
            max,
            pending: Mutex::new(HashMap::new()),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<RequestId, oneshot::Sender<Response>>> {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reserves an id and a response slot, or `None` when the table is full.
    pub fn begin(&self) -> Option<(RequestId, oneshot::Receiver<Response>)> {
        let mut map = self.lock();
        if map.len() >= self.max {
            return None;
        }
        let id = RequestId::String(format!("srv-{}", self.next.fetch_add(1, Ordering::Relaxed)));
        let (tx, rx) = oneshot::channel();
        map.insert(id.clone(), tx);
        Some((id, rx))
    }

    /// Delivers a response to its waiter. Returns whether one was waiting.
    pub fn resolve(&self, response: Response) -> bool {
        let Some(id) = response.id.clone() else {
            return false;
        };
        let slot = self.lock().remove(&id);
        slot.is_some_and(|tx| tx.send(response).is_ok())
    }

    /// Forgets a call (timeout, cancellation).
    pub fn forget(&self, id: &RequestId) {
        self.lock().remove(id);
    }

    /// Number of calls in flight.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    /// Whether no call is in flight.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[tokio::test]
    async fn begin_resolve_and_bounds() {
        let calls = ServerCalls::new(2);
        let (id1, rx1) = calls.begin().unwrap();
        let (_id2, _rx2) = calls.begin().unwrap();
        assert!(calls.begin().is_none(), "bounded");
        assert!(calls.resolve(Response::success(id1.clone(), json!({}))));
        assert!(rx1.await.is_ok());
        assert!(
            !calls.resolve(Response::success(id1, json!({}))),
            "late/duplicate"
        );
        assert_eq!(calls.len(), 1);
        assert!(calls.begin().is_some());
    }

    #[test]
    fn unknown_response_ids_are_ignored() {
        let calls = ServerCalls::new(1);
        assert!(!calls.resolve(Response::success("nope", json!({}))));
    }
}
