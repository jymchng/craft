//! Background-work tools (WP5): `monitor`, `process_output`, `process_stop`.
//!
//! They go through the control plane's [`BackgroundHost`], which owns the
//! durable task records, the per-process output log and the wake-up notices,
//! so they keep working after the process ended and after a daemon restart.
//! A call only sees processes of **its own session**.
//!
//! `monitor` needs exactly the permission a foreground shell command needs
//! (`ShellExecution` on the canonical command line): watching a command is
//! running it.

use std::time::Duration;

use async_trait::async_trait;
use craft_domain::entities::{PermissionCategory, ReplayPolicy, SideEffectClass, ToolCategory};
use craft_domain::errors::ValidationError;
use craft_domain::ids::ProcessId;
use craft_execution::{ProcessSpec, StreamKind};
use craft_permissions::Target;
use serde::Deserialize;
use serde_json::{Value, json};

use super::shell::{CommandInput, MAX_ARGV, MAX_COMMAND_CHARS, ShellPolicy, classify_risk};
use super::support::object_schema;
use crate::background::{BackgroundHost, ReadOutput, StartMonitor};
use crate::error::ToolError;
use crate::tool::{
    PermissionEnv, Tool, ToolExecContext, ToolMeta, ToolOutput, ToolPermission, parse_args,
};

/// Longest description accepted.
pub const MAX_DESCRIPTION_CHARS: usize = 200;
/// Longest line filter accepted.
pub const MAX_FILTER_CHARS: usize = 512;
/// Most output bytes one `process_output` call returns.
pub const MAX_OUTPUT_READ_BYTES: usize = 64 * 1024;

pub(crate) fn host(ctx: &ToolExecContext) -> Result<&dyn BackgroundHost, ToolError> {
    ctx.background.as_deref().ok_or_else(|| {
        ToolError::failed(
            "tool.unavailable",
            "background work is not configured for this daemon",
        )
    })
}

fn parse_pid(raw: &str) -> Result<ProcessId, ToolError> {
    raw.parse::<ProcessId>()
        .map_err(|_| ToolError::invalid("process_id is not a valid process id"))
}

pub(crate) fn description(raw: Option<String>, fallback: &str) -> Result<String, ToolError> {
    let d = raw.unwrap_or_else(|| fallback.chars().take(80).collect());
    if d.chars().count() > MAX_DESCRIPTION_CHARS || d.contains('\0') {
        return Err(ToolError::invalid(
            "description is too long or contains a NUL byte",
        ));
    }
    Ok(d.trim().to_owned())
}

// ---- monitor -------------------------------------------------------------

/// Watch a command: its stdout is delivered to the session in batches.
#[derive(Debug)]
pub struct MonitorTool {
    meta: ToolMeta,
    policy: ShellPolicy,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct MonitorArgs {
    command: Option<String>,
    argv: Option<Vec<String>>,
    cwd: Option<String>,
    description: Option<String>,
    timeout_ms: Option<u64>,
    filter: Option<String>,
    wake: Option<bool>,
}

impl MonitorTool {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new(policy: ShellPolicy) -> Result<Self, ValidationError> {
        let mut schema = object_schema(
            json!({
                "argv": {"type": "array", "items": {"type": "string"}, "minItems": 1, "maxItems": MAX_ARGV,
                         "description": "Program and arguments; run directly, without a shell. Preferred."},
                "command": {"type": "string", "minLength": 1, "maxLength": MAX_COMMAND_CHARS,
                            "description": "A shell command line."},
                "cwd": {"type": "string", "maxLength": 4096},
                "description": {"type": "string", "maxLength": MAX_DESCRIPTION_CHARS,
                                "description": "Short label shown with every event."},
                "timeout_ms": {"type": "integer", "minimum": 1000,
                               "description": "Deadline; the command is stopped when it passes."},
                "filter": {"type": "string", "minLength": 1, "maxLength": MAX_FILTER_CHARS,
                           "description": "Regular expression; only matching stdout lines are delivered."},
                "wake": {"type": "boolean",
                         "description": "Start a new turn for each delivered batch (default true)."}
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
            "monitor",
            ToolCategory::Shell,
            "Run a command in the background and watch its output. Each burst of stdout lines \
             arrives later as one background notice (at most about 200 lines; stderr is not \
             delivered). The watch ends when the command exits, at the deadline (`timeout_ms`), \
             or when stopped with `process_stop`. Returns the process id at once; end your turn \
             and wait for the notices.",
            schema,
        )?
        .permissions([PermissionCategory::ShellExecution])
        .side_effect(SideEffectClass::SideEffecting)
        .replay(ReplayPolicy::NeverReexecute)
        .timeout(Duration::from_secs(30), Duration::from_secs(60));
        Ok(Self { meta, policy })
    }
}

#[async_trait]
impl Tool for MonitorTool {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: MonitorArgs = parse_args(args)?;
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
                .describe(format!("Monitor command: {shown}"))
                .in_dir(cwd),
        )
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: MonitorArgs = parse_args(&args)?;
        let input = CommandInput::from_args(a.command, a.argv, self.policy)?;
        if let Some(f) = &a.filter
            && (f.chars().count() > MAX_FILTER_CHARS || f.contains('\0'))
        {
            return Err(ToolError::invalid(
                "filter is too long or contains a NUL byte",
            ));
        }
        let host = host(ctx)?;
        let cwd = match &a.cwd {
            Some(c) => ctx.resolve_path(c)?,
            None => std::path::PathBuf::from(&ctx.workspace_root),
        };
        let line = input.policy_line();
        let description = description(a.description, &line)?;
        let spec = match input {
            CommandInput::Argv(v) => ProcessSpec::argv(v),
            CommandInput::Shell(s) => ProcessSpec::shell(s),
        }
        .cwd(cwd);
        let task = host
            .start_monitor(StartMonitor {
                session_id: ctx.session_id,
                runtime_id: ctx.runtime_id,
                tool_execution_id: ctx.tool_execution_id,
                spec,
                command: line,
                description,
                timeout_ms: a.timeout_ms,
                filter: a.filter,
                wake: a.wake.unwrap_or(true),
            })
            .await?;
        let timeout = task.timeout_ms.unwrap_or_default();
        Ok(ToolOutput::text(format!(
            "Monitor started · process {} · timeout {}s. Output batches will arrive as \
             background notices; stop it with process_stop.",
            task.process_id,
            timeout / 1000
        ))
        .with_data(json!({
            "process_id": task.process_id.to_string(),
            "timeout_ms": timeout,
            "wake": task.wake,
        })))
    }
}

// ---- process_output --------------------------------------------------------

/// Read a process's output from its durable log.
#[derive(Debug)]
pub struct ProcessOutputTool {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OutputArgs {
    process_id: String,
    offset: Option<u64>,
    tail_bytes: Option<usize>,
    max_bytes: Option<usize>,
    stream: Option<String>,
}

impl ProcessOutputTool {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "process_output",
            ToolCategory::Shell,
            "Read output of a background process or monitor of this session: the last \
             `tail_bytes` (default 8192), or a page starting at byte `offset` (use the \
             returned next_offset to continue). Works after the process ended.",
            object_schema(
                json!({
                    "process_id": {"type": "string", "minLength": 1, "maxLength": 128},
                    "offset": {"type": "integer", "minimum": 0},
                    "tail_bytes": {"type": "integer", "minimum": 1, "maximum": MAX_OUTPUT_READ_BYTES},
                    "max_bytes": {"type": "integer", "minimum": 1, "maximum": MAX_OUTPUT_READ_BYTES},
                    "stream": {"type": "string", "enum": ["stdout", "stderr"]}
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
impl Tool for ProcessOutputTool {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        _env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: OutputArgs = parse_args(args)?;
        parse_pid(&a.process_id)?;
        Ok(ToolPermission::new(
            PermissionCategory::ProcessManagement,
            Target::None,
        ))
    }

    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError> {
        let a: OutputArgs = parse_args(&args)?;
        let id = parse_pid(&a.process_id)?;
        let stream = match a.stream.as_deref() {
            None => None,
            Some("stdout") => Some(StreamKind::Stdout),
            Some("stderr") => Some(StreamKind::Stderr),
            Some(_) => return Err(ToolError::invalid("stream must be stdout or stderr")),
        };
        let view = host(ctx)?
            .read_output(ReadOutput {
                session_id: ctx.session_id,
                process_id: id,
                offset: a.offset,
                tail_bytes: a.tail_bytes.unwrap_or(8192).min(MAX_OUTPUT_READ_BYTES),
                max_bytes: a
                    .max_bytes
                    .unwrap_or(MAX_OUTPUT_READ_BYTES)
                    .min(MAX_OUTPUT_READ_BYTES),
                stream,
            })
            .await?;
        let mut text = format!("{}\n", view.status_line);
        if view.missed_bytes > 0 {
            text.push_str(&format!(
                "[{} bytes of older output were discarded by log retention]\n",
                view.missed_bytes
            ));
        }
        text.push_str(&view.text);
        if view.next_offset < view.end_offset {
            text.push_str(&format!(
                "\n[more output: continue with offset {}]",
                view.next_offset
            ));
        }
        Ok(ToolOutput::text(text).with_data(json!({
            "next_offset": view.next_offset,
            "end_offset": view.end_offset,
            "live": view.live,
        })))
    }
}

// ---- process_stop --------------------------------------------------------------

/// Stop a background process or monitor.
#[derive(Debug)]
pub struct ProcessStopTool {
    meta: ToolMeta,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct StopArgs {
    process_id: String,
}

impl ProcessStopTool {
    /// Build the tool.
    ///
    /// # Errors
    ///
    /// Never for the built-in id.
    pub fn new() -> Result<Self, ValidationError> {
        let meta = ToolMeta::new(
            "process_stop",
            ToolCategory::Shell,
            "Stop a background process or monitor of this session (SIGTERM to its process \
             tree, then SIGKILL after a grace period). Stopping something already finished \
             reports its final state.",
            object_schema(
                json!({"process_id": {"type": "string", "minLength": 1, "maxLength": 128}}),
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
impl Tool for ProcessStopTool {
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
        let line = host(ctx)?.stop(&ctx.session_id, &id).await?;
        Ok(ToolOutput::text(line))
    }
}
