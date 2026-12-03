//! [`ToolRuntime`]: the durable, permission-gated implementation of
//! [`ToolHost`].
//!
//! # Lifecycle (PRD 13.2)
//!
//! ```text
//! begin(call)
//!   resolve tool in registry (name + scope)      --unknown/out of scope--> Rejected (nothing persisted)
//!   validate arguments (size, depth, JSON Schema) --invalid--> record Failed, Rejected
//!   derive PermissionRequest from validated args
//!   PermissionBroker::authorize
//!     Deny    -> record Denied              + events           -> Rejected
//!     Pending -> record AwaitingApproval    + events           -> AwaitingApproval
//!     Granted -> permit.validate; record Running + events
//!                run body (timeout, cancellation, panic isolation)
//!                bound + redact output (spill to artifact)
//!                record Completed/Failed/Cancelled + events    -> Completed
//!
//! resume(id)
//!   terminal record        -> stored outcome (never re-executed)
//!   AwaitingApproval       -> peek approval: pending -> AwaitingApproval
//!                                            approved -> run (as above)
//!                                            otherwise -> Denied, Rejected
//!   Running, no result     -> side-effecting/unknown/irreversible: NeedsIntervention
//!                             read-only: re-authorize and re-run
//! ```
//!
//! Every state change is committed with its events in **one**
//! [`UnitOfWork`](craft_application::ports::UnitOfWork) batch. Calls for the
//! same [`ToolExecutionId`] are serialized by a keyed lock, so concurrent
//! `resume`s execute the tool at most once; across processes the session's
//! execution lease fences stale writers.
//!
//! # Safety properties
//!
//! * A tool body is only reachable through `run_granted`, which requires an
//!   [`ExecutionPermit`](craft_permissions::ExecutionPermit): the broker is
//!   the only source of permits and every failure path is fail-closed.
//! * Arguments are never trusted: size, nesting, JSON Schema (unknown fields
//!   rejected) are checked before the tool even derives its permission
//!   target, and the permit is bound to that target.
//! * Output is redacted, bounded and stored as data. Nothing is interpreted.
//! * A panic in a tool body is caught and becomes a failed outcome.

mod flow;
mod locks;
mod outcome;
mod persist;
mod stream;
mod telemetry;

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, PoisonError, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use craft_application::ports::{
    ArtifactStore, EventPublisher, FileMutationHook, ToolCallRequest, ToolDisposition,
    ToolExecutionRepo, ToolHost, ToolHostError, ToolInvocationContext, ToolScope, ToolSpec,
    UnitOfWork,
};
use craft_domain::clock::{Clock, SystemClock};
use craft_domain::ids::{ExecutorId, ToolExecutionId};
use craft_execution::{ExecutorRegistry, ProcessManager};
use craft_observability::{MetricsRegistry, Redactor};
use craft_permissions::PermissionBroker;
use tracing::Instrument;

use crate::background::{BackgroundHost, PromotionRegistry};
use crate::registry::ToolRegistry;
use crate::schema::DEFAULT_MAX_ARGUMENT_BYTES;
use crate::tool::ToolLimits;

use locks::KeyedLocks;
pub(crate) use outcome::truncate_utf8;

/// How the arguments of a call are stored in its durable record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ArgumentRecording {
    /// Store exactly what the model sent. Use only where the transcript
    /// already holds the same data under the same retention.
    Verbatim,
    /// Store a **redacted copy** in the record. When redaction changed
    /// something, the original is kept in the artifact store (referenced by
    /// `input_artifact`) so an approved call can still run after a restart;
    /// retention/redaction tooling can then delete that one blob.
    #[default]
    RedactSecrets,
}

/// Tuning of a [`ToolRuntime`].
#[derive(Debug, Clone)]
pub struct ToolRuntimeConfig {
    /// Largest accepted serialized arguments.
    pub max_argument_bytes: usize,
    /// Output (text and structured) above this size is stored as an artifact
    /// and replaced by a preview in the model-visible outcome.
    pub inline_output_bytes: usize,
    /// Limits handed to tool bodies.
    pub limits: ToolLimits,
    /// Argument recording policy.
    pub argument_recording: ArgumentRecording,
    /// Live output is published when this many bytes are buffered...
    pub output_flush_bytes: usize,
    /// ...or after this interval.
    pub output_flush_interval: Duration,
    /// At most this many `tool.execution.output` events per call; further
    /// output is dropped from the live stream (never from the result).
    pub max_output_events: u64,
    /// How long a body gets to stop after cancellation or timeout before it
    /// is dropped.
    pub cancel_grace: Duration,
    /// Attempts to commit a terminal state before giving up (the record then
    /// stays `Running` and resumes as `NeedsIntervention`).
    pub commit_attempts: u32,
}

impl Default for ToolRuntimeConfig {
    fn default() -> Self {
        Self {
            max_argument_bytes: DEFAULT_MAX_ARGUMENT_BYTES,
            inline_output_bytes: 32 * 1024,
            limits: ToolLimits::default(),
            argument_recording: ArgumentRecording::default(),
            output_flush_bytes: 8 * 1024,
            output_flush_interval: Duration::from_millis(500),
            max_output_events: 256,
            cancel_grace: Duration::from_secs(2),
            commit_attempts: 3,
        }
    }
}

/// The background-work collaborators (see [`ToolRuntime::register_background`]).
#[derive(Clone)]
pub(crate) struct BackgroundParts {
    host: Arc<dyn BackgroundHost>,
    promotions: Arc<PromotionRegistry>,
}

/// The tool runtime. Cheap to share behind an `Arc`.
pub struct ToolRuntime {
    pub(crate) registry: Arc<ToolRegistry>,
    pub(crate) broker: Arc<PermissionBroker>,
    pub(crate) executors: Arc<ExecutorRegistry>,
    pub(crate) tool_repo: Arc<dyn ToolExecutionRepo>,
    pub(crate) uow: Arc<dyn UnitOfWork>,
    pub(crate) artifacts: Arc<dyn ArtifactStore>,
    pub(crate) events: Option<Arc<dyn EventPublisher>>,
    pub(crate) clock: Arc<dyn Clock>,
    pub(crate) redactor: Arc<Redactor>,
    pub(crate) metrics: Option<Arc<MetricsRegistry>>,
    pub(crate) file_hook: Option<Arc<dyn FileMutationHook>>,
    pub(crate) scratch: Option<crate::scratch::ScratchDirs>,
    pub(crate) process_managers: RwLock<HashMap<ExecutorId, Arc<ProcessManager>>>,
    pub(crate) background: RwLock<Option<BackgroundParts>>,
    pub(crate) config: ToolRuntimeConfig,
    pub(crate) locks: Arc<KeyedLocks>,
}

impl fmt::Debug for ToolRuntime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolRuntime")
            .field("tools", &self.registry.names())
            .field("config", &self.config)
            .finish_non_exhaustive()
    }
}

/// Collaborators of a [`ToolRuntime`].
///
/// The persistence ports are separate trait objects so each can be backed by
/// the control plane's real implementation; in tests one `MemoryStore`
/// provides all three.
#[derive(Clone)]
pub struct ToolRuntimeDeps {
    /// Tools offered.
    pub registry: Arc<ToolRegistry>,
    /// The only source of execution permits.
    pub broker: Arc<PermissionBroker>,
    /// Executors by id; the workspace's executor is resolved per call, so an
    /// executor registered later works with the tools unchanged.
    pub executors: Arc<ExecutorRegistry>,
    /// Durable tool execution records.
    pub tool_executions: Arc<dyn ToolExecutionRepo>,
    /// Atomic state + events commits.
    pub uow: Arc<dyn UnitOfWork>,
    /// Blob storage for outcomes, spilled output and original arguments.
    pub artifacts: Arc<dyn ArtifactStore>,
}

impl fmt::Debug for ToolRuntimeDeps {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolRuntimeDeps").finish_non_exhaustive()
    }
}

impl ToolRuntime {
    /// A runtime with default configuration, the system clock and a default
    /// redactor. Use [`ToolRuntime::builder`] to change those.
    ///
    /// # Errors
    ///
    /// The default redactor could not be built.
    pub fn new(deps: ToolRuntimeDeps) -> Result<Self, ToolHostError> {
        Self::builder(deps).build()
    }

    /// Start building a runtime.
    #[must_use]
    pub fn builder(deps: ToolRuntimeDeps) -> ToolRuntimeBuilder {
        ToolRuntimeBuilder {
            deps,
            events: None,
            clock: None,
            redactor: None,
            metrics: None,
            file_hook: None,
            scratch: None,
            config: ToolRuntimeConfig::default(),
        }
    }

    /// The registry (register MCP and custom tools here at any time).
    #[must_use]
    pub fn registry(&self) -> &Arc<ToolRegistry> {
        &self.registry
    }

    /// The configuration in effect.
    #[must_use]
    pub fn config(&self) -> &ToolRuntimeConfig {
        &self.config
    }

    /// Make `manager` the process manager for background tools running on
    /// `executor`. Can be called at any time.
    pub fn register_process_manager(&self, executor: ExecutorId, manager: Arc<ProcessManager>) {
        self.process_managers
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(executor, manager);
    }

    /// Attach the control plane's background-work service and the promotion
    /// registry (WP5). Without them `run_in_background`, `monitor`,
    /// `process_output`/`process_stop` report "unavailable" and foreground
    /// shell calls cannot be moved to the background.
    pub fn register_background(
        &self,
        host: Arc<dyn BackgroundHost>,
        promotions: Arc<PromotionRegistry>,
    ) {
        *self
            .background
            .write()
            .unwrap_or_else(PoisonError::into_inner) = Some(BackgroundParts { host, promotions });
    }

    pub(crate) fn background_host(&self) -> Option<Arc<dyn BackgroundHost>> {
        self.background
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|b| Arc::clone(&b.host))
    }

    pub(crate) fn promotions(&self) -> Option<Arc<PromotionRegistry>> {
        self.background
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .map(|b| Arc::clone(&b.promotions))
    }

    pub(crate) fn process_manager(&self, executor: &ExecutorId) -> Option<Arc<ProcessManager>> {
        self.process_managers
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .get(executor)
            .cloned()
    }
}

/// Builder of [`ToolRuntime`].
pub struct ToolRuntimeBuilder {
    deps: ToolRuntimeDeps,
    events: Option<Arc<dyn EventPublisher>>,
    clock: Option<Arc<dyn Clock>>,
    redactor: Option<Arc<Redactor>>,
    metrics: Option<Arc<MetricsRegistry>>,
    file_hook: Option<Arc<dyn FileMutationHook>>,
    scratch: Option<crate::scratch::ScratchDirs>,
    config: ToolRuntimeConfig,
}

impl fmt::Debug for ToolRuntimeBuilder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolRuntimeBuilder").finish_non_exhaustive()
    }
}

impl ToolRuntimeBuilder {
    /// Publish live `tool.execution.output` chunks through `publisher`.
    /// Without it, output chunks are discarded (results are unaffected).
    #[must_use]
    pub fn event_publisher(mut self, publisher: Arc<dyn EventPublisher>) -> Self {
        self.events = Some(publisher);
        self
    }

    /// Use `clock` (tests use a manual clock; it must be the clock the
    /// broker uses, or permits may appear expired).
    #[must_use]
    pub fn clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = Some(clock);
        self
    }

    /// Use `redactor` for outputs, recorded arguments and messages.
    #[must_use]
    pub fn redactor(mut self, redactor: Arc<Redactor>) -> Self {
        self.redactor = Some(redactor);
        self
    }

    /// Record the PRD 22.2 tool metrics in `metrics`.
    #[must_use]
    pub fn metrics(mut self, metrics: Arc<MetricsRegistry>) -> Self {
        self.metrics = Some(metrics);
        self
    }

    /// Announce file-mutating calls to `hook` (checkpoints and rewind, ADR
    /// 0021): before a body whose tool reports a
    /// [`file_effect`](crate::Tool::file_effect) runs, and again after it
    /// ended. Without it, nothing is snapshotted.
    #[must_use]
    pub fn file_mutation_hook(mut self, hook: Arc<dyn FileMutationHook>) -> Self {
        self.file_hook = Some(hook);
        self
    }

    /// Recognise calls that stay inside the calling session's scratch
    /// directory (ADR 0030) and say so on the permission request. Without it
    /// no request ever carries a scratch scope.
    #[must_use]
    pub fn scratch(mut self, dirs: crate::scratch::ScratchDirs) -> Self {
        self.scratch = Some(dirs);
        self
    }

    /// Replace the configuration.
    #[must_use]
    pub fn config(mut self, config: ToolRuntimeConfig) -> Self {
        self.config = config;
        self
    }

    /// Build.
    ///
    /// # Errors
    ///
    /// [`ToolHostError::Configuration`] if no redactor was given and the
    /// default one cannot be built.
    pub fn build(self) -> Result<ToolRuntime, ToolHostError> {
        let redactor = match self.redactor {
            Some(r) => r,
            None => {
                Arc::new(Redactor::new().map_err(|e| ToolHostError::Configuration(e.to_string()))?)
            }
        };
        Ok(ToolRuntime {
            registry: self.deps.registry,
            broker: self.deps.broker,
            executors: self.deps.executors,
            tool_repo: self.deps.tool_executions,
            uow: self.deps.uow,
            artifacts: self.deps.artifacts,
            events: self.events,
            clock: self.clock.unwrap_or_else(|| Arc::new(SystemClock)),
            redactor,
            metrics: self.metrics,
            file_hook: self.file_hook,
            scratch: self.scratch,
            process_managers: RwLock::new(HashMap::new()),
            background: RwLock::new(None),
            config: self.config,
            locks: Arc::new(KeyedLocks::default()),
        })
    }
}

#[async_trait]
impl ToolHost for ToolRuntime {
    fn definitions(&self, scope: &ToolScope) -> Vec<ToolSpec> {
        self.registry
            .visible(scope)
            .iter()
            .map(crate::registry::RegisteredTool::spec)
            .collect()
    }

    async fn begin(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let span = tracing::info_span!(
            "tool.begin",
            tool = %crate::runtime::flow::safe_name(&call.tool_name),
            session_id = %ctx.session_id,
            turn_id = %ctx.turn_id,
        );
        self.begin_impl(call, ctx).instrument(span).await
    }

    async fn resume(
        &self,
        tool_execution_id: ToolExecutionId,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let span = tracing::info_span!(
            "tool.resume",
            tool_execution_id = %tool_execution_id,
            session_id = %ctx.session_id,
        );
        self.resume_impl(tool_execution_id, ctx)
            .instrument(span)
            .await
    }
}
