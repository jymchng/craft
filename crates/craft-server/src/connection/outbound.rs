//! Bounded outbound queue of one connection.
//!
//! Every frame the server sends to a connection (responses, notifications,
//! server-initiated requests) goes through [`Outbound`]. The queue is bounded
//! twice, by message count and by bytes. A producer that finds it full never
//! blocks and never grows it: the connection is declared a slow consumer and
//! is closed (`CloseReason::SlowConsumer`), so memory per connection stays
//! bounded no matter how slow or malicious the peer is. The client recovers
//! from durable history after reconnecting.
//!
//! **Droppable frames** ([`Outbound::try_send_droppable`]) are the exception
//! to "full means close": best-effort traffic (`stream.notify`) may only use
//! the first half of the queue, by messages and by bytes. When that half is
//! taken the frame is refused and the connection stays open, so live-only
//! updates can never crowd out, delay or cost the client its durable
//! `event.notify` batches and responses.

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

    /// Whether a best-effort frame of typical size would be accepted right
    /// now. Lets producers of droppable traffic skip serialization entirely
    /// while the peer is slow; [`try_send_droppable`](Self::try_send_droppable)
    /// still decides.
    #[must_use]
    pub fn droppable_has_room(&self) -> bool {
        !self.tx.is_closed()
            && self.tx.capacity() > self.tx.max_capacity().div_ceil(2)
            && self.queued_bytes() < self.max_bytes / 2
    }

    /// Queues a best-effort frame, but only while at least half of the queue
    /// (messages and bytes) stays free for frames that must not be lost. A
    /// refusal never marks the connection for closing.
    ///
    /// # Errors
    ///
    /// [`SendError::Overloaded`] when the droppable share of the queue is
    /// used up, [`SendError::Closed`] when the writer is gone.
    pub fn try_send_droppable(&self, text: String) -> Result<(), SendError> {
        if self.tx.is_closed() {
            return Err(SendError::Closed);
        }
        let reserved_messages = self.tx.max_capacity().div_ceil(2);
        if self.tx.capacity() <= reserved_messages {
            return Err(SendError::Overloaded);
        }
        let len = text.len();
        let before = self.queued_bytes.fetch_add(len, Ordering::AcqRel);
        if before.saturating_add(len) > self.max_bytes / 2 {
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
    async fn droppable_frames_use_at_most_half_the_queue() {
        let (tx, mut rx) = channel(4, 1000);
        assert!(tx.try_send_droppable("s1".into()).is_ok());
        assert!(tx.try_send_droppable("s2".into()).is_ok());
        assert!(!tx.droppable_has_room());
        // Half the slots are taken: droppable frames are refused...
        assert_eq!(
            tx.try_send_droppable("s3".into()),
            Err(SendError::Overloaded)
        );
        // ...while must-deliver frames still have their half.
        assert!(tx.try_send("d1".into()).is_ok());
        assert!(tx.try_send("d2".into()).is_ok());
        assert_eq!(tx.queued_bytes(), 8);
        assert_eq!(rx.recv().await.unwrap().text, "s1");
        assert_eq!(rx.recv().await.unwrap().text, "s2");
        assert_eq!(rx.recv().await.unwrap().text, "d1");
        // Room again once the writer drained.
        assert!(tx.droppable_has_room());
        assert!(tx.try_send_droppable("s3".into()).is_ok());
    }

    #[tokio::test]
    async fn droppable_frames_use_at_most_half_the_bytes() {
        let (tx, _rx) = channel(100, 20);
        assert!(tx.try_send_droppable("12345678".into()).is_ok());
        assert_eq!(
            tx.try_send_droppable("123".into()),
            Err(SendError::Overloaded)
        );
        assert_eq!(tx.queued_bytes(), 8, "a refused frame is not accounted");
        assert!(tx.try_send("1234567890".into()).is_ok());
    }

    #[tokio::test]
    async fn closed_when_writer_dropped() {
        let (tx, rx) = channel(2, 100);
        drop(rx);
        assert_eq!(tx.try_send("a".into()), Err(SendError::Closed));
        assert_eq!(tx.try_send_droppable("a".into()), Err(SendError::Closed));
        assert_eq!(tx.queued_bytes(), 0);
    }
}
