//! In-flight request handles.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use craft_protocol::events::{CancelRequestParams, METHOD_CANCEL_REQUEST};
use craft_protocol::jsonrpc::{Notification, RequestId};
use tokio::sync::oneshot;
use tokio::time::Sleep;

use crate::error::ClientError;
use crate::link::{CallResult, Link};

/// Removes the pending-table entry of a request and tells the server to stop
/// working on it, unless disarmed because the answer arrived.
pub(crate) struct PendingGuard {
    link: Arc<Link>,
    id: RequestId,
    reason: &'static str,
    armed: bool,
}

impl PendingGuard {
    pub(crate) fn new(link: Arc<Link>, id: RequestId) -> Self {
        Self {
            link,
            id,
            reason: "client dropped the request",
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }

    fn with_reason(mut self, reason: &'static str) -> Self {
        self.reason = reason;
        self
    }
}

impl Drop for PendingGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        // No leaks: the slot is freed even when the response never comes.
        self.link.forget(&self.id);
        let params = CancelRequestParams {
            id: self.id.clone(),
            reason: Some(self.reason.to_owned()),
        };
        let notification =
            Notification::new(METHOD_CANCEL_REQUEST, serde_json::to_value(params).ok());
        // Best effort and non-blocking (this runs in `Drop`): the control
        // queue is separate from the request queue, so cancellations are not
        // stuck behind a full request backlog.
        self.link.try_send_control(notification.into());
    }
}

/// A request that has been sent and awaits its response.
///
/// It is a [`Future`] resolving to the raw JSON-RPC response (success or
/// error). **Dropping it** or calling [`PendingCall::cancel`] sends
/// `$/cancelRequest` to the server and frees the pending slot. The request
/// deadline is enforced by the future itself: on expiry it resolves to
/// [`ClientError::Timeout`] and cancels the request.
#[must_use = "a PendingCall does nothing unless awaited; dropping it cancels the request"]
pub struct PendingCall {
    guard: Option<PendingGuard>,
    rx: oneshot::Receiver<CallResult>,
    sleep: Pin<Box<Sleep>>,
    method: String,
    timeout: Duration,
    id: RequestId,
    done: bool,
}

impl std::fmt::Debug for PendingCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingCall")
            .field("id", &self.id)
            .field("method", &self.method)
            .finish_non_exhaustive()
    }
}

impl PendingCall {
    pub(crate) fn new(
        guard: PendingGuard,
        rx: oneshot::Receiver<CallResult>,
        method: String,
        timeout: Duration,
    ) -> Self {
        let id = guard.id.clone();
        Self {
            guard: Some(guard),
            rx,
            sleep: Box::pin(tokio::time::sleep(timeout)),
            method,
            timeout,
            id,
            done: false,
        }
    }

    /// The JSON-RPC id of the request.
    #[must_use]
    pub fn id(&self) -> &RequestId {
        &self.id
    }

    /// Cancels the request: sends `$/cancelRequest` and frees the slot. A late
    /// response is ignored.
    pub fn cancel(mut self) {
        if let Some(guard) = self.guard.take() {
            drop(guard.with_reason("cancelled by caller"));
        }
    }
}

impl Future for PendingCall {
    type Output = CallResult;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        if this.done {
            return Poll::Ready(Err(ClientError::Closed));
        }
        match Pin::new(&mut this.rx).poll(cx) {
            Poll::Ready(result) => {
                this.done = true;
                if let Some(guard) = this.guard.as_mut() {
                    guard.disarm();
                }
                return Poll::Ready(result.unwrap_or(Err(ClientError::Closed)));
            }
            Poll::Pending => {}
        }
        if this.sleep.as_mut().poll(cx).is_ready() {
            this.done = true;
            if let Some(guard) = this.guard.take() {
                drop(guard.with_reason("request timed out"));
            }
            return Poll::Ready(Err(ClientError::Timeout {
                method: this.method.clone(),
                after: this.timeout,
            }));
        }
        Poll::Pending
    }
}
