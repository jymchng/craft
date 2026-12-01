//! `craft permission ...`: list and decide durable approval requests.
//!
//! The CLI declares no interactive-approval capability, so the daemon never
//! prompts it; a decision is always an explicit `approve` / `reject` command
//! and is recorded with the authenticated principal.

use std::collections::HashMap;
use std::time::Duration;

use craft_client::Client;
use serde::Serialize;
use serde_json::{Value, json};

use super::session::APPROVAL_COLS;
use super::{next_page_hint, params, with_page};
use crate::cli::{PageArgs, PermissionCommand};
use crate::connect::{self, ConnectionKind};
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::Output;
use crate::output::table::{Col, cell, col, details, table_or, text_of, time_col};

const APPROVAL_DETAILS: [Col; 13] = [
    col("id", "id"),
    col("status", "status"),
    col("risk", "risk_level"),
    col("session", "session_id"),
    col("turn", "turn_id"),
    col("agent", "requesting_agent"),
    col("action", "action_description"),
    col("permissions", "requested_permissions"),
    time_col("created", "created_at"),
    time_col("expires", "expires_at"),
    col("decision", "decision.decision"),
    col("scope", "decision.scope"),
    col("comment", "decision.comment"),
];

fn emit_decision<T: Serialize>(ctx: &mut Ctx, command: &str, result: &T) -> Result<(), CliError> {
    ctx.out.emit(command, result, |value, out| {
        let mut text = details(
            &value["approval"],
            &APPROVAL_DETAILS,
            out.now(),
            out.color(),
        );
        if value["applied"] == false {
            text.push_str("note: the request was already decided; nothing changed\n");
        }
        text
    })
}

fn list_request(session: Option<&str>, status: &[String], page: &PageArgs) -> Value {
    let status: Vec<&str> = if status.is_empty() {
        vec!["pending"]
    } else {
        status.iter().map(String::as_str).collect()
    };
    with_page(json!({"session_id": session, "status": status}), page)
}

/// Runs a `craft permission` command.
pub async fn run(ctx: &mut Ctx, command: PermissionCommand) -> Result<(), CliError> {
    let kind = match &command {
        PermissionCommand::List { watch: true, .. } => ConnectionKind::Streaming,
        _ => ConnectionKind::OneShot,
    };
    let (client, _) = connect::connect_as(ctx, kind).await?;
    let result = async {
        match command {
            PermissionCommand::List {
                session,
                status,
                watch,
                interval,
                page,
            } => {
                let request = list_request(session.as_deref(), &status, &page);
                if watch {
                    return watch_loop(ctx, &client, &request, interval).await;
                }
                let result = client.permissions().list(params(request)?).await?;
                ctx.out.emit("permission.list", &result, |value, out| {
                    let mut text = table_or(
                        &value["items"],
                        &APPROVAL_COLS,
                        out.now(),
                        out.color(),
                        "no approval requests",
                    );
                    text.push_str(&next_page_hint(value));
                    text
                })
            }
            PermissionCommand::Approve {
                approval_id,
                scope,
                reason,
            } => {
                let request = params(json!({
                    "approval_id": approval_id,
                    "scope": scope.map(|s| s.wire()),
                    "comment": reason,
                }))?;
                let result = client.permissions().approve(request).await?;
                emit_decision(ctx, "permission.approve", &result)
            }
            PermissionCommand::Reject {
                approval_id,
                reason,
            } => {
                let request = params(json!({"approval_id": approval_id, "comment": reason}))?;
                let result = client.permissions().reject(request).await?;
                emit_decision(ctx, "permission.reject", &result)
            }
        }
    }
    .await;
    client.close().await;
    result
}

fn approval_line(approval: &Value, out: &Output) -> String {
    let now = out.now();
    let cells: Vec<String> = APPROVAL_COLS
        .iter()
        .map(|c| cell(approval, c, now))
        .filter(|text| !text.is_empty())
        .collect();
    format!("{}\n", cells.join("  "))
}

/// `--watch`: polls `permission.list` and prints each request when it first
/// appears and whenever its status changes, until Ctrl-C. Polling (not a
/// subscription) because approvals of every session are watched and the
/// protocol's subscriptions are per session.
async fn watch_loop(
    ctx: &mut Ctx,
    client: &Client,
    request: &Value,
    interval_secs: u64,
) -> Result<(), CliError> {
    let interval = Duration::from_secs(interval_secs.max(1));
    let mut seen: HashMap<String, String> = HashMap::new();
    let interrupt = super::interrupted();
    tokio::pin!(interrupt);
    loop {
        let page = client.permissions().list(params(request.clone())?).await?;
        for approval in &page.items {
            let value = serde_json::to_value(approval)
                .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?;
            let status = text_of(&value["status"]);
            let id = approval.id.as_str().to_owned();
            if seen.get(&id) != Some(&status) {
                seen.insert(id, status);
                ctx.out.stream("approval", &value, approval_line)?;
            }
        }
        tokio::select! {
            () = &mut interrupt => return Err(CliError::interrupted()),
            () = tokio::time::sleep(interval) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_defaults_to_pending() {
        let request = list_request(None, &[], &PageArgs::default());
        assert_eq!(request["status"], json!(["pending"]));
        let request = list_request(Some("ses_1"), &["approved".into()], &PageArgs::default());
        assert_eq!(request["status"], json!(["approved"]));
        assert_eq!(request["session_id"], "ses_1");
    }
}
