//! Persistence helpers: records, events, outcomes, atomic commits.

use std::time::Duration;

use bytes::Bytes;
use craft_application::ports::{
    AppendOptions, PortError, ToolHostError, ToolInvocationContext, ToolOutcome, ToolOutcomeStatus,
    WriteBatch,
};
use craft_domain::entities::{
    ArtifactRef, ErrorInfo, PermissionDecisionRecord, PolicyEffect, ToolExecution,
};
use craft_domain::events::payloads::{
    PermissionEvaluatedPayload, ToolExecutionCancelledPayload, ToolExecutionCompletedPayload,
    ToolExecutionFailedPayload, ToolExecutionStartedPayload,
};
use craft_domain::events::{EventPayload, NewEvent};
use craft_domain::ids::{ArtifactId, ToolExecutionId};
use craft_permissions::{Decision, Evaluation};
use serde_json::Value;

use super::ToolRuntime;
use super::outcome::truncate_utf8;
use crate::registry::RegisteredTool;
use crate::runtime::ArgumentRecording;

/// Media type of a stored outcome.
const OUTCOME_MEDIA_TYPE: &str = "application/vnd.craft.tool-outcome+json";
/// Longest summary of the input placed in `tool.execution.started`.
const INPUT_SUMMARY_BYTES: usize = 240;

pub(crate) fn effect_of(decision: Decision) -> PolicyEffect {
    match decision {
        Decision::Allow => PolicyEffect::Allow,
        Decision::Deny => PolicyEffect::Deny,
        Decision::Ask => PolicyEffect::Ask,
    }
}

impl ToolRuntime {
    // ---- events ----

    pub(crate) fn event(
        &self,
        ctx: &ToolInvocationContext,
        payload: EventPayload,
    ) -> Result<NewEvent, ToolHostError> {
        let mut e = NewEvent::new(
            ctx.session_id,
            payload,
            ctx.correlation_id,
            ctx.causation_id.unwrap_or_default(),
            self.clock.now(),
        )
        .map_err(|e| ToolHostError::Internal(e.to_string()))?
        .with_turn(ctx.turn_id);
        if let Some(f) = ctx.principal.fencing {
            e = e.with_runtime(f.runtime_id, f.generation);
        } else {
            e.runtime_id = Some(ctx.runtime_id);
        }
        if let Some(x) = ctx.execution_id {
            e = e.with_execution(x);
        }
        if let Some((t, s)) = ctx.trace {
            e = e.with_trace(t, s);
        }
        Ok(e)
    }

    pub(crate) fn started_payload(&self, rec: &ToolExecution) -> EventPayload {
        let summary = self.redactor.redact_value(&rec.input).to_string();
        EventPayload::ToolExecutionStarted(ToolExecutionStartedPayload {
            tool_execution_id: rec.id,
            tool_id: rec.tool_id.clone(),
            input_summary: truncate_utf8(&summary, INPUT_SUMMARY_BYTES).to_owned(),
        })
    }

    pub(crate) fn evaluated_payload(
        &self,
        id: ToolExecutionId,
        category: craft_domain::entities::PermissionCategory,
        eval: &Evaluation,
        requires_approval: bool,
    ) -> EventPayload {
        EventPayload::PermissionEvaluated(PermissionEvaluatedPayload {
            tool_execution_id: Some(id),
            category,
            decision: effect_of(eval.decision),
            policy_id: eval.matched_policy_ids.first().copied(),
            risk: Some(eval.risk_level),
            // Never the free-text explanation: it can contain the target.
            // A skill pre-approval names its skill: `SkillPreApproval(lint)`.
            reason: Some(eval.reason_code()),
            requires_approval,
        })
    }

    pub(crate) fn decision_record(&self, eval: &Evaluation) -> PermissionDecisionRecord {
        PermissionDecisionRecord {
            effect: effect_of(eval.decision),
            policy_id: eval.matched_policy_ids.first().copied(),
            risk: Some(eval.risk_level),
            reason: Some(eval.reason_code()),
            evaluated_at: eval.evaluated_at,
        }
    }

    // ---- records ----

    /// Create the in-memory record for a new call (status `Requested`).
    pub(crate) fn new_record(
        &self,
        id: ToolExecutionId,
        call_item: Option<craft_domain::ids::ItemId>,
        reg: &RegisteredTool,
        ctx: &ToolInvocationContext,
        input: Value,
        input_artifact: Option<ArtifactRef>,
    ) -> Result<ToolExecution, ToolHostError> {
        let meta = reg.meta();
        let mut rec = ToolExecution::request(
            ctx.session_id,
            ctx.turn_id,
            meta.id.clone(),
            input,
            self.clock.now(),
        );
        rec.id = id;
        rec.runtime_id = Some(ctx.runtime_id);
        rec.item_id = call_item;
        rec.execution_id = ctx.execution_id;
        rec.agent_id = Some(ctx.agent_id.clone());
        rec.tool_version = Some(meta.version.clone());
        rec.input_artifact = input_artifact;
        if let Some((t, s)) = ctx.trace {
            rec.trace_id = Some(t);
            rec.span_id = Some(s);
        }
        rec.classify(meta.side_effect)
            .map_err(|e| ToolHostError::Internal(e.to_string()))?;
        rec.set_replay_policy(meta.replay.clone())
            .map_err(|e| ToolHostError::Internal(e.to_string()))?;
        Ok(rec)
    }

    /// The input as it is stored in the record, plus the artifact holding the
    /// original when the record keeps a redacted copy.
    pub(crate) async fn record_input(
        &self,
        args: &Value,
    ) -> Result<(Value, Option<ArtifactRef>), ToolHostError> {
        if self.config.argument_recording == ArgumentRecording::Verbatim {
            return Ok((args.clone(), None));
        }
        let redacted = self.redactor.redact_value(args);
        if &redacted == args {
            return Ok((redacted, None));
        }
        let bytes = serde_json::to_vec(args).map_err(|e| ToolHostError::Internal(e.to_string()))?;
        let put = self
            .artifacts
            .put(Bytes::from(bytes), "application/json", self.clock.now())
            .await?;
        let r = ArtifactRef::with_hash(ArtifactId::new(), put.info.hash.as_str())
            .map_err(|e| ToolHostError::Internal(e.to_string()))?;
        Ok((redacted, Some(r)))
    }

    /// The arguments to execute: the original (artifact) when the record keeps
    /// a redacted copy, else the recorded input.
    pub(crate) async fn load_args(&self, rec: &ToolExecution) -> Result<Value, ToolHostError> {
        let Some(r) = &rec.input_artifact else {
            return Ok(rec.input.clone());
        };
        let hash = r
            .sha256
            .as_deref()
            .ok_or_else(|| PortError::Corrupt("input artifact has no hash".to_owned()))
            .and_then(|h| {
                craft_application::ports::ContentHash::new(h)
                    .map_err(|e| PortError::Corrupt(e.to_string()))
            })?;
        let bytes = self.artifacts.get(&hash).await?;
        serde_json::from_slice(&bytes)
            .map_err(|e| ToolHostError::Port(PortError::Corrupt(e.to_string())))
    }

    // ---- outcomes ----

    /// Store `outcome` as the record's recorded result.
    pub(crate) async fn store_outcome(
        &self,
        outcome: &ToolOutcome,
    ) -> Result<ArtifactRef, ToolHostError> {
        let bytes =
            serde_json::to_vec(outcome).map_err(|e| ToolHostError::Internal(e.to_string()))?;
        let put = self
            .artifacts
            .put(Bytes::from(bytes), OUTCOME_MEDIA_TYPE, self.clock.now())
            .await?;
        ArtifactRef::with_hash(ArtifactId::new(), put.info.hash.as_str())
            .map_err(|e| ToolHostError::Internal(e.to_string()))
    }

    /// The recorded outcome of a terminal record. Falls back to a minimal
    /// outcome rebuilt from the record when the blob is unavailable (the
    /// status and error are authoritative; only the output text is lost).
    pub(crate) async fn load_outcome(&self, rec: &ToolExecution) -> ToolOutcome {
        if let Some(r) = &rec.output_artifact
            && let Some(h) = r.sha256.as_deref()
            && let Ok(hash) = craft_application::ports::ContentHash::new(h)
        {
            match self.artifacts.get(&hash).await {
                Ok(bytes) => match serde_json::from_slice::<ToolOutcome>(&bytes) {
                    Ok(o) => return o,
                    Err(e) => tracing::warn!(error = %e, "stored tool outcome is unreadable"),
                },
                Err(e) => tracing::warn!(error = %e, "stored tool outcome is unavailable"),
            }
        }
        let status = match rec.status {
            craft_domain::state::ToolExecutionStatus::Completed => ToolOutcomeStatus::Succeeded,
            craft_domain::state::ToolExecutionStatus::Denied => ToolOutcomeStatus::Denied,
            craft_domain::state::ToolExecutionStatus::Cancelled => ToolOutcomeStatus::Cancelled,
            _ => ToolOutcomeStatus::Failed,
        };
        let (code, msg) = rec.error.as_ref().map_or_else(
            || (None, "recorded output is no longer available".to_owned()),
            |e| (Some(e.code.clone()), e.message.clone()),
        );
        let mut o = ToolOutcome::text(status, msg);
        o.error_code = code;
        o
    }

    // ---- commits ----

    fn append_options(ctx: &ToolInvocationContext) -> AppendOptions {
        ctx.principal
            .fencing
            .map_or_else(AppendOptions::default, AppendOptions::fenced)
    }

    /// Persist `rec` and `events` atomically, retrying transient failures.
    pub(crate) async fn commit(
        &self,
        ctx: &ToolInvocationContext,
        rec: &ToolExecution,
        payloads: Vec<EventPayload>,
    ) -> Result<(), ToolHostError> {
        let events = payloads
            .into_iter()
            .map(|p| self.event(ctx, p))
            .collect::<Result<Vec<_>, _>>()?;
        let attempts = self.config.commit_attempts.max(1);
        let mut last: Option<PortError> = None;
        for attempt in 0..attempts {
            let mut batch = WriteBatch::new().tool_execution(rec.clone());
            if !events.is_empty() {
                // Fresh event ids per attempt are unnecessary: a failed
                // commit applied nothing.
                batch =
                    batch.append_events(ctx.session_id, events.clone(), Self::append_options(ctx));
            }
            match self.uow.commit(batch).await {
                Ok(_) => return Ok(()),
                Err(e @ PortError::Unavailable(_)) if attempt + 1 < attempts => {
                    tracing::warn!(error = %e, attempt, "tool state commit failed; retrying");
                    tokio::time::sleep(Duration::from_millis(50 * u64::from(attempt + 1))).await;
                    last = Some(e);
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(last.map_or_else(
            || ToolHostError::Internal("commit failed".to_owned()),
            ToolHostError::from,
        ))
    }

    /// Move `rec` to the terminal state matching `outcome`, store the outcome,
    /// and commit with the matching event. `rec` must be in a state from
    /// which that transition is legal.
    pub(crate) async fn finish(
        &self,
        ctx: &ToolInvocationContext,
        mut rec: ToolExecution,
        outcome: &ToolOutcome,
        mut prefix_events: Vec<EventPayload>,
    ) -> Result<(), ToolHostError> {
        let now = self.clock.now();
        let artifact = self.store_outcome(outcome).await?;
        rec.output_artifact = Some(artifact.clone());
        let err = || {
            ErrorInfo::new(
                outcome
                    .error_code
                    .clone()
                    .unwrap_or_else(|| "tool.failed".to_owned()),
                truncate_utf8(&outcome.model_text, 500),
            )
        };
        let transition = match outcome.status {
            ToolOutcomeStatus::Succeeded => rec.complete(now),
            ToolOutcomeStatus::Denied => rec.deny(err(), now),
            ToolOutcomeStatus::Cancelled => rec.cancel(now),
            ToolOutcomeStatus::Failed | ToolOutcomeStatus::TimedOut => rec.fail(err(), now),
        };
        transition.map_err(|e| ToolHostError::Internal(e.to_string()))?;
        let payload = match outcome.status {
            ToolOutcomeStatus::Succeeded => {
                EventPayload::ToolExecutionCompleted(ToolExecutionCompletedPayload {
                    tool_execution_id: rec.id,
                    duration_ms: outcome.duration_ms,
                    truncated: outcome.truncated,
                    output_artifact_id: Some(artifact.artifact_id),
                })
            }
            ToolOutcomeStatus::Cancelled => {
                EventPayload::ToolExecutionCancelled(ToolExecutionCancelledPayload {
                    tool_execution_id: rec.id,
                    reason: outcome.error_code.clone(),
                })
            }
            _ => EventPayload::ToolExecutionFailed(ToolExecutionFailedPayload {
                tool_execution_id: rec.id,
                error: rec.error.clone().unwrap_or_else(err),
            }),
        };
        prefix_events.push(payload);
        debug_assert!(rec.status.is_terminal());
        self.commit(ctx, &rec, prefix_events).await?;
        self.record_terminal_metrics(&rec, outcome);
        Ok(())
    }
}
