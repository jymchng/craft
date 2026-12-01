//! `craft replay create|inspect|compare|start|cancel`.
//!
//! The CLI only forwards the request: which modes may call providers or run
//! tools, and the confirmation of side effects, are enforced by the daemon.

use craft_protocol::methods::ReplayCreateParams;
use serde::Serialize;
use serde_json::json;

use super::params;
use crate::cli::{ReplayCommand, ReplayCreateArgs};
use crate::connect;
use crate::context::Ctx;
use crate::error::CliError;
use crate::output::table::{Col, all_details, col, details, time_col};

const REPLAY_DETAILS: [Col; 15] = [
    col("id", "id"),
    col("session", "session_id"),
    col("mode", "mode"),
    col("status", "status"),
    col("label", "label"),
    col("source execution", "source.execution_id"),
    col("source checkpoint", "source.checkpoint_id"),
    col("replay execution", "replay_execution_id"),
    col("provider calls possible", "provider_calls_possible"),
    col("side effects possible", "side_effects_possible"),
    col("missing dependencies", "missing_dependencies"),
    col("divergences", "divergence_count"),
    col("error", "error.message"),
    time_col("created", "created_at"),
    time_col("completed", "completed_at"),
];

fn emit_manifest<T: Serialize>(ctx: &mut Ctx, command: &str, result: &T) -> Result<(), CliError> {
    ctx.out.emit(command, result, |value, out| {
        details(&value["replay"], &REPLAY_DETAILS, out.now(), out.color())
    })
}

fn create_params(args: &ReplayCreateArgs) -> Result<ReplayCreateParams, CliError> {
    let request: ReplayCreateParams = params(json!({
        "session_id": args.session_id,
        "mode": args.mode.wire(),
        "source": {
            "execution_id": args.execution,
            "checkpoint_id": args.checkpoint,
            "event_sequence": args.event_sequence,
        },
        "config": {
            "provider": args.provider,
            "model": args.model,
            "allow_side_effects": args.allow_side_effects,
            "compare_with_execution_id": args.compare_with,
        },
        "label": args.label,
    }))?;
    // The protocol's own validation, applied before the round trip so the
    // user gets the explanation without a daemon.
    request
        .validate()
        .map_err(|e| CliError::usage(e.message).with_hint("see: craft replay create --help"))?;
    Ok(request)
}

/// Runs a `craft replay` command.
pub async fn run(ctx: &mut Ctx, command: ReplayCommand) -> Result<(), CliError> {
    let create = match &command {
        ReplayCommand::Create(args) => Some(create_params(args)?),
        _ => None,
    };
    let client = connect::connect(ctx).await?;
    let result = async {
        match command {
            ReplayCommand::Create(_) => {
                let request = create
                    .ok_or_else(|| CliError::generic("internal error: replay params missing"))?;
                let result = client.replays().create(request).await?;
                emit_manifest(ctx, "replay.create", &result)
            }
            ReplayCommand::Inspect { replay_id } => {
                let request = params(json!({"replay_id": replay_id}))?;
                let result = client.replays().get(request).await?;
                emit_manifest(ctx, "replay.inspect", &result)
            }
            ReplayCommand::Compare {
                original_execution_id,
                replay_id,
                max_divergences,
            } => {
                let request = params(json!({
                    "replay_id": replay_id,
                    "baseline_execution_id": original_execution_id,
                    "max_divergences": max_divergences,
                }))?;
                let result = client.replays().compare(request).await?;
                ctx.out.emit("replay.compare", &result, |value, out| {
                    all_details(&value["comparison"], out.color())
                })
            }
            ReplayCommand::Start {
                replay_id,
                confirm_side_effects,
            } => {
                let request = params(json!({
                    "replay_id": replay_id,
                    "confirm_side_effects": confirm_side_effects,
                }))?;
                let result = client.replays().start(request).await?;
                emit_manifest(ctx, "replay.start", &result)
            }
            ReplayCommand::Cancel { replay_id, reason } => {
                let request = params(json!({"replay_id": replay_id, "reason": reason}))?;
                let result = client.replays().cancel(request).await?;
                emit_manifest(ctx, "replay.cancel", &result)
            }
        }
    }
    .await;
    client.close().await;
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::ReplayModeArg;
    use crate::error::ExitCode;

    fn args(mode: ReplayModeArg) -> ReplayCreateArgs {
        ReplayCreateArgs {
            session_id: "ses_1".into(),
            mode,
            execution: Some("exn_1".into()),
            checkpoint: None,
            event_sequence: None,
            label: None,
            provider: None,
            model: None,
            allow_side_effects: false,
            compare_with: None,
        }
    }

    #[test]
    fn inspection_replay_is_valid() {
        let request = create_params(&args(ReplayModeArg::Inspection)).unwrap();
        assert_eq!(request.session_id.as_str(), "ses_1");
    }

    #[test]
    fn invalid_combinations_are_usage_errors_before_any_request() {
        let mut bad = args(ReplayModeArg::Inspection);
        bad.allow_side_effects = true;
        assert_eq!(create_params(&bad).unwrap_err().code, ExitCode::Usage);

        let mut no_source = args(ReplayModeArg::Inspection);
        no_source.execution = None;
        assert_eq!(create_params(&no_source).unwrap_err().code, ExitCode::Usage);

        let comparative = args(ReplayModeArg::Comparative);
        assert_eq!(
            create_params(&comparative).unwrap_err().code,
            ExitCode::Usage
        );
    }
}
