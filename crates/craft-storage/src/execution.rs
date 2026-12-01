//! Executions, provider invocations (one row per attempt), tool executions and processes.
//!
//! State changes are compare-and-set on the status: the record is read, compared and replaced
//! inside one write transaction, so a concurrent writer that moved the status in between makes
//! the call fail with `Conflict` (ADR 0004).

use async_trait::async_trait;
use craft_application::ports::{
    ExecutionRepo, Page, PageRequest, PortError, PortResult, ProcessRepo, ProviderInvocationRepo,
    Revision, SortDirection, ToolExecutionRepo, Versioned,
};
use craft_domain::entities::{
    Execution, ProcessRecord, ProviderInvocation, Session, ToolExecution,
};
use craft_domain::ids::{
    ExecutionId, ProcessId, ProviderInvocationId, RuntimeId, SessionId, ToolExecutionId, TurnId,
};
use craft_domain::state::{ProcessStatus, ProviderInvocationStatus, ToolExecutionStatus};

use crate::codec::{DbId, Val};
use crate::error::db;
use crate::store::SqliteStore;
use crate::stored::{
    KeyKind, Keyset, exists, insert, keyset_page, load, load_opt, overwrite, query_values, upsert,
};

#[async_trait]
impl ExecutionRepo for SqliteStore {
    async fn create(&self, execution: Execution) -> PortResult<Versioned<Execution>> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            if !exists::<Session>(&mut tx, execution.session_id).await? {
                return Err(PortError::not_found("session", execution.session_id));
            }
            if exists::<Execution>(&mut tx, execution.id).await? {
                return Err(PortError::already_exists("execution", execution.id));
            }
            if let Some(parent) = execution.parent_execution_id {
                let p = load_opt::<Execution>(&mut tx, parent)
                    .await?
                    .ok_or_else(|| PortError::not_found("execution", parent))?;
                if p.value.session_id != execution.session_id
                    && !execution.allows_cross_session_parent()
                {
                    return Err(PortError::Constraint(
                        "parent execution belongs to another session".to_owned(),
                    ));
                }
            }
            let revision = insert(&mut tx, env, &execution).await?;
            Ok(Versioned::new(revision, execution))
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &ExecutionId) -> PortResult<Versioned<Execution>> {
        let mut c = self.read_conn().await?;
        load::<Execution>(&mut c, *id).await
    }

    async fn update(
        &self,
        execution: Execution,
        expected: Revision,
    ) -> PortResult<Versioned<Execution>> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let current = load::<Execution>(&mut tx, execution.id).await?;
            if current.revision != expected {
                return Err(PortError::conflict("execution", expected, current.revision));
            }
            let next = expected.next();
            overwrite(&mut tx, env, &execution, next).await?;
            Ok(Versioned::new(next, execution))
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_session(
        &self,
        session: &SessionId,
        page: &PageRequest,
    ) -> PortResult<Page<Versioned<Execution>>> {
        let mut c = self.read_conn().await?;
        keyset_page::<Execution>(
            &mut c,
            Keyset {
                table: "executions",
                key: "created_at",
                kind: KeyKind::Int,
                filter: "session_id = ?".to_owned(),
                binds: vec![Val::Blob(session.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await
    }

    async fn children(&self, parent: &ExecutionId) -> PortResult<Vec<Versioned<Execution>>> {
        let mut c = self.read_conn().await?;
        crate::stored::query_docs::<Execution>(
            &mut c,
            "SELECT revision, doc FROM executions WHERE parent_execution_id = ? \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(parent.to_db())],
        )
        .await
    }

    async fn list_active(&self, session: &SessionId) -> PortResult<Vec<Versioned<Execution>>> {
        let mut c = self.read_conn().await?;
        crate::stored::query_docs::<Execution>(
            &mut c,
            "SELECT revision, doc FROM executions WHERE session_id = ? AND active = 1 \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(session.to_db())],
        )
        .await
    }
}

#[async_trait]
impl ProviderInvocationRepo for SqliteStore {
    async fn create(&self, invocation: ProviderInvocation) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            if exists::<ProviderInvocation>(&mut tx, invocation.id).await? {
                return Err(PortError::already_exists(
                    "provider_invocation",
                    invocation.id,
                ));
            }
            let root = invocation.original_invocation_id.unwrap_or(invocation.id);
            let dup: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM provider_invocations WHERE root_invocation_id = ? AND attempt = ?",
            )
            .bind(root.to_db())
            .bind(i64::from(invocation.attempt))
            .fetch_optional(&mut *tx)
            .await
            .map_err(db)?;
            if dup.is_some() {
                return Err(PortError::already_exists(
                    "provider_invocation",
                    format!("{root} attempt {}", invocation.attempt),
                ));
            }
            insert(&mut tx, env, &invocation).await.map(|_| ())
        }
        .await;
        tx.finish(r).await
    }

    async fn get(&self, id: &ProviderInvocationId) -> PortResult<ProviderInvocation> {
        let mut c = self.read_conn().await?;
        Ok(load::<ProviderInvocation>(&mut c, *id).await?.value)
    }

    async fn update(
        &self,
        invocation: ProviderInvocation,
        expected_status: ProviderInvocationStatus,
    ) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<ProviderInvocation>(&mut tx, invocation.id).await?;
            if stored.value.status != expected_status {
                return Err(PortError::conflict(
                    "provider_invocation",
                    expected_status,
                    stored.value.status,
                ));
            }
            overwrite(&mut tx, env, &invocation, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn attempt_chain(
        &self,
        id: &ProviderInvocationId,
    ) -> PortResult<Vec<ProviderInvocation>> {
        let mut c = self.read_conn().await?;
        let any = load::<ProviderInvocation>(&mut c, *id).await?.value;
        let root = any.original_invocation_id.unwrap_or(any.id);
        query_values::<ProviderInvocation>(
            &mut c,
            "SELECT revision, doc FROM provider_invocations WHERE root_invocation_id = ? \
             ORDER BY attempt"
                .to_owned(),
            &[Val::Blob(root.to_db())],
        )
        .await
    }

    async fn list_by_execution(
        &self,
        execution: &ExecutionId,
        page: &PageRequest,
    ) -> PortResult<Page<ProviderInvocation>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<ProviderInvocation>(
            &mut c,
            Keyset {
                table: "provider_invocations",
                key: "started_at",
                kind: KeyKind::Int,
                filter: "execution_id = ?".to_owned(),
                binds: vec![Val::Blob(execution.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }

    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<ProviderInvocation>> {
        let mut c = self.read_conn().await?;
        query_values::<ProviderInvocation>(
            &mut c,
            "SELECT revision, doc FROM provider_invocations WHERE turn_id = ? \
             ORDER BY started_at, id"
                .to_owned(),
            &[Val::Blob(turn.to_db())],
        )
        .await
    }

    async fn list_incomplete(&self, session: &SessionId) -> PortResult<Vec<ProviderInvocation>> {
        let mut c = self.read_conn().await?;
        query_values::<ProviderInvocation>(
            &mut c,
            "SELECT revision, doc FROM provider_invocations WHERE session_id = ? AND terminal = 0 \
             ORDER BY started_at, id"
                .to_owned(),
            &[Val::Blob(session.to_db())],
        )
        .await
    }
}

/// Unit-of-work semantics for a tool execution write: a terminal record is immutable.
pub(crate) async fn put_tool_execution(
    c: &mut sqlx::SqliteConnection,
    env: crate::store::Env,
    tool: &ToolExecution,
) -> PortResult<Revision> {
    if let Some(old) = load_opt::<ToolExecution>(c, tool.id).await?
        && old.value.status.is_terminal()
        && old.value.status != tool.status
    {
        return Err(PortError::conflict(
            "tool_execution",
            format!("non-terminal (was {})", old.value.status),
            old.value.status,
        ));
    }
    upsert(c, env, tool).await
}

#[async_trait]
impl ToolExecutionRepo for SqliteStore {
    async fn create(&self, tool: ToolExecution) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = insert(&mut tx, env, &tool).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &ToolExecutionId) -> PortResult<ToolExecution> {
        let mut c = self.read_conn().await?;
        Ok(load::<ToolExecution>(&mut c, *id).await?.value)
    }

    async fn update(
        &self,
        tool: ToolExecution,
        expected_status: ToolExecutionStatus,
    ) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<ToolExecution>(&mut tx, tool.id).await?;
            if stored.value.status != expected_status {
                return Err(PortError::conflict(
                    "tool_execution",
                    expected_status,
                    stored.value.status,
                ));
            }
            if stored.value.status.is_terminal() {
                return Err(PortError::conflict(
                    "tool_execution",
                    "non-terminal record",
                    format!("{} (immutable)", stored.value.status),
                ));
            }
            overwrite(&mut tx, env, &tool, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_turn(&self, turn: &TurnId) -> PortResult<Vec<ToolExecution>> {
        let mut c = self.read_conn().await?;
        query_values::<ToolExecution>(
            &mut c,
            "SELECT revision, doc FROM tool_executions WHERE turn_id = ? \
             ORDER BY requested_at, id"
                .to_owned(),
            &[Val::Blob(turn.to_db())],
        )
        .await
    }

    async fn list_by_execution(
        &self,
        execution: &ExecutionId,
        page: &PageRequest,
    ) -> PortResult<Page<ToolExecution>> {
        let mut c = self.read_conn().await?;
        let p = keyset_page::<ToolExecution>(
            &mut c,
            Keyset {
                table: "tool_executions",
                key: "requested_at",
                kind: KeyKind::Int,
                filter: "execution_id = ?".to_owned(),
                binds: vec![Val::Blob(execution.to_db())],
                direction: SortDirection::Ascending,
            },
            page,
        )
        .await?;
        Ok(p.map(|v| v.value))
    }

    async fn list_incomplete(&self, session: &SessionId) -> PortResult<Vec<ToolExecution>> {
        let mut c = self.read_conn().await?;
        query_values::<ToolExecution>(
            &mut c,
            "SELECT revision, doc FROM tool_executions WHERE session_id = ? AND terminal = 0 \
             ORDER BY requested_at, id"
                .to_owned(),
            &[Val::Blob(session.to_db())],
        )
        .await
    }
}

#[async_trait]
impl ProcessRepo for SqliteStore {
    async fn create(&self, process: ProcessRecord) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = insert(&mut tx, env, &process).await.map(|_| ());
        tx.finish(r).await
    }

    async fn get(&self, id: &ProcessId) -> PortResult<ProcessRecord> {
        let mut c = self.read_conn().await?;
        Ok(load::<ProcessRecord>(&mut c, *id).await?.value)
    }

    async fn update(
        &self,
        process: ProcessRecord,
        expected_status: ProcessStatus,
    ) -> PortResult<()> {
        let env = self.env();
        let mut tx = self.begin_write().await?;
        let r = async {
            let stored = load::<ProcessRecord>(&mut tx, process.id).await?;
            if stored.value.status != expected_status {
                return Err(PortError::conflict(
                    "process",
                    expected_status,
                    stored.value.status,
                ));
            }
            overwrite(&mut tx, env, &process, stored.revision.next()).await
        }
        .await;
        tx.finish(r).await
    }

    async fn list_by_runtime(
        &self,
        runtime: &RuntimeId,
        active_only: bool,
    ) -> PortResult<Vec<ProcessRecord>> {
        let extra = if active_only { " AND terminal = 0" } else { "" };
        let mut c = self.read_conn().await?;
        query_values::<ProcessRecord>(
            &mut c,
            format!(
                "SELECT revision, doc FROM processes WHERE runtime_id = ?{extra} \
                 ORDER BY created_at, id"
            ),
            &[Val::Blob(runtime.to_db())],
        )
        .await
    }

    async fn list_active(&self, session: &SessionId) -> PortResult<Vec<ProcessRecord>> {
        let mut c = self.read_conn().await?;
        query_values::<ProcessRecord>(
            &mut c,
            "SELECT revision, doc FROM processes WHERE session_id = ? AND terminal = 0 \
             ORDER BY created_at, id"
                .to_owned(),
            &[Val::Blob(session.to_db())],
        )
        .await
    }
}
