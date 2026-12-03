//! The lifecycle: `begin`, `resume`, authorization, execution, finalization.
//!
//! Read top to bottom: [`ToolRuntime::begin_impl`] -> `begin_new` ->
//! `prepare` -> `apply_authorization` -> `run_granted` -> `run_body`, and
//! [`ToolRuntime::resume_impl`] -> `resume_record` -> `resume_pending` /
//! `resume_running` / `stored_disposition`.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::time::{Duration, Instant};

use craft_application::ports::{
    FileMutation, PortError, ToolCallRequest, ToolDisposition, ToolHostError,
    ToolInvocationContext, ToolOutcome, ToolOutcomeStatus, ToolScope,
};
use craft_domain::entities::{
    PermissionCategory, PermissionDecisionRecord, PolicyEffect, ToolExecution,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::PermissionEvaluatedPayload;
use craft_domain::ids::ToolExecutionId;
use craft_domain::state::ToolExecutionStatus;
use craft_execution::{Executor, OutputChunk, ProcessManager};
use craft_permissions::{
    AuthContext, Authorization, DenialCause, ExecutionPermit, PermissionError, PermissionRequest,
    RequestScope, ScratchScope, Target,
};
use futures::FutureExt;
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use super::ToolRuntime;
use super::outcome::OutcomeBuilder;
use super::stream::OutputPublisher;
use crate::error::ToolError;
use crate::registry::RegisteredTool;
use crate::schema::check_limits;
use crate::tool::{ExecutionMode, OutputSink, PermissionEnv, ToolExecContext, ToolOutput};

/// A model-supplied name, made safe to log and echo (bounded, printable).
pub(crate) fn safe_name(name: &str) -> String {
    name.chars()
        .take(64)
        .map(|c| if c.is_control() { '?' } else { c })
        .collect()
}

/// An executor and, when configured, its process manager.
type ResolvedExecutor = (Arc<dyn Executor>, Option<Arc<ProcessManager>>);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Timeout,
    Cancel,
}

enum Ended {
    Output(ToolOutput),
    Error(ToolError),
    Panicked,
    GaveUp,
}

struct BodyResult {
    ended: Ended,
    stop: Option<Stop>,
    elapsed: Duration,
}

fn denial(cause: &DenialCause) -> (&'static str, &'static str) {
    match cause {
        DenialCause::Policy => (
            "permission.denied",
            "permission denied: the permission policy does not allow this action",
        ),
        DenialCause::ApprovalRejected(_) => (
            "permission.rejected",
            "permission denied: an approver rejected this action",
        ),
        DenialCause::ApprovalExpired(_) => (
            "permission.expired",
            "permission denied: the approval expired without a decision; the action was not performed",
        ),
        DenialCause::PermissionMode(_) => (
            "permission.plan_mode",
            "permission denied: plan mode: read-only. The session is in plan mode, so file writes, shell commands and other changes are not performed; read what you need and describe the changes you propose instead",
        ),
        _ => (
            "permission.cancelled",
            "permission denied: the approval was cancelled",
        ),
    }
}

impl ToolRuntime {
    pub(crate) fn outcome_builder(&self) -> OutcomeBuilder<'_> {
        OutcomeBuilder {
            redactor: &self.redactor,
            artifacts: &self.artifacts,
            inline_bytes: self.config.inline_output_bytes,
            now: self.clock.now(),
        }
    }

    fn auth_context(&self, id: ToolExecutionId, ctx: &ToolInvocationContext) -> AuthContext {
        let mut a = AuthContext::new(ctx.turn_id, ctx.runtime_id, ctx.agent_id.clone());
        a.tool_execution_id = Some(id);
        a.actor = ctx.principal.actor;
        a.approval_rule = ctx.principal.approval_rule.clone();
        a.approval_ttl = ctx.principal.approval_ttl;
        a.fencing = ctx.principal.fencing;
        a
    }

    fn resolve_executor(
        &self,
        ctx: &ToolInvocationContext,
    ) -> Result<ResolvedExecutor, ToolHostError> {
        let executor = match &ctx.workspace.executor_id {
            Some(id) => self.executors.get(id),
            None => self.executors.default_executor(),
        }
        .map_err(|e| ToolHostError::Configuration(e.to_string()))?;
        let pm = self.process_manager(executor.id());
        Ok((executor, pm))
    }

    // ---- begin ---------------------------------------------------------

    pub(crate) async fn begin_impl(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let id = call.tool_execution_id.unwrap_or_default();
        let _guard = self.locks.lock(id).await;
        match self.tool_repo.get(&id).await {
            // A retried `begin` behaves like `resume`.
            Ok(existing) => return self.resume_record(existing, &ctx).await,
            Err(PortError::NotFound { .. }) => {}
            Err(e) => return Err(e.into()),
        }
        self.begin_new(id, call, ctx).await
    }

    async fn begin_new(
        &self,
        id: ToolExecutionId,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let scope = ToolScope {
            agent_id: Some(ctx.agent_id.clone()),
            session_id: Some(ctx.session_id),
            allowed: None,
        };
        let Some(reg) = self.registry.resolve(&call.tool_name, &scope) else {
            // Nothing durable to record: there is no tool identity to attach.
            let outcome = self.outcome_builder().message_outcome(
                ToolOutcomeStatus::Failed,
                "tool.unknown",
                &format!("unknown tool `{}`", safe_name(&call.tool_name)),
                0,
            );
            tracing::warn!(tool = %safe_name(&call.tool_name), "call to an unknown or unavailable tool");
            self.count("unknown", "invocations");
            return Ok(ToolDisposition::Rejected(outcome));
        };

        let req = match self.prepare(&reg, &call.arguments, &ctx) {
            Ok(r) => r,
            Err(message) => {
                return self
                    .reject_new(id, &call, &reg, &ctx, "tool.invalid_arguments", &message)
                    .await;
            }
        };
        if ctx.cancel.is_cancelled() {
            return self
                .reject_new_status(
                    id,
                    &call,
                    &reg,
                    &ctx,
                    ToolOutcomeStatus::Cancelled,
                    "tool.cancelled",
                    "the call was cancelled before it started",
                )
                .await;
        }

        let (input, input_artifact) = self.record_input(&call.arguments).await?;
        let rec = self.new_record(id, call.item_id, &reg, &ctx, input, input_artifact)?;
        let auth_ctx = self.auth_context(id, &ctx);
        // Fail closed: any broker error means "not authorized".
        let auth = self
            .broker
            .authorize(req.clone(), &auth_ctx)
            .await
            .map_err(|e| ToolHostError::Permission(e.to_string()))?;
        let events = vec![self.started_payload(&rec)];
        self.apply_authorization(rec, &reg, call.arguments, req, auth, &ctx, events, true)
            .await
    }

    /// Validate the arguments and derive the permission request. Returns a
    /// model-safe message on rejection.
    fn prepare(
        &self,
        reg: &RegisteredTool,
        args: &Value,
        ctx: &ToolInvocationContext,
    ) -> Result<PermissionRequest, String> {
        let meta = reg.meta();
        check_limits(args, self.config.max_argument_bytes)?;
        reg.schema().validate(args).map_err(|errs| {
            format!("invalid arguments for `{}`: {}", meta.name, errs.join("; "))
        })?;
        let perm = reg
            .tool()
            .permission(
                args,
                &PermissionEnv {
                    workspace_root: &ctx.workspace.root,
                },
            )
            .map_err(|e| e.to_string())?;
        if !meta.permissions.contains(&perm.category) {
            return Err(format!(
                "tool `{}` asked for a permission category it did not declare",
                meta.name
            ));
        }
        let mut req = PermissionRequest::new(
            RequestScope {
                session_id: ctx.session_id,
                project_id: ctx.project_id,
                workspace_id: ctx.workspace.id,
                agent: Some(ctx.agent_id.clone()),
            },
            perm.category,
        )
        .with_tool(meta.id.clone())
        .with_target(perm.target)
        .with_workspace_root(ctx.workspace.root.clone());
        if let Some(r) = perm.risk {
            req = req.with_risk(r);
        }
        if let Some(d) = perm.description {
            req = req.with_description(d);
        }
        if let Some(scope) = self.scratch_scope(ctx, &req, perm.cwd.as_deref()) {
            req = req.with_scratch(scope);
        }
        Ok(req)
    }

    /// Whether the call stays inside the calling session's own scratch
    /// directory (ADR 0030): a file tool whose path, or a command whose
    /// working directory, resolves canonically to a place inside it. The
    /// check runs again on every (re-)authorization, so a directory that was
    /// swapped for a symlink in the meantime loses the scope.
    fn scratch_scope(
        &self,
        ctx: &ToolInvocationContext,
        req: &PermissionRequest,
        cwd: Option<&std::path::Path>,
    ) -> Option<ScratchScope> {
        let dirs = self.scratch.as_ref()?;
        match (&req.target, req.category) {
            (Target::Path(p), PermissionCategory::FilesystemRead) => {
                dirs.path_scope(ctx.session_id, std::path::Path::new(p), false)
            }
            (Target::Path(p), PermissionCategory::FilesystemWrite) => {
                dirs.path_scope(ctx.session_id, std::path::Path::new(p), true)
            }
            (Target::Command(_), PermissionCategory::ShellExecution) => {
                dirs.command_scope(ctx.session_id, cwd?)
            }
            _ => None,
        }
    }

    /// Persist a call that was rejected before it could run (invalid
    /// arguments) and return the model-visible rejection.
    async fn reject_new(
        &self,
        id: ToolExecutionId,
        call: &ToolCallRequest,
        reg: &RegisteredTool,
        ctx: &ToolInvocationContext,
        code: &str,
        message: &str,
    ) -> Result<ToolDisposition, ToolHostError> {
        self.reject_new_status(id, call, reg, ctx, ToolOutcomeStatus::Failed, code, message)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn reject_new_status(
        &self,
        id: ToolExecutionId,
        call: &ToolCallRequest,
        reg: &RegisteredTool,
        ctx: &ToolInvocationContext,
        status: ToolOutcomeStatus,
        code: &str,
        message: &str,
    ) -> Result<ToolDisposition, ToolHostError> {
        // Never run, so never need the original: a redacted copy suffices, and
        // oversized arguments are not stored at all.
        let input = match check_limits(&call.arguments, self.config.max_argument_bytes) {
            Ok(_) => self.redactor.redact_value(&call.arguments),
            Err(_) => serde_json::json!({"_omitted": "arguments rejected by size or depth limits"}),
        };
        let rec = self.new_record(id, call.item_id, reg, ctx, input, None)?;
        let events = vec![self.started_payload(&rec)];
        let outcome = self
            .outcome_builder()
            .message_outcome(status, code, message, 0);
        self.finish(ctx, rec.clone(), &outcome, events).await?;
        Ok(Self::disposition_for(&rec, outcome))
    }

    // ---- authorization -------------------------------------------------

    /// Act on the broker's answer. `first` is true for the original `begin`:
    /// only then are the permission decision recorded and
    /// `permission.evaluated` emitted.
    #[allow(clippy::too_many_arguments)]
    async fn apply_authorization(
        &self,
        mut rec: ToolExecution,
        reg: &RegisteredTool,
        args: Value,
        req: PermissionRequest,
        auth: Authorization,
        ctx: &ToolInvocationContext,
        mut events: Vec<EventPayload>,
        first: bool,
    ) -> Result<ToolDisposition, ToolHostError> {
        match auth {
            Authorization::Granted { evaluation, permit } => {
                if first {
                    rec.record_permission(self.decision_record(&evaluation), None);
                    events.push(self.evaluated_payload(rec.id, req.category, &evaluation, false));
                }
                self.run_granted(rec, reg, args, &req, permit, ctx, events)
                    .await
            }
            Authorization::Denied { evaluation, cause } => {
                if first {
                    rec.record_permission(self.decision_record(&evaluation), None);
                    events.push(self.evaluated_payload(rec.id, req.category, &evaluation, false));
                }
                let (code, message) = denial(&cause);
                let outcome = self.outcome_builder().message_outcome(
                    ToolOutcomeStatus::Denied,
                    code,
                    message,
                    0,
                );
                self.finish(ctx, rec.clone(), &outcome, events).await?;
                Ok(Self::disposition_for(&rec, outcome))
            }
            Authorization::Pending {
                approval_id,
                request,
            } => {
                if first {
                    rec.record_permission(
                        PermissionDecisionRecord {
                            effect: PolicyEffect::Ask,
                            policy_id: None,
                            risk: Some(request.risk_level),
                            reason: Some("RequiresApproval".to_owned()),
                            evaluated_at: self.clock.now(),
                        },
                        Some(approval_id),
                    );
                    events.push(EventPayload::PermissionEvaluated(
                        PermissionEvaluatedPayload {
                            tool_execution_id: Some(rec.id),
                            category: req.category,
                            decision: PolicyEffect::Ask,
                            policy_id: None,
                            risk: Some(request.risk_level),
                            reason: Some("RequiresApproval".to_owned()),
                            requires_approval: true,
                        },
                    ));
                } else {
                    rec.approval_id = Some(approval_id);
                }
                if rec.status == ToolExecutionStatus::Requested {
                    rec.await_approval(self.clock.now())
                        .map_err(|e| ToolHostError::Internal(e.to_string()))?;
                }
                self.commit(ctx, &rec, events).await?;
                Ok(ToolDisposition::AwaitingApproval {
                    tool_execution_id: rec.id,
                    approval_id,
                })
            }
            // `Authorization` is non-exhaustive: anything new is not a grant.
            _ => Err(ToolHostError::Permission(
                "unrecognized authorization result; refusing to run".to_owned(),
            )),
        }
    }

    // ---- execution -----------------------------------------------------

    /// The only place a tool body is invoked. It takes the permit, so it cannot
    /// be reached for a denied, pending or expired request.
    #[allow(clippy::too_many_arguments)]
    async fn run_granted(
        &self,
        mut rec: ToolExecution,
        reg: &RegisteredTool,
        args: Value,
        req: &PermissionRequest,
        permit: ExecutionPermit,
        ctx: &ToolInvocationContext,
        mut events: Vec<EventPayload>,
    ) -> Result<ToolDisposition, ToolHostError> {
        // The permit must be for exactly this call and still fresh
        // (confused-deputy and replay protection).
        if let Err(e) = permit.validate(req, self.clock.now()) {
            let outcome = self.outcome_builder().message_outcome(
                ToolOutcomeStatus::Failed,
                "permission.permit_invalid",
                &format!("the authorization does not cover this call: {e}"),
                0,
            );
            self.finish(ctx, rec.clone(), &outcome, events).await?;
            return Ok(Self::disposition_for(&rec, outcome));
        }
        let (executor, process_manager) = self.resolve_executor(ctx)?;

        if rec.status != ToolExecutionStatus::Running {
            rec.start(ctx.runtime_id, self.clock.now())
                .map_err(|e| ToolHostError::Internal(e.to_string()))?;
            rec.execution_backend = Some(format!("{:?}", executor.kind()).to_lowercase());
            // From here on a crash leaves a `Running` record: resumed as
            // `NeedsIntervention` for anything that may have side effects.
            self.commit(ctx, &rec, std::mem::take(&mut events)).await?;
        }

        let tctx = ToolExecContext {
            executor,
            workspace_root: ctx.workspace.root.clone(),
            session_id: ctx.session_id,
            turn_id: ctx.turn_id,
            runtime_id: ctx.runtime_id,
            tool_execution_id: rec.id,
            cancel: ctx.cancel.clone(),
            limits: self.config.limits,
            output: OutputSink::none(),
            process_manager,
            redactor: Arc::clone(&self.redactor),
            background: self.background_host(),
            promotions: self.promotions(),
        };
        // Checkpoints (ADR 0021): the single pre-image hook of the
        // file-mutation path. Fail-open by contract.
        let mutation = self.file_hook.as_ref().and_then(|_| {
            reg.tool()
                .file_effect(&args, std::path::Path::new(&ctx.workspace.root))
                .map(|effect| FileMutation {
                    session_id: ctx.session_id,
                    turn_id: ctx.turn_id,
                    tool_execution_id: rec.id,
                    tool_name: reg.meta().name.clone(),
                    workspace_root: std::path::PathBuf::from(&ctx.workspace.root),
                    effect,
                })
        });
        if let (Some(hook), Some(m)) = (&self.file_hook, &mutation) {
            hook.before_mutation(m).await;
        }
        // Files the call names, reported on success for on-demand instruction
        // activation (docs/architecture/memory.md).
        let touched = touched_relative(
            &reg.tool()
                .touched_paths(&args, std::path::Path::new(&ctx.workspace.root)),
            std::path::Path::new(&ctx.workspace.root),
        );
        let body = self.run_body(ctx, reg, args, tctx, rec.id).await;
        if let (Some(hook), Some(m)) = (&self.file_hook, &mutation) {
            hook.after_mutation(m).await;
        }
        let (mut outcome, exit_status) = self.outcome_from_body(body).await;
        if outcome.status == ToolOutcomeStatus::Succeeded {
            outcome.touched_paths = touched;
        }
        if let Some(code) = outcome.error_code.as_deref() {
            tracing::info!(tool = %reg.meta().name, code, status = ?outcome.status, "tool call ended without success");
        }
        rec.exit_status = exit_status;
        self.finish(ctx, rec.clone(), &outcome, Vec::new()).await?;
        Ok(ToolDisposition::Completed(outcome))
    }

    async fn run_body(
        &self,
        ctx: &ToolInvocationContext,
        reg: &RegisteredTool,
        args: Value,
        mut tctx: ToolExecContext,
        id: ToolExecutionId,
    ) -> BodyResult {
        let meta = reg.meta();
        let child = ctx.cancel.child_token();
        tctx.cancel = child.clone();
        let (tx, mut rx) = mpsc::channel::<OutputChunk>(256);
        tctx.output = OutputSink::new(tx);
        let mut publisher =
            OutputPublisher::new(self, ctx, id, meta.mode == ExecutionMode::LongRunning);
        let started = Instant::now();

        let fut = AssertUnwindSafe(reg.tool().execute(args, &tctx)).catch_unwind();
        tokio::pin!(fut);
        let deadline = tokio::time::sleep(meta.timeout.max);
        tokio::pin!(deadline);
        let mut tick = tokio::time::interval(self.config.output_flush_interval);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        let mut stop: Option<Stop> = None;
        let mut give_up_at: Option<tokio::time::Instant> = None;
        let result = loop {
            tokio::select! {
                r = &mut fut => break Some(r),
                Some(chunk) = rx.recv() => {
                    publisher.push(&chunk);
                    if publisher.should_flush() {
                        publisher.flush().await;
                    }
                }
                _ = tick.tick() => publisher.flush().await,
                () = &mut deadline, if stop.is_none() => {
                    stop = Some(Stop::Timeout);
                    child.cancel();
                    give_up_at = Some(tokio::time::Instant::now() + self.config.cancel_grace);
                }
                () = ctx.cancel.cancelled(), if stop.is_none() => {
                    stop = Some(Stop::Cancel);
                    child.cancel();
                    give_up_at = Some(tokio::time::Instant::now() + self.config.cancel_grace);
                }
                () = wait_until(give_up_at) => break None,
            }
        };
        let ended = match result {
            Some(Ok(Ok(out))) => Ended::Output(out),
            Some(Ok(Err(e))) => Ended::Error(e),
            Some(Err(_panic)) => Ended::Panicked,
            None => Ended::GaveUp,
        };
        while let Ok(chunk) = rx.try_recv() {
            publisher.push(&chunk);
        }
        publisher.flush().await;
        if publisher.dropped_bytes() > 0 {
            tracing::debug!(
                dropped = publisher.dropped_bytes(),
                "live output events capped"
            );
        }
        BodyResult {
            ended,
            stop,
            elapsed: started.elapsed(),
        }
    }

    async fn outcome_from_body(&self, body: BodyResult) -> (ToolOutcome, Option<i32>) {
        let ms = u64::try_from(body.elapsed.as_millis()).unwrap_or(u64::MAX);
        let b = self.outcome_builder();
        let stop_status = body.stop.map(|s| match s {
            Stop::Timeout => (
                ToolOutcomeStatus::TimedOut,
                "tool.timed_out",
                "the call exceeded its time limit and was stopped",
            ),
            Stop::Cancel => (
                ToolOutcomeStatus::Cancelled,
                "tool.cancelled",
                "the call was cancelled",
            ),
        });
        let mut exit_status = None;
        let outcome = match (body.ended, stop_status) {
            (Ended::Output(mut out), stop) => {
                exit_status = out.exit_status;
                let (status, code) = match stop {
                    Some((status, code, msg)) => {
                        out.is_error = true;
                        out.text = format!("[{msg}]\n{}", out.text);
                        (status, Some(code.to_owned()))
                    }
                    None => {
                        let status = out.status.unwrap_or(if out.is_error {
                            ToolOutcomeStatus::Failed
                        } else {
                            ToolOutcomeStatus::Succeeded
                        });
                        let code = (status != ToolOutcomeStatus::Succeeded).then(|| {
                            match out.exit_status {
                                Some(c) if c != 0 => "tool.nonzero_exit",
                                _ => "tool.failed",
                            }
                            .to_owned()
                        });
                        (status, code)
                    }
                };
                b.output_outcome(out, status, code, ms).await
            }
            (Ended::Error(e), stop) => match stop {
                Some((status, code, msg)) => b.message_outcome(status, code, msg, ms),
                None => b.message_outcome(e.status(), &e.code(), &e.to_string(), ms),
            },
            (Ended::Panicked, _) => b.message_outcome(
                ToolOutcomeStatus::Failed,
                "tool.panicked",
                "the tool crashed while running",
                ms,
            ),
            (Ended::GaveUp, stop) => {
                let (status, code, msg) = stop.unwrap_or((
                    ToolOutcomeStatus::Failed,
                    "tool.failed",
                    "the tool did not finish",
                ));
                b.message_outcome(status, code, msg, ms)
            }
        };
        (outcome, exit_status)
    }

    // ---- resume --------------------------------------------------------

    pub(crate) async fn resume_impl(
        &self,
        id: ToolExecutionId,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let _guard = self.locks.lock(id).await;
        // Read under the lock: a concurrent resume that already ran the call
        // has committed its terminal state by now.
        let rec = self.tool_repo.get(&id).await.map_err(|e| match e {
            PortError::NotFound { .. } => ToolHostError::NotFound(id),
            other => ToolHostError::from(other),
        })?;
        self.resume_record(rec, &ctx).await
    }

    async fn resume_record(
        &self,
        rec: ToolExecution,
        ctx: &ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        if rec.session_id != ctx.session_id {
            return Err(ToolHostError::ForeignExecution(rec.id));
        }
        match rec.status {
            ToolExecutionStatus::Completed
            | ToolExecutionStatus::Failed
            | ToolExecutionStatus::Denied
            | ToolExecutionStatus::Cancelled => {
                let outcome = self.load_outcome(&rec).await;
                Ok(Self::disposition_for(&rec, outcome))
            }
            ToolExecutionStatus::Requested | ToolExecutionStatus::AwaitingApproval => {
                self.resume_pending(rec, ctx).await
            }
            ToolExecutionStatus::Running => self.resume_running(rec, ctx).await,
        }
    }

    /// Re-establish `(tool, args, request)` of a stored record, or fail the
    /// record (model-visible) when that is no longer possible.
    async fn reload(
        &self,
        rec: &ToolExecution,
        ctx: &ToolInvocationContext,
    ) -> Result<Result<(RegisteredTool, Value, PermissionRequest), (String, String)>, ToolHostError>
    {
        let Some(reg) = self.registry.get_by_id(&rec.tool_id) else {
            return Ok(Err((
                "tool.unavailable".to_owned(),
                "the tool is no longer available".to_owned(),
            )));
        };
        let args = match self.load_args(rec).await {
            Ok(a) => a,
            Err(ToolHostError::Port(PortError::Corrupt(_))) => {
                return Ok(Err((
                    "tool.arguments_unavailable".to_owned(),
                    "the recorded arguments could not be read".to_owned(),
                )));
            }
            Err(e) => return Err(e),
        };
        match self.prepare(&reg, &args, ctx) {
            Ok(req) => Ok(Ok((reg, args, req))),
            Err(m) => Ok(Err(("tool.invalid_arguments".to_owned(), m))),
        }
    }

    async fn resume_pending(
        &self,
        rec: ToolExecution,
        ctx: &ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        if ctx.cancel.is_cancelled() {
            if let Some(aid) = rec.approval_id
                && let Err(e) = self.broker.cancel(aid, self.clock.now()).await
            {
                tracing::warn!(error = %e, "could not cancel the pending approval");
            }
            let outcome = self.outcome_builder().message_outcome(
                ToolOutcomeStatus::Cancelled,
                "tool.cancelled",
                "the call was cancelled before it ran",
                0,
            );
            self.finish(ctx, rec.clone(), &outcome, Vec::new()).await?;
            return Ok(Self::disposition_for(&rec, outcome));
        }
        let (reg, args, req) = match self.reload(&rec, ctx).await? {
            Ok(t) => t,
            Err((code, message)) => return self.fail_record(ctx, rec, &code, &message).await,
        };
        let auth = match rec.approval_id {
            Some(aid) => {
                // A non-blocking look at the approval: an already-cancelled
                // token makes `wait_for_resolution` return at once when the
                // approval is still pending.
                let probe = CancellationToken::new();
                probe.cancel();
                match self.broker.wait_for_resolution(aid, &probe).await {
                    Ok(resolved) => resolved.into_authorization(),
                    Err(PermissionError::WaitCancelled) => {
                        return Ok(ToolDisposition::AwaitingApproval {
                            tool_execution_id: rec.id,
                            approval_id: aid,
                        });
                    }
                    Err(e) => return Err(ToolHostError::Permission(e.to_string())),
                }
            }
            None => self
                .broker
                .authorize(req.clone(), &self.auth_context(rec.id, ctx))
                .await
                .map_err(|e| ToolHostError::Permission(e.to_string()))?,
        };
        self.apply_authorization(rec, &reg, args, req, auth, ctx, Vec::new(), false)
            .await
    }

    async fn resume_running(
        &self,
        rec: ToolExecution,
        ctx: &ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let class = rec.side_effect_class;
        if class.may_have_external_effects() {
            // The body may have run (fully or partly) and there is no recorded
            // result. Running it again could repeat the side effect.
            tracing::warn!(
                tool_execution_id = %rec.id,
                class = ?class,
                "interrupted tool call needs intervention; not re-executing"
            );
            return Ok(ToolDisposition::NeedsIntervention {
                tool_execution_id: rec.id,
                reason: format!(
                    "the call was interrupted while running and has no recorded result; \
                     its side-effect class ({class:?}) may have changed external state, \
                     so it is not re-executed automatically"
                ),
            });
        }
        // Read-only classes: re-running is harmless, but only with a fresh
        // authorization.
        let (reg, args, req) = match self.reload(&rec, ctx).await? {
            Ok(t) => t,
            Err((code, message)) => return self.fail_record(ctx, rec, &code, &message).await,
        };
        let auth = self
            .broker
            .authorize(req.clone(), &self.auth_context(rec.id, ctx))
            .await
            .map_err(|e| ToolHostError::Permission(e.to_string()))?;
        match auth {
            Authorization::Granted { permit, .. } => {
                self.run_granted(rec, &reg, args, &req, permit, ctx, Vec::new())
                    .await
            }
            _ => {
                self.fail_record(
                    ctx,
                    rec,
                    "permission.reauthorization_failed",
                    "the interrupted call could not be re-authorized, so it was not re-run",
                )
                .await
            }
        }
    }

    async fn fail_record(
        &self,
        ctx: &ToolInvocationContext,
        rec: ToolExecution,
        code: &str,
        message: &str,
    ) -> Result<ToolDisposition, ToolHostError> {
        let outcome =
            self.outcome_builder()
                .message_outcome(ToolOutcomeStatus::Failed, code, message, 0);
        self.finish(ctx, rec.clone(), &outcome, Vec::new()).await?;
        Ok(Self::disposition_for(&rec, outcome))
    }

    /// `Rejected` when the body never ran (and the call was not merely
    /// cancelled), `Completed` otherwise.
    fn disposition_for(rec: &ToolExecution, outcome: ToolOutcome) -> ToolDisposition {
        if rec.started_at.is_none() && outcome.status != ToolOutcomeStatus::Cancelled {
            ToolDisposition::Rejected(outcome)
        } else {
            ToolDisposition::Completed(outcome)
        }
    }
}

/// Sleep until `at`, or forever when there is no deadline.
async fn wait_until(at: Option<tokio::time::Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending::<()>().await,
    }
}

/// `paths` relative to `root`, `/`-separated; paths outside the root are
/// dropped.
fn touched_relative(paths: &[std::path::PathBuf], root: &std::path::Path) -> Vec<String> {
    let mut out: Vec<String> = paths
        .iter()
        .filter_map(|p| p.strip_prefix(root).ok())
        .map(|rel| {
            rel.components()
                .map(|c| c.as_os_str().to_string_lossy())
                .collect::<Vec<_>>()
                .join("/")
        })
        .filter(|rel| !rel.is_empty())
        .collect();
    out.dedup();
    out
}
