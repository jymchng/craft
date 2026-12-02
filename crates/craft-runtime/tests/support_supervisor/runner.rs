//! Scripted `TurnRunner` fakes: complete, block until cancel, panic, hang
//! ignoring cancel, wait for approval, fail retryably, call the gateway after
//! being fenced.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_application::ports::WorkerGateway;
use craft_domain::ids::{SessionId, TurnId};
use craft_runtime::seam::{SteerInbox, TurnAssignment, TurnEnd, TurnRunner};
use tokio::sync::watch;
use tokio_util::sync::CancellationToken;

pub type BoxFut = Pin<Box<dyn Future<Output = TurnEnd> + Send>>;

/// Everything a scripted run receives.
pub struct RunCtx {
    pub assignment: TurnAssignment,
    pub gateway: Arc<dyn WorkerGateway>,
    pub cancel: CancellationToken,
    pub inbox: SteerInbox,
    /// 1-based number of this run across the runner.
    pub call: usize,
}

/// One recorded run start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunRecord {
    pub session: SessionId,
    pub turn: TurnId,
    pub resume: bool,
    pub generation: u64,
    pub token: craft_domain::entities::FencingToken,
}

type RunFn = dyn Fn(RunCtx) -> BoxFut + Send + Sync;

pub struct ScriptedRunner {
    script: Box<RunFn>,
    started_tx: watch::Sender<usize>,
    log: Mutex<Vec<RunRecord>>,
    runs: AtomicUsize,
}

impl std::fmt::Debug for ScriptedRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ScriptedRunner")
            .field("runs", &self.runs.load(Ordering::SeqCst))
            .finish()
    }
}

impl ScriptedRunner {
    pub fn new(script: impl Fn(RunCtx) -> BoxFut + Send + Sync + 'static) -> Arc<Self> {
        let (started_tx, _) = watch::channel(0);
        Arc::new(Self {
            script: Box::new(script),
            started_tx,
            log: Mutex::new(Vec::new()),
            runs: AtomicUsize::new(0),
        })
    }

    /// Finishes immediately.
    pub fn complete() -> Arc<Self> {
        Self::new(|_| Box::pin(async { TurnEnd::Completed }))
    }

    /// Runs until cancelled, then returns `Interrupted`.
    pub fn block_until_cancel() -> Arc<Self> {
        Self::new(|ctx| {
            Box::pin(async move {
                ctx.cancel.cancelled().await;
                TurnEnd::Interrupted
            })
        })
    }

    /// Runs until `gate` opens (then `Completed`) or it is cancelled
    /// (`Interrupted`).
    pub fn gated(gate: Gate) -> Arc<Self> {
        Self::new(move |ctx| {
            let gate = gate.clone();
            Box::pin(async move {
                tokio::select! {
                    () = ctx.cancel.cancelled() => TurnEnd::Interrupted,
                    () = gate.wait() => TurnEnd::Completed,
                }
            })
        })
    }

    /// Panics.
    pub fn panics() -> Arc<Self> {
        Self::new(|_| Box::pin(async { panic!("scripted panic in the runner") }))
    }

    /// Ignores cancellation and never returns.
    pub fn hangs() -> Arc<Self> {
        Self::new(|_| Box::pin(std::future::pending::<TurnEnd>()))
    }

    /// Number of runs started.
    pub fn runs(&self) -> usize {
        self.runs.load(Ordering::SeqCst)
    }

    /// Recorded run starts.
    pub fn log(&self) -> Vec<RunRecord> {
        self.log.lock().unwrap().clone()
    }

    /// Wait until at least `n` runs have started.
    pub async fn wait_started(&self, n: usize) {
        let mut rx = self.started_tx.subscribe();
        tokio::time::timeout(std::time::Duration::from_secs(30), rx.wait_for(|c| *c >= n))
            .await
            .expect("runner did not start in time")
            .expect("runner channel closed");
    }

    fn start(&self, ctx: RunCtx) -> BoxFut {
        self.log.lock().unwrap().push(RunRecord {
            session: ctx.assignment.token.session_id,
            turn: ctx.assignment.turn_id,
            resume: ctx.assignment.resume,
            generation: ctx.assignment.token.generation.get(),
            token: ctx.assignment.token,
        });
        let n = self.runs.fetch_add(1, Ordering::SeqCst) + 1;
        let fut = (self.script)(RunCtx { call: n, ..ctx });
        self.started_tx.send_replace(n);
        fut
    }
}

#[async_trait]
impl TurnRunner for ScriptedRunner {
    async fn run(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
    ) -> TurnEnd {
        self.start(RunCtx {
            assignment,
            gateway,
            cancel,
            inbox: SteerInbox::closed(),
            call: 0,
        })
        .await
    }

    async fn run_with_inbox(
        &self,
        assignment: TurnAssignment,
        gateway: Arc<dyn WorkerGateway>,
        cancel: CancellationToken,
        inbox: SteerInbox,
    ) -> TurnEnd {
        self.start(RunCtx {
            assignment,
            gateway,
            cancel,
            inbox,
            call: 0,
        })
        .await
    }
}

/// A level-triggered gate runs wait on.
#[derive(Clone, Debug)]
pub struct Gate {
    tx: Arc<watch::Sender<bool>>,
}

impl Gate {
    pub fn closed() -> Self {
        let (tx, _) = watch::channel(false);
        Self { tx: Arc::new(tx) }
    }

    pub fn open(&self) {
        self.tx.send_replace(true);
    }

    pub async fn wait(&self) {
        let mut rx = self.tx.subscribe();
        let _ = rx.wait_for(|open| *open).await;
    }
}
