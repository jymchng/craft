//! [`ControlLink`]: how worker-side remote ports reach the control plane, and
//! [`SwitchableLink`], the implementation that survives a reconnect.
//!
//! While the channel is down, a call waits (at most its timeout) for a new
//! connection, then fails with `Unavailable`, which every caller treats as
//! transient. A call whose connection drops mid-flight is **not** repeated
//! here: its outcome is unknown, and only the caller knows whether the call is
//! idempotent (the gateway contract makes the turn-scoped ones so).

use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::Value;
use tokio::sync::watch;

use super::error::WireError;
use super::peer::RpcPeer;
use super::wire::{WorkerNotice, WorkerRequest, to_value};

/// The worker's path to the control plane.
#[async_trait]
pub trait ControlLink: Send + Sync + fmt::Debug {
    /// Make one call.
    async fn call(&self, request: WorkerRequest) -> Result<Value, WireError>;
    /// Send a droppable notice; `false` when dropped.
    fn notify(&self, notice: WorkerNotice) -> bool;
}

#[async_trait]
impl ControlLink for RpcPeer {
    async fn call(&self, request: WorkerRequest) -> Result<Value, WireError> {
        RpcPeer::call(self, to_value(&request)?).await
    }

    fn notify(&self, notice: WorkerNotice) -> bool {
        match to_value(&notice) {
            Ok(v) => RpcPeer::notify(self, v),
            Err(_) => false,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A link whose underlying channel can be replaced (reconnect).
pub struct SwitchableLink {
    current: Mutex<Option<Arc<RpcPeer>>>,
    changed: watch::Sender<u64>,
    call_timeout: Duration,
}

impl fmt::Debug for SwitchableLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SwitchableLink")
            .field("connected", &self.connected())
            .finish_non_exhaustive()
    }
}

impl SwitchableLink {
    /// A link with no channel yet.
    #[must_use]
    pub fn new(call_timeout: Duration) -> Self {
        let (changed, _) = watch::channel(0);
        Self {
            current: Mutex::new(None),
            changed,
            call_timeout,
        }
    }

    /// Install a (new) channel.
    pub fn connect(&self, peer: Arc<RpcPeer>) {
        *lock(&self.current) = Some(peer);
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
    }

    /// Drop the current channel (it closed).
    pub fn disconnect(&self) -> Option<Arc<RpcPeer>> {
        let old = lock(&self.current).take();
        self.changed.send_modify(|v| *v = v.wrapping_add(1));
        old
    }

    /// The current channel if it is open.
    #[must_use]
    pub fn peer(&self) -> Option<Arc<RpcPeer>> {
        lock(&self.current)
            .as_ref()
            .filter(|p| !p.is_closed())
            .cloned()
    }

    /// Whether an open channel is installed.
    #[must_use]
    pub fn connected(&self) -> bool {
        self.peer().is_some()
    }

    async fn wait_for_peer(&self, limit: Duration) -> Option<Arc<RpcPeer>> {
        let mut rx = self.changed.subscribe();
        let deadline = tokio::time::Instant::now() + limit;
        loop {
            if let Some(p) = self.peer() {
                return Some(p);
            }
            if tokio::time::timeout_at(deadline, rx.changed())
                .await
                .is_err()
            {
                return None;
            }
        }
    }
}

#[async_trait]
impl ControlLink for SwitchableLink {
    async fn call(&self, request: WorkerRequest) -> Result<Value, WireError> {
        let Some(peer) = self.wait_for_peer(self.call_timeout).await else {
            return Err(WireError::new(
                super::WireErrorCode::Unavailable,
                "control plane unreachable",
            ));
        };
        peer.call_with_timeout(to_value(&request)?, self.call_timeout)
            .await
    }

    fn notify(&self, notice: WorkerNotice) -> bool {
        self.peer()
            .is_some_and(|p| ControlLink::notify(p.as_ref(), notice))
    }
}
