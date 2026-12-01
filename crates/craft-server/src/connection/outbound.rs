//! Bounded outbound queue of one connection.
//!
//! Every frame the server sends to a connection (responses, notifications,
//! server-initiated requests) goes through [`Outbound`]. The queue is bounded
//! twice, by message count and by bytes. A producer that finds it full never
//! blocks and never grows it: the connection is declared a slow consumer and
//! is closed (`CloseReason::SlowConsumer`), so memory per connection stays
//! bounded no matter how slow or malicious the peer is. The client recovers
//! from durable history after reconnecting.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::mpsc;

/// Why a connection is being closed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloseReason {
    /// The peer closed or the transport failed.
    PeerGone,
    /// The server is shutting down.
    ServerShutdown,
    /// The outbound queue overflowed.
    SlowConsumer,
    /// The peer sent something the server will not tolerate (oversize frame,
    /// binary frame, ...).
    PolicyViolation(String),
    /// No traffic within the idle timeout.
    IdleTimeout,
    /// The credential used by the connection was revoked.
    CredentialRevoked,
    /// The client said goodbye.
    Bye,
}

impl CloseReason {
    /// WebSocket close code for this reason.
    #[must_use]
    pub const fn websocket_code(&self) -> u16 {
        match self {
            Self::PeerGone | Self::Bye => 1000,
            Self::ServerShutdown => 1001,
            Self::SlowConsumer
            | Self::PolicyViolation(_)
            | Self::CredentialRevoked
            | Self::IdleTimeout => 1008,
        }
    }

    /// Short human-readable reason (sent in the close frame; never contains
    /// secrets).
    #[must_use]
    pub fn text(&self) -> String {
        match self {
            Self::PeerGone => "peer closed".to_owned(),
            Self::ServerShutdown => "serverShuttingDown".to_owned(),
            Self::SlowConsumer => "slow consumer".to_owned(),
            Self::PolicyViolation(m) => m.clone(),
            Self::IdleTimeout => "idle timeout".to_owned(),
            Self::CredentialRevoked => "credential revoked".to_owned(),
            Self::Bye => "bye".to_owned(),
        }
    }
}

/// Why a frame could not be queued.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SendError {
    /// The connection is gone.
    Closed,
    /// The queue is full; the connection has been marked for closing.
    Overloaded,
}

/// A queued frame with its accounted size.
#[derive(Debug)]
pub struct Frame {
    /// The serialized JSON-RPC message.
    pub text: String,
}

/// Producer half. Cheap to clone.
#[derive(Debug, Clone)]
pub struct Outbound {
    tx: mpsc::Sender<Frame>,
    queued_bytes: Arc<AtomicUsize>,
    max_bytes: usize,
}

/// Consumer half, owned by the connection writer task.
#[derive(Debug)]
pub struct OutboundRx {
    rx: mpsc::Receiver<Frame>,
    queued_bytes: Arc<AtomicUsize>,
}

/// Creates a queue bounded by `messages` and `max_bytes`.
#[must_use]
pub fn channel(messages: usize, max_bytes: usize) -> (Outbound, OutboundRx) {
    let (tx, rx) = mpsc::channel(messages.max(1));
    let queued_bytes = Arc::new(AtomicUsize::new(0));
    (
        Outbound {
            tx,
            queued_bytes: Arc::clone(&queued_bytes),
            max_bytes,
        },
        OutboundRx { rx, queued_bytes },
    )
}

impl Outbound {
    /// Queues a frame without waiting.
    ///
    /// # Errors
    ///
    /// [`SendError::Overloaded`] when the message or byte bound is exceeded,
    /// [`SendError::Closed`] when the writer is gone.
    pub fn try_send(&self, text: String) -> Result<(), SendError> {
        let len = text.len();
        let before = self.queued_bytes.fetch_add(len, Ordering::AcqRel);
        if before.saturating_add(len) > self.max_bytes {
            self.queued_bytes.fetch_sub(len, Ordering::AcqRel);
            return Err(SendError::Overloaded);
        }
        match self.tx.try_send(Frame { text }) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Full(_)) => {
                self.queued_bytes.fetch_sub(len, Ordering::AcqRel);
                Err(SendError::Overloaded)
            }
            Err(mpsc::error::TrySendError::Closed(_)) => {
                self.queued_bytes.fetch_sub(len, Ordering::AcqRel);
                Err(SendError::Closed)
            }
        }
    }

    /// Bytes currently queued.
    #[must_use]
    pub fn queued_bytes(&self) -> usize {
        self.queued_bytes.load(Ordering::Acquire)
    }

    /// Whether the writer has gone away.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.tx.is_closed()
    }
}

impl OutboundRx {
    /// The next queued frame.
    pub async fn recv(&mut self) -> Option<Frame> {
        let frame = self.rx.recv().await?;
        self.queued_bytes
            .fetch_sub(frame.text.len(), Ordering::AcqRel);
        Some(frame)
    }

    /// Takes whatever is queued right now without waiting (used to flush a
    /// final error before closing).
    pub fn try_recv(&mut self) -> Option<Frame> {
        let frame = self.rx.try_recv().ok()?;
        self.queued_bytes
            .fetch_sub(frame.text.len(), Ordering::AcqRel);
        Some(frame)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn bounded_by_messages() {
        let (tx, mut rx) = channel(2, 1024);
        assert!(tx.try_send("a".into()).is_ok());
        assert!(tx.try_send("b".into()).is_ok());
        assert_eq!(tx.try_send("c".into()), Err(SendError::Overloaded));
        assert_eq!(rx.recv().await.unwrap().text, "a");
        assert!(tx.try_send("c".into()).is_ok());
    }

    #[tokio::test]
    async fn bounded_by_bytes() {
        let (tx, mut rx) = channel(100, 10);
        assert!(tx.try_send("12345678".into()).is_ok());
        assert_eq!(tx.try_send("123".into()), Err(SendError::Overloaded));
        assert_eq!(tx.queued_bytes(), 8);
        rx.recv().await;
        assert_eq!(tx.queued_bytes(), 0);
        assert!(tx.try_send("123".into()).is_ok());
    }

    #[tokio::test]
    async fn closed_when_writer_dropped() {
        let (tx, rx) = channel(2, 100);
        drop(rx);
        assert_eq!(tx.try_send("a".into()), Err(SendError::Closed));
        assert_eq!(tx.queued_bytes(), 0);
    }
}
