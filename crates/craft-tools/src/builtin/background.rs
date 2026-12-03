//! Background processes: `shell_bg_start`, `shell_bg_logs`, `shell_bg_stop`.
//!
//! Processes are owned by the executor's [`ProcessManager`] (bounded log ring
//! buffers, supervision, shutdown policy), not by the tool call: the call
//! returns an id immediately and the process outlives it. A call can only see
//! and stop processes of **its own session** (checked against the record), so
//! one session cannot read or kill another's processes by guessing ids.

use std::time::Duration;

use async_trait::async_trait;
use craft_domain::entities::{PermissionCategory, ReplayPolicy, SideEffectClass, ToolCategory};
use craft_domain::errors::ValidationError;
use craft_domain::ids::ProcessId;
use craft_execution::{ProcessManager, ProcessSpec, StartRequest};
use craft_permissions::Target;
use serde::Deserialize;
use serde_json::{Value, json};

use super::shell::{CommandInput, MAX_ARGV, MAX_COMMAND_CHARS, ShellPolicy, classify_risk};
use super::support::object_schema;
use crate::error::ToolError;
use crate::tool::{
    ExecutionMode, PermissionEnv, Tool, ToolExecContext, ToolMeta, ToolOutput, ToolPermission,
    parse_args,
};

fn manager(ctx: &ToolExecContext) -> Result<&ProcessManager, ToolError> {
    ctx.process_manager.as_deref().ok_or_else(|| {
        ToolError::failed(
            "tool.unavailable",
            "background processes are not configured for this workspace's executor",
        )
    })
}

fn parse_pid(raw: &str) -> Result<ProcessId, ToolError> {
    raw.parse::<ProcessId>()
        .map_err(|_| ToolError::invalid("process_id is not a valid process id"))
}

/// A process of the calling session; anything else looks like "not found".
fn own_process(
    mgr: &ProcessManager,
    id: ProcessId,
    ctx: &ToolExecContext,
) -> Result<craft_domain::entities::ProcessRecord, ToolError> {
    match mgr.inspect(id) {
        Ok(rec) if rec.session_id == ctx.session_id => Ok(rec),
        _ => Err(ToolError::failed(
            "process.not_found",
            "no such background process in this session",
        )),
    }
}

fn describe(rec: &craft_domain::entities::ProcessRecord) -> String {
    format!(
        "process {} is {:?}{}{}",
        rec.id,
        rec.status,
        rec.exit_code
            .map_or_else(String::new, |c| format!(", exit code {c}")),
        rec.signal
            .map_or_else(String::new, |s| format!(", signal {s}")),
    )
}

// ---- start -------------------------------------------------------------

/// Start a managed background process.
#[derive(Debug)]
pub struct ShellBgStart {
    meta: ToolMeta,
    policy: ShellPolicy,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartArgs {
    command: Option<String>,
    argv: Option<Vec<String>>,
    cwd: Option<String>,
}

impl ShellBgStart {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(policy: ShellPolicy) -> Result<Self, ValidationError> {
        let mut schema = object_schema(
            json!({
                "argv": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": MAX_ARGV},
                "command": {"type": "string", "minLength": 1, "maxLength": MAX_COMMAND_CHARS},
                "cwd": {"type": "string", "maxLength": 4096}
            }),
            &[],
        );
        if let Some(m) = schema.as_object_mut() {
            m.insert(
                "oneOf".to_owned(),
                json!([{"required": ["argv"]}, {"required": ["command"]}]),
            );
        }
        let meta = ToolMeta::new(
            "shell_bg_start",
            ToolCategory::Shell,
            "Start a long-running command (dev server, watcher) in the background and \
             return its process id immediately. Read output with `shell_bg_logs`, stop it \
             with `shell_bg_stop`. Prefer `argv`.",
            schema,
        )?
        .permissions([PermissionCategory::ShellExecution])
        .side_effect(SideEffectClass::SideEffecting)
        .replay(ReplayPolicy::NeverReexecute)
        .mode(ExecutionMode::LongRunning)
        .timeout(Duration::from_secs(30), Duration::from_secs(60));
        Ok(Self { meta, policy })
    }
}

#[async_trait]
impl Tool for ShellBgStart {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: StartArgs = parse_args(args)?;
        let input = CommandInput::from_args(a.command, a.argv, self.policy)?;
        // Must be a valid path; it also tells the runtime where the command
        // runs (scratch scope, ADR 0030).
        let cwd = env.command_cwd(a.cwd.as_deref())?;
        let line = input.policy_line();
        let risk = classify_risk(&line);
        let shown: String = line.chars().take(300).collect();
        Ok(
            ToolPermission::new(PermissionCategory::ShellExecution, Target::Command(line))
                .risk(risk)
                .describe(format!("Start background process: {shown}"))
                .in_dir(cwd),
        )
    }

    fn file_effect(
        &self,
        _args: &Value,
        _workspace_root: &std::path::Path,
    ) -> Option<craft_application::ports::FileEffect> {
        Some(crate::tool::shell_effect())
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: StartArgs = parse_args(&args)?;
        let input = CommandInput::from_args(a.command, a.argv, self.policy)?;
        let mgr = manager(ctx)?;
        let cwd = match &a.cwd {
            Some(c) => ctx.resolve_path(c)?,
            None => std::path::PathBuf::from(&ctx.workspace_root),
        };
        let spec = match input {
            CommandInput::Argv(v) => ProcessSpec::argv(v),
            CommandInput::Shell(s) => ProcessSpec::shell(s),
        }
        .cwd(cwd);
        let rec = mgr
            .start(StartRequest::new(ctx.runtime_id, ctx.session_id, spec))
            .await?;
        Ok(ToolOutput::text(format!(
            "started background process {} (pid {})",
            rec.id,
            rec.pid
                .map_or_else(|| "unknown".to_owned(), |p| p.to_string())
        ))
        .with_data(json!({"process_id": rec.id.to_string(), "pid": rec.pid})))
    }
}

// ---- logs --------------------------------------------------------------

/// Read a background process's recent output.
#[derive(Debug)]
pub struct ShellBgLogs {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LogsArgs {
    process_id: String,
    tail_bytes: Option<usize>,
    since_offset: Option<u64>,
}

impl ShellBgLogs {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "shell_bg_logs",
            ToolCategory::Shell,
            "Read output of a background process started with `shell_bg_start`: the last \
             `tail_bytes` (default 8192), or everything after `since_offset`. Also reports \
             whether the process is still running.",
            object_schema(
                json!({
                    "process_id": {"type": "string", "minLength": 1, "maxLength": 128},
                    "tail_bytes": {"type": "integer", "minimum": 1, "maximum": 65536},
                    "since_offset": {"type": "integer", "minimum": 0}
                }),
                &["process_id"],
            ),
        )?
        .permissions([PermissionCategory::ProcessManagement])
        .side_effect(SideEffectClass::Recordable)
        .replay(ReplayPolicy::ReplayRecordedResult);
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for ShellBgLogs {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        _env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: LogsArgs = parse_args(args)?;
        parse_pid(&a.process_id)?;
        Ok(ToolPermission::new(
            PermissionCategory::ProcessManagement,
            Target::None,
        ))
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: LogsArgs = parse_args(&args)?;
        let id = parse_pid(&a.process_id)?;
        let mgr = manager(ctx)?;
        let rec = own_process(mgr, id, ctx)?;
        let slice = match a.since_offset {
            Some(off) => mgr.logs_since(id, off, 64 * 1024)?,
            None => mgr.logs_tail(id, a.tail_bytes.unwrap_or(8192).min(64 * 1024))?,
        };
        let mut text = format!("{}\n", describe(&rec));
        if slice.missed_bytes > 0 {
            text.push_str(&format!(
                "[{} bytes of older output were evicted]\n",
                slice.missed_bytes
            ));
        }
        text.push_str(&slice.text());
        Ok(ToolOutput::text(text).with_data(json!({
            "next_offset": slice.next_offset,
            "live": rec.status.is_live(),
        })))
    }
}

// ---- stop --------------------------------------------------------------

/// Stop a background process.
#[derive(Debug)]
pub struct ShellBgStop {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StopArgs {
    process_id: String,
    grace_secs: Option<u64>,
}

impl ShellBgStop {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "shell_bg_stop",
            ToolCategory::Shell,
            "Stop a background process (SIGTERM to its process tree, then SIGKILL after \
             the grace period).",
            object_schema(
                json!({
                    "process_id": {"type": "string", "minLength": 1, "maxLength": 128},
                    "grace_secs": {"type": "integer", "minimum": 0, "maximum": 60}
                }),
                &["process_id"],
            ),
        )?
        .permissions([PermissionCategory::ProcessManagement])
        .side_effect(SideEffectClass::SideEffecting)
        .replay(ReplayPolicy::NeverReexecute)
        .timeout(Duration::from_secs(30), Duration::from_secs(90));
        Ok(Self { meta })
    }
}

#[async_trait]
impl Tool for ShellBgStop {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        _env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: StopArgs = parse_args(args)?;
        parse_pid(&a.process_id)?;
        Ok(ToolPermission::new(
            PermissionCategory::ProcessManagement,
            Target::None,
        ))
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: StopArgs = parse_args(&args)?;
        let id = parse_pid(&a.process_id)?;
        let mgr = manager(ctx)?;
        own_process(mgr, id, ctx)?;
        let rec = mgr.stop(id, a.grace_secs.map(Duration::from_secs)).await?;
        Ok(ToolOutput::text(describe(&rec)))
    }
}
