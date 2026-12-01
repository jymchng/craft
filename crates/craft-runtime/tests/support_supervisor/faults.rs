//! Fault injection at the persistence and gateway boundaries.
//!
//! * [`FaultyUow`] wraps the store's `UnitOfWork`: fail the next commits, or
//!   the commits whose batch matches a predicate (before event persistence).
//! * [`FaultyGateway`] wraps a `WorkerGateway`: fail a method before it runs,
//!   fail it *after* it ran (the write is durable but the reply is lost: "after
//!   persistence, before delivery"), or pause it until released (mid-turn,
//!   during checkpoint save, during lease renewal).

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_application::ports::{
    AppendOptions, CommitReceipt, PortError, PortResult, ResumeContext, TurnOutcome, UnitOfWork,
    WorkerGateway, WriteBatch,
};
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ExecutionLease, FencingToken, Item, NewApprovalRequest,
    ProcessRecord, ProviderInvocation, ResourceUsage, ToolExecution,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ApprovalId, TurnId};
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};
use tokio::sync::Notify;

type Predicate = Box<dyn Fn(&WriteBatch) -> bool + Send + Sync>;

struct UowRule {
    when: Predicate,
    remaining: usize,
    error: PortError,
}

/// `UnitOfWork` with scriptable failures.
pub struct FaultyUow {
    inner: Arc<dyn UnitOfWork>,
    rules: Mutex<Vec<UowRule>>,
    commits: AtomicUsize,
    failures: AtomicUsize,
}

impl std::fmt::Debug for FaultyUow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FaultyUow").finish_non_exhaustive()
    }
}

impl FaultyUow {
    pub fn new(inner: Arc<dyn UnitOfWork>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            rules: Mutex::new(Vec::new()),
            commits: AtomicUsize::new(0),
            failures: AtomicUsize::new(0),
        })
    }

    /// Fail the next `n` commits.
    pub fn fail_next(&self, n: usize, error: PortError) {
        self.fail_matching(n, error, |_| true);
    }

    /// Fail the next `n` commits whose batch satisfies `when`.
    pub fn fail_matching(
        &self,
        n: usize,
        error: PortError,
        when: impl Fn(&WriteBatch) -> bool + Send + Sync + 'static,
    ) {
        self.rules.lock().unwrap().push(UowRule {
            when: Box::new(when),
            remaining: n,
            error,
        });
    }

    pub fn commits(&self) -> usize {
        self.commits.load(Ordering::SeqCst)
    }

    pub fn failures(&self) -> usize {
        self.failures.load(Ordering::SeqCst)
    }
}

#[async_trait]
impl UnitOfWork for FaultyUow {
    async fn commit(&self, batch: WriteBatch) -> PortResult<CommitReceipt> {
        let injected = {
            let mut rules = self.rules.lock().unwrap();
            let mut hit = None;
            for r in rules.iter_mut() {
                if r.remaining > 0 && (r.when)(&batch) {
                    r.remaining -= 1;
                    hit = Some(r.error.clone());
                    break;
                }
            }
            rules.retain(|r| r.remaining > 0);
            hit
        };
        if let Some(e) = injected {
            self.failures.fetch_add(1, Ordering::SeqCst);
            return Err(e);
        }
        self.commits.fetch_add(1, Ordering::SeqCst);
        self.inner.commit(batch).await
    }
}

/// Gateway methods that can be faulted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Method {
    Heartbeat,
    LoadResume,
    PublishEvents,
    PutItem,
    PutProviderInvocation,
    PutToolExecution,
    PutProcess,
    SaveCheckpoint,
    RequestApproval,
    GetApproval,
    FinishTurn,
    Release,
}

/// What happens to a faulted call.
#[derive(Clone)]
pub enum Fault {
    /// Return the error without calling the inner gateway.
    Fail(PortError),
    /// Call the inner gateway (the write is durable), then return the error:
    /// the reply is lost.
    FailAfterWrite(PortError),
    /// Wait for `release` before calling the inner gateway.
    Pause(Arc<Notify>),
}

/// `WorkerGateway` with scriptable faults.
pub struct FaultyGateway {
    inner: Arc<dyn WorkerGateway>,
    faults: Mutex<HashMap<Method, Vec<(usize, Fault)>>>,
    calls: Mutex<HashMap<Method, usize>>,
}

impl std::fmt::Debug for FaultyGateway {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FaultyGateway").finish_non_exhaustive()
    }
}

impl FaultyGateway {
    pub fn new(inner: Arc<dyn WorkerGateway>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            faults: Mutex::new(HashMap::new()),
            calls: Mutex::new(HashMap::new()),
        })
    }

    /// Fault the next `times` calls of `method`.
    pub fn inject(&self, method: Method, times: usize, fault: Fault) {
        self.faults
            .lock()
            .unwrap()
            .entry(method)
            .or_default()
            .push((times, fault));
    }

    /// Remove every pending fault of `method`.
    pub fn clear(&self, method: Method) {
        self.faults.lock().unwrap().remove(&method);
    }

    pub fn calls(&self, method: Method) -> usize {
        self.calls
            .lock()
            .unwrap()
            .get(&method)
            .copied()
            .unwrap_or(0)
    }

    fn take(&self, method: Method) -> Option<Fault> {
        *self.calls.lock().unwrap().entry(method).or_default() += 1;
        let mut faults = self.faults.lock().unwrap();
        let list = faults.get_mut(&method)?;
        let (left, fault) = list.first_mut()?;
        let out = fault.clone();
        *left -= 1;
        if *left == 0 {
            list.remove(0);
        }
        Some(out)
    }
}

macro_rules! faulted {
    ($self:ident, $method:expr, $call:expr) => {{
        match $self.take($method) {
            None => $call.await,
            Some(Fault::Fail(e)) => Err(e),
            Some(Fault::FailAfterWrite(e)) => {
                let _ = $call.await;
                Err(e)
            }
            Some(Fault::Pause(n)) => {
                n.notified().await;
                $call.await
            }
        }
    }};
}

#[async_trait]
impl WorkerGateway for FaultyGateway {
    async fn heartbeat(
        &self,
        token: &FencingToken,
        usage: Option<ResourceUsage>,
        current_operation: Option<String>,
    ) -> PortResult<ExecutionLease> {
        faulted!(
            self,
            Method::Heartbeat,
            self.inner
                .heartbeat(token, usage.clone(), current_operation.clone())
        )
    }

    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext> {
        faulted!(
            self,
            Method::LoadResume,
            self.inner.load_resume_context(token)
        )
    }

    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        faulted!(
            self,
            Method::PublishEvents,
            self.inner
                .publish_events(token, events.clone(), options.clone())
        )
    }

    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()> {
        faulted!(
            self,
            Method::PutItem,
            self.inner.put_item(token, item.clone())
        )
    }

    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()> {
        faulted!(
            self,
            Method::PutProviderInvocation,
            self.inner
                .put_provider_invocation(token, invocation.clone(), expected_status)
        )
    }

    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        faulted!(
            self,
            Method::PutToolExecution,
            self.inner
                .put_tool_execution(token, tool.clone(), expected_status)
        )
    }

    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()> {
        faulted!(
            self,
            Method::PutProcess,
            self.inner
                .put_process(token, process.clone(), expected_status)
        )
    }

    async fn save_checkpoint(
        &self,
        token: &FencingToken,
        checkpoint: Checkpoint,
    ) -> PortResult<()> {
        faulted!(
            self,
            Method::SaveCheckpoint,
            self.inner.save_checkpoint(token, checkpoint.clone())
        )
    }

    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        faulted!(
            self,
            Method::RequestApproval,
            self.inner.request_approval(token, request.clone())
        )
    }

    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest> {
        faulted!(
            self,
            Method::GetApproval,
            self.inner.get_approval(token, id)
        )
    }

    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()> {
        faulted!(
            self,
            Method::FinishTurn,
            self.inner.finish_turn(token, turn, outcome.clone())
        )
    }

    async fn release(&self, token: &FencingToken) -> PortResult<()> {
        faulted!(self, Method::Release, self.inner.release(token))
    }
}

/// Handle to the faulty wrapper a stack builds (the stack creates it lazily).
#[derive(Clone, Default)]
pub struct GatewaySlot(Arc<Mutex<Option<Arc<FaultyGateway>>>>);

impl GatewaySlot {
    pub fn get(&self) -> Arc<FaultyGateway> {
        self.0.lock().unwrap().clone().expect("stack not built yet")
    }
}

/// Handle to the faulty unit of work a stack builds.
#[derive(Clone, Default)]
pub struct UowSlot(Arc<Mutex<Option<Arc<FaultyUow>>>>);

impl UowSlot {
    pub fn get(&self) -> Arc<FaultyUow> {
        self.0.lock().unwrap().clone().expect("stack not built yet")
    }
}

impl super::world::StackOptions {
    /// Wrap the gateway every host sees in a [`FaultyGateway`].
    pub fn faulty_gateway(&mut self) -> GatewaySlot {
        let slot = GatewaySlot::default();
        let inner = slot.0.clone();
        self.gateway = Some(Box::new(move |g| {
            let f = FaultyGateway::new(g);
            *inner.lock().unwrap() = Some(f.clone());
            f
        }));
        slot
    }

    /// Wrap the unit of work of every port in a [`FaultyUow`].
    pub fn faulty_uow(&mut self) -> UowSlot {
        let slot = UowSlot::default();
        let inner = slot.0.clone();
        self.ports = Some(Box::new(move |mut ports| {
            let f = FaultyUow::new(ports.uow.clone());
            *inner.lock().unwrap() = Some(f.clone());
            ports.uow = f;
            ports
        }));
        slot
    }
}
