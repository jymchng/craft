//! `craft process ...`: managed processes of a session and their logs.

use std::time::Duration;

use craft_client::Client;
use craft_protocol::dto::ProcessStatus;
use serde_json::json;

use super::{next_page_hint, params, with_page};
use crate::cli::ProcessCommand;
use crate::connect::{self, ConnectionKind};
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::table::{Col, col, details, short_col, table_or, text_of, time_col};

const PROCESS_COLS: [Col; 6] = [
    col("ID", "id"),
    col("STATUS", "status"),
    col("PID", "pid"),
    col("EXIT", "exit_code"),
    short_col("COMMAND", "command", 40),
    time_col("STARTED", "started_at"),
];

const PROCESS_DETAILS: [Col; 11] = [
    col("id", "id"),
    col("session", "session_id"),
    col("runtime", "runtime_id"),
    col("status", "status"),
    col("command", "command"),
    col("arguments", "arguments"),
    col("directory", "working_directory"),
    col("pid", "pid"),
    col("exit code", "exit_code"),
    time_col("started", "started_at"),
    time_col("ended", "ended_at"),
];

/// How often `logs --follow` asks for more output once it has caught up.
const FOLLOW_POLL: Duration = Duration::from_millis(500);

/// Runs a `craft process` command.
pub async fn run(ctx: &mut Ctx, command: ProcessCommand) -> Result<(), CliError> {
    let kind = match &command {
        ProcessCommand::Logs { follow: true, .. } => ConnectionKind::Streaming,
        _ => ConnectionKind::OneShot,
    };
    let (client, _) = connect::connect_as(ctx, kind).await?;
    let result = async {
        match command {
            ProcessCommand::List { session_id, page } => {
                let request = params(with_page(json!({"session_id": session_id}), &page))?;
                let result = client.processes().list(request).await?;
                ctx.out.emit("process.list", &result, |value, out| {
                    let mut text = table_or(
                        &value["items"],
                        &PROCESS_COLS,
                        out.now(),
                        out.color(),
                        "no processes",
                    );
                    text.push_str(&next_page_hint(value));
                    text
                })
            }
            ProcessCommand::Inspect { process_id } => {
                let request = params(json!({"process_id": process_id}))?;
                let result = client.processes().get(request).await?;
                ctx.out.emit("process.inspect", &result, |value, out| {
                    details(&value["process"], &PROCESS_DETAILS, out.now(), out.color())
                })
            }
            ProcessCommand::Logs {
                process_id,
                follow,
                stream,
                offset,
            } => {
                logs(
                    ctx,
                    &client,
                    &process_id,
                    follow,
                    stream.map(|s| s.wire()),
                    offset,
                )
                .await
            }
        }
    }
    .await;
    client.close().await;
    result
}

fn is_final(status: ProcessStatus) -> bool {
    matches!(
        status,
        ProcessStatus::Exited | ProcessStatus::Terminated | ProcessStatus::Failed
    )
}

/// Prints captured output page by page (`process.logs`). Each chunk is a
/// `chunk` line in `--json` mode and raw text otherwise. With `--follow` it
/// keeps polling from the returned offset until the process ends or Ctrl-C;
/// neither stops the process.
async fn logs(
    ctx: &mut Ctx,
    client: &Client,
    process_id: &str,
    follow: bool,
    stream: Option<&str>,
    offset: Option<u64>,
) -> Result<(), CliError> {
    let mut offset = offset;
    let interrupt = super::interrupted();
    tokio::pin!(interrupt);
    loop {
        let request = params(json!({
            "process_id": process_id, "offset": offset, "stream": stream,
        }))?;
        let page = tokio::select! {
            () = &mut interrupt => return Err(CliError::interrupted()),
            page = client.processes().logs(request) => page?,
        };
        for chunk in &page.chunks {
            // Process output is printed verbatim: it is the user's own
            // program output, like `tail`, and may legitimately contain
            // terminal sequences.
            ctx.out
                .stream("chunk", chunk, |value, _| text_of(&value["text"]))?;
        }
        offset = Some(page.next_offset);
        if page.has_more {
            continue;
        }
        if !follow || is_final(page.status) {
            ctx.out.stream(
                "end",
                &json!({"next_offset": page.next_offset, "status": page.status}),
                |_, _| String::new(),
            )?;
            return Ok(());
        }
        tokio::select! {
            () = &mut interrupt => return Err(CliError::interrupted()),
            () = tokio::time::sleep(FOLLOW_POLL) => {}
        }
    }
}
