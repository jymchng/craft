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

use async_trait::async_trait;
use craft_application::ports::ToolOutcomeStatus;
use craft_domain::entities::{
    PermissionCategory, ReplayPolicy, RiskLevel, SideEffectClass, ToolCategory,
};
use craft_domain::errors::ValidationError;
use craft_execution::{CommandSpec, Termination};
use craft_permissions::Target;
use craft_permissions::matcher::{Hazard, canonical_command, parse_command};
use serde::Deserialize;
use serde_json::{Value, json};

use super::support::object_schema;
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
                "timeout_secs": {"type": "integer", "minimum": 1, "maximum": 900}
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
             Commands that exceed the timeout are killed.",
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
        if let Some(cwd) = &a.cwd {
            // The working directory must be a valid in-workspace path.
            env.resolve_path(cwd)?;
        }
        let line = input.policy_line();
        let risk = classify_risk(&line);
        let shown: String = line.chars().take(300).collect();
        Ok(
            ToolPermission::new(PermissionCategory::ShellExecution, Target::Command(line))
                .risk(risk)
                .describe(format!("Run command: {shown}")),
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
