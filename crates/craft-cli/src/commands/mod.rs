//! Command implementations, one module per command group.
//!
//! Protocol commands follow one shape: build the typed params, call the typed
//! SDK method, print the result (`--json`: the protocol result unchanged;
//! human: a table or detail view derived from it), close the connection.

pub mod catalog;
pub mod completions;
pub mod config;
pub mod daemon;
pub mod diagnostics;
pub mod doctor;
pub mod execution;
pub mod headless;
pub mod init;
pub mod launch;
pub mod memory;
pub mod permission;
pub mod process;
pub mod project;
pub mod replay;
pub mod session;
pub mod stream;
pub mod tui;
pub mod turn;
pub mod version;

use serde::de::DeserializeOwned;
use serde_json::Value;

use crate::cli::{Command, LaunchArgs, PageArgs};
use crate::context::Ctx;
use crate::error::CliError;

/// Runs a bare `craft` invocation: `-p` runs a headless turn, otherwise the
/// launch flags select what the terminal UI opens. With a subcommand the
/// launch flags must be absent (clap already rejects most combinations).
pub async fn dispatch_launch(
    ctx: &mut Ctx,
    command: Option<Command>,
    launch: &LaunchArgs,
) -> Result<(), CliError> {
    match command {
        None if launch.print => headless::run(ctx, launch).await,
        None => tui::run_with(ctx, launch).await,
        Some(_) if launch.any() => Err(CliError::usage(
            "launch flags (-p, --continue, --resume, --model, ...) cannot be combined with a \
             command",
        )),
        Some(command) => dispatch(ctx, Some(command)).await,
    }
}

/// Runs `command` (none opens the terminal UI).
pub async fn dispatch(ctx: &mut Ctx, command: Option<Command>) -> Result<(), CliError> {
    match command {
        None => tui::run(ctx).await,
        Some(Command::Agents) => tui::run_agents(ctx).await,
        Some(Command::Version) => version::run(ctx).await,
        Some(Command::Init(args)) => init::run(ctx, &args),
        Some(Command::Doctor(args)) => doctor::run(ctx, &args).await,
        Some(Command::Diagnostics(args)) => diagnostics::run(ctx, args).await,
        Some(Command::Daemon { command }) => daemon::run(ctx, command).await,
        Some(Command::Project { command }) => project::run_project(ctx, command).await,
        Some(Command::Workspace { command }) => project::run_workspace(ctx, command).await,
        Some(Command::Session { command }) => session::run(ctx, command).await,
        Some(Command::Turn { command }) => turn::run(ctx, command).await,
        Some(Command::Agent { command }) => catalog::run_agent(ctx, command).await,
        Some(Command::Process { command }) => process::run(ctx, command).await,
        Some(Command::Permission { command }) => permission::run(ctx, command).await,
        Some(Command::Provider { command }) => catalog::run_provider(ctx, command).await,
        Some(Command::Model { command }) => catalog::run_model(ctx, command).await,
        Some(Command::Memory { command }) => memory::run(ctx, command).await,
        Some(Command::Config { command }) => config::run(ctx, command),
        Some(Command::Execution { command }) => execution::run(ctx, command).await,
        Some(Command::Replay { command }) => replay::run(ctx, command).await,
        Some(Command::Completions { shell }) => completions::run(ctx, shell),
    }
}

/// Removes `null` members so that optional parameters are simply absent.
pub(crate) fn strip_nulls(value: Value) -> Value {
    match value {
        Value::Object(map) => Value::Object(
            map.into_iter()
                .filter(|(_, v)| !v.is_null())
                .map(|(k, v)| (k, strip_nulls(v)))
                .collect(),
        ),
        Value::Array(items) => Value::Array(items.into_iter().map(strip_nulls).collect()),
        other => other,
    }
}

/// Builds typed protocol params from JSON. Identifier prefixes and enum
/// values are validated here, before anything is sent, so a mistyped id is a
/// usage error (exit 2) with the protocol's own explanation.
pub(crate) fn params<T: DeserializeOwned>(value: Value) -> Result<T, CliError> {
    serde_json::from_value(strip_nulls(value))
        .map_err(|e| CliError::usage(format!("invalid argument: {e}")))
}

/// Adds the pagination members to a params object.
pub(crate) fn with_page(mut value: Value, page: &PageArgs) -> Value {
    if let Value::Object(map) = &mut value {
        if let Some(limit) = page.limit {
            map.insert("limit".to_owned(), limit.into());
        }
        if let Some(cursor) = &page.cursor {
            map.insert("cursor".to_owned(), cursor.clone().into());
        }
    }
    value
}

/// Text appended to a human listing when more pages exist.
pub(crate) fn next_page_hint(result: &Value) -> String {
    match result.get("next_cursor").and_then(Value::as_str) {
        Some(cursor) => format!("more results: repeat with --cursor {cursor}\n"),
        None => String::new(),
    }
}

/// Resolves when the user presses Ctrl-C (or, on unix, the process receives
/// SIGTERM). If the signal handler cannot be installed it never resolves and
/// the default disposition applies.
pub(crate) async fn interrupted() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate()).ok();
        let term_recv = async {
            match term.as_mut() {
                Some(stream) => {
                    stream.recv().await;
                }
                None => std::future::pending::<()>().await,
            }
        };
        tokio::select! {
            result = tokio::signal::ctrl_c() => {
                if result.is_err() {
                    std::future::pending::<()>().await;
                }
            }
            () = term_recv => {}
        }
    }
    #[cfg(not(unix))]
    {
        if tokio::signal::ctrl_c().await.is_err() {
            std::future::pending::<()>().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use craft_protocol::methods::{SessionIdParams, SessionListParams};
    use serde_json::json;

    use super::*;
    use crate::error::ExitCode;

    #[test]
    fn params_validate_identifiers_before_sending() {
        let ok: SessionIdParams = params(json!({"session_id": "ses_1"})).unwrap();
        assert_eq!(ok.session_id.as_str(), "ses_1");
        let err = params::<SessionIdParams>(json!({"session_id": "prj_1"})).unwrap_err();
        assert_eq!(err.code, ExitCode::Usage);
        assert!(err.message.contains("ses_"), "{}", err.message);
    }

    #[test]
    fn null_members_are_dropped_and_pages_added() {
        let page = PageArgs {
            limit: Some(5),
            cursor: Some("c1".into()),
        };
        let value = with_page(json!({"filter": {"project_id": null}}), &page);
        let typed: SessionListParams = params(value).unwrap();
        assert_eq!(typed.page.limit, Some(5));
        assert_eq!(typed.page.cursor.as_deref(), Some("c1"));
        assert!(typed.filter.project_id.is_none());
        assert_eq!(
            next_page_hint(&json!({"next_cursor": "abc"})),
            "more results: repeat with --cursor abc\n"
        );
        assert!(next_page_hint(&json!({})).is_empty());
    }
}
