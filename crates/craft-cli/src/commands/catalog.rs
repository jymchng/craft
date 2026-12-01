//! `craft agent ...`, `craft provider list` and `craft model list`.

use serde_json::json;

use super::session::{AGENT_COLS, APPROVAL_COLS};
use super::stream::event_line;
use super::{next_page_hint, params, with_page};
use crate::cli::{AgentCommand, ModelCommand, ProviderCommand};
use crate::connect;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::table::{Col, bold, col, details, table_or, time_col};

const AGENT_DETAILS: [Col; 9] = [
    col("delegation", "delegation.id"),
    col("status", "delegation.status"),
    col("task", "delegation.task_description"),
    col("agent profile", "delegation.assigned_agent_id"),
    col("parent session", "delegation.parent_session_id"),
    col("child session", "delegation.child_session_id"),
    col("child status", "session.status"),
    time_col("created", "delegation.created_at"),
    time_col("completed", "delegation.completed_at"),
];

const PROVIDER_COLS: [Col; 4] = [
    col("ID", "id"),
    col("NAME", "name"),
    col("CONFIGURED", "configured"),
    col("HEALTH", "health"),
];

const MODEL_COLS: [Col; 6] = [
    col("ID", "id"),
    col("PROVIDER", "provider_id"),
    col("NAME", "name"),
    col("CONTEXT", "context_window"),
    col("MAX OUTPUT", "max_output_tokens"),
    col("CAPABILITIES", "capabilities"),
];

/// Runs a `craft agent` command.
pub async fn run_agent(ctx: &mut Ctx, command: AgentCommand) -> Result<(), CliError> {
    let client = connect::connect(ctx).await?;
    let result = async {
        match command {
            AgentCommand::List {
                session_id,
                recursive,
                page,
            } => {
                let request = params(with_page(
                    json!({"session_id": session_id, "recursive": recursive}),
                    &page,
                ))?;
                let result = client.agents().list(request).await?;
                ctx.out.emit("agent.list", &result, |value, out| {
                    let mut text = table_or(
                        &value["items"],
                        &AGENT_COLS,
                        out.now(),
                        out.color(),
                        "no delegated agents",
                    );
                    text.push_str(&next_page_hint(value));
                    text
                })
            }
            AgentCommand::Inspect { delegation_id } => {
                let request = params(json!({"delegation_id": delegation_id}))?;
                let result = client.agents().inspect(request).await?;
                ctx.out.emit("agent.inspect", &result, |value, out| {
                    let (now, color) = (out.now(), out.color());
                    let mut text = details(&value["agent"], &AGENT_DETAILS, now, color);
                    text.push('\n');
                    text.push_str(&bold("pending approvals", color));
                    text.push('\n');
                    text.push_str(&table_or(
                        &value["pending_approvals"],
                        &APPROVAL_COLS,
                        now,
                        color,
                        "none",
                    ));
                    text.push('\n');
                    text.push_str(&bold("recent events", color));
                    text.push('\n');
                    let events = value["recent_events"]
                        .as_array()
                        .map(Vec::as_slice)
                        .unwrap_or_default();
                    if events.is_empty() {
                        text.push_str("none\n");
                    }
                    for event in events {
                        text.push_str(&event_line(event, out));
                    }
                    text
                })
            }
        }
    }
    .await;
    client.close().await;
    result
}

/// Runs a `craft provider` command.
pub async fn run_provider(ctx: &mut Ctx, command: ProviderCommand) -> Result<(), CliError> {
    let ProviderCommand::List = command;
    let client = connect::connect(ctx).await?;
    let result = client.providers().list().await;
    client.close().await;
    let result = result?;
    ctx.out.emit("provider.list", &result, |value, out| {
        table_or(
            &value["items"],
            &PROVIDER_COLS,
            out.now(),
            out.color(),
            "no providers",
        )
    })
}

/// Runs a `craft model` command.
pub async fn run_model(ctx: &mut Ctx, command: ModelCommand) -> Result<(), CliError> {
    let ModelCommand::List { provider, page } = command;
    let request = params(with_page(json!({"provider_id": provider}), &page))?;
    let client = connect::connect(ctx).await?;
    let result = client.models().list(request).await;
    client.close().await;
    let result = result?;
    ctx.out.emit("model.list", &result, |value, out| {
        let mut text = table_or(
            &value["items"],
            &MODEL_COLS,
            out.now(),
            out.color(),
            "no models",
        );
        text.push_str(&next_page_hint(value));
        text
    })
}
