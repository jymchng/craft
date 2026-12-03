//! `shell_run`: run a bounded command.
//!
//! * **argv by default.** `argv` is passed to the OS verbatim and never goes
//!   through a shell, so model text cannot become shell syntax. A shell
//!   string (`command`) is an explicit opt-in that deployments can disable
//!   ([`ShellPolicy::allow_shell_strings`]); it is evaluated by the policy
//!   engine with the hazard-aware tokenizer, so compound or obfuscated
//!   command lines (`ls; rm -rf /`, `$(...)`, `sh -c`) are never matched
//!   through and default to `Ask`.
//! * The executor enforces the working directory, environment filtering,
//!   timeout, output cap and process-tree kill.
//! * The tool never echoes the environment; output is redacted by the runtime.
//! * **Background work (WP5).** With `run_in_background: true` the command is
//!   started as a managed process and handed to the control plane's
//!   [`BackgroundHost`](crate::background::BackgroundHost): the call returns
//!   the process id at once, the process outlives the turn, and the session is
//!   notified (woken) when it ends. The permission is exactly the foreground
//!   one. When a background host and a process manager are configured, a
//!   *foreground* command also runs as a managed process so that a client can
//!   move it to the background while it runs (`tool.background`, Ctrl+B); the
//!   call then returns "moved to background, process id X".

use async_trait::async_trait;
use craft_application::ports::ToolOutcomeStatus;
use craft_domain::entities::{
    PermissionCategory, ReplayPolicy, RiskLevel, SideEffectClass, ToolCategory,
};
use craft_domain::errors::ValidationError;
use std::sync::Arc;

use craft_domain::ids::ProcessId;
use craft_execution::{
    Actor, CommandSpec, ExecutionError, ProcessManager, ProcessSpec, StartRequest, StreamKind,
    Termination,
};
use craft_permissions::Target;
use craft_permissions::matcher::{Hazard, canonical_command, parse_command};
use serde::Deserialize;
use serde_json::{Value, json};

use super::background_work::{description, host};
use super::support::object_schema;
use crate::background::{AdoptShell, PromotionRegistry};
use crate::error::ToolError;
use crate::tool::{
    ExecutionMode, PermissionEnv, Tool, ToolExecContext, ToolMeta, ToolOutput, ToolPermission,
    parse_args,
};

/// Longest command line accepted.
pub const MAX_COMMAND_CHARS: usize = 16 * 1024;
/// Most argv entries accepted.
pub const MAX_ARGV: usize = 512;

/// Deployment policy of the shell tools.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ShellPolicy {
    /// Accept `command` (a shell string). When false only `argv` works.
    pub allow_shell_strings: bool,
}

impl Default for ShellPolicy {
    fn default() -> Self {
        Self {
            allow_shell_strings: true,
        }
    }
}

/// How a command is given.
#[derive(Debug, Clone)]
pub(crate) enum CommandInput {
    /// Program and arguments, no shell.
    Argv(Vec<String>),
    /// A shell string.
    Shell(String),
}

impl CommandInput {
    /// Validate the mutually exclusive `command` / `argv` arguments.
    pub(crate) fn from_args(
        command: Option<String>,
        argv: Option<Vec<String>>,
        policy: ShellPolicy,
    ) -> Result<Self, ToolError> {
        match (command, argv) {
            (Some(_), Some(_)) => Err(ToolError::invalid(
                "give either `command` or `argv`, not both",
            )),
            (None, None) => Err(ToolError::invalid("give `command` or `argv`")),
            (Some(c), None) => {
                if !policy.allow_shell_strings {
                    return Err(ToolError::invalid(
                        "shell strings are disabled by policy; pass `argv` instead",
                    ));
                }
                if c.trim().is_empty() || c.contains('\0') || c.chars().count() > MAX_COMMAND_CHARS
                {
                    return Err(ToolError::invalid(
                        "command is empty, too long or contains a NUL byte",
                    ));
                }
                Ok(Self::Shell(c))
            }
            (None, Some(v)) => {
                if v.is_empty()
                    || v.len() > MAX_ARGV
                    || v[0].trim().is_empty()
                    || v.iter().any(|a| a.contains('\0'))
                    || v.iter().map(String::len).sum::<usize>() > MAX_COMMAND_CHARS
                {
                    return Err(ToolError::invalid(
                        "argv is empty, too large or contains a NUL byte",
                    ));
                }
                Ok(Self::Argv(v))
            }
        }
    }

    /// The text the policy engine evaluates: the shell string itself, or the
    /// canonical (round-tripping) quoting of argv.
    pub(crate) fn policy_line(&self) -> String {
        match self {
            Self::Argv(v) => canonical_command(v),
            Self::Shell(s) => s.clone(),
        }
    }
}

const PRIVILEGED: &[&str] = &["sudo", "doas", "su", "pkexec"];
const DESTRUCTIVE: &[&str] = &[
    "mkfs", "dd", "shred", "shutdown", "reboot", "halt", "poweroff",
];

/// Risk of a command line beyond the category baseline (`High`). Heuristic and
/// conservative: it only ever *raises* risk, and the policy engine's own
/// decision (hazards => `Ask`) does not depend on it.
pub(crate) fn classify_risk(line: &str) -> RiskLevel {
    let parsed = parse_command(line);
    let mut risk = RiskLevel::High;
    let serious = parsed.hazards.iter().any(|h| {
        matches!(
            h,
            Hazard::DynamicEval | Hazard::NestedShell | Hazard::CommandSubstitution
        )
    });
    if serious {
        risk = RiskLevel::Critical;
    }
    for seg in &parsed.segments {
        let prog = seg.argv[0].rsplit('/').next().unwrap_or("");
        if PRIVILEGED.contains(&prog) || DESTRUCTIVE.contains(&prog) {
            risk = RiskLevel::Critical;
        }
        if prog == "rm" {
            let recursive = seg
                .argv
                .iter()
                .skip(1)
                .any(|a| a.starts_with('-') && (a.contains('r') || a.contains('R')));
            let broad = seg
                .argv
                .iter()
                .skip(1)
                .any(|a| a == "/" || a == "~" || a == "/*" || a.starts_with("/*") || a == "..");
            if recursive && broad {
                risk = RiskLevel::Critical;
            }
        }
    }
    risk
}

/// Run a command to completion.
#[derive(Debug)]
pub struct ShellRun {
    meta: ToolMeta,
    policy: ShellPolicy,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RunArgs {
    command: Option<String>,
    argv: Option<Vec<String>>,
    cwd: Option<String>,
    timeout_secs: Option<u64>,
    run_in_background: Option<bool>,
    description: Option<String>,
}

impl ShellRun {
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
                            "description": "A shell command line. Subject to stricter approval."},
                "cwd": {"type": "string", "maxLength": 4096, "description": "Working directory inside the workspace."},
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 900},
                "run_in_background": {"type": "boolean",
                    "description": "Start the command and return its process id at once. It keeps running after this turn; you are notified (a new turn starts) when it finishes. Read output with process_output, stop it with process_stop."},
                "description": {"type": "string", "maxLength": 200,
                    "description": "Short label used in background notices."}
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
            "shell_run",
            ToolCategory::Shell,
            "Run a command in the workspace and wait for it to finish. Prefer `argv` \
             (no shell). Output is captured and bounded; the exit code is reported. \
             Commands that exceed the timeout are killed. Use `run_in_background` for \
             long-running commands you do not need to wait for.",
            schema,
        )?
        .permissions([PermissionCategory::ShellExecution])
        // A command can do anything: classify conservatively and keep the
        // recorded result for replay.
        .side_effect(SideEffectClass::Unknown)
        .replay(ReplayPolicy::ReplayRecordedResult)
        .mode(ExecutionMode::LongRunning)
        .timeout(
            std::time::Duration::from_secs(120),
            std::time::Duration::from_secs(900),
        );
        Ok(Self { meta, policy })
    }
}

fn render(out: &craft_execution::CommandOutput) -> String {
    let mut text = String::new();
    match out.termination {
        Termination::Exited => {
            text.push_str(&format!(
                "exit code: {}\n",
                out.exit_code
                    .map_or_else(|| "none (killed by a signal)".to_owned(), |c| c.to_string())
            ));
        }
        Termination::TimedOut => text.push_str("the command timed out and was killed\n"),
        Termination::Cancelled => text.push_str("the command was cancelled and killed\n"),
    }
    if !out.stdout.is_empty() {
        text.push_str("--- stdout ---\n");
        text.push_str(&out.stdout);
        if !out.stdout.ends_with('\n') {
            text.push('\n');
        }
        if out.stdout_truncated {
            text.push_str(&format!(
                "[stdout truncated: {} bytes total]\n",
                out.stdout_total_bytes
            ));
        }
    }
    if !out.stderr.is_empty() {
        text.push_str("--- stderr ---\n");
        text.push_str(&out.stderr);
        if !out.stderr.ends_with('\n') {
            text.push('\n');
        }
        if out.stderr_truncated {
            text.push_str(&format!(
                "[stderr truncated: {} bytes total]\n",
                out.stderr_total_bytes
            ));
        }
    }
    text
}

#[async_trait]
impl Tool for ShellRun {
    fn meta(&self) -> &ToolMeta {
        &self.meta
    }

    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError> {
        let a: RunArgs = parse_args(args)?;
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
                .describe(format!("Run command: {shown}"))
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
        let a: RunArgs = parse_args(&args)?;
        let input = CommandInput::from_args(a.command, a.argv, self.policy)?;
        let cwd = match &a.cwd {
            Some(c) => ctx.resolve_path(c)?,
            None => std::path::PathBuf::from(&ctx.workspace_root),
        };
        let timeout = self.meta.timeout.resolve(a.timeout_secs);
        let line = input.policy_line();
        let label = description(a.description, &line)?;
        if a.run_in_background.unwrap_or(false) {
            return run_in_background(input, cwd, line, label, ctx).await;
        }
        if let (Some(_), Some(mgr), Some(promotions)) =
            (&ctx.background, &ctx.process_manager, &ctx.promotions)
        {
            let managed = ManagedRun {
                mgr: Arc::clone(mgr),
                promotions: Arc::clone(promotions),
                line,
                label,
                timeout,
            };
            match managed.run(input.clone(), cwd.clone(), ctx).await {
                // The manager is at its live-process limit: run directly
                // (such a call cannot be moved to the background).
                Err(ToolError::Execution(ExecutionError::LimitExceeded { .. })) => {}
                other => return other,
            }
        }
        let spec = match input {
            CommandInput::Argv(v) => CommandSpec::argv(v),
            CommandInput::Shell(s) => CommandSpec::shell(s),
        }
        .cwd(cwd)
        .timeout(timeout)
        .max_output_bytes(ctx.limits.max_command_output_bytes);
        let out = ctx
            .commands()?
            .execute_command(spec, &ctx.exec_ctx("shell_run"))
            .await?;
        let mut result = ToolOutput::text(render(&out))
            .with_exit_status(out.exit_code)
            .truncated(out.truncated())
            .with_data(json!({
                "exit_code": out.exit_code,
                "duration_ms": u64::try_from(out.duration.as_millis()).unwrap_or(u64::MAX),
            }));
        match out.termination {
            Termination::TimedOut => result = result.with_status(ToolOutcomeStatus::TimedOut),
            Termination::Cancelled => result = result.with_status(ToolOutcomeStatus::Cancelled),
            Termination::Exited => {
                result.is_error = out.exit_code != Some(0);
            }
        }
        if result.status.is_some() {
            result.is_error = true;
        }
        Ok(result)
    }
}

fn process_spec(input: CommandInput, cwd: std::path::PathBuf) -> ProcessSpec {
    match input {
        CommandInput::Argv(v) => ProcessSpec::argv(v),
        CommandInput::Shell(s) => ProcessSpec::shell(s),
    }
    .cwd(cwd)
}

/// `run_in_background: true`: start a managed process, hand it to the
/// background host and return at once.
async fn run_in_background(
    input: CommandInput,
    cwd: std::path::PathBuf,
    line: String,
    label: String,
    ctx: &ToolExecContext,
) -> Result<ToolOutput, ToolError> {
    let host = host(ctx)?;
    let mgr = ctx.process_manager.as_deref().ok_or_else(|| {
        ToolError::failed(
            "tool.unavailable",
            "background processes are not configured for this workspace's executor",
        )
    })?;
    host.admit(&ctx.session_id).await?;
    let mut request = StartRequest::new(ctx.runtime_id, ctx.session_id, process_spec(input, cwd));
    request.actor =
        Actor::labelled("shell_run.background").in_session(ctx.session_id, ctx.runtime_id);
    let rec = mgr.start(request).await?;
    let task = match host
        .adopt_shell(AdoptShell {
            session_id: ctx.session_id,
            runtime_id: ctx.runtime_id,
            tool_execution_id: ctx.tool_execution_id,
            process_id: rec.id,
            description: label,
            command: line,
            promoted: false,
        })
        .await
    {
        Ok(task) => task,
        Err(e) => {
            // Never leave an untracked process behind.
            let _ = mgr.stop(rec.id, None).await;
            return Err(e);
        }
    };
    Ok(ToolOutput::text(format!(
        "Command running in the background with process id {}. You will be notified \
         when it finishes; read its output with process_output and stop it with \
         process_stop.",
        task.process_id
    ))
    .with_data(json!({"process_id": task.process_id.to_string(), "background": true})))
}

/// A foreground command run as a managed process so that it can be moved to
/// the background while it runs.
struct ManagedRun {
    mgr: Arc<ProcessManager>,
    promotions: Arc<PromotionRegistry>,
    line: String,
    label: String,
    timeout: std::time::Duration,
}

/// How a managed foreground run ended.
enum Ended {
    Finished,
    TimedOut,
    Cancelled,
    Backgrounded(ProcessId),
}

impl ManagedRun {
    async fn run(
        self,
        input: CommandInput,
        cwd: std::path::PathBuf,
        ctx: &ToolExecContext,
    ) -> Result<ToolOutput, ToolError> {
        let mut request =
            StartRequest::new(ctx.runtime_id, ctx.session_id, process_spec(input, cwd));
        request.actor = Actor::labelled("shell_run").in_session(ctx.session_id, ctx.runtime_id);
        // Register before starting so a promotion request that races the
        // start is queued, not refused.
        let mut slot = self
            .promotions
            .register(ctx.tool_execution_id, ctx.session_id);
        let started = std::time::Instant::now();
        let rec = self.mgr.start(request).await?;
        let id = rec.id;
        let mut live = self.mgr.subscribe(id).ok();
        let deadline = tokio::time::sleep(self.timeout);
        tokio::pin!(deadline);
        let wait = self.mgr.wait(id);
        tokio::pin!(wait);
        let ended = loop {
            tokio::select! {
                biased;
                done = &mut wait => {
                    done?;
                    break Ended::Finished;
                }
                () = ctx.cancel.cancelled() => break Ended::Cancelled,
                () = &mut deadline => break Ended::TimedOut,
                ask = slot.next() => {
                    let Some(ask) = ask else { continue };
                    match self.background(id, ctx).await {
                        Ok(()) => {
                            ask.answer(Ok(id));
                            break Ended::Backgrounded(id);
                        }
                        Err(e) => ask.answer(Err(e.to_string())),
                    }
                }
                chunk = recv_live(&mut live) => {
                    if let Some(chunk) = chunk {
                        ctx.output.emit(chunk.stream, chunk.text);
                    }
                }
            }
        };
        drop(slot);
        let termination = match ended {
            Ended::Backgrounded(pid) => {
                return Ok(ToolOutput::text(format!(
                    "The command was moved to the background by the user; it keeps running \
                     as process {pid}. You will be notified when it finishes; read its output \
                     with process_output and stop it with process_stop."
                ))
                .with_data(json!({"process_id": pid.to_string(), "background": true})));
            }
            Ended::Finished => Termination::Exited,
            Ended::TimedOut => Termination::TimedOut,
            Ended::Cancelled => Termination::Cancelled,
        };
        let record = if termination == Termination::Exited {
            self.mgr.inspect(id)?
        } else {
            self.mgr.stop(id, None).await?
        };
        let out = self.collect(id, &record, termination, started.elapsed(), ctx)?;
        // The finished entry is only needed for this read.
        let _ = self.mgr.forget(id);
        Ok(out)
    }

    /// Hand the running process to the background host.
    async fn background(&self, id: ProcessId, ctx: &ToolExecContext) -> Result<(), ToolError> {
        let host = host(ctx)?;
        host.admit(&ctx.session_id).await?;
        host.adopt_shell(AdoptShell {
            session_id: ctx.session_id,
            runtime_id: ctx.runtime_id,
            tool_execution_id: ctx.tool_execution_id,
            process_id: id,
            description: self.label.clone(),
            command: self.line.clone(),
            promoted: true,
        })
        .await
        .map(|_| ())
    }

    fn collect(
        &self,
        id: ProcessId,
        record: &craft_domain::entities::ProcessRecord,
        termination: Termination,
        duration: std::time::Duration,
        ctx: &ToolExecContext,
    ) -> Result<ToolOutput, ToolError> {
        let cap = ctx.limits.max_command_output_bytes;
        let slice = self.mgr.logs_since(id, 0, cap.saturating_mul(2).max(1))?;
        let total = self.mgr.logs_since(id, slice.next_offset, 1)?;
        let mut stdout = String::new();
        let mut stderr = String::new();
        for chunk in &slice.chunks {
            match chunk.stream {
                StreamKind::Stderr => stderr.push_str(&chunk.text),
                _ => stdout.push_str(&chunk.text),
            }
        }
        let more = !total.chunks.is_empty();
        let (stdout, stdout_cut) = bound(stdout, cap);
        let (stderr, stderr_cut) = bound(stderr, cap);
        let truncated = slice.missed_bytes > 0 || more || stdout_cut || stderr_cut;
        let exit_code = match termination {
            Termination::Exited if record.signal.is_none() => record.exit_code,
            _ => None,
        };
        let out = craft_execution::CommandOutput {
            exit_code,
            signal: record.signal,
            stdout_total_bytes: stdout.len() as u64,
            stderr_total_bytes: stderr.len() as u64,
            stdout,
            stderr,
            stdout_truncated: stdout_cut,
            stderr_truncated: stderr_cut,
            termination,
            duration,
        };
        let mut result = ToolOutput::text(render(&out))
            .with_exit_status(exit_code)
            .truncated(truncated)
            .with_data(json!({
                "exit_code": exit_code,
                "duration_ms": u64::try_from(duration.as_millis()).unwrap_or(u64::MAX),
                "process_id": id.to_string(),
            }));
        match termination {
            Termination::TimedOut => result = result.with_status(ToolOutcomeStatus::TimedOut),
            Termination::Cancelled => result = result.with_status(ToolOutcomeStatus::Cancelled),
            Termination::Exited => result.is_error = exit_code != Some(0),
        }
        if result.status.is_some() {
            result.is_error = true;
        }
        Ok(result)
    }
}

/// Cut `text` to at most `cap` bytes at a character boundary.
fn bound(mut text: String, cap: usize) -> (String, bool) {
    if text.len() <= cap {
        return (text, false);
    }
    let mut cut = cap;
    while cut > 0 && !text.is_char_boundary(cut) {
        cut -= 1;
    }
    text.truncate(cut);
    (text, true)
}

/// Next live chunk; pends forever once the stream is gone (the other select
/// branches decide the outcome).
async fn recv_live(
    live: &mut Option<tokio::sync::broadcast::Receiver<craft_execution::LogChunk>>,
) -> Option<craft_execution::LogChunk> {
    let Some(rx) = live.as_mut() else {
        return std::future::pending().await;
    };
    match rx.recv().await {
        Ok(chunk) => Some(chunk),
        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => None,
        Err(tokio::sync::broadcast::error::RecvError::Closed) => {
            *live = None;
            None
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn command_input_validation() {
        let p = ShellPolicy::default();
        assert!(CommandInput::from_args(Some("ls".into()), None, p).is_ok());
        assert!(CommandInput::from_args(None, Some(vec!["ls".into()]), p).is_ok());
        assert!(CommandInput::from_args(Some("ls".into()), Some(vec!["ls".into()]), p).is_err());
        assert!(CommandInput::from_args(None, None, p).is_err());
        assert!(CommandInput::from_args(None, Some(vec![]), p).is_err());
        assert!(CommandInput::from_args(None, Some(vec!["a\0b".into()]), p).is_err());
        let strict = ShellPolicy {
            allow_shell_strings: false,
        };
        assert!(CommandInput::from_args(Some("ls".into()), None, strict).is_err());
        assert!(CommandInput::from_args(None, Some(vec!["ls".into()]), strict).is_ok());
    }

    #[test]
    fn argv_policy_line_round_trips_metacharacters_as_one_word() {
        let line = CommandInput::Argv(vec!["echo".into(), "a; rm -rf /".into()]).policy_line();
        let parsed = parse_command(&line);
        assert!(parsed.is_clean(), "{line}");
        assert_eq!(parsed.segments.len(), 1);
        assert_eq!(parsed.segments[0].argv, ["echo", "a; rm -rf /"]);
    }

    #[test]
    fn risk_classification_only_raises() {
        assert_eq!(classify_risk("ls -la"), RiskLevel::High);
        assert_eq!(classify_risk("sudo ls"), RiskLevel::Critical);
        assert_eq!(classify_risk("rm -rf /"), RiskLevel::Critical);
        assert_eq!(classify_risk("rm -r build"), RiskLevel::High);
        assert_eq!(classify_risk("echo $(whoami)"), RiskLevel::Critical);
        assert_eq!(classify_risk("sh -c 'x'"), RiskLevel::Critical);
        assert_eq!(classify_risk("echo hi; sudo reboot"), RiskLevel::Critical);
    }
}
