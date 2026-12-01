//! `craft execution inspect|trace`.

use serde_json::json;

use super::{next_page_hint, params, with_page};
use crate::cli::ExecutionCommand;
use crate::connect;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::table::{Col, col, details, short_col, table_or, time_col};

const EXECUTION_DETAILS: [Col; 18] = [
    col("id", "id"),
    col("session", "session_id"),
    col("kind", "kind"),
    col("status", "status"),
    col("parent", "parent_execution_id"),
    col("agent", "agent_id"),
    col("runtime", "runtime_id"),
    col("worker", "worker_id"),
    col("replay", "replay_id"),
    col("runtime version", "runtime_version"),
    col("events", "first_event_sequence"),
    col("last event", "last_event_sequence"),
    col("turns", "stats.turn_count"),
    col("provider calls", "stats.provider_invocations"),
    col("tool calls", "stats.tool_invocations"),
    col("error", "error.message"),
    time_col("started", "started_at"),
    time_col("completed", "completed_at"),
];

const TIMELINE_COLS: [Col; 5] = [
    col("SEQ", "sequence"),
    col("TIME", "occurred_at"),
    col("SEVERITY", "severity"),
    col("TYPE", "event_type"),
    short_col("SUMMARY", "summary", 80),
];

/// Runs a `craft execution` command.
pub async fn run(ctx: &mut Ctx, command: ExecutionCommand) -> Result<(), CliError> {
    let client = connect::connect(ctx).await?;
    let result = async {
        match command {
            ExecutionCommand::Inspect { execution_id } => {
                let request = params(json!({"execution_id": execution_id}))?;
                let result = client.executions().get(request).await?;
                ctx.out.emit("execution.inspect", &result, |value, out| {
                    details(
                        &value["execution"],
                        &EXECUTION_DETAILS,
                        out.now(),
                        out.color(),
                    )
                })
            }
            ExecutionCommand::Trace { execution_id, page } => {
                // The timeline is addressed by session; the execution tells
                // which one, then the timeline is filtered to the execution.
                let got = client
                    .executions()
                    .get(params(json!({"execution_id": execution_id}))?)
                    .await?;
                let request = params(with_page(
                    json!({
                        "session_id": got.execution.session_id,
                        "filter": {"execution_ids": [execution_id]},
                        "order": "asc",
                    }),
                    &page,
                ))?;
                let result = client.executions().timeline(request).await?;
                ctx.out.emit("execution.trace", &result, |value, out| {
                    let mut text = table_or(
                        &value["entries"],
                        &TIMELINE_COLS,
                        out.now(),
                        out.color(),
                        "no timeline entries",
                    );
                    text.push_str(&next_page_hint(value));
                    text
                })
            }
        }
    }
    .await;
    client.close().await;
    result
}
