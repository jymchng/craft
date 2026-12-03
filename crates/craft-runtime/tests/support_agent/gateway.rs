use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::Duration;
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    AppendOptions, ApprovalRepo, CheckpointStore, Clock, EventFilter, EventStore, ItemRepo,
    LeaseRepo, PortError, PortResult, ProcessRepo, ProviderInvocationRepo, ResumeContext,
    ToolExecutionRepo, TurnOutcome, WorkerGateway, log_accepts,
};
use craft_domain::entities::{
    ApprovalRequest, Checkpoint, ExecutionLease, FencingToken, Item, NewApprovalRequest,
    ProcessRecord, ProviderInvocation, ResourceUsage, ToolExecution,
};
use craft_domain::events::{Event, NewEvent};
use craft_domain::ids::{ApprovalId, TurnId};
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};
use std::sync::Arc;

/// A gateway over `MemoryStore` that validates the fencing token against the
/// session's lease **before every call**, like the production gateway must.
/// Like the production gateway it never appends ephemeral stream updates
/// (`item.delta`, ...) to the event log (ADR 0015): it keeps them, in
/// publish order, in [`TestGateway::stream`].
#[derive(Debug)]
pub struct TestGateway {
    pub store: MemoryStore,
    pub clock: Arc<craft_domain::clock::ManualClock>,
    /// Ephemeral stream updates the gateway accepted, in publish order.
    pub stream: Mutex<Vec<NewEvent>>,
    /// Taken for every event append and item write, like the single writer
    /// connection of the SQLite store.
    writer: Arc<tokio::sync::Mutex<()>>,
    calls: AtomicUsize,
    rejected: AtomicUsize,
    pub finished: Mutex<Vec<(TurnId, TurnOutcome)>>,
}

impl TestGateway {
    pub fn new(store: MemoryStore, clock: Arc<craft_domain::clock::ManualClock>) -> Self {
        Self {
            store,
            clock,
            stream: Mutex::new(Vec::new()),
            writer: Arc::new(tokio::sync::Mutex::new(())),
            calls: AtomicUsize::new(0),
            rejected: AtomicUsize::new(0),
            finished: Mutex::new(Vec::new()),
        }
    }

    /// Share `writer` with whoever else models a store writer.
    #[must_use]
    pub fn with_writer(mut self, writer: Arc<tokio::sync::Mutex<()>>) -> Self {
        self.writer = writer;
        self
    }

    /// Calls that reached the gateway (accepted or rejected).
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    /// Calls rejected because the token was stale.
    pub fn rejected(&self) -> usize {
        self.rejected.load(Ordering::SeqCst)
    }

    async fn validate(&self, token: &FencingToken) -> PortResult<()> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let now = Clock::now(self.clock.as_ref());
        match LeaseRepo::validate(&self.store, token, now).await {
            Ok(_) => Ok(()),
            Err(e) => {
                self.rejected.fetch_add(1, Ordering::SeqCst);
                Err(e)
            }
        }
    }
}

#[async_trait]
impl WorkerGateway for TestGateway {
    async fn heartbeat(
        &self,
        token: &FencingToken,
        _usage: Option<ResourceUsage>,
        _op: Option<String>,
    ) -> PortResult<ExecutionLease> {
        self.validate(token).await?;
        let now = Clock::now(self.clock.as_ref());
        LeaseRepo::renew(&self.store, token, now, Duration::minutes(10)).await
    }

    async fn load_resume_context(&self, token: &FencingToken) -> PortResult<ResumeContext> {
        self.validate(token).await?;
        let checkpoint = CheckpointStore::latest_valid(&self.store, &token.session_id).await?;
        let after = checkpoint.as_ref().and_then(|c| c.last_event_sequence);
        let events_after = EventStore::read_range(
            &self.store,
            &token.session_id,
            after,
            None,
            100_000,
            &EventFilter::default(),
        )
        .await?;
        let head = EventStore::last_sequence(&self.store, &token.session_id).await?;
        Ok(ResumeContext {
            checkpoint,
            events_after,
            head,
        })
    }

    async fn publish_events(
        &self,
        token: &FencingToken,
        events: Vec<NewEvent>,
        options: AppendOptions,
    ) -> PortResult<Vec<Event>> {
        self.validate(token).await?;
        let (durable, stream): (Vec<_>, Vec<_>) = events
            .into_iter()
            .partition(|e| e.known_type().is_none_or(log_accepts));
        if let Some(foreign) = stream.iter().find(|e| e.session_id != token.session_id) {
            return Err(PortError::Constraint(format!(
                "event {} belongs to {}, not {}",
                foreign.event_id, foreign.session_id, token.session_id
            )));
        }
        self.stream.lock().unwrap().extend(stream);
        if durable.is_empty() {
            return Ok(Vec::new());
        }
        let _writer = self.writer.lock().await;
        EventStore::append(&self.store, &token.session_id, durable, options).await
    }

    async fn put_item(&self, token: &FencingToken, item: Item) -> PortResult<()> {
        self.validate(token).await?;
        let _writer = self.writer.lock().await;
        if item.session_id != token.session_id {
            return Err(PortError::conflict(
                "item",
                "own session",
                "foreign session",
            ));
        }
        match ItemRepo::get(&self.store, &item.id).await {
            Ok(existing) => {
                ItemRepo::update(&self.store, item, existing.revision).await?;
            }
            Err(PortError::NotFound { .. }) => {
                ItemRepo::append(&self.store, item).await?;
            }
            Err(e) => return Err(e),
        }
        Ok(())
    }

    async fn put_provider_invocation(
        &self,
        token: &FencingToken,
        invocation: ProviderInvocation,
        expected_status: Option<ProviderInvocationStatus>,
    ) -> PortResult<()> {
        self.validate(token).await?;
        match expected_status {
            None => ProviderInvocationRepo::create(&self.store, invocation).await,
            Some(s) => ProviderInvocationRepo::update(&self.store, invocation, s).await,
        }
    }

    async fn put_tool_execution(
        &self,
        token: &FencingToken,
        tool: ToolExecution,
        expected_status: Option<ToolExecutionStatus>,
    ) -> PortResult<()> {
        self.validate(token).await?;
        match expected_status {
            None => ToolExecutionRepo::create(&self.store, tool).await,
            Some(s) => ToolExecutionRepo::update(&self.store, tool, s).await,
        }
    }

    async fn put_process(
        &self,
        token: &FencingToken,
        process: ProcessRecord,
        expected_status: Option<ProcessStatus>,
    ) -> PortResult<()> {
        self.validate(token).await?;
        match expected_status {
            None => ProcessRepo::create(&self.store, process).await,
            Some(s) => ProcessRepo::update(&self.store, process, s).await,
        }
    }

    async fn save_checkpoint(
        &self,
        token: &FencingToken,
        checkpoint: Checkpoint,
    ) -> PortResult<()> {
        self.validate(token).await?;
        CheckpointStore::put(&self.store, checkpoint).await
    }

    async fn request_approval(
        &self,
        token: &FencingToken,
        request: NewApprovalRequest,
    ) -> PortResult<ApprovalRequest> {
        self.validate(token).await?;
        let now = Clock::now(self.clock.as_ref());
        let req = ApprovalRequest::new(request, now).map_err(PortError::from)?;
        ApprovalRepo::create(&self.store, req.clone()).await?;
        Ok(req)
    }

    async fn get_approval(
        &self,
        token: &FencingToken,
        id: &ApprovalId,
    ) -> PortResult<ApprovalRequest> {
        self.validate(token).await?;
        ApprovalRepo::get(&self.store, id).await
    }

    async fn finish_turn(
        &self,
        token: &FencingToken,
        turn: &TurnId,
        outcome: TurnOutcome,
    ) -> PortResult<()> {
        self.validate(token).await?;
        if let Ok(mut f) = self.finished.lock() {
            f.push((*turn, outcome));
        }
        Ok(())
    }

    async fn release(&self, token: &FencingToken) -> PortResult<()> {
        self.validate(token).await?;
        let now = Clock::now(self.clock.as_ref());
        LeaseRepo::release(&self.store, token, now).await
    }
}
