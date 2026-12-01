//! Shutdown requests: OS signals, `system.shutdown`, or the embedder.
//!
//! The first `SIGTERM` / `SIGINT` asks for the ordered, deadline-bounded
//! shutdown. A second one while that shutdown is running asks for the fast
//! path: remaining waits are cut short (durable state is consistent at every
//! step, so the next start recovers whatever was abandoned).

use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// How urgently the daemon was asked to stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum ShutdownUrgency {
    /// Nothing asked for a shutdown yet.
    None,
    /// Ordered shutdown within the configured deadline.
    Graceful,
    /// A second request arrived: stop waiting.
    Immediate,
}

/// A shared, level-triggered shutdown request.
#[derive(Debug, Clone)]
pub struct ShutdownSignal {
    tx: watch::Sender<ShutdownUrgency>,
}

impl Default for ShutdownSignal {
    fn default() -> Self {
        Self::new()
    }
}

impl ShutdownSignal {
    /// A signal nobody has raised.
    #[must_use]
    pub fn new() -> Self {
        let (tx, _rx) = watch::channel(ShutdownUrgency::None);
        Self { tx }
    }

    /// Ask for a shutdown. The first call requests the graceful path, any
    /// later call the immediate one (a second signal).
    pub fn request(&self) {
        self.tx.send_modify(|u| {
            *u = match *u {
                ShutdownUrgency::None => ShutdownUrgency::Graceful,
                ShutdownUrgency::Graceful | ShutdownUrgency::Immediate => {
                    ShutdownUrgency::Immediate
                }
            };
        });
    }

    /// Ask for the graceful path only if nothing was requested yet (used for
    /// `system.shutdown`, where a repeated request must not escalate).
    pub fn request_graceful(&self) {
        self.tx.send_if_modified(|u| {
            if *u == ShutdownUrgency::None {
                *u = ShutdownUrgency::Graceful;
                true
            } else {
                false
            }
        });
    }

    /// Current urgency.
    #[must_use]
    pub fn urgency(&self) -> ShutdownUrgency {
        *self.tx.borrow()
    }

    /// Resolve once the urgency is at least `level`.
    pub async fn reached(&self, level: ShutdownUrgency) {
        let mut rx = self.tx.subscribe();
        // The sender lives in `self`, so `wait_for` cannot fail while we wait.
        let _ = rx.wait_for(|u| *u >= level).await;
    }
}

/// Forward `SIGTERM` and `SIGINT` to `signal` until `stop` fires. The caller
/// owns the returned task.
///
/// # Errors
///
/// When the signal handlers cannot be installed.
#[cfg(unix)]
pub fn spawn_signal_listener(
    signal: ShutdownSignal,
    stop: CancellationToken,
) -> std::io::Result<JoinHandle<()>> {
    use tokio::signal::unix::{SignalKind, signal as unix_signal};
    let mut term = unix_signal(SignalKind::terminate())?;
    let mut int = unix_signal(SignalKind::interrupt())?;
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                Some(()) = term.recv() => {
                    tracing::info!(component = "daemon", signal = "SIGTERM", "shutdown requested");
                    signal.request();
                }
                Some(()) = int.recv() => {
                    tracing::info!(component = "daemon", signal = "SIGINT", "shutdown requested");
                    signal.request();
                }
            }
        }
    }))
}

/// Forward Ctrl-C to `signal` until `stop` fires.
///
/// # Errors
///
/// Never on this platform; the signature matches the unix one.
#[cfg(not(unix))]
pub fn spawn_signal_listener(
    signal: ShutdownSignal,
    stop: CancellationToken,
) -> std::io::Result<JoinHandle<()>> {
    Ok(tokio::spawn(async move {
        loop {
            tokio::select! {
                () = stop.cancelled() => break,
                result = tokio::signal::ctrl_c() => {
                    if result.is_err() {
                        break;
                    }
                    signal.request();
                }
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn first_request_is_graceful_second_is_immediate() {
        let signal = ShutdownSignal::new();
        assert_eq!(signal.urgency(), ShutdownUrgency::None);
        signal.request();
        assert_eq!(signal.urgency(), ShutdownUrgency::Graceful);
        signal.reached(ShutdownUrgency::Graceful).await;
        signal.request();
        assert_eq!(signal.urgency(), ShutdownUrgency::Immediate);
        signal.reached(ShutdownUrgency::Immediate).await;
    }

    #[tokio::test]
    async fn protocol_shutdown_never_escalates() {
        let signal = ShutdownSignal::new();
        signal.request_graceful();
        signal.request_graceful();
        assert_eq!(signal.urgency(), ShutdownUrgency::Graceful);
    }

    #[tokio::test]
    async fn waiters_are_woken() {
        let signal = ShutdownSignal::new();
        let waiter = {
            let signal = signal.clone();
            tokio::spawn(async move { signal.reached(ShutdownUrgency::Graceful).await })
        };
        tokio::task::yield_now().await;
        signal.request();
        tokio::time::timeout(std::time::Duration::from_secs(5), waiter)
            .await
            .unwrap()
            .unwrap();
    }
}
