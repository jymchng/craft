//! `craft -p`: one-shot headless turns (Claude Code's print mode) over the
//! public protocol.
//!
//! ```text
//! connect (autostart the local daemon unless --no-autostart)
//!   └─ session: --resume <id> | --continue | new in the cwd workspace
//!        └─ for each message (prompt, stdin, or stream-json lines):
//!             subscribe → turn.start → follow events → result → exit code
//! ```
//!
//! Output formats, the `stream-json` schema and the exit codes are documented
//! in `docs/getting-started/headless.md`; the schema types are in
//! [`schema`]. Approval requests are answered by [`policy`]; nothing waits
//! for a person.

pub mod policy;
pub mod schema;
pub mod turn;

use std::io::IsTerminal;

use craft_client::Client;
use craft_protocol::dto::{PermissionMode, Session};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use self::policy::HeadlessPolicy;
use self::schema::{SCHEMA_VERSION, StreamLine, SystemLine};
use self::turn::{Outcome, TurnReport, TurnSpec};
use super::{launch, params};
use crate::cli::{InputFormatArg, LaunchArgs, OutputFormatArg, PermissionModeArg};
use crate::connect::{self, ConnectionKind, Target};
use crate::context::Ctx;
use crate::error::{CliError, ExitCode};

/// Tag put on sessions created by `craft -p`.
pub const SESSION_TAG: &str = "headless";

/// The run's settings, validated from the launch flags.
#[derive(Debug, Clone)]
struct Run {
    output: OutputFormatArg,
    input: InputFormatArg,
    include_partial: bool,
    max_turns: Option<u32>,
    policy: HeadlessPolicy,
}

fn validate(launch: &LaunchArgs, json_flag: bool) -> Result<Run, CliError> {
    let output = launch.output_format.unwrap_or(if json_flag {
        OutputFormatArg::Json
    } else {
        OutputFormatArg::Text
    });
    let input = launch.input_format.unwrap_or_default();
    if input == InputFormatArg::StreamJson {
        if output != OutputFormatArg::StreamJson {
            return Err(CliError::usage(
                "--input-format stream-json needs --output-format stream-json",
            ));
        }
        if launch.prompt.is_some() {
            return Err(CliError::usage(
                "--input-format stream-json reads every message from standard input; drop the \
                 prompt argument",
            ));
        }
    }
    if launch.include_partial_messages && output != OutputFormatArg::StreamJson {
        return Err(CliError::usage(
            "--include-partial-messages needs --output-format stream-json",
        ));
    }
    if launch.max_turns == Some(0) {
        return Err(CliError::usage("--max-turns must be at least 1"));
    }
    if launch.resume.is_some() && launch.resume_id().is_none() {
        return Err(CliError::usage(
            "--resume needs a session id with -p (the session picker is interactive)",
        )
        .with_hint("find one with: craft session list"));
    }
    let mode = launch.permission_mode.unwrap_or_default();
    Ok(Run {
        output,
        input,
        include_partial: launch.include_partial_messages,
        max_turns: launch.max_turns,
        policy: HeadlessPolicy {
            mode,
            allowed_tools: launch::tool_names(&launch.allowed_tools)?,
        },
    })
}

/// The prompt of a text-input run: piped standard input (when stdin is not a
/// terminal), then the prompt argument, separated by a blank line.
async fn text_prompt(prompt: Option<&str>) -> Result<String, CliError> {
    let mut piped = String::new();
    if !std::io::stdin().is_terminal() {
        tokio::io::stdin()
            .read_to_string(&mut piped)
            .await
            .map_err(|e| CliError::generic(format!("cannot read standard input: {e}")))?;
    }
    let text = match (piped.trim().is_empty(), prompt) {
        (true, Some(prompt)) => prompt.to_owned(),
        (false, Some(prompt)) => format!("{}\n\n{prompt}", piped.trim_end()),
        (false, None) => piped,
        (true, None) => {
            return Err(CliError::usage(
                "no prompt: pass it as an argument (craft -p \"...\") or on standard input",
            ));
        }
    };
    if text.trim().is_empty() {
        return Err(CliError::usage("the prompt is empty"));
    }
    Ok(text)
}

/// The text of one `--input-format stream-json` line, `None` for a blank
/// line. Accepted: Claude Code's `{"type":"user","message":{"content": ...}}`
/// (string content or text blocks) and the short `{"type":"user","text":"..."}`.
///
/// # Errors
/// Usage error for anything else.
fn stream_message(line: &str) -> Result<Option<String>, CliError> {
    if line.trim().is_empty() {
        return Ok(None);
    }
    let bad =
        |why: &str| CliError::usage(format!("invalid stream-json input line ({why}): {line}"));
    let value: Value = serde_json::from_str(line).map_err(|e| bad(&e.to_string()))?;
    if value["type"] != "user" {
        return Err(bad("only `type: \"user\"` messages are accepted"));
    }
    if let Some(text) = value["text"].as_str() {
        return Ok(Some(text.to_owned()));
    }
    let content = &value["message"]["content"];
    let text = match content {
        Value::String(text) => text.clone(),
        Value::Array(blocks) => {
            let mut parts = Vec::new();
            for block in blocks {
                match (block["type"].as_str(), block["text"].as_str()) {
                    (Some("text"), Some(text)) => parts.push(text),
                    _ => return Err(bad("only text content blocks are supported")),
                }
            }
            parts.join("\n")
        }
        _ => return Err(bad("missing message.content")),
    };
    if text.trim().is_empty() {
        return Err(bad("empty message"));
    }
    Ok(Some(text))
}

/// Connects, starting the local daemon first when it is not running (only
/// for unix sockets, and not with `--no-autostart`).
async fn connect_or_start(ctx: &mut Ctx, launch: &LaunchArgs) -> Result<Client, CliError> {
    match connect::connect_as(ctx, ConnectionKind::Streaming).await {
        Ok((client, _)) => Ok(client),
        Err(error) if error.code == ExitCode::Connection && !launch.no_autostart => {
            let config = ctx.config_or_default();
            if !matches!(
                connect::resolve_endpoint(ctx, &config).target,
                Target::Unix(_)
            ) {
                return Err(error);
            }
            super::daemon::autostart(ctx).await?;
            connect::connect_as(ctx, ConnectionKind::Streaming)
                .await
                .map(|(client, _)| client)
        }
        Err(error) => Err(error),
    }
}

/// The session of the run and whether it was resumed.
async fn target_session(
    ctx: &mut Ctx,
    client: &Client,
    launch: &LaunchArgs,
) -> Result<(Session, bool), CliError> {
    if let Some(id) = launch.resume_id() {
        let session = launch::resume_target(client, id).await?;
        return Ok((
            launch::apply_overrides(client, launch, session).await?,
            true,
        ));
    }
    if launch.continue_session {
        let session = launch::continue_target(ctx, client, launch).await?;
        return Ok((
            launch::apply_overrides(client, launch, session).await?,
            true,
        ));
    }
    let workspace = launch::workspace(ctx, client, launch, true)
        .await?
        .ok_or_else(|| CliError::generic("no workspace for the current directory"))?;
    let configuration = launch::configuration_overrides(launch, &json!({}))?.unwrap_or(json!({}));
    let session = client
        .sessions()
        .create(params(json!({
            "project_id": workspace.project_id,
            "workspace_id": workspace.id,
            "configuration": configuration,
            "tags": [SESSION_TAG],
            "initial_instructions": launch.append_system_prompt,
            "profile": ctx.session_profile(),
        }))?)
        .await
        .map_err(|e| {
            let mut error = CliError::from(e);
            if launch.append_system_prompt.is_some() && error.code == ExitCode::Unsupported {
                error.hint = Some(
                    "this daemon cannot take --append-system-prompt yet; run without it".to_owned(),
                );
            }
            error
        })?
        .session;
    Ok((session, false))
}

fn init_line(session: &Session, resumed: bool, run: &Run, cwd: Option<String>) -> StreamLine {
    StreamLine::System(SystemLine::Init {
        schema_version: SCHEMA_VERSION,
        craft_version: env!("CARGO_PKG_VERSION").to_owned(),
        session_id: session.id.to_string(),
        resumed,
        workspace_id: session.workspace_id.as_ref().map(ToString::to_string),
        project_id: session.project_id.as_ref().map(ToString::to_string),
        cwd,
        model: session.configuration.model.clone(),
        provider: session.configuration.provider.clone(),
        permission_mode: run.policy.mode.name().to_owned(),
        allowed_tools: run.policy.allowed_tools.clone(),
    })
}

/// Prints a finished turn in the run's format.
fn print_report(ctx: &mut Ctx, run: &Run, report: &TurnReport) -> Result<(), CliError> {
    match run.output {
        OutputFormatArg::Text => {
            if report.outcome == Outcome::Success {
                let mut text = report.result.result.clone();
                if !text.ends_with('\n') {
                    text.push('\n');
                }
                ctx.out.raw(&text)?;
            }
            Ok(())
        }
        // The same `type: "result"` object in both machine formats.
        OutputFormatArg::Json | OutputFormatArg::StreamJson => {
            turn::emit(ctx, &StreamLine::Result(report.result.clone()))
        }
    }
}

/// The error a non-success turn ends the process with.
fn outcome_error(report: &TurnReport) -> Option<CliError> {
    if report.outcome == Outcome::Success {
        return None;
    }
    let message = report
        .result
        .error
        .as_ref()
        .map_or_else(|| report.result.subtype.clone(), |e| e.message.clone());
    let mut error = CliError::new(report.outcome.exit_code(), message);
    error.hint = Some(format!(
        "session {} turn {} (craft turn inspect {})",
        report.result.session_id, report.result.turn_id, report.result.turn_id
    ));
    Some(error)
}

/// Runs `craft -p`.
///
/// # Errors
/// Usage errors, connection failures, unknown sessions, and every
/// non-success turn outcome (exit codes 10, 11, 12, 130).
pub async fn run(ctx: &mut Ctx, launch: &LaunchArgs) -> Result<(), CliError> {
    let run = validate(launch, ctx.global.json)?;
    // Read a text prompt before connecting: a usage error must not start a
    // daemon or create a session.
    let first = match run.input {
        InputFormatArg::Text => Some(text_prompt(launch.prompt.as_deref()).await?),
        InputFormatArg::StreamJson => None,
    };
    let client = connect_or_start(ctx, launch).await?;
    let result = run_connected(ctx, &client, launch, &run, first).await;
    client.close().await;
    result
}

async fn run_connected(
    ctx: &mut Ctx,
    client: &Client,
    launch: &LaunchArgs,
    run: &Run,
    first: Option<String>,
) -> Result<(), CliError> {
    let (session, resumed) = target_session(ctx, client, launch).await?;
    let restore = enter_plan_mode(client, &session, run).await?;
    let result = run_session(ctx, client, run, first, &session, resumed).await;
    if let Some(previous) = restore {
        leave_plan_mode(ctx, client, &session, previous).await;
    }
    result
}

/// `--permission-mode plan`: the daemon enforces the session's durable
/// `plan` mode (every mutating action is denied) for the run. Returns the
/// mode to restore when the run ends.
async fn enter_plan_mode(
    client: &Client,
    session: &Session,
    run: &Run,
) -> Result<Option<PermissionMode>, CliError> {
    if run.policy.mode != PermissionModeArg::Plan {
        return Ok(None);
    }
    let previous = session.permission_mode.unwrap_or(PermissionMode::Default);
    if previous == PermissionMode::Plan {
        return Ok(None);
    }
    client
        .sessions()
        .set_permission_mode(params(json!({
            "session_id": session.id,
            "permission_mode": PermissionMode::Plan,
            "reason": "craft -p --permission-mode plan",
        }))?)
        .await
        .map_err(|e| {
            let mut error = CliError::from(e);
            if error.code == ExitCode::Unsupported {
                error.hint = Some(
                    "this daemon cannot enforce permission modes; use --permission-mode dontAsk \
                     to decline every request that needs approval"
                        .to_owned(),
                );
            }
            error
        })?;
    // An unknown mode (newer daemon) cannot be written back: leave `plan`.
    Ok((previous != PermissionMode::Unknown).then_some(previous))
}

/// Restores the session's mode after a `plan` run (best effort: a failure is
/// reported, the run's own result stands; the session then stays read-only).
async fn leave_plan_mode(
    ctx: &mut Ctx,
    client: &Client,
    session: &Session,
    previous: PermissionMode,
) {
    let restored = match params(json!({
        "session_id": session.id,
        "permission_mode": previous,
        "reason": "craft -p --permission-mode plan finished",
    })) {
        Ok(p) => client.sessions().set_permission_mode(p).await.map(|_| ()),
        Err(_) => return,
    };
    if let Err(e) = restored {
        ctx.out.note(&format!(
            "warning: the session stays in plan mode; restore it with \
             session.set_permission_mode: {e}"
        ));
    }
}

/// The turns of a run on its session.
async fn run_session(
    ctx: &mut Ctx,
    client: &Client,
    run: &Run,
    first: Option<String>,
    session: &Session,
    resumed: bool,
) -> Result<(), CliError> {
    if run.output == OutputFormatArg::StreamJson {
        let cwd = match &session.workspace_id {
            Some(id) => client
                .workspaces()
                .get(params(json!({"workspace_id": id}))?)
                .await
                .ok()
                .map(|r| r.workspace.working_directory),
            None => None,
        };
        turn::emit(ctx, &init_line(session, resumed, run, cwd))?;
    }
    let spec = |text: String| TurnSpec {
        session_id: session.id.to_string(),
        text,
        max_turns: run.max_turns,
        stream: run.output == OutputFormatArg::StreamJson,
        include_partial: run.include_partial,
    };
    if let Some(text) = first {
        let report = turn::run(ctx, client, &run.policy, &spec(text)).await?;
        print_report(ctx, run, &report)?;
        return outcome_error(&report).map_or(Ok(()), Err);
    }
    // --input-format stream-json: one turn per line, in order, until EOF or
    // the first turn that does not succeed.
    let mut lines = BufReader::new(tokio::io::stdin()).lines();
    let mut turns = 0_u32;
    loop {
        let line = tokio::select! {
            biased;
            () = super::interrupted() => return Err(CliError::interrupted()),
            line = lines.next_line() => line
                .map_err(|e| CliError::generic(format!("cannot read standard input: {e}")))?,
        };
        let Some(line) = line else { break };
        let Some(text) = stream_message(&line)? else {
            continue;
        };
        turns += 1;
        let report = turn::run(ctx, client, &run.policy, &spec(text)).await?;
        print_report(ctx, run, &report)?;
        if let Some(error) = outcome_error(&report) {
            return Err(error);
        }
    }
    if turns == 0 {
        return Err(CliError::usage("no user message on standard input"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stream_json_input_accepts_claude_and_short_forms() {
        assert_eq!(stream_message("  ").unwrap(), None);
        assert_eq!(
            stream_message(r#"{"type":"user","message":{"role":"user","content":"hi"}}"#)
                .unwrap()
                .as_deref(),
            Some("hi")
        );
        assert_eq!(
            stream_message(
                r#"{"type":"user","message":{"content":[{"type":"text","text":"a"},{"type":"text","text":"b"}]}}"#
            )
            .unwrap()
            .as_deref(),
            Some("a\nb")
        );
        assert_eq!(
            stream_message(r#"{"type":"user","text":"short"}"#)
                .unwrap()
                .as_deref(),
            Some("short")
        );
        for bad in [
            "not json",
            r#"{"type":"assistant","text":"x"}"#,
            r#"{"type":"user","message":{"content":[{"type":"image"}]}}"#,
            r#"{"type":"user","message":{}}"#,
        ] {
            assert_eq!(
                stream_message(bad).unwrap_err().code,
                ExitCode::Usage,
                "{bad}"
            );
        }
    }

    #[test]
    fn flag_combinations_are_validated() {
        let ok = LaunchArgs {
            print: true,
            ..LaunchArgs::default()
        };
        assert_eq!(validate(&ok, false).unwrap().output, OutputFormatArg::Text);
        assert_eq!(validate(&ok, true).unwrap().output, OutputFormatArg::Json);
        let cases = [
            LaunchArgs {
                input_format: Some(InputFormatArg::StreamJson),
                ..ok.clone()
            },
            LaunchArgs {
                include_partial_messages: true,
                ..ok.clone()
            },
            LaunchArgs {
                max_turns: Some(0),
                ..ok.clone()
            },
            LaunchArgs {
                resume: Some(String::new()),
                ..ok.clone()
            },
        ];
        for case in cases {
            assert_eq!(validate(&case, false).unwrap_err().code, ExitCode::Usage);
        }
        // `plan` is enforced by the daemon (session.set_permission_mode).
        let plan = LaunchArgs {
            permission_mode: Some(PermissionModeArg::Plan),
            ..ok
        };
        assert!(validate(&plan, false).is_ok());
    }
}
