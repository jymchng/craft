//! [`RecordedToolHost`]: a [`ToolHost`] that answers tool calls with their
//! recorded results and re-executes a tool **only** when the replay mode and
//! the tool's replay policy allow it (PRD 04 §11.6).
//!
//! | Situation | Result |
//! |---|---|
//! | mode is not `tool_reexecution`, or no live host | recorded result |
//! | `replay_recorded_result`, `never_reexecute`, `custom`, invalid for the class | recorded result |
//! | `reexecute_read_only` on a class without external effects | live execution through the normal host (its permission broker applies) |
//! | `reexecute_with_approval` on a class that may have external effects, without `allow_side_effects` | recorded result |
//! | `reexecute_with_approval` otherwise | a durable approval through the normal approval path; the turn parks; after approval the call runs through the normal host, after rejection it is denied |
//! | a call with no recorded counterpart | rejected, never executed (`replay.no_recorded_result`) |
//!
//! Every answered call is recorded as a tool invocation of the **replay**
//! execution (through the fenced gateway), marked with execution backend
//! `replay.recorded` or `replay.approval_gate`, so the replay is
//! inspectable and comparable like any execution.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_application::ports::{
    AppendOptions, Clock, ReplayRecords, ToolCallRequest, ToolDisposition, ToolHost, ToolHostError,
    ToolInvocationContext, ToolOutcome, ToolOutcomeStatus, ToolScope, ToolSpec, WorkerGateway,
};
use craft_domain::entities::{
    ErrorInfo, FencingToken, NewApprovalRequest, PermissionCategory, ReplayConfiguration,
    ReplayMode, ReplayPolicy,
    RiskLevel, ToolExecution,
};
use craft_domain::events::payloads::{
    ToolExecutionCompletedPayload, ToolExecutionFailedPayload, ToolExecutionStartedPayload,
};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::ToolExecutionId;
use craft_domain::names::ToolId;
use craft_domain::state::{ApprovalStatus, ToolExecutionStatus};
use serde_json::Value;

use crate::script::RecordedTool;

/// Execution backend of a call answered with its recorded result.
pub const RECORDED_BACKEND: &str = "replay.recorded";
/// Execution backend of an approval gate record.
pub const APPROVAL_GATE_BACKEND: &str = "replay.approval_gate";
/// Error code of a call that has no recorded counterpart.
pub const NO_RECORDED_RESULT: &str = "replay.no_recorded_result";

/// What to do with one call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolDecision {
    /// Return the recorded result.
    Recorded,
    /// Run it again through the live host.
    Reexecute,
    /// Ask for an approval first.
    ReexecuteAfterApproval,
}

/// The replay policy decision for a recorded invocation (pure).
#[must_use]
pub fn decide(
    mode: ReplayMode,
    config: &ReplayConfiguration,
    record: &ToolExecution,
    live_host: bool,
) -> ToolDecision {
    if mode != ReplayMode::ToolReexecution || !live_host {
        return ToolDecision::Recorded;
    }
    let policy = config
        .tool_policies
        .get(&record.tool_id)
        .cloned()
        .or_else(|| config.default_tool_policy.clone())
        .unwrap_or_else(|| record.effective_replay_policy());
    let class = record.side_effect_class;
    if class.validate_policy(&policy).is_err() {
        return ToolDecision::Recorded;
    }
    match policy {
        ReplayPolicy::ReexecuteReadOnly if !class.may_have_external_effects() => {
            ToolDecision::Reexecute
        }
        ReplayPolicy::ReexecuteWithApproval => {
            if class.may_have_external_effects() && !config.allow_side_effects {
                ToolDecision::Recorded
            } else {
                ToolDecision::ReexecuteAfterApproval
            }
        }
        _ => ToolDecision::Recorded,
    }
}

/// Answers tool calls of a replay.
pub struct RecordedToolHost {
    mode: ReplayMode,
    config: ReplayConfiguration,
    recorded: Mutex<Vec<(RecordedTool, bool)>>,
    inner: Option<Arc<dyn ToolHost>>,
    gateway: Arc<dyn WorkerGateway>,
    token: FencingToken,
    records: Arc<dyn ReplayRecords>,
    clock: Arc<dyn Clock>,
    specs: Vec<ToolSpec>,
    reexecuted: AtomicUsize,
}

impl std::fmt::Debug for RecordedToolHost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordedToolHost")
            .field("mode", &self.mode)
            .field("live_host", &self.inner.is_some())
            .finish_non_exhaustive()
    }
}

/// Construction parameters of [`RecordedToolHost`].
pub struct RecordedToolHostParts {
    /// Replay mode.
    pub mode: ReplayMode,
    /// Replay configuration (policies, `allow_side_effects`).
    pub config: ReplayConfiguration,
    /// Recorded invocations in request order.
    pub recorded: Vec<RecordedTool>,
    /// The live host, for policy-allowed re-execution and definitions.
    pub inner: Option<Arc<dyn ToolHost>>,
    /// Where tool definitions (model-facing names) come from; never used to
    /// execute. Normally the live host.
    pub catalog: Option<Arc<dyn ToolHost>>,
    /// The fenced gateway of the replay turn.
    pub gateway: Arc<dyn WorkerGateway>,
    /// The replay turn's fencing token.
    pub token: FencingToken,
    /// Control-plane reads (gate records on resume).
    pub records: Arc<dyn ReplayRecords>,
    /// Clock.
    pub clock: Arc<dyn Clock>,
}

impl std::fmt::Debug for RecordedToolHostParts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordedToolHostParts")
            .finish_non_exhaustive()
    }
}

/// Tool definitions offered to the model: the live host's, plus a minimal
/// definition for every recorded tool it does not offer (so recorded calls
/// stay callable even if the tool was removed since).
#[must_use]
pub fn definitions_for(
    inner: Option<&Arc<dyn ToolHost>>,
    recorded: &[RecordedTool],
) -> Vec<ToolSpec> {
    let mut specs: Vec<ToolSpec> = inner
        .map(|h| h.definitions(&ToolScope::default()))
        .unwrap_or_default();
    for r in recorded {
        if !specs.iter().any(|s| s.id == r.record.tool_id) {
            specs.push(ToolSpec {
                id: r.record.tool_id.clone(),
                name: r.record.tool_id.to_string(),
                description: "recorded tool (replay)".to_owned(),
                input_schema: serde_json::json!({"type": "object"}),
                version: r
                    .record
                    .tool_version
                    .clone()
                    .unwrap_or_else(|| "recorded".to_owned()),
            });
        }
    }
    specs.sort_by(|a, b| a.name.cmp(&b.name));
    specs
}

impl RecordedToolHost {
    /// Build the host.
    #[must_use]
    pub fn new(parts: RecordedToolHostParts) -> Self {
        let specs = definitions_for(
            parts.catalog.as_ref().or(parts.inner.as_ref()),
            &parts.recorded,
        );
        Self {
            mode: parts.mode,
            config: parts.config,
            recorded: Mutex::new(parts.recorded.into_iter().map(|r| (r, false)).collect()),
            inner: parts.inner,
            gateway: parts.gateway,
            token: parts.token,
            records: parts.records,
            clock: parts.clock,
            specs,
            reexecuted: AtomicUsize::new(0),
        }
    }

    /// Calls handed to the live host (re-executions).
    #[must_use]
    pub fn reexecutions(&self) -> usize {
        self.reexecuted.load(Ordering::Acquire)
    }

    /// Model-facing name -> tool id.
    #[must_use]
    pub fn names(&self) -> BTreeMap<ToolId, String> {
        self.specs
            .iter()
            .map(|s| (s.id.clone(), s.name.clone()))
            .collect()
    }

    fn tool_id_for(&self, name: &str) -> Option<ToolId> {
        self.specs
            .iter()
            .find(|s| s.name == name)
            .map(|s| s.id.clone())
            .or_else(|| ToolId::new(name).ok())
    }

    /// Take the recorded counterpart of a call: the first unconsumed
    /// invocation of the same tool with equal arguments, else the first
    /// unconsumed invocation of the same tool.
    fn take(&self, tool: &ToolId, args: &Value) -> Option<RecordedTool> {
        let mut rec = self
            .recorded
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let pos = rec
            .iter()
            .position(|(r, used)| !used && r.record.tool_id == *tool && r.record.input == *args)
            .or_else(|| {
                rec.iter()
                    .position(|(r, used)| !used && r.record.tool_id == *tool)
            })?;
        rec[pos].1 = true;
        Some(rec[pos].0.clone())
    }

    fn new_record(
        &self,
        id: ToolExecutionId,
        tool: ToolId,
        call: &ToolCallRequest,
        ctx: &ToolInvocationContext,
        template: Option<&ToolExecution>,
        backend: &str,
    ) -> ToolExecution {
        let now = self.clock.now();
        let mut rec = ToolExecution::request(
            ctx.session_id,
            ctx.turn_id,
            tool,
            call.arguments.clone(),
            now,
        );
        rec.id = id;
        rec.runtime_id = Some(ctx.runtime_id);
        rec.item_id = call.item_id;
        rec.execution_id = ctx.execution_id;
        rec.agent_id = Some(ctx.agent_id.clone());
        rec.execution_backend = Some(backend.to_owned());
        if let Some((t, s)) = ctx.trace {
            rec.trace_id = Some(t);
            rec.span_id = Some(s);
        }
        if let Some(src) = template {
            rec.tool_version.clone_from(&src.tool_version);
            let _ = rec.classify(src.side_effect_class);
            if let Some(p) = &src.replay_policy {
                let _ = rec.set_replay_policy(p.clone());
            }
        }
        rec
    }

    fn event(&self, ctx: &ToolInvocationContext, payload: EventPayload) -> Option<NewEvent> {
        let mut e = NewEvent::new(
            ctx.session_id,
            payload,
            ctx.correlation_id,
            ctx.causation_id.unwrap_or_default(),
            self.clock.now(),
        )
        .ok()?
        .with_turn(ctx.turn_id)
        .with_runtime(self.token.runtime_id, self.token.generation);
        if let Some(x) = ctx.execution_id {
            e = e.with_execution(x);
        }
        if let Some((t, s)) = ctx.trace {
            e = e.with_trace(t, s);
        }
        Some(e)
    }

    async fn persist(
        &self,
        rec: ToolExecution,
        expected: Option<ToolExecutionStatus>,
        events: Vec<NewEvent>,
    ) -> Result<(), ToolHostError> {
        self.gateway
            .put_tool_execution(&self.token, rec, expected)
            .await?;
        if !events.is_empty() {
            self.gateway
                .publish_events(&self.token, events, AppendOptions::default())
                .await?;
        }
        Ok(())
    }

    /// Record and return the recorded outcome.
    async fn answer_recorded(
        &self,
        id: ToolExecutionId,
        call: &ToolCallRequest,
        ctx: &ToolInvocationContext,
        recorded: &RecordedTool,
    ) -> Result<ToolDisposition, ToolHostError> {
        let now = self.clock.now();
        let mut rec = self.new_record(
            id,
            recorded.record.tool_id.clone(),
            call,
            ctx,
            Some(&recorded.record),
            RECORDED_BACKEND,
        );
        let mut events = Vec::new();
        events.extend(self.event(
            ctx,
            EventPayload::ToolExecutionStarted(ToolExecutionStartedPayload {
                tool_execution_id: id,
                tool_id: rec.tool_id.clone(),
                input_summary: "replayed from the recording".to_owned(),
            }),
        ));
        let o = &recorded.outcome;
        let res = match o.status {
            ToolOutcomeStatus::Succeeded => rec
                .start(ctx.runtime_id, now)
                .and_then(|()| rec.complete(now)),
            ToolOutcomeStatus::Denied => rec.deny(
                ErrorInfo::new(
                    o.error_code
                        .clone()
                        .unwrap_or_else(|| "permission.denied".to_owned()),
                    "denied in the recording",
                ),
                now,
            ),
            ToolOutcomeStatus::Cancelled => rec.cancel(now),
            _ => rec.start(ctx.runtime_id, now).and_then(|()| {
                rec.fail(
                    ErrorInfo::new(
                        o.error_code
                            .clone()
                            .unwrap_or_else(|| "tool.failed".to_owned()),
                        "failed in the recording",
                    ),
                    now,
                )
            }),
        };
        res.map_err(|e| ToolHostError::Internal(e.to_string()))?;
        let terminal = match rec.status {
            ToolExecutionStatus::Completed => {
                EventPayload::ToolExecutionCompleted(ToolExecutionCompletedPayload {
                    tool_execution_id: id,
                    duration_ms: 0,
                    truncated: o.truncated,
                    output_artifact_id: None,
                })
            }
            _ => EventPayload::ToolExecutionFailed(ToolExecutionFailedPayload {
                tool_execution_id: id,
                error: rec
                    .error
                    .clone()
                    .unwrap_or_else(|| ErrorInfo::new("tool.failed", "failed in the recording")),
            }),
        };
        events.extend(self.event(ctx, terminal));
        self.persist(rec, None, events).await?;
        let outcome = o.clone();
        Ok(if recorded.rejected {
            ToolDisposition::Rejected(outcome)
        } else {
            ToolDisposition::Completed(outcome)
        })
    }

    async fn gate(
        &self,
        id: ToolExecutionId,
        call: &ToolCallRequest,
        ctx: &ToolInvocationContext,
        recorded: &RecordedTool,
    ) -> Result<ToolDisposition, ToolHostError> {
        let now = self.clock.now();
        let mut rec = self.new_record(
            id,
            recorded.record.tool_id.clone(),
            call,
            ctx,
            Some(&recorded.record),
            APPROVAL_GATE_BACKEND,
        );
        let approval = self
            .gateway
            .request_approval(
                &self.token,
                NewApprovalRequest {
                    session_id: ctx.session_id,
                    turn_id: ctx.turn_id,
                    runtime_id: ctx.runtime_id,
                    tool_execution_id: Some(id),
                    requesting_agent: ctx.agent_id.clone(),
                    action_description: format!(
                        "replay: re-execute `{}` (side-effect class {:?})",
                        rec.tool_id, rec.side_effect_class
                    ),
                    risk_level: if rec.side_effect_class.may_have_external_effects() {
                        RiskLevel::High
                    } else {
                        RiskLevel::Medium
                    },
                    // The tool host does not expose a tool's permission categories;
                    // a re-execution of a call that may change state is presented
                    // conservatively as a write (the description names the tool).
                    requested_permissions: vec![PermissionCategory::FilesystemWrite],
                    request_payload_summary: format!(
                        "re-execution of recorded call {}",
                        recorded.record.id
                    ),
                    rule: ctx.principal.approval_rule.clone(),
                    expires_at: now + ctx.principal.approval_ttl,
                },
            )
            .await?;
        rec.approval_id = Some(approval.id);
        rec.await_approval(now)
            .map_err(|e| ToolHostError::Internal(e.to_string()))?;
        self.persist(rec, None, Vec::new()).await?;
        Ok(ToolDisposition::AwaitingApproval {
            tool_execution_id: id,
            approval_id: approval.id,
        })
    }

    async fn reexecute(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let inner = self.inner.as_ref().ok_or_else(|| {
            ToolHostError::Configuration("no live tool host for re-execution".to_owned())
        })?;
        self.reexecuted.fetch_add(1, Ordering::AcqRel);
        inner.begin(call, ctx).await
    }
}

#[async_trait]
impl ToolHost for RecordedToolHost {
    fn definitions(&self, _scope: &ToolScope) -> Vec<ToolSpec> {
        self.specs.clone()
    }

    async fn begin(
        &self,
        call: ToolCallRequest,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let id = call.tool_execution_id.unwrap_or_else(ToolExecutionId::new);
        let tool = self
            .tool_id_for(&call.tool_name)
            .ok_or_else(|| ToolHostError::Internal("invalid tool name".to_owned()))?;
        let Some(recorded) = self.take(&tool, &call.arguments) else {
            let now = self.clock.now();
            let mut rec = self.new_record(id, tool, &call, &ctx, None, RECORDED_BACKEND);
            let error = ErrorInfo::new(
                NO_RECORDED_RESULT,
                "the replayed model requested a call with no recorded counterpart; it was not executed",
            );
            rec.fail(error.clone(), now)
                .map_err(|e| ToolHostError::Internal(e.to_string()))?;
            let events = self
                .event(
                    &ctx,
                    EventPayload::ToolExecutionFailed(ToolExecutionFailedPayload {
                        tool_execution_id: id,
                        error,
                    }),
                )
                .into_iter()
                .collect();
            self.persist(rec, None, events).await?;
            return Ok(ToolDisposition::Rejected(
                ToolOutcome::text(
                    ToolOutcomeStatus::Failed,
                    "replay: this call has no recorded result and was not executed",
                )
                .with_code(NO_RECORDED_RESULT),
            ));
        };
        match decide(
            self.mode,
            &self.config,
            &recorded.record,
            self.inner.is_some(),
        ) {
            ToolDecision::Recorded => self.answer_recorded(id, &call, &ctx, &recorded).await,
            ToolDecision::Reexecute => self.reexecute(call, ctx).await,
            ToolDecision::ReexecuteAfterApproval => self.gate(id, &call, &ctx, &recorded).await,
        }
    }

    async fn resume(
        &self,
        tool_execution_id: ToolExecutionId,
        ctx: ToolInvocationContext,
    ) -> Result<ToolDisposition, ToolHostError> {
        let rec = self
            .records
            .tool_execution(&tool_execution_id)
            .await?
            .ok_or(ToolHostError::NotFound(tool_execution_id))?;
        if rec.session_id != ctx.session_id {
            return Err(ToolHostError::ForeignExecution(tool_execution_id));
        }
        let gate = rec.execution_backend.as_deref() == Some(APPROVAL_GATE_BACKEND);
        if !gate {
            // A live re-execution owns its record: let the live host resume it.
            if let Some(inner) = &self.inner
                && rec.execution_backend.as_deref() != Some(RECORDED_BACKEND)
            {
                return inner.resume(tool_execution_id, ctx).await;
            }
            // A recorded answer is terminal: return what was answered.
            let outcome = ToolOutcome::text(
                if rec.status == ToolExecutionStatus::Completed {
                    ToolOutcomeStatus::Succeeded
                } else {
                    ToolOutcomeStatus::Failed
                },
                "replay: recorded result (already delivered)",
            );
            return Ok(ToolDisposition::Completed(outcome));
        }
        if rec.status.is_terminal() {
            let outcome = ToolOutcome::text(
                ToolOutcomeStatus::Denied,
                "replay: the re-execution was not approved",
            )
            .with_code("permission.denied");
            return Ok(ToolDisposition::Rejected(outcome));
        }
        let approval_id = rec
            .approval_id
            .ok_or_else(|| ToolHostError::Internal("approval gate without approval".to_owned()))?;
        let approval = self.gateway.get_approval(&self.token, &approval_id).await?;
        let now = self.clock.now();
        match approval.status {
            ApprovalStatus::Pending => Ok(ToolDisposition::AwaitingApproval {
                tool_execution_id,
                approval_id,
            }),
            ApprovalStatus::Approved => {
                // The gate record documents the approval; the live host runs
                // the call under its own record and permission evaluation.
                let mut done = rec.clone();
                done.start(ctx.runtime_id, now)
                    .and_then(|()| done.complete(now))
                    .map_err(|e| ToolHostError::Internal(e.to_string()))?;
                self.persist(
                    done,
                    Some(ToolExecutionStatus::AwaitingApproval),
                    Vec::new(),
                )
                .await?;
                let call = ToolCallRequest {
                    call_id: format!("replay-{tool_execution_id}"),
                    tool_name: self
                        .specs
                        .iter()
                        .find(|s| s.id == rec.tool_id)
                        .map_or_else(|| rec.tool_id.to_string(), |s| s.name.clone()),
                    arguments: rec.input.clone(),
                    tool_execution_id: None,
                    item_id: rec.item_id,
                };
                self.reexecute(call, ctx).await
            }
            _ => {
                let mut denied = rec.clone();
                denied
                    .deny(
                        ErrorInfo::new("permission.denied", "the re-execution was not approved"),
                        now,
                    )
                    .map_err(|e| ToolHostError::Internal(e.to_string()))?;
                self.persist(
                    denied,
                    Some(ToolExecutionStatus::AwaitingApproval),
                    Vec::new(),
                )
                .await?;
                Ok(ToolDisposition::Rejected(
                    ToolOutcome::text(
                        ToolOutcomeStatus::Denied,
                        "replay: the re-execution was not approved",
                    )
                    .with_code("permission.denied"),
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_domain::clock::test_epoch;
    use craft_domain::entities::SideEffectClass;
    use craft_domain::ids::{SessionId, TurnId};

    fn rec(class: SideEffectClass) -> ToolExecution {
        let mut t = ToolExecution::request(
            SessionId::new(),
            TurnId::new(),
            ToolId::new("t").unwrap(),
            serde_json::json!({}),
            test_epoch(),
        );
        t.classify(class).unwrap();
        t
    }

    #[test]
    fn policy_matrix() {
        let cfg = ReplayConfiguration::default();
        let m = ReplayMode::ToolReexecution;
        // Only tool re-execution with a live host ever re-executes.
        assert_eq!(
            decide(
                ReplayMode::DeterministicSimulation,
                &cfg,
                &rec(SideEffectClass::PureReadOnly),
                true
            ),
            ToolDecision::Recorded
        );
        assert_eq!(
            decide(m, &cfg, &rec(SideEffectClass::PureReadOnly), false),
            ToolDecision::Recorded
        );
        assert_eq!(
            decide(m, &cfg, &rec(SideEffectClass::PureReadOnly), true),
            ToolDecision::Reexecute
        );
        // Unknown and recordable replay their result by default.
        assert_eq!(
            decide(m, &cfg, &rec(SideEffectClass::Unknown), true),
            ToolDecision::Recorded
        );
        assert_eq!(
            decide(m, &cfg, &rec(SideEffectClass::Recordable), true),
            ToolDecision::Recorded
        );
        // Side-effecting defaults to ReexecuteWithApproval but needs allow_side_effects.
        assert_eq!(
            decide(m, &cfg, &rec(SideEffectClass::SideEffecting), true),
            ToolDecision::Recorded
        );
        let allow = ReplayConfiguration {
            allow_side_effects: true,
            ..Default::default()
        };
        assert_eq!(
            decide(m, &allow, &rec(SideEffectClass::SideEffecting), true),
            ToolDecision::ReexecuteAfterApproval
        );
        // Irreversible never re-executes, whatever the override says.
        let mut force = allow.clone();
        force.default_tool_policy = Some(ReplayPolicy::ReexecuteWithApproval);
        assert_eq!(
            decide(m, &force, &rec(SideEffectClass::Irreversible), true),
            ToolDecision::Recorded
        );
        // A read-only override cannot bypass approval for a side-effecting tool.
        let mut ro = allow;
        ro.default_tool_policy = Some(ReplayPolicy::ReexecuteReadOnly);
        assert_eq!(
            decide(m, &ro, &rec(SideEffectClass::SideEffecting), true),
            ToolDecision::Recorded
        );
        // NeverReexecute wins.
        let mut never = ReplayConfiguration::default();
        never
            .tool_policies
            .insert(ToolId::new("t").unwrap(), ReplayPolicy::NeverReexecute);
        assert_eq!(
            decide(m, &never, &rec(SideEffectClass::PureReadOnly), true),
            ToolDecision::Recorded
        );
    }
}
