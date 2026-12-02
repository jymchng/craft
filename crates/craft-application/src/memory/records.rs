//! Execution, provider-invocation, tool-execution, process, delegation,
//! checkpoint, snapshot, replay and redaction repositories for [`MemoryStore`].

use async_trait::async_trait;
use craft_domain::entities::{
    AgentDelegation, Checkpoint, Execution, ProcessRecord, ProviderInvocation, RedactionRecord,
    ReplayManifest, SessionSnapshot, Snapshot, SpanRecord, ToolExecution,
};
use craft_domain::ids::{
    CheckpointId, DelegationId, ExecutionId, ProcessId, ProviderInvocationId, RuntimeId, SessionId,
    SnapshotId, ToolExecutionId, TurnId,
};
use craft_domain::sequence::Sequence;
use craft_domain::state::{
    DelegationStatus, ProcessStatus, ProviderInvocationStatus, ReplayStatus, ToolExecutionStatus,
};
use craft_domain::trace::{SpanId, TraceId};

use super::state::Rec;
use super::{MemoryStore, paginate, time_key};
use crate::ports::{
    CheckpointStore, DelegationRepo, ExecutionRepo, Page, PageRequest, PortError, PortResult,
    ProcessRepo, ProviderInvocationRepo, RedactionStore, ReplayStore, Revision, SnapshotStore,
    SortDirection, SpanStore, ToolExecutionRepo, Versioned,
};

fn versioned<T: Clone>(r: &Rec<T>) -> Versioned<T> {
    Versioned::new(r.revision, r.value.clone())
}

#[async_trait]
impl ExecutionRepo for MemoryStore {
    async fn create(&self, execution: Execution) -> PortResult<Versioned<Execution>> {
        let mut st = self.lock();
        st.session(&execution.session_id)?;
        if st.executions.contains_key(&execution.id) {
            return Err(PortError::already_exists("execution", execution.id));
        }
        if let Some(parent) = execution.parent_execution_id {
            let p = st
                .executions
                .get(&parent)
                .ok_or_else(|| PortError::not_found("execution", parent))?;
            if p.value.session_id != execution.session_id
                && !execution.allows_cross_session_parent()
            {
                return Err(PortError::Constraint(
                    "parent execution belongs to another session".to_owned(),
                ));
            }
        }
        let id = execution.id;
        st.executions.insert(id, Rec::new(execution));
        st.executions
            .get(&id)
            .map(versioned)
            .ok_or_else(|| PortError::Other("execution vanished".to_owned()))
    }

    async fn get(&self, id: &ExecutionId) -> PortResult<Versioned<Execution>> {
        self.lock()
            .executions
            .get(id)
            .map(versioned)
            .ok_or_else(|| PortError::not_found("execution", id))
    }

    async fn update(
        &self,
        execution: Execution,
        expected: Revision,
    ) -> PortResult<Versioned<Execution>> {
        let mut st = self.lock();
        let current = st
            .executions
            .get(&execution.id)
            .ok_or_else(|| PortError::not_found("execution", execution.id))?;
        if current.revision != expected {
            return Err(PortError::conflict("execution", expected, current.revision));
        }
        let id = execution.id;
        st.executions.insert(
            id,
            Rec {
                revision: expected.next(),
                value: execution,
            },
        );
        st.executions
            .get(&id)
            .map(versioned)
            .ok_or_else(|| PortError::Other("execution vanished".to_owned()))
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Execution>>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .executions
            .values()
            .filter(|e| e.value.session_id == *session)
            .map(|e| {
                (
                    time_key(e.value.created_at),
                    e.value.id.to_string(),
                    versioned(e),
                )
            })
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn children(&self, parent: &ExecutionId) -> PortResult<Vec<Versioned<Execution>>> {
        let st = self.lock();
        let mut out: Vec<_> = st
            .executions
            .values()
            .filter(|e| e.value.parent_execution_id == Some(*parent))
            .map(versioned)
            .collect();
        out.sort_by_key(|e| (e.value.created_at, e.value.id));
        Ok(out)
    }

    async fn list_active(&self, session: &SessionId) -> PortResult<Vec<Versioned<Execution>>> {
        let st = self.lock();
        let mut out: Vec<_> = st
            .executions
            .values()
            .filter(|e| e.value.session_id == *session && e.value.is_active())
            .map(versioned)
            .collect();
        out.sort_by_key(|e| (e.value.created_at, e.value.id));
        Ok(out)
    }
}

#[async_trait]
impl ProviderInvocationRepo for MemoryStore {
    async fn create(&self, invocation: ProviderInvocation) -> PortResult<()> {
        let mut st = self.lock();
        if st.provider_invocations.contains_key(&invocation.id) {
            return Err(PortError::already_exists(
                "provider_invocation",
                invocation.id,
            ));
        }
        let root = invocation.original_invocation_id.unwrap_or(invocation.id);
        if st.provider_invocations.values().any(|p| {
            p.original_invocation_id.unwrap_or(p.id) == root && p.attempt == invocation.attempt
        }) {
            return Err(PortError::already_exists(
                "provider_invocation",
                format!("{root} attempt {}", invocation.attempt),
            ));
        }
        st.provider_invocations.insert(invocation.id, invocation);
        Ok(())
    }

    async fn get(&self, id: &ProviderInvocationId) -> PortResult<ProviderInvocation> {
        self.lock()
            .provider_invocations
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("provider_invocation", id))
    }

    async fn update(
        &self,
        invocation: ProviderInvocation,
        expected_status: ProviderInvocationStatus,
    ) -> PortResult<()> {
        let mut st = self.lock();
        let stored = st
            .provider_invocations
            .get(&invocation.id)
            .ok_or_else(|| PortError::not_found("provider_invocation", invocation.id))?;
        if stored.status != expected_status {
            return Err(PortError::conflict(
                "provider_invocation",
                expected_status,
                stored.status,
            ));
        }
        st.provider_invocations.insert(invocation.id, invocation);
        Ok(())
    }

    async fn attempt_chain(
        &self,
        id: &ProviderInvocationId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        let st = self.lock();
        let any = st
            .provider_invocations
            .get(id)
            .ok_or_else(|| PortError::not_found("provider_invocation", id))?;
        let root = any.original_invocation_id.unwrap_or(any.id);
        let mut chain: Vec<ProviderInvocation> = st
            .provider_invocations
            .values()
            .filter(|p| p.original_invocation_id.unwrap_or(p.id) == root)
            .cloned()
            .collect();
        chain.sort_by_key(|p| p.attempt);
        Ok(chain)
    }

    async fn list_by_execution(
        &self,
        execution: &ExecutionId,
        page: &PageRequest,
    ) -> PortResult<Page<ProviderInvocation>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .provider_invocations
            .values()
            .filter(|p| p.execution_id == *execution)
            .map(|p| (time_key(p.started_at), p.id.to_string(), p.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<ProviderInvocation>> {
        let st = self.lock();
        let mut out: Vec<ProviderInvocation> = st
            .provider_invocations
            .values()
            .filter(|p| p.turn_id == Some(*turn))
            .cloned()
            .collect();
        out.sort_by_key(|p| (p.started_at, p.id));
        Ok(out)
    }

    async fn list_incomplete(&self, session: &SessionId) -> PortResult<Vec<ProviderInvocation>> {
        let st = self.lock();
        let mut out: Vec<ProviderInvocation> = st
            .provider_invocations
            .values()
            .filter(|p| p.session_id == *session && !p.status.is_terminal())
            .cloned()
            .collect();
        out.sort_by_key(|p| (p.started_at, p.id));
        Ok(out)
    }
}

#[async_trait]
impl ToolExecutionRepo for MemoryStore {
    async fn create(&self, tool: ToolExecution) -> PortResult<()> {
        let mut st = self.lock();
        if st.tool_executions.contains_key(&tool.id) {
            return Err(PortError::already_exists("tool_execution", tool.id));
        }
        st.tool_executions.insert(tool.id, tool);
        Ok(())
    }

    async fn get(&self, id: &ToolExecutionId) -> PortResult<ToolExecution> {
        self.lock()
            .tool_executions
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("tool_execution", id))
    }

    async fn update(
        &self,
        tool: ToolExecution,
        expected_status: ToolExecutionStatus,
    ) -> PortResult<()> {
        let mut st = self.lock();
        let stored = st
            .tool_executions
            .get(&tool.id)
            .ok_or_else(|| PortError::not_found("tool_execution", tool.id))?;
        if stored.status != expected_status {
            return Err(PortError::conflict(
                "tool_execution",
                expected_status,
                stored.status,
            ));
        }
        if stored.status.is_terminal() {
            return Err(PortError::conflict(
                "tool_execution",
                "non-terminal record",
                format!("{} (immutable)", stored.status),
            ));
        }
        st.tool_executions.insert(tool.id, tool);
        Ok(())
    }

    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<ToolExecution>> {
        let st = self.lock();
        let mut out: Vec<ToolExecution> = st
            .tool_executions
            .values()
            .filter(|t| t.turn_id == *turn)
            .cloned()
            .collect();
        out.sort_by_key(|t| (t.requested_at, t.id));
        Ok(out)
    }

    async fn list_by_execution(
        &self,
        execution: &ExecutionId,
        page: &PageRequest,
    ) -> PortResult<Page<ToolExecution>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .tool_executions
            .values()
            .filter(|t| t.execution_id == Some(*execution))
            .map(|t| (time_key(t.requested_at), t.id.to_string(), t.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn list_incomplete(&self, session: &SessionId) -> PortResult<Vec<ToolExecution>> {
        let st = self.lock();
        let mut out: Vec<ToolExecution> = st
            .tool_executions
            .values()
            .filter(|t| t.session_id == *session && !t.status.is_terminal())
            .cloned()
            .collect();
        out.sort_by_key(|t| (t.requested_at, t.id));
        Ok(out)
    }
}

#[async_trait]
impl ProcessRepo for MemoryStore {
    async fn create(&self, process: ProcessRecord) -> PortResult<()> {
        let mut st = self.lock();
        if st.processes.contains_key(&process.id) {
            return Err(PortError::already_exists("process", process.id));
        }
        st.processes.insert(process.id, process);
        Ok(())
    }

    async fn get(&self, id: &ProcessId) -> PortResult<ProcessRecord> {
        self.lock()
            .processes
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("process", id))
    }

    async fn update(
        &self,
        process: ProcessRecord,
        expected_status: ProcessStatus,
    ) -> PortResult<()> {
        let mut st = self.lock();
        let stored = st
            .processes
            .get(&process.id)
            .ok_or_else(|| PortError::not_found("process", process.id))?;
        if stored.status != expected_status {
            return Err(PortError::conflict(
                "process",
                expected_status,
                stored.status,
            ));
        }
        st.processes.insert(process.id, process);
        Ok(())
    }

    async fn list_by_runtime(
        &self,
        runtime: &RuntimeId,
        active_only: bool,
    ) -> PortResult<Vec<ProcessRecord>> {
        let st = self.lock();
        let mut out: Vec<ProcessRecord> = st
            .processes
            .values()
            .filter(|p| p.runtime_id == *runtime && (!active_only || !p.status.is_terminal()))
            .cloned()
            .collect();
        out.sort_by_key(|p| (p.created_at, p.id));
        Ok(out)
    }

    async fn list_active(&self, session: &SessionId) -> PortResult<Vec<ProcessRecord>> {
        let st = self.lock();
        let mut out: Vec<ProcessRecord> = st
            .processes
            .values()
            .filter(|p| p.session_id == *session && !p.status.is_terminal())
            .cloned()
            .collect();
        out.sort_by_key(|p| (p.created_at, p.id));
        Ok(out)
    }
}

#[async_trait]
impl DelegationRepo for MemoryStore {
    async fn create(&self, delegation: AgentDelegation) -> PortResult<()> {
        let mut st = self.lock();
        if st.delegations.contains_key(&delegation.id) {
            return Err(PortError::already_exists("delegation", delegation.id));
        }
        st.delegations.insert(delegation.id, delegation);
        Ok(())
    }

    async fn get(&self, id: &DelegationId) -> PortResult<AgentDelegation> {
        self.lock()
            .delegations
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("delegation", id))
    }

    async fn update(
        &self,
        delegation: AgentDelegation,
        expected_status: DelegationStatus,
    ) -> PortResult<()> {
        let mut st = self.lock();
        let stored = st
            .delegations
            .get(&delegation.id)
            .ok_or_else(|| PortError::not_found("delegation", delegation.id))?;
        if stored.status != expected_status {
            return Err(PortError::conflict(
                "delegation",
                expected_status,
                stored.status,
            ));
        }
        st.delegations.insert(delegation.id, delegation);
        Ok(())
    }

    async fn list_by_parent(&self, parent: &SessionId) -> PortResult<Vec<AgentDelegation>> {
        let st = self.lock();
        let mut out: Vec<AgentDelegation> = st
            .delegations
            .values()
            .filter(|d| d.parent_session_id == *parent)
            .cloned()
            .collect();
        out.sort_by_key(|d| (d.created_at, d.id));
        Ok(out)
    }

    async fn find_by_child(&self, child: &SessionId) -> PortResult<Option<AgentDelegation>> {
        Ok(self
            .lock()
            .delegations
            .values()
            .find(|d| d.child_session_id == *child)
            .cloned())
    }

    async fn list_active_by_parent(&self, parent: &SessionId) -> PortResult<Vec<AgentDelegation>> {
        let st = self.lock();
        let mut out: Vec<AgentDelegation> = st
            .delegations
            .values()
            .filter(|d| d.parent_session_id == *parent && d.is_active())
            .cloned()
            .collect();
        out.sort_by_key(|d| (d.created_at, d.id));
        Ok(out)
    }

    async fn list_active(&self, limit: u32) -> PortResult<Vec<AgentDelegation>> {
        let st = self.lock();
        let mut out: Vec<AgentDelegation> = st
            .delegations
            .values()
            .filter(|d| d.is_active())
            .cloned()
            .collect();
        out.sort_by_key(|d| (d.created_at, d.id));
        out.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
        Ok(out)
    }
}

fn valid_checkpoint(c: &Checkpoint) -> bool {
    c.payload()
        .and_then(|p| p.verify_integrity().map(|()| p))
        .is_ok()
}

#[async_trait]
impl CheckpointStore for MemoryStore {
    async fn put(&self, checkpoint: Checkpoint) -> PortResult<()> {
        checkpoint.payload().map_err(PortError::from)?;
        let mut st = self.lock();
        if st.checkpoints.contains_key(&checkpoint.id) {
            return Err(PortError::already_exists("checkpoint", checkpoint.id));
        }
        st.checkpoints.insert(checkpoint.id, checkpoint);
        Ok(())
    }

    async fn get(&self, id: &CheckpointId) -> PortResult<Checkpoint> {
        self.lock()
            .checkpoints
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("checkpoint", id))
    }

    async fn latest_valid(&self, session: &SessionId) -> PortResult<Option<Checkpoint>> {
        Ok(latest(
            &self
                .lock()
                .checkpoints
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            session,
            None,
        ))
    }

    async fn latest_valid_at_or_before(
        &self,
        session: &SessionId,
        sequence: Sequence,
    ) -> PortResult<Option<Checkpoint>> {
        Ok(latest(
            &self
                .lock()
                .checkpoints
                .values()
                .cloned()
                .collect::<Vec<_>>(),
            session,
            Some(sequence),
        ))
    }

    async fn list(&self, session: &SessionId, page: &PageRequest) -> PortResult<Page<Checkpoint>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .checkpoints
            .values()
            .filter(|c| c.session_id == *session)
            .map(|c| (time_key(c.created_at), c.id.to_string(), c.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        rows.reverse();
        paginate(rows, SortDirection::Descending, page)
    }

    async fn delete(&self, id: &CheckpointId) -> PortResult<()> {
        self.lock().checkpoints.remove(id);
        Ok(())
    }
}

fn latest(
    all: &[Checkpoint],
    session: &SessionId,
    at_or_before: Option<Sequence>,
) -> Option<Checkpoint> {
    all.iter()
        .filter(|c| c.session_id == *session)
        .filter(|c| at_or_before.is_none_or(|s| c.last_event_sequence.is_some_and(|l| l <= s)))
        .filter(|c| valid_checkpoint(c))
        .max_by_key(|c| (c.last_event_sequence, c.created_at))
        .cloned()
}

#[async_trait]
impl SnapshotStore for MemoryStore {
    async fn put(&self, snapshot: Snapshot, body: SessionSnapshot) -> PortResult<()> {
        body.validate().map_err(PortError::from)?;
        let mut st = self.lock();
        st.snapshots.insert(snapshot.id, (snapshot, body));
        Ok(())
    }

    async fn latest(&self, session: &SessionId) -> PortResult<Option<(Snapshot, SessionSnapshot)>> {
        Ok(self
            .lock()
            .snapshots
            .values()
            .filter(|(s, _)| s.session_id == *session)
            .max_by_key(|(s, _)| (s.last_event_sequence, s.created_at))
            .cloned())
    }

    async fn get(&self, id: &SnapshotId) -> PortResult<(Snapshot, SessionSnapshot)> {
        self.lock()
            .snapshots
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("snapshot", id))
    }
}

#[async_trait]
impl ReplayStore for MemoryStore {
    async fn create(&self, manifest: ReplayManifest) -> PortResult<()> {
        let mut st = self.lock();
        if st.replays.contains_key(&manifest.id) {
            return Err(PortError::already_exists("replay", manifest.id));
        }
        st.replays.insert(manifest.id, manifest);
        Ok(())
    }

    async fn get(&self, id: &craft_domain::ids::ReplayId) -> PortResult<ReplayManifest> {
        self.lock()
            .replays
            .get(id)
            .cloned()
            .ok_or_else(|| PortError::not_found("replay", id))
    }

    async fn update(
        &self,
        manifest: ReplayManifest,
        expected_status: ReplayStatus,
    ) -> PortResult<()> {
        let mut st = self.lock();
        let stored = st
            .replays
            .get(&manifest.id)
            .ok_or_else(|| PortError::not_found("replay", manifest.id))?;
        if stored.status != expected_status {
            return Err(PortError::conflict(
                "replay",
                expected_status,
                stored.status,
            ));
        }
        // The source of a replay never changes.
        if stored.source_execution_id != manifest.source_execution_id
            || stored.source_session_id != manifest.source_session_id
        {
            return Err(PortError::Constraint(
                "a replay manifest's source cannot change".to_owned(),
            ));
        }
        st.replays.insert(manifest.id, manifest);
        Ok(())
    }

    async fn list_by_source_execution(
        &self,
        execution: &ExecutionId,
    ) -> PortResult<Vec<ReplayManifest>> {
        let st = self.lock();
        let mut out: Vec<ReplayManifest> = st
            .replays
            .values()
            .filter(|r| r.source_execution_id == *execution)
            .cloned()
            .collect();
        out.sort_by_key(|r| (r.created_at, r.id));
        Ok(out)
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<ReplayManifest>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .replays
            .values()
            .filter(|r| r.source_session_id == *session)
            .map(|r| (time_key(r.created_at), r.id.to_string(), r.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn list_by_status(
        &self,
        status: ReplayStatus,
        limit: u32,
    ) -> PortResult<Vec<ReplayManifest>> {
        let st = self.lock();
        let mut out: Vec<ReplayManifest> = st
            .replays
            .values()
            .filter(|r| r.status == status)
            .cloned()
            .collect();
        out.sort_by_key(|r| (r.created_at, r.id));
        out.truncate(PageRequest::first(limit).effective_limit());
        Ok(out)
    }
}

#[async_trait]
impl SpanStore for MemoryStore {
    async fn record(&self, span: SpanRecord) -> PortResult<()> {
        let mut st = self.lock();
        let key = (span.trace_id, span.span_id);
        let merged = match st.spans.remove(&key) {
            Some(existing) => existing.merged_with(span),
            None => span,
        };
        st.spans.insert(key, merged);
        Ok(())
    }

    async fn list_trace(
        &self,
        trace: &TraceId,
        page: &PageRequest,
    ) -> PortResult<Page<SpanRecord>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .spans
            .values()
            .filter(|s| s.trace_id == *trace)
            .map(|s| (time_key(s.started_at), s.span_id.to_string(), s.clone()))
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }

    async fn get(&self, span: &SpanId, trace: Option<&TraceId>) -> PortResult<SpanRecord> {
        let st = self.lock();
        let mut found: Vec<&SpanRecord> = st
            .spans
            .values()
            .filter(|s| s.span_id == *span && trace.is_none_or(|t| s.trace_id == *t))
            .collect();
        found.sort_by_key(|s| (s.started_at, s.trace_id));
        found
            .first()
            .map(|s| (*s).clone())
            .ok_or_else(|| PortError::not_found("span", span))
    }

    async fn children(
        &self,
        trace: &TraceId,
        parent: &SpanId,
        limit: u32,
    ) -> PortResult<Vec<SpanRecord>> {
        let st = self.lock();
        let mut out: Vec<SpanRecord> = st
            .spans
            .values()
            .filter(|s| s.trace_id == *trace && s.parent_span_id == Some(*parent))
            .cloned()
            .collect();
        out.sort_by_key(|s| (s.started_at, s.span_id));
        out.truncate(PageRequest::first(limit).effective_limit());
        Ok(out)
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<SpanRecord>> {
        let st = self.lock();
        let mut rows: Vec<_> = st
            .spans
            .values()
            .filter(|s| s.session_id == Some(*session))
            .map(|s| {
                (
                    time_key(s.started_at),
                    format!("{}{}", s.trace_id, s.span_id),
                    s.clone(),
                )
            })
            .collect();
        rows.sort_by(|a, b| (&a.0, &a.1).cmp(&(&b.0, &b.1)));
        paginate(rows, SortDirection::Ascending, page)
    }
}

#[async_trait]
impl RedactionStore for MemoryStore {
    async fn append(&self, record: RedactionRecord) -> PortResult<()> {
        self.lock().redactions.push(record);
        Ok(())
    }

    async fn list_by_session(&self, session: &SessionId) -> PortResult<Vec<RedactionRecord>> {
        Ok(self
            .lock()
            .redactions
            .iter()
            .filter(|r| r.session_id == *session)
            .cloned()
            .collect())
    }
}
