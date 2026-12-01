//! The unit of work: one write batch = one `BEGIN IMMEDIATE` transaction.
//!
//! Operations run in order against the single writer connection. The first failing
//! precondition, constraint or event validation aborts the batch and the transaction is rolled
//! back: **nothing** of the batch is visible afterwards -- not the state writes, not the
//! allocated event sequences (the head counter is part of the transaction), not the outbox rows
//! (AC-022). Events become visible, and enter the outbox, only together with the state they
//! describe.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use craft_application::ports::{
    CommitReceipt, PortError, PortResult, UnitOfWork, WriteBatch, WriteOp,
};
use craft_domain::entities::Runtime;
use sqlx::SqliteConnection;

use crate::approvals::put_approval;
use crate::events;
use crate::execution::put_tool_execution;
use crate::sessions::put_session;
use crate::store::{Env, SqliteStore};
use crate::stored::{load_opt, upsert};
use crate::turns::{put_item, put_turn};

async fn apply(
    c: &mut SqliteConnection,
    env: Env,
    now: DateTime<Utc>,
    op: WriteOp,
    receipt: &mut CommitReceipt,
) -> PortResult<()> {
    match op {
        WriteOp::Session {
            session,
            precondition,
        } => {
            let id = session.id;
            let revision = put_session(c, env, *session, precondition).await?;
            receipt.session_revisions.insert(id, revision);
        }
        WriteOp::Turn { turn, precondition } => {
            let revision = put_turn(c, env, &turn, precondition).await?;
            receipt.turn_revisions.insert(turn.id, revision);
        }
        WriteOp::Item(item) => {
            put_item(c, env, &item).await?;
        }
        WriteOp::ToolExecution(tool) => {
            put_tool_execution(c, env, &tool).await?;
        }
        WriteOp::Execution(execution) => {
            let revision = upsert(c, env, &*execution).await?;
            receipt.execution_revisions.insert(execution.id, revision);
        }
        WriteOp::ProviderInvocation(invocation) => {
            upsert(c, env, &*invocation).await?;
        }
        WriteOp::Approval {
            approval,
            expected_status,
        } => {
            let revision = put_approval(c, env, &approval, expected_status).await?;
            receipt.approval_revisions.insert(approval.id, revision);
        }
        WriteOp::Runtime {
            runtime,
            expected_generation,
        } => {
            if let (Some(want), Some(stored)) = (
                expected_generation,
                load_opt::<Runtime>(c, runtime.id).await?,
            ) {
                want.ensure_current(stored.value.generation)
                    .map_err(PortError::from)?;
            }
            upsert(c, env, &*runtime).await?;
        }
        WriteOp::AppendEvents {
            session_id,
            events,
            options,
        } => {
            let appended = events::append(c, env, session_id, events, &options, now).await?;
            receipt.events.extend(appended);
        }
    }
    Ok(())
}

#[async_trait]
impl UnitOfWork for SqliteStore {
    async fn commit(&self, batch: WriteBatch) -> PortResult<CommitReceipt> {
        if batch.is_empty() {
            return Ok(CommitReceipt::default());
        }
        let (env, now) = (self.env(), self.now());
        let mut tx = self.begin_write().await?;
        let r = async {
            let mut receipt = CommitReceipt::default();
            for op in batch.into_ops() {
                apply(&mut tx, env, now, op, &mut receipt).await?;
            }
            Ok(receipt)
        }
        .await;
        tx.finish(r).await
    }
}
