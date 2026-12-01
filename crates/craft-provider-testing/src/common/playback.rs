//! Executing a scripted response over time: delays, timeouts, cancellation.
//!
//! These helpers are transport-agnostic. [`MockedTransport`](crate::transport::MockedTransport)
//! maps their results onto [`HttpResponse`](craft_provider::HttpResponse) and
//! [`TransportError`](craft_provider::TransportError); an HTTP server maps them onto
//! a socket (a [`Played::Failed`] becomes an aborted connection).
//!
//! # Time and cancellation semantics
//!
//! * Every wait uses `tokio::time` (virtual-time friendly).
//! * Precedence when several conditions become true at the same instant:
//!   cancellation, then the call deadline, then the phase timeout (response/idle), then
//!   the scripted wait completing. A scripted delay that is **at least** as long as a
//!   timeout therefore counts as a timeout.
//! * Waits never hold a lock.

use std::collections::VecDeque;
use std::time::Duration;

use bytes::Bytes;
use craft_provider::{CallContext, TimeoutPhase};
use tokio::time::{Instant, sleep, sleep_until};
use tokio_util::sync::CancellationToken;

use super::response::{StreamStep, TransportFailure};

/// Cancellation and time limits that apply while a response is played.
///
/// Built from a [`CallContext`] and the request's timeouts (see
/// [`from_call`](Self::from_call)), or by hand for non-transport users.
#[derive(Debug, Clone, Default)]
pub struct PlayContext {
    /// Cancelling aborts any wait promptly.
    pub cancel: CancellationToken,
    /// Absolute call deadline.
    pub deadline: Option<Instant>,
    /// Maximum wait for the response head.
    pub response_timeout: Option<Duration>,
    /// Maximum silence between body chunks.
    pub idle_timeout: Option<Duration>,
}

impl PlayContext {
    /// A context that only honours `cancel`.
    #[must_use]
    pub fn new(cancel: CancellationToken) -> Self {
        Self {
            cancel,
            ..Self::default()
        }
    }

    /// Takes the token and deadline from a production [`CallContext`]; the timeouts come
    /// from the request.
    #[must_use]
    pub fn from_call(
        ctx: &CallContext,
        response_timeout: Option<Duration>,
        idle_timeout: Option<Duration>,
    ) -> Self {
        Self {
            cancel: ctx.cancel.clone(),
            deadline: ctx.deadline,
            response_timeout,
            idle_timeout,
        }
    }
}

/// Waits `duration` (forever when `None`) subject to cancellation, the deadline and an
/// optional phase `limit`.
///
/// # Errors
/// [`TransportFailure::Cancelled`] or [`TransportFailure::Timeout`] when the wait is cut
/// short.
pub async fn wait(
    duration: Option<Duration>,
    ctx: &PlayContext,
    limit: Option<(Duration, TimeoutPhase)>,
) -> Result<(), TransportFailure> {
    if ctx.cancel.is_cancelled() {
        return Err(TransportFailure::Cancelled);
    }
    if ctx.deadline.is_some_and(|d| Instant::now() >= d) {
        return Err(TransportFailure::Timeout(TimeoutPhase::Deadline));
    }
    if duration == Some(Duration::ZERO) {
        return Ok(());
    }
    let scripted = async {
        match duration {
            Some(d) => sleep(d).await,
            None => std::future::pending::<()>().await,
        }
    };
    let phase = async {
        match limit {
            Some((d, _)) => sleep(d).await,
            None => std::future::pending::<()>().await,
        }
    };
    let deadline = async {
        match ctx.deadline {
            Some(t) => sleep_until(t).await,
            None => std::future::pending::<()>().await,
        }
    };
    tokio::select! {
        biased;
        () = ctx.cancel.cancelled() => Err(TransportFailure::Cancelled),
        () = deadline => Err(TransportFailure::Timeout(TimeoutPhase::Deadline)),
        () = phase => Err(TransportFailure::Timeout(
            limit.map_or(TimeoutPhase::Response, |(_, p)| p),
        )),
        () = scripted => Ok(()),
    }
}

/// Waits for a response head: `delay` bounded by `ctx.response_timeout`, the deadline and
/// cancellation.
///
/// # Errors
/// See [`wait`].
pub async fn wait_for_head(delay: Duration, ctx: &PlayContext) -> Result<(), TransportFailure> {
    let limit = ctx.response_timeout.map(|d| (d, TimeoutPhase::Response));
    wait(Some(delay), ctx, limit).await
}

/// What the next poll of a [`StepPlayer`] produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Played {
    /// A body chunk.
    Chunk(Bytes),
    /// The body failed; the player is finished.
    Failed(TransportFailure),
    /// The body ended cleanly; the player is finished.
    End,
}

/// Plays a [`StreamStep`] script one poll at a time.
///
/// # Example
///
/// ```
/// use craft_provider_testing::common::{PlayContext, Played, StepPlayer, StreamStep};
/// use tokio_util::sync::CancellationToken;
///
/// # #[tokio::main(flavor = "current_thread", start_paused = true)]
/// # async fn main() {
/// let ctx = PlayContext::new(CancellationToken::new());
/// let mut p = StepPlayer::new(vec![
///     StreamStep::chunk("a"),
///     StreamStep::delay_ms(50),
///     StreamStep::chunk("b"),
/// ]);
/// assert!(matches!(p.next(&ctx).await, Played::Chunk(_)));
/// assert!(matches!(p.next(&ctx).await, Played::Chunk(_))); // after 50 virtual ms
/// assert_eq!(p.next(&ctx).await, Played::End);
/// # }
/// ```
#[derive(Debug, Clone)]
pub struct StepPlayer {
    steps: VecDeque<StreamStep>,
    finished: bool,
}

impl StepPlayer {
    /// A player for `steps`.
    #[must_use]
    pub fn new(steps: Vec<StreamStep>) -> Self {
        Self {
            steps: steps.into(),
            finished: false,
        }
    }

    /// Whether the script has ended (cleanly or with a failure).
    #[must_use]
    pub fn is_finished(&self) -> bool {
        self.finished
    }

    /// Whether nothing observable remains: no further chunk, error or hang. A consumer that
    /// stops reading at this point has received the complete scripted body, even if it never
    /// polled for the final end-of-stream.
    #[must_use]
    pub fn is_drained(&self) -> bool {
        self.finished
            || self
                .steps
                .iter()
                .all(|s| matches!(s, StreamStep::Delay(_) | StreamStep::End))
    }

    /// Produces the next body event, waiting out scripted delays.
    ///
    /// Silence is measured from the previous event: consecutive [`StreamStep::Delay`]s
    /// add up and are checked against `ctx.idle_timeout` as one period. After a
    /// [`Played::Failed`] or [`Played::End`] every further call returns `End`.
    pub async fn next(&mut self, ctx: &PlayContext) -> Played {
        if self.finished {
            return Played::End;
        }
        let idle = ctx.idle_timeout.map(|d| (d, TimeoutPhase::Idle));
        let mut silence = Duration::ZERO;
        loop {
            match self.steps.pop_front() {
                Some(StreamStep::Delay(d)) => silence = silence.saturating_add(d),
                Some(StreamStep::Chunk(b)) => {
                    return self.settle(wait(Some(silence), ctx, idle).await, Played::Chunk(b));
                }
                Some(StreamStep::Error(f)) => {
                    return self.settle(wait(Some(silence), ctx, idle).await, Played::Failed(f));
                }
                Some(StreamStep::Hang) => {
                    return self.settle(wait(None, ctx, idle).await, Played::End);
                }
                Some(StreamStep::End) | None => {
                    return self.settle(wait(Some(silence), ctx, idle).await, Played::End);
                }
            }
        }
    }

    fn settle(&mut self, waited: Result<(), TransportFailure>, ok: Played) -> Played {
        let out = match waited {
            Ok(()) => ok,
            Err(f) => Played::Failed(f),
        };
        if !matches!(out, Played::Chunk(_)) {
            self.finished = true;
        }
        out
    }
}
