//! Error types of the SDK.
//!
//! [`ClientError`] never loses the server's structured error: an
//! [`RpcError`] (code, message and the raw `data` member including
//! `details`) is carried unchanged in [`ClientError::Rpc`].

use std::time::Duration;

use craft_protocol::error::ErrorKind;
use craft_protocol::events::BatchError;
use craft_protocol::jsonrpc::RpcError;

/// A failure of the underlying transport (connection, framing, keepalive).
///
/// `Clone` so one failure can be fanned out to every in-flight request.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum TransportError {
    /// The connection could not be established.
    #[error("failed to connect: {0}")]
    Connect(String),
    /// An I/O error on an established connection.
    #[error("i/o error: {0}")]
    Io(String),
    /// The peer closed the connection or it was lost.
    #[error("connection lost: {0}")]
    ConnectionLost(String),
    /// The transport was closed locally.
    #[error("transport closed")]
    Closed,
    /// The peer did not answer keepalive pings in time.
    #[error("keepalive timeout: no traffic for {0:?}")]
    KeepaliveTimeout(Duration),
    /// A frame exceeded the maximum size.
    #[error("frame too large: more than {limit} bytes")]
    FrameTooLarge {
        /// The configured limit.
        limit: usize,
    },
    /// The transport does not exist on this platform or build.
    #[error("unsupported transport: {0}")]
    Unsupported(String),
    /// An HTTP-level failure (status outside 2xx with no JSON-RPC body).
    #[error("http status {status}")]
    Http {
        /// The HTTP status code.
        status: u16,
    },
    /// The peer violated the transport framing rules.
    #[error("framing violation: {0}")]
    Framing(String),
}

impl TransportError {
    /// True when reconnecting or repeating the request may succeed.
    #[must_use]
    pub fn is_transient(&self) -> bool {
        match self {
            Self::Connect(_)
            | Self::Io(_)
            | Self::ConnectionLost(_)
            | Self::KeepaliveTimeout(_) => true,
            Self::Http { status } => matches!(status, 408 | 429 | 500 | 502 | 503 | 504),
            Self::Closed | Self::FrameTooLarge { .. } | Self::Unsupported(_) | Self::Framing(_) => {
                false
            }
        }
    }
}

/// Why a [`SessionSubscription`](crate::SessionSubscription) ended with an error.
///
/// After yielding one of these, the stream ends.
#[derive(Debug, Clone, thiserror::Error)]
#[non_exhaustive]
pub enum SubscriptionError {
    /// The consumer did not keep up and the bounded buffers stayed full for
    /// longer than the slow-consumer timeout; the subscription was closed
    /// instead of growing memory. Resubscribe from the last processed sequence.
    #[error("slow consumer: subscription buffer stayed full for {waited:?}")]
    SlowConsumer {
        /// How long the reader waited for buffer space.
        waited: Duration,
    },
    /// The connection was closed (client closed, or reconnection gave up).
    #[error("connection closed: {0}")]
    ConnectionClosed(String),
    /// The server rejected the (re)subscription with a non-recoverable error.
    #[error("subscription rejected by server: {0}")]
    Rejected(RpcError),
    /// The server sent a batch that violates the delivery rules.
    #[error("invalid event batch: {0}")]
    InvalidBatch(BatchError),
    /// A sequence gap could not be repaired by replay or resubscription.
    #[error("unrecoverable sequence gap after {last_sequence}: {reason}")]
    GapUnrecoverable {
        /// Last sequence that was delivered to the consumer.
        last_sequence: u64,
        /// What was tried.
        reason: String,
    },
    /// The transport cannot carry subscriptions (for example plain HTTP).
    #[error("transport does not support subscriptions")]
    Unsupported,
}

/// Every failure a client call can report.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ClientError {
    /// Connection-level failure.
    #[error("transport error: {0}")]
    Transport(#[from] TransportError),
    /// The peer sent something that is not valid protocol (unparsable frame,
    /// result that does not match the method schema).
    #[error("protocol error: {0}")]
    Protocol(String),
    /// The server answered with a JSON-RPC error. The structured data is kept.
    #[error("server error: {0}")]
    Rpc(RpcError),
    /// No response within the request timeout. A `$/cancelRequest` was sent.
    #[error("request `{method}` timed out after {after:?}")]
    Timeout {
        /// Method name.
        method: String,
        /// The elapsed deadline.
        after: Duration,
    },
    /// The request was cancelled locally.
    #[error("request cancelled")]
    Cancelled,
    /// The client is closed (or reconnection permanently gave up).
    #[error("client closed")]
    Closed,
    /// No protocol version overlap. `error` is the server's structured answer
    /// (`details.hint` is `upgrade_client` or `upgrade_server`) when the
    /// server produced one.
    #[error("protocol version negotiation failed: {message}")]
    VersionNegotiation {
        /// Human readable explanation.
        message: String,
        /// The server's error, if it sent one.
        error: Option<Box<RpcError>>,
    },
    /// The server does not offer capabilities this client requires, or the
    /// operation needs one that was not negotiated.
    #[error("capability mismatch: missing {missing:?}")]
    CapabilityMismatch {
        /// The missing capability names.
        missing: Vec<String>,
    },
    /// A subscription failed.
    #[error("subscription error: {0}")]
    Subscription(#[from] SubscriptionError),
    /// Invalid options (bad endpoint, unsupported scheme, ...).
    #[error("configuration error: {0}")]
    Config(String),
    /// The operation is not available on this transport or build.
    #[error("unsupported: {0}")]
    Unsupported(String),
}

impl ClientError {
    /// The server's error, when this failure came from a JSON-RPC error response.
    #[must_use]
    pub fn rpc_error(&self) -> Option<&RpcError> {
        match self {
            Self::Rpc(e) => Some(e),
            Self::VersionNegotiation { error, .. } => error.as_deref(),
            Self::Subscription(SubscriptionError::Rejected(e)) => Some(e),
            _ => None,
        }
    }

    /// The protocol error taxonomy kind, when the server supplied one.
    #[must_use]
    pub fn kind(&self) -> Option<ErrorKind> {
        self.rpc_error().map(RpcError::kind)
    }

    /// True for request timeouts.
    #[must_use]
    pub fn is_timeout(&self) -> bool {
        matches!(self, Self::Timeout { .. })
    }

    /// True when repeating the *identical* request after a backoff may succeed.
    ///
    /// This is about the error only. Whether a request may be repeated at all
    /// also depends on its idempotency class (see [`RetryPolicy`](crate::RetryPolicy)).
    /// Tool and execution failures are never transient: they may be destructive.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        match self {
            Self::Transport(t) => t.is_transient(),
            Self::Timeout { .. } => true,
            Self::Rpc(e) => {
                !matches!(
                    e.kind(),
                    ErrorKind::ToolFailure | ErrorKind::ExecutionFailure
                ) && e.is_retryable()
            }
            _ => false,
        }
    }

    /// Minimum delay the server asked for before a retry (`retry_after_ms`).
    #[must_use]
    pub fn retry_after(&self) -> Option<Duration> {
        self.rpc_error()
            .and_then(|e| e.error_data())
            .and_then(|d| d.retry_after_ms)
            .map(Duration::from_millis)
    }

    pub(crate) fn from_rpc(error: RpcError) -> Self {
        if error.kind() == ErrorKind::UnsupportedProtocolVersion {
            return Self::VersionNegotiation {
                message: error.message.clone(),
                error: Some(Box::new(error)),
            };
        }
        Self::Rpc(error)
    }
}
