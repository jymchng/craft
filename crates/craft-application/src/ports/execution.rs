//! Repositories for executions, provider invocations, tool executions and
//! managed processes: the records the debugging and replay features read
//! (PRD 04 §3, §7, §8).
//!
//! State changes of these records are **compare-and-set on the status**:
//! the caller names the status it observed (`expected_status`); if another
//! writer moved the record in between, the call fails with
//! [`PortError::Conflict`](super::PortError::Conflict). This makes
//! transitions such as `Requested -> Running` safe under concurrency without
//! a revision column (the state machines are monotonic).

use async_trait::async_trait;
use craft_domain::entities::{Execution, ProcessRecord, ProviderInvocation, ToolExecution};
use craft_domain::ids::{
    ExecutionId, ProcessId, ProviderInvocationId, RuntimeId, SessionId, ToolExecutionId, TurnId,
};
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};

use super::error::PortResult;
use super::page::{Page, PageRequest, Revision, Versioned};

/// Logical executions (attempts) of a session.
#[async_trait]
pub trait ExecutionRepo: Send + Sync {
    /// Store a new execution; its session must exist and, if it has a parent,
    /// the parent must belong to the same session.
    async fn create(&self, execution: Execution) -> PortResult<Versioned<Execution>>;

    /// Fetch with revision.
    async fn get(&self, id: &ExecutionId) -> PortResult<Versioned<Execution>>;

    /// Replace if the stored revision equals `expected`.
    async fn update(
        &self,
        execution: Execution,
        expected: Revision,
    ) -> PortResult<Versioned<Execution>>;

    /// Executions of a session ordered by `(created_at, id)`.
    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Execution>>>;

    /// Direct derivations (retries, branches, replays, continuations) of
    /// `parent`, ordered by `(created_at, id)`.
    async fn children(&self, parent: &ExecutionId) -> PortResult<Vec<Versioned<Execution>>>;

    /// Executions of the session that are not terminal.
    async fn list_active(&self, session: &SessionId) -> PortResult<Vec<Versioned<Execution>>>;
}

/// Provider invocations: one record per attempt, never overwritten by a retry.
#[async_trait]
pub trait ProviderInvocationRepo: Send + Sync {
    /// Store a new attempt. `(original_invocation_id, attempt)` must be unique
    /// ([`PortError::AlreadyExists`](super::PortError::AlreadyExists)).
    async fn create(&self, invocation: ProviderInvocation) -> PortResult<()>;

    /// Fetch one attempt.
    async fn get(&self, id: &ProviderInvocationId) -> PortResult<ProviderInvocation>;

    /// Replace if the stored status equals `expected_status`.
    async fn update(
        &self,
        invocation: ProviderInvocation,
        expected_status: ProviderInvocationStatus,
    ) -> PortResult<()>;

    /// Every attempt of the logical request `id` belongs to (given any of its
    /// attempts), ordered by attempt number: the retry chain.
    async fn attempt_chain(&self, id: &ProviderInvocationId)
    -> PortResult<Vec<ProviderInvocation>>;

    /// Invocations of an execution ordered by `(started_at, id)`.
    async fn list_by_execution(
        &self,
        execution: &ExecutionId,
        page: &PageRequest,
    ) -> PortResult<Page<ProviderInvocation>>;

    /// Invocations of a turn ordered by `(started_at, id)`.
    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<ProviderInvocation>>;

    /// Attempts that never reached a terminal status (recovery input).
    async fn list_incomplete(&self, session: &SessionId) -> PortResult<Vec<ProviderInvocation>>;
}

/// Tool invocations.
#[async_trait]
pub trait ToolExecutionRepo: Send + Sync {
    /// Store a new request.
    async fn create(&self, tool: ToolExecution) -> PortResult<()>;

    /// Fetch one.
    async fn get(&self, id: &ToolExecutionId) -> PortResult<ToolExecution>;

    /// Replace if the stored status equals `expected_status`. Terminal records
    /// are immutable: a `Completed` execution can never be replaced, so the
    /// recorded result stays authoritative for replay and recovery.
    async fn update(
        &self,
        tool: ToolExecution,
        expected_status: ToolExecutionStatus,
    ) -> PortResult<()>;

    /// Executions of a turn ordered by `(requested_at, id)`.
    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<ToolExecution>>;

    /// Executions of an execution (attempt) ordered by `(requested_at, id)`.
    async fn list_by_execution(
        &self,
        execution: &ExecutionId,
        page: &PageRequest,
    ) -> PortResult<Page<ToolExecution>>;

    /// Non-terminal executions of the session (`Requested`, `AwaitingApproval`,
    /// `Running`): the inputs of recovery classification.
    async fn list_incomplete(&self, session: &SessionId) -> PortResult<Vec<ToolExecution>>;
}

/// Managed OS processes.
#[async_trait]
pub trait ProcessRepo: Send + Sync {
    /// Store a new process record.
    async fn create(&self, process: ProcessRecord) -> PortResult<()>;

    /// Fetch one.
    async fn get(&self, id: &ProcessId) -> PortResult<ProcessRecord>;

    /// Replace if the stored status equals `expected_status`.
    async fn update(
        &self,
        process: ProcessRecord,
        expected_status: ProcessStatus,
    ) -> PortResult<()>;

    /// Processes of a runtime ordered by `(created_at, id)`; `active_only`
    /// hides terminal ones.
    async fn list_by_runtime(
        &self,
        runtime: &RuntimeId,
        active_only: bool,
    ) -> PortResult<Vec<ProcessRecord>>;

    /// Processes of a session that may still be alive.
    async fn list_active(&self, session: &SessionId) -> PortResult<Vec<ProcessRecord>>;
}
