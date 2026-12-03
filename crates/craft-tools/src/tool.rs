//! The [`Tool`] trait and the types a tool exchanges with the runtime.
//!
//! A tool is a small object with three responsibilities:
//!
//! 1. **Describe itself** ([`ToolMeta`]): identity, schema, permission
//!    categories, execution mode, timeout, side-effect class, replay policy.
//! 2. **Derive its permission request** from *validated* arguments
//!    ([`Tool::permission`]): which category, and which path / command / URL
//!    the policy engine should look at.
//! 3. **Execute** ([`Tool::execute`]) through the [`Executor`] in
//!    [`ToolExecContext`]. A tool never touches `std::fs` or `std::process`.
//!
//! A tool does **not** validate its arguments against its schema, ask for
//! permission, persist state, emit events, bound or redact its output, or
//! enforce timeouts: [`ToolRuntime`](crate::ToolRuntime) does all of that, the
//! same way for every tool.

use std::fmt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use craft_application::ports::{FileEffect, ToolOutcomeStatus};
use craft_domain::entities::{
    PermissionCategory, ReplayPolicy, RiskLevel, SideEffectClass, ToolCategory, ToolExecutionMode,
};
use craft_domain::ids::{RuntimeId, SessionId, ToolExecutionId, TurnId};
use craft_domain::names::ToolId;
use craft_execution::{
    CommandExecutor, ExecContext, ExecutionError, Executor, FileSystem, OutputChunk,
    ProcessManager, StreamKind, policy::Actor,
};
use craft_observability::Redactor;
use craft_permissions::Target;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::background::{BackgroundHost, PromotionRegistry};
use crate::error::ToolError;

/// How a tool runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExecutionMode {
    /// Runs to completion within the call.
    Sync,
    /// May outlive the call or stream output while it runs. Its output is
    /// published as `tool.execution.output` chunks.
    LongRunning,
}

impl From<ExecutionMode> for ToolExecutionMode {
    fn from(m: ExecutionMode) -> Self {
        match m {
            ExecutionMode::Sync => Self::Inline,
            ExecutionMode::LongRunning => Self::Background,
        }
    }
}

/// Time budget of a tool.
///
/// `default` is what the tool uses when the call names none; `max` is the hard
/// limit [`ToolRuntime`](crate::ToolRuntime) enforces around the body no matter
/// what the tool or the model asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TimeoutPolicy {
    /// Used when the call does not specify a timeout.
    pub default: Duration,
    /// Upper bound for any timeout; also the runtime's backstop.
    pub max: Duration,
}

impl TimeoutPolicy {
    /// A policy with the given default and maximum.
    #[must_use]
    pub const fn new(default: Duration, max: Duration) -> Self {
        Self { default, max }
    }

    /// Resolve a requested number of seconds (`None` = default) to a duration
    /// capped at `max`.
    #[must_use]
    pub fn resolve(&self, requested_secs: Option<u64>) -> Duration {
        requested_secs
            .map_or(self.default, Duration::from_secs)
            .min(self.max)
    }
}

impl Default for TimeoutPolicy {
    fn default() -> Self {
        Self::new(Duration::from_secs(30), Duration::from_secs(120))
    }
}

/// Static description of a tool.
#[derive(Debug, Clone)]
pub struct ToolMeta {
    /// Stable identity.
    pub id: ToolId,
    /// Name the model calls it by. Unique within a registry; letters, digits,
    /// `_` and `-`, at most 64 characters (what every provider accepts).
    pub name: String,
    /// Description shown to the model.
    pub description: String,
    /// Category.
    pub category: ToolCategory,
    /// Version of the tool contract.
    pub version: String,
    /// JSON Schema (draft 2020-12) of the arguments. The registry closes
    /// top-level objects (`additionalProperties: false`) unless the schema
    /// says otherwise.
    pub input_schema: Value,
    /// JSON Schema of the structured output, if any.
    pub output_schema: Option<Value>,
    /// Permission categories an invocation may need (documentation and
    /// filtering; the concrete request comes from [`Tool::permission`]).
    pub permissions: Vec<PermissionCategory>,
    /// Execution mode.
    pub mode: ExecutionMode,
    /// Time budget.
    pub timeout: TimeoutPolicy,
    /// Effect on the outside world (PRD 04 section 8.3). Drives crash recovery:
    /// a `Running` record of a class that
    /// [may have external effects](SideEffectClass::may_have_external_effects)
    /// is never re-executed.
    pub side_effect: SideEffectClass,
    /// Replay behaviour of a recorded call.
    pub replay: ReplayPolicy,
}

impl ToolMeta {
    /// Metadata with version `"1"`, no extra permissions, synchronous mode,
    /// default timeouts, class `Unknown` and the matching replay policy.
    ///
    /// # Errors
    ///
    /// `id` is not a valid [`ToolId`].
    pub fn new(
        id: &str,
        category: ToolCategory,
        description: impl Into<String>,
        input_schema: Value,
    ) -> Result<Self, craft_domain::errors::ValidationError> {
        let id = ToolId::new(id)?;
        Ok(Self {
            name: id.as_str().to_owned(),
            id,
            description: description.into(),
            category,
            version: "1".to_owned(),
            input_schema,
            output_schema: None,
            permissions: Vec::new(),
            mode: ExecutionMode::Sync,
            timeout: TimeoutPolicy::default(),
            side_effect: SideEffectClass::Unknown,
            replay: SideEffectClass::Unknown.default_replay_policy(),
        })
    }

    /// Set the permission categories.
    #[must_use]
    pub fn permissions(mut self, p: impl IntoIterator<Item = PermissionCategory>) -> Self {
        self.permissions = p.into_iter().collect();
        self
    }

    /// Set the side-effect class **and** reset the replay policy to its
    /// default; call [`ToolMeta::replay`] afterwards to override it.
    #[must_use]
    pub fn side_effect(mut self, class: SideEffectClass) -> Self {
        self.side_effect = class;
        self.replay = class.default_replay_policy();
        self
    }

    /// Override the replay policy.
    #[must_use]
    pub fn replay(mut self, policy: ReplayPolicy) -> Self {
        self.replay = policy;
        self
    }

    /// Set the execution mode.
    #[must_use]
    pub fn mode(mut self, mode: ExecutionMode) -> Self {
        self.mode = mode;
        self
    }

    /// Set the time budget.
    #[must_use]
    pub fn timeout(mut self, default: Duration, max: Duration) -> Self {
        self.timeout = TimeoutPolicy::new(default, max);
        self
    }

    /// Set the version.
    #[must_use]
    pub fn version(mut self, v: impl Into<String>) -> Self {
        self.version = v.into();
        self
    }

    /// Set the output schema.
    #[must_use]
    pub fn output_schema(mut self, s: Value) -> Self {
        self.output_schema = Some(s);
        self
    }
}

/// What the policy engine should evaluate for one call.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolPermission {
    /// Capability needed (one of [`ToolMeta::permissions`]).
    pub category: PermissionCategory,
    /// The path, command or URL, derived from the validated arguments.
    pub target: Target,
    /// Risk assessed by the tool; never lowers the category baseline.
    pub risk: Option<RiskLevel>,
    /// Description shown to approvers (redacted by the broker).
    pub description: Option<String>,
    /// Working directory of a command (absolute, lexically resolved). Only
    /// used to recognise commands that run in the session's scratch
    /// directory; `None` for everything that is not a command.
    pub cwd: Option<PathBuf>,
}

impl ToolPermission {
    /// A permission for `category` on `target`.
    #[must_use]
    pub fn new(category: PermissionCategory, target: Target) -> Self {
        Self {
            category,
            target,
            risk: None,
            description: None,
            cwd: None,
        }
    }

    /// Set the risk.
    #[must_use]
    pub fn risk(mut self, risk: RiskLevel) -> Self {
        self.risk = Some(risk);
        self
    }

    /// Set the approver-facing description.
    #[must_use]
    pub fn describe(mut self, d: impl Into<String>) -> Self {
        self.description = Some(d.into());
        self
    }

    /// State the working directory a command runs in.
    #[must_use]
    pub fn in_dir(mut self, cwd: impl Into<PathBuf>) -> Self {
        self.cwd = Some(cwd.into());
        self
    }
}

/// Environment of [`Tool::permission`].
#[derive(Debug, Clone, Copy)]
pub struct PermissionEnv<'a> {
    /// Workspace root as the executor understands it.
    pub workspace_root: &'a str,
}

impl PermissionEnv<'_> {
    /// Resolve a model-supplied path lexically against the workspace root.
    ///
    /// # Errors
    ///
    /// Empty/NUL/overlong paths and relative paths that climb out of the root.
    pub fn resolve_path(&self, raw: &str) -> Result<PathBuf, ToolError> {
        resolve_in_workspace(Path::new(self.workspace_root), raw)
    }

    /// The working directory of a command: `cwd` resolved like any path, or
    /// the workspace root when the call names none.
    ///
    /// # Errors
    ///
    /// See [`PermissionEnv::resolve_path`].
    pub fn command_cwd(&self, cwd: Option<&str>) -> Result<PathBuf, ToolError> {
        match cwd {
            Some(c) => self.resolve_path(c),
            None => Ok(PathBuf::from(self.workspace_root)),
        }
    }
}

/// What a tool body returns on success (or on a *tool-level* failure such as a
/// non-zero exit code; host-level problems are [`ToolError`]s).
///
/// The text is **untrusted data**. The runtime bounds, redacts, stores and
/// wraps it as a tool result; nothing in it is ever interpreted.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ToolOutput {
    /// Text for the model. May be large; the runtime spills it to an artifact
    /// beyond the inline limit.
    pub text: String,
    /// Optional structured output (should match
    /// [`ToolMeta::output_schema`]).
    pub data: Option<Value>,
    /// The call ran but the result is an error for the model (non-zero exit).
    pub is_error: bool,
    /// Override of the outcome status (for example `TimedOut`); `None` derives
    /// it from `is_error`.
    pub status: Option<ToolOutcomeStatus>,
    /// Exit status for process-like tools.
    pub exit_status: Option<i32>,
    /// The tool itself cut its output.
    pub truncated: bool,
}

impl ToolOutput {
    /// Successful text output.
    #[must_use]
    pub fn text(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            ..Self::default()
        }
    }

    /// Tool-level failure text.
    #[must_use]
    pub fn error(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            is_error: true,
            ..Self::default()
        }
    }

    /// Attach structured data.
    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    /// Attach an exit status.
    #[must_use]
    pub fn with_exit_status(mut self, code: Option<i32>) -> Self {
        self.exit_status = code;
        self
    }

    /// Mark the output as cut by the tool.
    #[must_use]
    pub fn truncated(mut self, truncated: bool) -> Self {
        self.truncated = truncated;
        self
    }

    /// Override the outcome status.
    #[must_use]
    pub fn with_status(mut self, status: ToolOutcomeStatus) -> Self {
        self.status = Some(status);
        self
    }
}

/// Resource limits a tool body must respect. The runtime applies a second,
/// independent bound to whatever the tool returns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ToolLimits {
    /// Largest file a read/edit/grep may load.
    pub max_read_bytes: u64,
    /// Largest file a write may produce.
    pub max_write_bytes: usize,
    /// Per-stream capture cap for commands.
    pub max_command_output_bytes: usize,
    /// Cap on result lists (files, matches, log entries).
    pub max_results: usize,
    /// Largest HTTP response body.
    pub max_http_bytes: usize,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            max_read_bytes: 2 * 1024 * 1024,
            max_write_bytes: 2 * 1024 * 1024,
            max_command_output_bytes: 512 * 1024,
            max_results: 1000,
            max_http_bytes: 2 * 1024 * 1024,
        }
    }
}

/// Where a long-running tool reports live output. Chunks are best-effort
/// (dropped when the consumer is slow); the final output is always returned
/// in the [`ToolOutput`].
#[derive(Debug, Clone, Default)]
pub struct OutputSink {
    tx: Option<mpsc::Sender<OutputChunk>>,
}

impl OutputSink {
    /// A sink that discards everything.
    #[must_use]
    pub fn none() -> Self {
        Self { tx: None }
    }

    pub(crate) fn new(tx: mpsc::Sender<OutputChunk>) -> Self {
        Self { tx: Some(tx) }
    }

    /// Emit a chunk of live output.
    pub fn emit(&self, stream: StreamKind, text: impl Into<String>) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(OutputChunk {
                stream,
                data: text.into().into_bytes(),
            });
        }
    }

    pub(crate) fn sender(&self) -> Option<mpsc::Sender<OutputChunk>> {
        self.tx.clone()
    }
}

/// Everything a tool body may use.
#[derive(Clone)]
pub struct ToolExecContext {
    /// The workspace's executor: the only door to files and processes.
    pub executor: Arc<dyn Executor>,
    /// Workspace root as the executor understands it.
    pub workspace_root: String,
    /// Session the call belongs to.
    pub session_id: SessionId,
    /// Turn.
    pub turn_id: TurnId,
    /// Runtime.
    pub runtime_id: RuntimeId,
    /// The durable call.
    pub tool_execution_id: ToolExecutionId,
    /// Fires on cancellation or timeout; the body must stop promptly.
    pub cancel: CancellationToken,
    /// Limits to respect.
    pub limits: ToolLimits,
    /// Live output.
    pub output: OutputSink,
    /// Manager for background processes on this executor, when configured.
    pub process_manager: Option<Arc<ProcessManager>>,
    /// Redactor for anything the tool surfaces itself.
    pub redactor: Arc<Redactor>,
    /// The control plane's background-work service, when configured.
    pub background: Option<Arc<dyn BackgroundHost>>,
    /// Where a waiting body registers to be movable to the background.
    pub promotions: Option<Arc<PromotionRegistry>>,
}

impl fmt::Debug for ToolExecContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolExecContext")
            .field("executor", self.executor.id())
            .field("workspace_root", &self.workspace_root)
            .field("tool_execution_id", &self.tool_execution_id)
            .field("cancelled", &self.cancel.is_cancelled())
            .finish_non_exhaustive()
    }
}

impl ToolExecContext {
    /// An [`ExecContext`] carrying this call's cancellation, attribution and
    /// live-output channel.
    #[must_use]
    pub fn exec_ctx(&self, label: &str) -> ExecContext {
        let mut ctx = ExecContext::new()
            .with_cancel(self.cancel.clone())
            .with_actor(Actor::labelled(label).in_session(self.session_id, self.runtime_id));
        if let Some(tx) = self.output.sender() {
            ctx = ctx.with_output(tx);
        }
        ctx
    }

    /// The executor's file system.
    ///
    /// # Errors
    ///
    /// The executor has no file capability.
    pub fn files(&self) -> Result<&dyn FileSystem, ToolError> {
        self.executor
            .files()
            .ok_or_else(|| ExecutionError::unsupported(craft_execution::Capability::Files).into())
    }

    /// The executor's command runner.
    ///
    /// # Errors
    ///
    /// The executor has no command capability.
    pub fn commands(&self) -> Result<&dyn CommandExecutor, ToolError> {
        self.executor.commands().ok_or_else(|| {
            ExecutionError::unsupported(craft_execution::Capability::Commands).into()
        })
    }

    /// Resolve a model-supplied path lexically against the workspace root (see
    /// [`PermissionEnv::resolve_path`]). The executor still validates the
    /// result against its roots, symlinks and sensitive-path rules.
    ///
    /// # Errors
    ///
    /// See [`PermissionEnv::resolve_path`].
    pub fn resolve_path(&self, raw: &str) -> Result<PathBuf, ToolError> {
        resolve_in_workspace(Path::new(&self.workspace_root), raw)
    }
}

const MAX_PATH_LEN: usize = 4096;

/// Lexically resolve `raw` against `root`: `.` segments and empty segments
/// vanish, `..` removes the previous segment. A **relative** path that climbs
/// above `root` is rejected here; an absolute path is returned normalised and
/// left to the executor's policy (it may legitimately name another allowed
/// root).
///
/// # Errors
///
/// Empty, NUL-containing or overlong paths, and relative escapes.
pub fn resolve_in_workspace(root: &Path, raw: &str) -> Result<PathBuf, ToolError> {
    if raw.trim().is_empty() {
        return Err(ToolError::invalid("path must not be empty"));
    }
    if raw.contains('\0') {
        return Err(ToolError::invalid("path contains a NUL byte"));
    }
    if raw.len() > MAX_PATH_LEN {
        return Err(ToolError::invalid("path is too long"));
    }
    let candidate = Path::new(raw);
    let absolute = candidate.is_absolute();
    let joined = if absolute {
        candidate.to_path_buf()
    } else {
        root.join(candidate)
    };
    let mut out = PathBuf::new();
    for comp in joined.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    return Err(ToolError::invalid("path escapes the filesystem root"));
                }
            }
            Component::Normal(s) => out.push(s),
        }
    }
    if !absolute && !out.starts_with(root_normalized(root)) {
        return Err(ToolError::invalid(
            "path escapes the workspace: relative paths must stay inside it",
        ));
    }
    Ok(out)
}

fn root_normalized(root: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in root.components() {
        match comp {
            Component::Prefix(p) => out.push(p.as_os_str()),
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(s) => out.push(s),
        }
    }
    out
}

/// Deserialize validated arguments into a typed struct. Use
/// `#[serde(deny_unknown_fields)]` on `T`.
///
/// # Errors
///
/// The value does not match `T` (schema and type disagree).
pub fn parse_args<T: DeserializeOwned>(args: &Value) -> Result<T, ToolError> {
    serde_json::from_value(args.clone()).map_err(|e| ToolError::invalid(e.to_string()))
}

/// A tool.
///
/// Implement this to add a tool; register it with
/// [`ToolRegistry::register`](crate::ToolRegistry::register). See
/// `docs/extensions/tools.md`.
#[async_trait]
pub trait Tool: Send + Sync + fmt::Debug {
    /// Static description.
    fn meta(&self) -> &ToolMeta;

    /// The permission request for these **validated** arguments: the category
    /// and the concrete path / command / URL the policy engine evaluates. An
    /// `Err` rejects the call before any permission is requested.
    ///
    /// # Errors
    ///
    /// [`ToolError::InvalidArguments`] for arguments that validate against the
    /// schema but cannot be mapped to a target.
    fn permission(
        &self,
        args: &Value,
        env: &PermissionEnv<'_>,
    ) -> Result<ToolPermission, ToolError>;

    /// Run. Called only after validation, authorization and the durable
    /// "running" record. Must honour `ctx.cancel`.
    ///
    /// # Errors
    ///
    /// [`ToolError`]s become model-visible failed/cancelled/timed-out outcomes.
    async fn execute(&self, args: Value, ctx: &ToolExecContext) -> Result<ToolOutput, ToolError>;

    /// What this call does to workspace files, for checkpoints and rewind
    /// (ADR 0021). Called with **validated** arguments right before
    /// [`execute`](Self::execute).
    ///
    /// `None` (the default): the call changes no workspace file. A
    /// file-mutating tool returns the paths it is about to change
    /// ([`FileEffect::Paths`]); a tool that may change files it cannot name,
    /// such as a shell, returns [`FileEffect::Unrestorable`].
    fn file_effect(&self, args: &Value, workspace_root: &Path) -> Option<FileEffect> {
        let _ = (args, workspace_root);
        None
    }

    /// Workspace files this call reads or changes (absolute, resolved against
    /// the workspace root), reported on a successful outcome so that the
    /// runtime can activate nested instruction files and path-scoped rules
    /// (docs/architecture/memory.md). Called with **validated** arguments.
    ///
    /// The default is the paths of [`file_effect`](Self::file_effect); a tool
    /// that only reads a named file (such as `fs_read`) overrides it. Shell
    /// commands report nothing: what they touch is not known.
    fn touched_paths(&self, args: &Value, workspace_root: &Path) -> Vec<std::path::PathBuf> {
        match self.file_effect(args, workspace_root) {
            Some(FileEffect::Paths(paths)) => paths,
            Some(FileEffect::Unrestorable { .. }) | None => Vec::new(),
        }
    }
}

/// The [`FileEffect`] of a tool that changes exactly the file named by `raw`.
#[must_use]
pub fn single_path_effect(workspace_root: &Path, raw: &str) -> Option<FileEffect> {
    resolve_in_workspace(workspace_root, raw)
        .ok()
        .map(|p| FileEffect::Paths(vec![p]))
}

/// The [`FileEffect`] of a shell-like tool.
#[must_use]
pub fn shell_effect() -> FileEffect {
    FileEffect::Unrestorable {
        reason: "shell commands can change files that Craft does not snapshot".to_owned(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    #[test]
    fn resolves_relative_paths_inside_the_root() {
        let root = Path::new("/ws");
        assert_eq!(
            resolve_in_workspace(root, "a/./b/../c").unwrap(),
            PathBuf::from("/ws/a/c")
        );
        assert_eq!(
            resolve_in_workspace(root, ".").unwrap(),
            PathBuf::from("/ws")
        );
    }

    #[test]
    fn rejects_escapes_and_garbage() {
        let root = Path::new("/ws");
        for bad in ["", "  ", "../x", "a/../../x", "a\0b"] {
            assert!(resolve_in_workspace(root, bad).is_err(), "{bad:?}");
        }
        assert!(resolve_in_workspace(root, &"a/".repeat(3000)).is_err());
        // Absolute paths are normalised but left to the executor.
        assert_eq!(
            resolve_in_workspace(root, "/etc/../tmp/x").unwrap(),
            PathBuf::from("/tmp/x")
        );
    }

    #[test]
    fn timeout_policy_caps_requests() {
        let p = TimeoutPolicy::new(Duration::from_secs(10), Duration::from_secs(60));
        assert_eq!(p.resolve(None), Duration::from_secs(10));
        assert_eq!(p.resolve(Some(30)), Duration::from_secs(30));
        assert_eq!(p.resolve(Some(9999)), Duration::from_secs(60));
    }

    #[test]
    fn meta_builder_derives_replay_from_class() {
        let m = ToolMeta::new("x_tool", ToolCategory::Custom, "d", serde_json::json!({}))
            .unwrap()
            .side_effect(SideEffectClass::SideEffecting);
        assert_eq!(m.replay, ReplayPolicy::ReexecuteWithApproval);
        assert_eq!(m.name, "x_tool");
    }
}
