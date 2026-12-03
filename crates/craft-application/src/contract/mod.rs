//! Backend-independent contract test suites for the ports.
//!
//! Every implementation of the ports -- the in-memory one in this crate and
//! `craft-storage`'s SQLite one -- must pass the **same** suites, so that
//! services written and tested against [`MemoryStore`](crate::memory::MemoryStore)
//! behave identically on a real database.
//!
//! # How to run the suites against a backend
//!
//! Provide a factory that builds a *fresh, empty* backend wired to the given
//! [`ManualClock`] (the clock drives `recorded_at`, lease expiry and
//! idempotency TTLs) and returns it as a [`Fixture`]:
//!
//! ```ignore
//! #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
//! async fn sqlite_passes_the_contract() {
//!     craft_application::contract::run_all(|clock| async move {
//!         let db = SqliteStore::in_memory(clock.clone()).await;
//!         craft_application::contract::Fixture { /* Arc<dyn Port> for each port */ ..  }
//!     })
//!     .await;
//! }
//! ```
//!
//! The concurrency tests spawn tasks, so run them on the multi-thread runtime.
//!
//! The suites panic (assert) on a violated contract; they are test-support
//! code, which is why the module allows `unwrap`/`expect`.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::future::Future;
use std::sync::Arc;

use craft_domain::clock::{ManualClock, test_epoch};
use craft_domain::entities::{ExecutionMode, NewSession, Session};
use craft_domain::events::payloads::{EmptyPayload, SessionCreatedPayload};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{
    CausationId, CorrelationId, ProjectId, SessionId, TurnId, UserId, WorkspaceId,
};
use craft_domain::sequence::Sequence;

use crate::ports::{
    ApiTokenRepo, ApprovalRepo, EventStore, IdempotencyStore, LeaseRepo, OutboxStore, RuntimeRepo,
    SessionRepo, TurnRepo, UnitOfWork,
};

pub mod api_token;
pub mod approval;
pub mod background;
pub mod event_store;
pub mod hub_state;
pub mod idempotency;
pub mod memory;
pub mod session;
pub mod turn;

/// Everything the suites need from a backend. All fields must be backed by the
/// **same** storage (one database), built with `clock`.
pub struct Fixture {
    /// The clock the backend was built with.
    pub clock: Arc<ManualClock>,
    /// Event log.
    pub events: Arc<dyn EventStore>,
    /// Transactional outbox.
    pub outbox: Arc<dyn OutboxStore>,
    /// Unit of work.
    pub uow: Arc<dyn UnitOfWork>,
    /// Sessions.
    pub sessions: Arc<dyn SessionRepo>,
    /// Turns and turn leases.
    pub turns: Arc<dyn TurnRepo>,
    /// Approvals.
    pub approvals: Arc<dyn ApprovalRepo>,
    /// Execution leases.
    pub leases: Arc<dyn LeaseRepo>,
    /// Runtimes.
    pub runtimes: Arc<dyn RuntimeRepo>,
    /// Idempotency keys.
    pub idempotency: Arc<dyn IdempotencyStore>,
    /// API token records.
    pub api_tokens: Arc<dyn ApiTokenRepo>,
}

impl std::fmt::Debug for Fixture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fixture").finish_non_exhaustive()
    }
}

impl Fixture {
    /// Build a fixture from one object that implements every port.
    pub fn from_single<T>(clock: Arc<ManualClock>, backend: T) -> Self
    where
        T: EventStore
            + OutboxStore
            + UnitOfWork
            + SessionRepo
            + TurnRepo
            + ApprovalRepo
            + LeaseRepo
            + RuntimeRepo
            + IdempotencyStore
            + ApiTokenRepo
            + Clone
            + 'static,
    {
        Self {
            clock,
            events: Arc::new(backend.clone()),
            outbox: Arc::new(backend.clone()),
            uow: Arc::new(backend.clone()),
            sessions: Arc::new(backend.clone()),
            turns: Arc::new(backend.clone()),
            approvals: Arc::new(backend.clone()),
            leases: Arc::new(backend.clone()),
            runtimes: Arc::new(backend.clone()),
            idempotency: Arc::new(backend.clone()),
            api_tokens: Arc::new(backend),
        }
    }
}

/// Run every suite, building a fresh backend for each test.
pub async fn run_all<F, Fut>(factory: F)
where
    F: Fn(Arc<ManualClock>) -> Fut,
    Fut: Future<Output = Fixture>,
{
    event_store::run(&factory).await;
    session::run(&factory).await;
    turn::run(&factory).await;
    approval::run(&factory).await;
    idempotency::run(&factory).await;
    api_token::run(&factory).await;
}

/// A fresh manual clock at the well-known test epoch.
#[must_use]
pub fn new_clock() -> Arc<ManualClock> {
    Arc::new(ManualClock::new(test_epoch()))
}

// ---- builders shared by the suites ---------------------------------------

/// A `turn.queued` event (cheap, payload-free).
#[must_use]
pub fn queued_event(session: SessionId, now: chrono::DateTime<chrono::Utc>) -> NewEvent {
    NewEvent::new(
        session,
        EventPayload::TurnQueued(EmptyPayload {}),
        CorrelationId::new(),
        CausationId::new(),
        now,
    )
    .expect("typed payloads are valid")
}

/// A `turn.queued` event attributed to `turn`.
#[must_use]
pub fn turn_event(
    session: SessionId,
    turn: TurnId,
    now: chrono::DateTime<chrono::Utc>,
) -> NewEvent {
    queued_event(session, now).with_turn(turn)
}

/// A telemetry-only event (`runtime.heartbeat`) that the store must reject.
#[must_use]
pub fn heartbeat_event(session: SessionId, now: chrono::DateTime<chrono::Utc>) -> NewEvent {
    use craft_domain::events::payloads::RuntimeHeartbeatPayload;
    NewEvent::new(
        session,
        EventPayload::RuntimeHeartbeat(RuntimeHeartbeatPayload {
            worker_id: craft_domain::ids::WorkerId::new(),
            resource_usage: None,
            current_operation: None,
        }),
        CorrelationId::new(),
        CausationId::new(),
        now,
    )
    .expect("typed payloads are valid")
}

/// One event of every ephemeral stream type (`item.delta`,
/// `tool.execution.output`, `process.output`, `agent.progress`): all of them
/// must be rejected by the store (ADR 0015).
#[must_use]
pub fn ephemeral_events(session: SessionId, now: chrono::DateTime<chrono::Utc>) -> Vec<NewEvent> {
    use craft_domain::events::payloads::{
        AgentProgressPayload, ItemDeltaPayload, OutputStream, ProcessOutputPayload,
        ToolExecutionOutputPayload,
    };
    use craft_domain::ids::{DelegationId, ItemId, ProcessId, ToolExecutionId};
    [
        EventPayload::ItemDelta(ItemDeltaPayload {
            item_id: ItemId::new(),
            delta_index: 1,
            text: "partial".to_owned(),
        }),
        EventPayload::ToolExecutionOutput(ToolExecutionOutputPayload {
            tool_execution_id: ToolExecutionId::new(),
            stream: OutputStream::Stdout,
            chunk_index: 1,
            text: "line\n".to_owned(),
        }),
        EventPayload::ProcessOutput(ProcessOutputPayload {
            process_id: ProcessId::new(),
            stream: OutputStream::Stderr,
            chunk_index: 1,
            text: "warning\n".to_owned(),
        }),
        EventPayload::AgentProgress(AgentProgressPayload {
            delegation_id: DelegationId::new(),
            message: "working".to_owned(),
            percent: None,
            tool_call_count: None,
            last_tool: None,
        }),
    ]
    .into_iter()
    .map(|payload| {
        NewEvent::new(
            session,
            payload,
            CorrelationId::new(),
            CausationId::new(),
            now,
        )
        .expect("typed payloads are valid")
    })
    .collect()
}

/// A root session with the given title and tags, created at `now`.
#[must_use]
pub fn root_session(title: &str, tags: &[&str], now: chrono::DateTime<chrono::Utc>) -> Session {
    root_session_in(ProjectId::new(), title, tags, now)
}

/// Like [`root_session`] in a given project.
#[must_use]
pub fn root_session_in(
    project: ProjectId,
    title: &str,
    tags: &[&str],
    now: chrono::DateTime<chrono::Utc>,
) -> Session {
    Session::new_root(
        project,
        WorkspaceId::new(),
        UserId::new(),
        NewSession {
            title: Some(title.to_owned()),
            description: String::new(),
            execution_mode: ExecutionMode::Foreground,
            config: Default::default(),
            tags: tags.iter().map(|t| (*t).to_owned()).collect(),
        },
        now,
    )
    .expect("valid session")
}

/// The `session.created` event for `session`.
#[must_use]
pub fn created_event(session: &Session, now: chrono::DateTime<chrono::Utc>) -> NewEvent {
    NewEvent::new(
        session.id,
        EventPayload::SessionCreated(SessionCreatedPayload {
            project_id: session.project_id,
            workspace_id: session.workspace_id,
            owner_id: session.owner_id,
            parent_session_id: session.parent_session_id,
            title: session.title.clone(),
            execution_mode: session.execution_mode,
        }),
        CorrelationId::new(),
        CausationId::new(),
        now,
    )
    .expect("typed payloads are valid")
}

/// Shorthand for building sequences in assertions.
#[must_use]
pub fn seq(n: u64) -> Sequence {
    Sequence::new(n).expect("sequence >= 1")
}
