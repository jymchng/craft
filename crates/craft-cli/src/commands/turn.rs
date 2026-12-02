//! `craft turn ...`.

use serde::Serialize;
use serde_json::json;

use super::session::{self, TURN_COLS};
use super::{next_page_hint, params, with_page};
use crate::cli::TurnCommand;
use crate::connect;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::table::{Col, col, details, table_or, time_col};

const TURN_DETAILS: [Col; 13] = [
    col("id", "id"),
    col("session", "session_id"),
    col("sequence", "sequence"),
    col("status", "status"),
    col("runtime", "runtime_id"),
    col("input item", "input_message_id"),
    time_col("created", "created_at"),
    time_col("started", "started_at"),
    time_col("completed", "completed_at"),
    col("input tokens", "token_usage.input_tokens"),
    col("output tokens", "token_usage.output_tokens"),
    col("error kind", "error.kind"),
    col("error", "error.message"),
];

fn emit_turn<T: Serialize>(ctx: &mut Ctx, command: &str, result: &T) -> Result<(), CliError> {
    ctx.out.emit(command, result, |value, out| {
        details(&value["turn"], &TURN_DETAILS, out.now(), out.color())
    })
}

/// Runs a `craft turn` command.
pub async fn run(ctx: &mut Ctx, command: TurnCommand) -> Result<(), CliError> {
    let command = match command {
        TurnCommand::Start(args) => return session::send(ctx, &args, "turn.start").await,
        other => other,
    };
    let client = connect::connect(ctx).await?;
    let result = async {
        match command {
            TurnCommand::List {
                session_id,
                status,
                page,
            } => {
                let request = params(with_page(
                    json!({"session_id": session_id, "status": status}),
                    &page,
                ))?;
                let result = client.turns().list(request).await?;
                ctx.out.emit("turn.list", &result, |value, out| {
                    let mut text = table_or(
                        &value["items"],
                        &TURN_COLS,
                        out.now(),
                        out.color(),
                        "no turns",
                    );
                    text.push_str(&next_page_hint(value));
                    text
                })
            }
            TurnCommand::Inspect { turn_id } => {
                let result = client
                    .turns()
                    .get(params(json!({"turn_id": turn_id}))?)
                    .await?;
                emit_turn(ctx, "turn.inspect", &result)
            }
            TurnCommand::Interrupt { turn_id, reason } => {
                let request = params(json!({"turn_id": turn_id, "reason": reason}))?;
                let result = client.turns().interrupt(request).await?;
                emit_turn(ctx, "turn.interrupt", &result)
            }
            TurnCommand::Cancel { turn_id, reason } => {
                let request = params(json!({"turn_id": turn_id, "reason": reason}))?;
                let result = client.turns().cancel(request).await?;
                emit_turn(ctx, "turn.cancel", &result)
            }
            TurnCommand::Steer { turn_id, text } => {
                let request = params(json!({"turn_id": turn_id, "text": text}))?;
                let result = client.turns().steer(request).await?;
                emit_turn(ctx, "turn.steer", &result)
            }
            TurnCommand::Start(_) => Err(CliError::generic(
                "internal error: turn start routed to the one-shot path",
            )),
        }
    }
    .await;
    client.close().await;
    result
}
