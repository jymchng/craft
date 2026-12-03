//! `craft session ...`: every command is a protocol call.

use std::time::Duration;

use craft_client::{CallOptions, Client, SubscribeOptions};
use craft_protocol::events::EventFilter;
use craft_protocol::ids::{IdempotencyKey, SessionId};
use craft_protocol::methods::{Request, Response, TurnStartParams};
use serde::Serialize;
use serde_json::{Value, json};

use super::stream::{self, FollowEnd, FollowUntil};
use super::{next_page_hint, params, with_page};
use crate::cli::{SendArgs, SessionCommand};
use crate::connect::{self, ConnectionKind};
use crate::context::Ctx;
use crate::error::{CliError, ExitCode};
use crate::output::Output;
use crate::output::schema::{SendOutput, SessionInspectOutput};
use crate::output::table::{
    Col, bold, col, details, lookup, sanitize, short_col, table_of, table_or, text_of, time_col,
};

const SESSION_COLS: [Col; 7] = [
    col("ID", "id"),
    col("STATUS", "status"),
    col("MODE", "execution_mode"),
    short_col("TITLE", "title", 40),
    col("TURN", "current_turn_id"),
    col("SEQ", "last_event_sequence"),
    time_col("UPDATED", "updated_at"),
];

const SESSION_DETAILS: [Col; 17] = [
    col("id", "id"),
    col("title", "title"),
    col("status", "status"),
    col("mode", "execution_mode"),
    col("project", "project_id"),
    col("workspace", "workspace_id"),
    col("parent", "parent_session_id"),
    col("provider", "configuration.provider"),
    col("model", "configuration.model"),
    col("tags", "tags"),
    col("current turn", "current_turn_id"),
    col("runtime", "current_runtime_id"),
    col("last event", "last_event_sequence"),
    col("attached clients", "attached_clients"),
    time_col("created", "created_at"),
    time_col("last activity", "last_activity_at"),
    time_col("archived", "archived_at"),
];

pub(crate) const TURN_COLS: [Col; 6] = [
    col("ID", "id"),
    col("SEQ", "sequence"),
    col("STATUS", "status"),
    time_col("CREATED", "created_at"),
    time_col("COMPLETED", "completed_at"),
    short_col("ERROR", "error.message", 50),
];

pub(crate) const APPROVAL_COLS: [Col; 6] = [
    col("ID", "id"),
    col("STATUS", "status"),
    col("RISK", "risk_level"),
    col("SESSION", "session_id"),
    short_col("ACTION", "action_description", 60),
    time_col("CREATED", "created_at"),
];

pub(crate) const AGENT_COLS: [Col; 5] = [
    col("DELEGATION", "delegation.id"),
    col("STATUS", "delegation.status"),
    col("CHILD SESSION", "delegation.child_session_id"),
    short_col("TASK", "delegation.task_description", 50),
    time_col("CREATED", "delegation.created_at"),
];

/// Prints a `{session: ...}` result as a detail view.
fn emit_session<T: Serialize>(ctx: &mut Ctx, command: &str, result: &T) -> Result<(), CliError> {
    ctx.out.emit(command, result, |value, out| {
        details(&value["session"], &SESSION_DETAILS, out.now(), out.color())
    })
}

fn session_params(session_id: &str) -> Value {
    json!({"session_id": session_id})
}

/// Runs a `craft session` command.
pub async fn run(ctx: &mut Ctx, command: SessionCommand) -> Result<(), CliError> {
    match command {
        SessionCommand::Attach {
            session_id,
            after,
            follow,
            types,
            access,
        } => attach(ctx, &session_id, after, follow, types, access.wire()).await,
        SessionCommand::Send(args) => send(ctx, &args, "session.send").await,
        other => {
            let client = connect::connect(ctx).await?;
            let result = one_shot(ctx, &client, other).await;
            client.close().await;
            result
        }
    }
}

async fn one_shot(ctx: &mut Ctx, client: &Client, command: SessionCommand) -> Result<(), CliError> {
    match command {
        SessionCommand::Create {
            title,
            project,
            workspace,
            mode,
            provider,
            model,
            tags,
            instructions,
        } => {
            let request = params(json!({
                "title": title,
                "project_id": project,
                "workspace_id": workspace,
                "execution_mode": mode.map(|m| m.wire()),
                "configuration": {"provider": provider, "model": model},
                "tags": tags,
                "initial_instructions": instructions,
                "profile": ctx.session_profile(),
            }))?;
            let result = client.sessions().create(request).await?;
            emit_session(ctx, "session.create", &result)
        }
        SessionCommand::List {
            status,
            project,
            workspace,
            archived,
            page,
        } => {
            let request = params(with_page(
                json!({"filter": {
                    "status": status,
                    "project_id": project,
                    "workspace_id": workspace,
                    "archived": if archived { "include" } else { "exclude" },
                }}),
                &page,
            ))?;
            let result = client.sessions().list(request).await?;
            ctx.out.emit("session.list", &result, |value, out| {
                let mut text = table_or(
                    &value["items"],
                    &SESSION_COLS,
                    out.now(),
                    out.color(),
                    "no sessions",
                );
                text.push_str(&next_page_hint(value));
                text
            })
        }
        SessionCommand::Inspect { session_id, events } => {
            inspect(ctx, client, &session_id, events).await
        }
        SessionCommand::Resume { session_id } => {
            let result = client
                .sessions()
                .resume(params(session_params(&session_id))?)
                .await?;
            emit_session(ctx, "session.resume", &result)
        }
        SessionCommand::Fork {
            session_id,
            title,
            turn,
            checkpoint,
            new_worktree,
            branch,
        } => {
            let fork_point = match (turn, checkpoint) {
                (Some(turn_id), _) => json!({"type": "turn", "turn_id": turn_id}),
                (None, Some(checkpoint_id)) => {
                    json!({"type": "checkpoint", "checkpoint_id": checkpoint_id})
                }
                (None, None) => json!({"type": "entire"}),
            };
            let request = params(json!({
                "session_id": session_id,
                "fork_point": fork_point,
                "title": title,
                "new_worktree": new_worktree,
                "branch": branch,
            }))?;
            let result = client.sessions().fork(request).await?;
            emit_session(ctx, "session.fork", &result)
        }
        SessionCommand::Archive { session_id } => {
            let result = client
                .sessions()
                .archive(params(session_params(&session_id))?)
                .await?;
            emit_session(ctx, "session.archive", &result)
        }
        SessionCommand::Unarchive { session_id } => {
            let result = client
                .sessions()
                .unarchive(params(session_params(&session_id))?)
                .await?;
            emit_session(ctx, "session.unarchive", &result)
        }
        SessionCommand::Interrupt { session_id, reason } => {
            let request = params(json!({"session_id": session_id, "reason": reason}))?;
            let result = client.sessions().interrupt(request).await?;
            ctx.out.emit("session.interrupt", &result, |value, out| {
                let mut text = details(&value["session"], &SESSION_DETAILS, out.now(), out.color());
                let turn = lookup(value, "interrupted_turn_id").map(text_of);
                text.push_str(&match turn {
                    Some(id) => format!("interrupted turn {id}\n"),
                    None => "no turn was running\n".to_owned(),
                });
                text
            })
        }
        SessionCommand::Cancel { session_id, reason } => {
            let request = params(json!({"session_id": session_id, "reason": reason}))?;
            let result = client.sessions().cancel(request).await?;
            ctx.out.emit("session.cancel", &result, |value, out| {
                let mut text = details(&value["session"], &SESSION_DETAILS, out.now(), out.color());
                let turns = lookup(value, "cancelled_turn_ids")
                    .map(text_of)
                    .unwrap_or_default();
                text.push_str(&if turns.is_empty() {
                    "no turn was cancelled\n".to_owned()
                } else {
                    format!("cancelled turns: {turns}\n")
                });
                text
            })
        }
        SessionCommand::Terminate {
            session_id,
            force,
            stop_processes,
        } => {
            let request = params(json!({
                "session_id": session_id,
                "force": force,
                "stop_processes": stop_processes,
            }))?;
            let result = client.sessions().terminate(request).await?;
            emit_session(ctx, "session.terminate", &result)
        }
        SessionCommand::Transcript {
            session_id,
            latest,
            after,
            window,
            include_child_agents,
            cursor,
        } => {
            let request = params(json!({
                "session_id": session_id,
                "latest": latest,
                "after_sequence": after,
                "window": window,
                "include_child_agents": include_child_agents,
                "cursor": cursor,
            }))?;
            let result = client.transcripts().get(request).await?;
            ctx.out.emit("session.transcript", &result, transcript_text)
        }
        SessionCommand::Events {
            session_id,
            types,
            oldest_first,
            page,
        } => {
            let filter = (!types.is_empty()).then(|| json!({"types": types}));
            let request = |order: &str| {
                params(with_page(
                    json!({
                        "session_id": session_id,
                        "filter": filter,
                        "order": order,
                    }),
                    &page,
                ))
            };
            let order = if oldest_first { "asc" } else { "desc" };
            let result = match client.events().list(request(order)?).await {
                // A daemon that lists oldest first only: say so and list
                // oldest first rather than failing.
                Err(error)
                    if !oldest_first
                        && error.kind()
                            == Some(craft_protocol::error::ErrorKind::UnsupportedCapability) =>
                {
                    ctx.out.note(
                        "note: this daemon lists events oldest first only; showing oldest first",
                    );
                    client.events().list(request("asc")?).await?
                }
                other => other?,
            };
            ctx.out.emit("session.events", &result, |value, out| {
                let mut text = String::new();
                for event in value["events"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or_default()
                {
                    text.push_str(&stream::event_line(event, out));
                }
                if text.is_empty() {
                    text.push_str("no events\n");
                }
                text.push_str(&next_page_hint(value));
                text
            })
        }
        SessionCommand::Tree {
            session_id,
            max_depth,
        } => {
            let request = params(json!({"session_id": session_id, "max_depth": max_depth}))?;
            let result = client.sessions().tree(request).await?;
            ctx.out.emit("session.tree", &result, |value, _| {
                let mut text = String::new();
                tree_text(&value["root"], 0, &mut text);
                text
            })
        }
        SessionCommand::Attach { .. } | SessionCommand::Send(_) => Err(CliError::generic(
            "internal error: streaming command routed to the one-shot path",
        )),
    }
}

fn transcript_text(value: &Value, out: &Output) -> String {
    let mut text = String::new();
    for entry in value["entries"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        let who = lookup(entry, "role")
            .or_else(|| lookup(entry, "kind"))
            .map(text_of)
            .unwrap_or_default();
        let sequence = lookup(entry, "sequence").map(text_of).unwrap_or_default();
        let partial = if entry["partial"] == true {
            " (partial)"
        } else {
            ""
        };
        text.push_str(&bold(
            &format!("[{sequence}] {}{partial}", sanitize(&who)),
            out.color(),
        ));
        text.push('\n');
        let mut body = String::new();
        for part in entry["content"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            if let Some(piece) = lookup(part, "text").and_then(Value::as_str) {
                body.push_str(piece);
            }
        }
        if body.is_empty() {
            body = lookup(entry, "fallback_text")
                .map(text_of)
                .unwrap_or_default();
        }
        // Keep line breaks of the message, drop other control characters.
        for line in body.lines() {
            text.push_str("  ");
            text.push_str(&sanitize(line));
            text.push('\n');
        }
        text.push('\n');
    }
    if text.is_empty() {
        text.push_str("no transcript entries\n");
    }
    if let Some(cursor) = lookup(value, "next_cursor").map(text_of) {
        text.push_str(&format!("more entries: repeat with --cursor {cursor}\n"));
    }
    text
}

fn tree_text(node: &Value, depth: usize, out: &mut String) {
    let indent = "  ".repeat(depth);
    let session = &node["session"];
    let field = |path: &str| lookup(session, path).map(text_of).unwrap_or_default();
    out.push_str(&format!(
        "{indent}{}  {}  {}\n",
        field("id"),
        field("status"),
        sanitize(&field("title"))
    ));
    for child in node["children"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
    {
        tree_text(child, depth + 1, out);
    }
    if node["has_more_children"] == true {
        out.push_str(&format!("{indent}  ...\n"));
    }
}

/// Fetches one optional part of `session inspect`; a failure is recorded in
/// `unavailable` instead of failing the whole command.
fn part<T: Serialize>(
    name: &str,
    result: Result<T, craft_client::ClientError>,
    unavailable: &mut Vec<String>,
) -> Option<Value> {
    match result {
        Ok(value) => serde_json::to_value(value).ok(),
        Err(error) => {
            let error = CliError::from(error);
            unavailable.push(format!("{name}: {}", error.message));
            None
        }
    }
}

fn items_of(value: Option<Value>, member: &str) -> Vec<Value> {
    value
        .and_then(|mut v| v.get_mut(member).map(Value::take))
        .and_then(|v| match v {
            Value::Array(items) => Some(items),
            _ => None,
        })
        .unwrap_or_default()
}

/// The newest `limit` events of a session, newest first.
///
/// Asks `event.list` with `order: desc`. A daemon that only lists oldest
/// first answers `unsupported`; the window ending at the session's
/// `last_event_sequence` is then read with `event.replay` and reversed.
/// Events a client did not negotiate a capability for are withheld by the
/// server either way, so the window may hold fewer than `limit` events.
async fn recent_events(
    client: &Client,
    session_id: &str,
    last_sequence: u64,
    limit: u32,
) -> Result<Value, craft_client::ClientError> {
    let desc = client
        .events()
        .list(
            params(json!({"session_id": session_id, "order": "desc", "limit": limit}))
                .map_err(|e| craft_client::ClientError::Protocol(e.message))?,
        )
        .await;
    match desc {
        Err(error)
            if error.kind() == Some(craft_protocol::error::ErrorKind::UnsupportedCapability) =>
        {
            let replay = client
                .events()
                .replay(
                    params(json!({
                        "session_id": session_id,
                        "after_sequence": last_sequence.saturating_sub(u64::from(limit)),
                        "limit": limit,
                    }))
                    .map_err(|e| craft_client::ClientError::Protocol(e.message))?,
                )
                .await?;
            let mut newest_first = replay.events;
            newest_first.reverse();
            Ok(json!({ "events": newest_first }))
        }
        other => other.map(|result| json!({ "events": result.events })),
    }
}

/// `craft session inspect` (AC-024): status, active turn, runtime, child
/// agents, pending approvals and recent events, without attaching.
async fn inspect(
    ctx: &mut Ctx,
    client: &Client,
    session_id: &str,
    events: u32,
) -> Result<(), CliError> {
    let got = client
        .sessions()
        .get(params(session_params(session_id))?)
        .await?;
    let mut unavailable = Vec::new();

    let current_turn = match &got.session.current_turn_id {
        Some(turn_id) => part(
            "current_turn",
            client
                .turns()
                .get(params(json!({"turn_id": turn_id}))?)
                .await,
            &mut unavailable,
        )
        .and_then(|mut v| v.get_mut("turn").map(Value::take)),
        None => None,
    };
    let runtime = match &got.session.current_runtime_id {
        Some(runtime_id) => part(
            "runtime",
            client
                .runtimes()
                .get(params(json!({"runtime_id": runtime_id}))?)
                .await,
            &mut unavailable,
        )
        .and_then(|mut v| v.get_mut("runtime").map(Value::take)),
        None => None,
    };
    let agents = items_of(
        part(
            "agents",
            client
                .agents()
                .list(params(
                    json!({"session_id": session_id, "recursive": false}),
                )?)
                .await,
            &mut unavailable,
        ),
        "items",
    );
    let pending_approvals = items_of(
        part(
            "pending_approvals",
            client
                .permissions()
                .list(params(
                    json!({"session_id": session_id, "status": ["pending"]}),
                )?)
                .await,
            &mut unavailable,
        ),
        "items",
    );
    let recent_events = if events == 0 {
        Vec::new()
    } else {
        items_of(
            part(
                "recent_events",
                recent_events(client, session_id, got.session.last_event_sequence, events).await,
                &mut unavailable,
            ),
            "events",
        )
    };

    let output = SessionInspectOutput {
        session: serde_json::to_value(&got.session)
            .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?,
        current_turn,
        runtime,
        agents,
        pending_approvals,
        recent_events,
        unavailable,
    };
    ctx.out.emit("session.inspect", &output, |value, out| {
        let (now, color) = (out.now(), out.color());
        let mut text = details(&value["session"], &SESSION_DETAILS, now, color);
        let section = |title: &str, text: &mut String| {
            text.push('\n');
            text.push_str(&bold(title, color));
            text.push('\n');
        };
        section("active turn", &mut text);
        if value["current_turn"].is_null() {
            text.push_str("none\n");
        } else {
            let turn = Value::Array(vec![value["current_turn"].clone()]);
            text.push_str(&table_of(&turn, &TURN_COLS, now).render(color));
        }
        section("runtime", &mut text);
        if value["runtime"].is_null() {
            text.push_str("none\n");
        } else {
            const RUNTIME: [Col; 6] = [
                col("id", "id"),
                col("status", "status"),
                col("generation", "generation"),
                col("worker", "worker_id"),
                col("recovery", "recovery_state"),
                time_col("heartbeat", "heartbeat_at"),
            ];
            text.push_str(&details(&value["runtime"], &RUNTIME, now, color));
        }
        section("child agents", &mut text);
        text.push_str(&table_or(&value["agents"], &AGENT_COLS, now, color, "none"));
        section("pending approvals", &mut text);
        text.push_str(&table_or(
            &value["pending_approvals"],
            &APPROVAL_COLS,
            now,
            color,
            "none",
        ));
        section("recent events (newest first)", &mut text);
        let events = value["recent_events"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default();
        if events.is_empty() {
            text.push_str("none\n");
        }
        for event in events {
            text.push_str(&stream::event_line(event, out));
        }
        for missing in value["unavailable"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default()
        {
            text.push_str(&format!("\nnot available: {}\n", text_of(missing)));
        }
        text
    })
}

/// `craft session attach`: registers an attachment, then prints events. The
/// only requests it ever sends are `session.attach`, `session.subscribe`,
/// acknowledgements, `session.unsubscribe` and `session.detach`: attaching
/// and detaching never change what the session is doing.
async fn attach(
    ctx: &mut Ctx,
    session_id: &str,
    after: Option<u64>,
    follow: bool,
    types: Vec<String>,
    access: &str,
) -> Result<(), CliError> {
    let id: SessionId = session_id
        .parse()
        .map_err(|e| CliError::usage(format!("invalid session id: {e}")))?;
    let kind = if follow {
        ConnectionKind::Streaming
    } else {
        ConnectionKind::OneShot
    };
    let (client, _) = connect::connect_as(ctx, kind).await?;
    let result = attach_connected(ctx, &client, &id, after, follow, types, access).await;
    client.close().await;
    result
}

async fn attach_connected(
    ctx: &mut Ctx,
    client: &Client,
    id: &SessionId,
    after: Option<u64>,
    follow: bool,
    types: Vec<String>,
    access: &str,
) -> Result<(), CliError> {
    let attached = client
        .sessions()
        .attach(params(json!({"session_id": id, "access_level": access}))?)
        .await?;
    let attachment_id = attached.attachment.id.clone();
    ctx.out.stream("attached", &attached, |value, _| {
        format!(
            "attached to {} ({}, head sequence {})\n",
            text_of(&value["session"]["id"]),
            text_of(&value["session"]["status"]),
            text_of(&value["head_sequence"])
        )
    })?;

    // Without --follow the whole history is replayed and the command ends at
    // the live marker; with --follow only new events are shown unless --after
    // asks for a replay.
    let mut options = SubscribeOptions::default();
    match (after, follow) {
        (Some(sequence), _) => options = options.after_sequence(sequence),
        (None, false) => options = options.after_sequence(0),
        (None, true) => {}
    }
    if !types.is_empty() {
        options = options.filter(EventFilter {
            types,
            ..EventFilter::default()
        });
    }
    let mut sub = client.subscribe_session(id.clone(), options).await?;
    let until = FollowUntil {
        live_marker: !follow,
        ..FollowUntil::default()
    };
    let end = stream::follow(ctx, &mut sub, &until).await;
    let last_sequence = sub.last_sequence();
    sub.close().await;
    // Best effort: the attachment also ends when the connection closes.
    let detach = client
        .sessions()
        .detach(params(
            json!({"session_id": id, "attachment_id": attachment_id}),
        )?)
        .timeout(Duration::from_secs(5))
        .await;
    if let Err(error) = detach {
        tracing::debug!(%error, "session.detach failed");
    }
    let end = end?;
    ctx.out.stream(
        "detached",
        &json!({"last_sequence": last_sequence, "interrupted": end == FollowEnd::Interrupted}),
        |_, _| String::new(),
    )?;
    match end {
        FollowEnd::Interrupted => {
            ctx.out.note(&format!(
                "detached after sequence {last_sequence}; the session keeps running \
                 (resume with: craft session attach {id} --follow --after {last_sequence})"
            ));
            Err(CliError::interrupted())
        }
        _ => Ok(()),
    }
}

async fn read_message(args: &SendArgs) -> Result<String, CliError> {
    let text = match (&args.text, args.stdin) {
        (Some(text), _) => text.clone(),
        (None, true) => {
            use tokio::io::AsyncReadExt;
            let mut text = String::new();
            tokio::io::stdin()
                .read_to_string(&mut text)
                .await
                .map_err(|e| CliError::generic(format!("cannot read standard input: {e}")))?;
            text
        }
        (None, false) => return Err(CliError::usage("no message: pass TEXT or --stdin")),
    };
    if text.trim().is_empty() {
        return Err(CliError::usage("the message is empty"));
    }
    Ok(text)
}

/// `craft session send` / `craft turn start`: `turn.start` with an
/// idempotency key (given or generated, always reported), optionally waiting
/// for the turn's final event.
pub async fn send(ctx: &mut Ctx, args: &SendArgs, command: &str) -> Result<(), CliError> {
    let text = read_message(args).await?;
    let key = match &args.idempotency_key {
        Some(key) => IdempotencyKey::new(key.clone())
            .map_err(|e| CliError::usage(format!("invalid idempotency key: {e}")))?,
        None => IdempotencyKey::generate(),
    };
    let request: TurnStartParams = params(json!({
        "session_id": args.session_id,
        "input": {"text": text},
        "queue_if_busy": args.queue,
    }))?;
    let kind = if args.wait {
        ConnectionKind::Streaming
    } else {
        ConnectionKind::OneShot
    };
    let (client, _) = connect::connect_as(ctx, kind).await?;
    let result = send_connected(ctx, &client, args, command, request, key).await;
    client.close().await;
    result
}

async fn send_connected(
    ctx: &mut Ctx,
    client: &Client,
    args: &SendArgs,
    command: &str,
    request: TurnStartParams,
    key: IdempotencyKey,
) -> Result<(), CliError> {
    // Subscribe before starting so no event of the new turn can be missed.
    let mut sub = if args.wait {
        Some(
            client
                .subscribe_session(request.session_id.clone(), SubscribeOptions::default())
                .await?,
        )
    } else {
        None
    };
    let call = client
        .call_detailed(
            Request::TurnStart(request),
            CallOptions::new().idempotency_key(key.clone()),
        )
        .await;
    let call = match call {
        Ok(call) => call,
        Err(error) => {
            if let Some(sub) = sub.take() {
                sub.close().await;
            }
            let mut error = CliError::from(error);
            if error.code == ExitCode::Connection || error.code == ExitCode::Timeout {
                error.hint = Some(format!(
                    "the turn may or may not have started; retry safely with: --idempotency-key {}",
                    key.as_str()
                ));
            }
            return Err(error);
        }
    };
    let Response::TurnStart(started) = call.response else {
        return Err(CliError::generic(
            "the daemon answered turn.start with another result",
        ));
    };
    let turn_id = started.turn.id.clone();
    let mut output = SendOutput {
        turn: json_of(&started.turn),
        input_item: json_of(&started.input_item),
        idempotency_key: key.as_str().to_owned(),
        idempotent_replay: call.meta.as_ref().is_some_and(|m| m.idempotent_replay),
        completed: false,
    };

    let mut wait_error = None;
    if let Some(mut sub) = sub.take() {
        ctx.out.stream("started", &output, |value, _| {
            format!(
                "turn {} {} (idempotency key {})\n",
                text_of(&value["turn"]["id"]),
                text_of(&value["turn"]["status"]),
                text_of(&value["idempotency_key"])
            )
        })?;
        let until = FollowUntil {
            turn_final: Some(turn_id.as_str().to_owned()),
            deadline: args.wait_timeout.map(Duration::from_secs),
            ..FollowUntil::default()
        };
        let end = stream::follow(ctx, &mut sub, &until).await;
        sub.close().await;
        match end? {
            FollowEnd::Matched(_) => {
                let finished = client
                    .turns()
                    .get(params(json!({"turn_id": turn_id}))?)
                    .await?;
                output.turn = json_of(&finished.turn);
                output.completed = true;
                if finished.turn.status != craft_protocol::dto::TurnStatus::Completed {
                    wait_error = Some(CliError::generic(format!(
                        "turn {turn_id} ended as {}",
                        text_of(&output.turn["status"])
                    )));
                }
            }
            FollowEnd::Interrupted => {
                ctx.out.note(&format!(
                    "stopped waiting; turn {turn_id} keeps running (craft turn inspect {turn_id})"
                ));
                wait_error = Some(CliError::interrupted());
            }
            FollowEnd::TimedOut => {
                wait_error = Some(
                    stream::wait_timeout_error(&format!("turn {turn_id}"))
                        .with_hint(format!("check it with: craft turn inspect {turn_id}")),
                );
            }
            FollowEnd::CaughtUp | FollowEnd::Ended => {
                wait_error = Some(CliError::connection(
                    "the event stream ended before the turn finished",
                ));
            }
        }
    }

    ctx.out.emit(command, &output, |value, out| {
        const TURN: [Col; 5] = [
            col("turn", "turn.id"),
            col("status", "turn.status"),
            col("session", "turn.session_id"),
            col("idempotency key", "idempotency_key"),
            col("replayed", "idempotent_replay"),
        ];
        details(value, &TURN, out.now(), out.color())
    })?;
    wait_error.map_or(Ok(()), Err)
}

fn json_of<T: Serialize>(value: &T) -> Value {
    serde_json::to_value(value).unwrap_or(Value::Null)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tree_is_indented_by_depth() {
        let root = json!({
            "session": {"id": "ses_root", "status": "running", "title": "root"},
            "children": [
                {"session": {"id": "ses_child", "status": "completed", "title": "child"},
                 "children": [], "has_more_children": false}
            ],
            "has_more_children": true
        });
        let mut text = String::new();
        tree_text(&root, 0, &mut text);
        assert_eq!(
            text,
            "ses_root  running  root\n  ses_child  completed  child\n  ...\n"
        );
    }

    #[test]
    fn transcript_shows_roles_and_text() {
        let (out, _, _) = Output::buffered(false, false);
        let value = json!({
            "entries": [
                {"sequence": 3, "role": "user", "content": [{"type": "text", "text": "hi\nthere"}]},
                {"sequence": 5, "kind": "tool_call", "partial": true, "content": [],
                 "fallback_text": "ran ls"}
            ],
            "next_cursor": "c2"
        });
        assert_eq!(
            transcript_text(&value, &out),
            "[3] user\n  hi\n  there\n\n[5] tool_call (partial)\n  ran ls\n\nmore entries: repeat with --cursor c2\n"
        );
    }
}
