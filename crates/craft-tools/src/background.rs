//! Background work seen from the tools (WP5): the [`BackgroundHost`] seam and
//! the [`PromotionRegistry`].
//!
//! * [`BackgroundHost`] is implemented by the control plane (the daemon's
//!   background-work supervisor). Tools hand it processes that must outlive
//!   their call (`shell_run` with `run_in_background`, a promoted call), start
//!   monitors through it, and read or stop background work through it. The
//!   host owns the durable task records, the watchers that notice completion
//!   and the wake-up turns; the tools never touch them.
//! * [`PromotionRegistry`] lets a client move a **running** foreground call to
//!   the background (`tool.background`, the TUI's Ctrl+B). A backgroundable
//!   tool body registers a slot for its `ToolExecutionId` while it waits for
//!   its process; a promotion request reaches only that waiting body, which
//!   hands the process to the host and returns "moved to background" to the
//!   model. A call that is not waiting in such a body (any other tool, a call
//!   that already finished, a call on another daemon) has no slot and cannot
//!   be promoted. The registry is in-process state: it holds no durable data
//!   and needs none, because the outcome is recorded by the host.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use craft_application::ports::BackgroundTask;
use craft_domain::ids::{ProcessId, RuntimeId, SessionId, ToolExecutionId};
use craft_execution::{ProcessSpec, StreamKind};
use tokio::sync::{mpsc, oneshot};

use crate::error::ToolError;

/// A process a tool hands over as background work.
#[derive(Debug, Clone)]
pub struct AdoptShell {
    /// Owning session.
    pub session_id: SessionId,
    /// Runtime that started it.
    pub runtime_id: RuntimeId,
    /// The call that started (or was promoted into) it.
    pub tool_execution_id: ToolExecutionId,
    /// The managed process (already started on the session's executor).
    pub process_id: ProcessId,
    /// Short description for notices.
    pub description: String,
    /// Command line for display (redacted by the host).
    pub command: String,
    /// A running foreground call was moved to the background.
    pub promoted: bool,
}

/// A monitor to start.
#[derive(Debug, Clone)]
pub struct StartMonitor {
    /// Owning session.
    pub session_id: SessionId,
    /// Runtime starting it.
    pub runtime_id: RuntimeId,
    /// The call that starts it.
    pub tool_execution_id: ToolExecutionId,
    /// What to run (working directory already resolved and checked).
    pub spec: ProcessSpec,
    /// Command line for display (redacted by the host).
    pub command: String,
    /// Short description for notices.
    pub description: String,
    /// Deadline; the host's default when `None`, clamped to its maximum.
    pub timeout_ms: Option<u64>,
    /// Only lines matching this regular expression are delivered.
    pub filter: Option<String>,
    /// Whether delivered batches wake the session.
    pub wake: bool,
}

/// A read of a process's output.
#[derive(Debug, Clone)]
pub struct ReadOutput {
    /// Caller's session (the process must belong to it).
    pub session_id: SessionId,
    /// Process.
    pub process_id: ProcessId,
    /// Read from this byte offset; `None` reads the tail.
    pub offset: Option<u64>,
    /// Bytes of tail when `offset` is `None`.
    pub tail_bytes: usize,
    /// Most bytes returned.
    pub max_bytes: usize,
    /// Restrict to one stream.
    pub stream: Option<StreamKind>,
}

/// Output of a process as read through the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutputView {
    /// One line describing the process state (`running`, `exited (code 0)`).
    pub status_line: String,
    /// Whether the process is still running.
    pub live: bool,
    /// Text read (streams interleaved in arrival order).
    pub text: String,
    /// Offset to continue from.
    pub next_offset: u64,
    /// One past the last stored byte.
    pub end_offset: u64,
    /// Bytes discarded by log retention before `next_offset`'s window.
    pub missed_bytes: u64,
}

/// The control plane's background-work service, as the tools see it.
#[async_trait]
pub trait BackgroundHost: Send + Sync + fmt::Debug {
    /// Check the background limits for one more task of `session` (call
    /// before starting a process that will become background work).
    ///
    /// # Errors
    /// `background.limit_exceeded` when a limit is reached.
    async fn admit(&self, session: &SessionId) -> Result<(), ToolError>;

    /// Record `shell` as background work and watch it.
    ///
    /// # Errors
    /// Limits, or a store failure (the process keeps running; it is still a
    /// managed process of the session).
    async fn adopt_shell(&self, shell: AdoptShell) -> Result<BackgroundTask, ToolError>;

    /// Start a monitor (admission, process start, record, watcher).
    ///
    /// # Errors
    /// Limits, an invalid filter, a refused command.
    async fn start_monitor(&self, monitor: StartMonitor) -> Result<BackgroundTask, ToolError>;

    /// Stop a process of `session` (background task or any managed
    /// process). Returns a one-line description of the final state.
    ///
    /// # Errors
    /// `process.not_found` for unknown processes or those of another
    /// session.
    async fn stop(&self, session: &SessionId, process: &ProcessId) -> Result<String, ToolError>;

    /// Read output of a process of the caller's session (durable log first,
    /// so it works after the process ended and after a restart).
    ///
    /// # Errors
    /// `process.not_found` for unknown processes or those of another
    /// session.
    async fn read_output(&self, read: ReadOutput) -> Result<OutputView, ToolError>;

    /// Background tasks of `session`, oldest first.
    ///
    /// # Errors
    /// Store failures.
    async fn list(&self, session: &SessionId) -> Result<Vec<BackgroundTask>, ToolError>;
}

// ---- promotion -----------------------------------------------------------------

/// A request delivered to a waiting tool body: move your process to the
/// background and answer with its id.
#[derive(Debug)]
pub struct PromoteAsk {
    reply: oneshot::Sender<Result<ProcessId, String>>,
}

impl PromoteAsk {
    /// Answer the request.
    pub fn answer(self, result: Result<ProcessId, String>) {
        let _ = self.reply.send(result);
    }
}

/// Why a promotion was refused.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PromoteError {
    /// No backgroundable body is waiting for this call.
    #[error("the tool call is not running a backgroundable command")]
    NotPromotable,
    /// The call belongs to another session.
    #[error("no such tool call in this session")]
    WrongSession,
    /// The body finished (or refused) before it could hand the process over.
    #[error("the tool call could not be moved to the background: {0}")]
    Refused(String),
}

struct Slot {
    session: SessionId,
    tx: mpsc::Sender<PromoteAsk>,
}

/// Live promotion slots (module docs).
#[derive(Default)]
pub struct PromotionRegistry {
    slots: Mutex<HashMap<ToolExecutionId, Slot>>,
}

impl fmt::Debug for PromotionRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromotionRegistry")
            .field("slots", &self.lock().len())
            .finish()
    }
}

impl PromotionRegistry {
    /// An empty registry.
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ToolExecutionId, Slot>> {
        self.slots.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Open a slot for `call`; it closes when the returned guard drops.
    #[must_use]
    pub fn register(self: &Arc<Self>, call: ToolExecutionId, session: SessionId) -> PromotionSlot {
        let (tx, rx) = mpsc::channel(1);
        self.lock().insert(call, Slot { session, tx });
        PromotionSlot {
            registry: Arc::clone(self),
            call,
            rx,
        }
    }

    /// Whether a body is waiting for `call`.
    #[must_use]
    pub fn is_waiting(&self, call: &ToolExecutionId) -> bool {
        self.lock().contains_key(call)
    }

    /// Ask the body waiting for `call` to move its process to the
    /// background.
    ///
    /// # Errors
    /// See [`PromoteError`].
    pub async fn promote(
        &self,
        session: &SessionId,
        call: &ToolExecutionId,
    ) -> Result<ProcessId, PromoteError> {
        let tx = {
            let slots = self.lock();
            let slot = slots.get(call).ok_or(PromoteError::NotPromotable)?;
            if slot.session != *session {
                return Err(PromoteError::WrongSession);
            }
            slot.tx.clone()
        };
        let (reply, rx) = oneshot::channel();
        tx.send(PromoteAsk { reply })
            .await
            .map_err(|_| PromoteError::Refused("the command already finished".to_owned()))?;
        match rx.await {
            Ok(Ok(process)) => Ok(process),
            Ok(Err(reason)) => Err(PromoteError::Refused(reason)),
            Err(_) => Err(PromoteError::Refused(
                "the command already finished".to_owned(),
            )),
        }
    }
}

/// A body's open slot; receives promotion requests. Closing (dropping) it
/// makes later requests fail with [`PromoteError::NotPromotable`].
pub struct PromotionSlot {
    registry: Arc<PromotionRegistry>,
    call: ToolExecutionId,
    rx: mpsc::Receiver<PromoteAsk>,
}

impl fmt::Debug for PromotionSlot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PromotionSlot")
            .field("call", &self.call)
            .finish_non_exhaustive()
    }
}

impl PromotionSlot {
    /// The next promotion request.
    pub async fn next(&mut self) -> Option<PromoteAsk> {
        self.rx.recv().await
    }
}

impl Drop for PromotionSlot {
    fn drop(&mut self) {
        self.registry.lock().remove(&self.call);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn promotion_reaches_only_the_waiting_body_of_the_right_session() {
        let reg = PromotionRegistry::new();
        let session = SessionId::new();
        let call = ToolExecutionId::new();
        assert_eq!(
            reg.promote(&session, &call).await,
            Err(PromoteError::NotPromotable)
        );
        let mut slot = reg.register(call, session);
        assert!(reg.is_waiting(&call));
        assert_eq!(
            reg.promote(&SessionId::new(), &call).await,
            Err(PromoteError::WrongSession)
        );
        let pid = ProcessId::new();
        let body = tokio::spawn(async move {
            let ask = slot.next().await.unwrap();
            ask.answer(Ok(pid));
            drop(slot);
        });
        assert_eq!(reg.promote(&session, &call).await, Ok(pid));
        body.await.unwrap();
        assert!(!reg.is_waiting(&call));
        assert_eq!(
            reg.promote(&session, &call).await,
            Err(PromoteError::NotPromotable)
        );
    }

    #[tokio::test]
    async fn a_body_that_finishes_refuses() {
        let reg = PromotionRegistry::new();
        let session = SessionId::new();
        let call = ToolExecutionId::new();
        let slot = reg.register(call, session);
        let waiter = {
            let reg = Arc::clone(&reg);
            tokio::spawn(async move { reg.promote(&session, &call).await })
        };
        tokio::task::yield_now().await;
        drop(slot);
        assert!(matches!(
            waiter.await.unwrap(),
            Err(PromoteError::Refused(_) | PromoteError::NotPromotable)
        ));
    }
}
