//! One headless turn: subscribe, `turn.start`, follow the session's events
//! until the turn's final event, answer approval requests by the run's
//! policy, and build the result.
//!
//! Ownership: the turn belongs to the daemon. This loop only observes it and
//! acts through the protocol (`turn.interrupt` on Ctrl-C and `--max-turns`,
//! `turn.cancel` when an approval cannot be given, `permission.approve` /
//! `permission.reject`). After asking the daemon to stop the turn it waits a
//! bounded time ([`STOP_GRACE`]) for the final event, then reports what the
//! daemon says (`turn.get`). A second Ctrl-C stops waiting at once.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use craft_client::{Client, SessionEvent, SubscribeOptions};
use craft_protocol::events::{EventEnvelope, StreamUpdate};
use craft_protocol::ids::IdempotencyKey;
use craft_protocol::methods::TurnStartParams;
use futures::StreamExt;
use serde_json::{Value, json};

use super::policy::{Decision, HeadlessPolicy};
use super::schema::{
    AssistantLine, Cost, PermissionDenial, PermissionLine, ResultError, ResultLine, SCHEMA_VERSION,
    StreamEventLine, StreamLine, SystemLine, ToolResultLine, ToolUseLine, Usage, UserLine,
};
use crate::commands::params;
use crate::commands::stream::TURN_FINAL_EVENTS;
use crate::context::Ctx;
use crate::error::{CliError, ExitCode};

/// How long to wait for the final event after asking the daemon to stop.
pub const STOP_GRACE: Duration = Duration::from_secs(15);

/// Who decided approvals in this run (`decided_by` of permission lines).
const DECIDER: &str = "craft -p";

/// How a turn ended, from the run's point of view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// Completed.
    Success,
    /// Failed, or cancelled / interrupted by someone else.
    Failed,
    /// An approval nobody could give; the turn was cancelled.
    ApprovalRequired,
    /// `--max-turns` was reached; the turn was interrupted.
    MaxTurns,
    /// Ctrl-C; the turn was interrupted.
    Interrupted,
}

impl Outcome {
    /// The `subtype` of the result object.
    #[must_use]
    pub fn subtype(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "error_during_execution",
            Self::ApprovalRequired => "error_approval_required",
            Self::MaxTurns => "error_max_turns",
            Self::Interrupted => "interrupted",
        }
    }

    /// The process exit code.
    #[must_use]
    pub fn exit_code(self) -> ExitCode {
        match self {
            Self::Success => ExitCode::Ok,
            Self::Failed => ExitCode::TurnFailed,
            Self::ApprovalRequired => ExitCode::ApprovalRequired,
            Self::MaxTurns => ExitCode::MaxTurns,
            Self::Interrupted => ExitCode::Interrupted,
        }
    }
}

/// What the caller wants from one turn.
#[derive(Debug, Clone)]
pub struct TurnSpec {
    /// The session (`ses_...`).
    pub session_id: String,
    /// The user message.
    pub text: String,
    /// `--max-turns`.
    pub max_turns: Option<u32>,
    /// Emit `stream-json` lines while the turn runs.
    pub stream: bool,
    /// Also emit partial text deltas.
    pub include_partial: bool,
}

/// The finished turn.
#[derive(Debug, Clone)]
pub struct TurnReport {
    /// How it ended.
    pub outcome: Outcome,
    /// The result object.
    pub result: ResultLine,
}

/// Writes one `stream-json` line to stdout.
pub fn emit(ctx: &mut Ctx, line: &StreamLine) -> Result<(), CliError> {
    let mut text = serde_json::to_string(line)
        .map_err(|e| CliError::generic(format!("cannot serialise output: {e}")))?;
    text.push('\n');
    ctx.out.raw(&text)
}

fn text(value: &Value, path: &str) -> String {
    value
        .pointer(path)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned()
}

fn wire<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value) {
        Ok(Value::String(name)) => name,
        _ => String::new(),
    }
}

struct Follow<'a> {
    spec: &'a TurnSpec,
    policy: &'a HeadlessPolicy,
    turn_id: String,
    last_text: String,
    num_turns: u32,
    /// tool execution id → tool name.
    tools: HashMap<String, String>,
    decided: HashMap<String, String>,
    seen: HashSet<String>,
    denials: Vec<PermissionDenial>,
    forced: Option<(Outcome, String)>,
    stop_deadline: Option<tokio::time::Instant>,
}

impl Follow<'_> {
    fn line(&self, ctx: &mut Ctx, line: &StreamLine) -> Result<(), CliError> {
        if self.spec.stream {
            emit(ctx, line)?;
        }
        Ok(())
    }

    /// Asks the daemon to stop the turn (`interrupt`, or `cancel`), once.
    async fn stop(&mut self, client: &Client, cancel: bool, outcome: Outcome, why: String) {
        if self.forced.is_some() {
            return;
        }
        let request = json!({"turn_id": self.turn_id, "reason": why});
        let result = match params(request) {
            Ok(request) if cancel => client.turns().cancel(request).await.map(|_| ()),
            Ok(request) => client.turns().interrupt(request).await.map(|_| ()),
            Err(error) => {
                tracing::debug!(%error, "invalid stop request");
                Ok(())
            }
        };
        if let Err(error) = result {
            tracing::debug!(%error, "stopping the turn failed");
        }
        self.forced = Some((outcome, why));
        self.stop_deadline = Some(tokio::time::Instant::now() + STOP_GRACE);
    }

    /// Handles one durable event; returns the final status when the turn ended.
    async fn event(
        &mut self,
        ctx: &mut Ctx,
        client: &Client,
        event: EventEnvelope,
    ) -> Result<Option<String>, CliError> {
        if event.turn_id.as_ref().map(ToString::to_string).as_deref() != Some(&self.turn_id)
            || !self.seen.insert(event.event_id.to_string())
        {
            return Ok(None);
        }
        let payload = &event.payload;
        let session_id = self.spec.session_id.clone();
        let sequence = event.sequence;
        match event.event_type.as_str() {
            kind if TURN_FINAL_EVENTS.contains(&kind) => {
                let status = Some(text(payload, "/turn/status"))
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| kind.trim_start_matches("turn.").to_owned());
                return Ok(Some(status));
            }
            kind @ ("turn.queued" | "turn.started") => {
                let status = if kind == "turn.queued" {
                    "queued"
                } else {
                    "running"
                };
                self.line(
                    ctx,
                    &StreamLine::System(SystemLine::Status {
                        session_id,
                        turn_id: self.turn_id.clone(),
                        status: status.to_owned(),
                        event_sequence: sequence,
                    }),
                )?;
            }
            "item.created" | "item.started" | "item.completed" => {
                let item = &payload["item"];
                let kind = text(item, "/kind");
                if kind == "tool_call" {
                    let execution = text(item, "/payload/tool_execution_id");
                    if !execution.is_empty() {
                        self.tools
                            .insert(execution, text(item, "/payload/tool_name"));
                    }
                }
                if event.event_type == "item.completed" {
                    self.completed_item(ctx, item, sequence)?;
                }
            }
            "tool.execution.started" => {
                let execution = text(payload, "/tool_execution_id");
                if !execution.is_empty() {
                    self.tools.insert(execution, text(payload, "/tool_name"));
                }
            }
            "provider.invocation.started" => {
                if let Some(max) = self.spec.max_turns
                    && self.num_turns >= max
                {
                    let why = format!("craft -p: --max-turns {max} reached");
                    self.stop(client, false, Outcome::MaxTurns, why).await;
                }
            }
            "provider.invocation.completed" => self.num_turns += 1,
            "permission.requested" => {
                self.permission_requested(ctx, client, payload, sequence)
                    .await?
            }
            kind @ ("permission.approved" | "permission.rejected" | "permission.expired") => {
                let line =
                    self.permission_line(payload, kind.trim_start_matches("permission."), sequence);
                self.line(ctx, &StreamLine::Permission(line))?;
            }
            _ => {}
        }
        Ok(None)
    }

    fn completed_item(
        &mut self,
        ctx: &mut Ctx,
        item: &Value,
        sequence: u64,
    ) -> Result<(), CliError> {
        let session_id = self.spec.session_id.clone();
        let item_id = text(item, "/id");
        let turn_id = self.turn_id.clone();
        match text(item, "/kind").as_str() {
            "assistant_message" => {
                self.last_text = text(item, "/payload/text");
                let model = Some(text(item, "/payload/model")).filter(|m| !m.is_empty());
                self.line(
                    ctx,
                    &StreamLine::Assistant(AssistantLine {
                        session_id,
                        turn_id,
                        item_id,
                        text: self.last_text.clone(),
                        model,
                        event_sequence: sequence,
                    }),
                )
            }
            "tool_call" => self.line(
                ctx,
                &StreamLine::ToolUse(ToolUseLine {
                    session_id,
                    turn_id,
                    item_id,
                    tool_call_id: text(item, "/payload/tool_call_id"),
                    tool_name: text(item, "/payload/tool_name"),
                    input: item
                        .pointer("/payload/arguments")
                        .cloned()
                        .unwrap_or(Value::Null),
                    event_sequence: sequence,
                }),
            ),
            "tool_result" => self.line(
                ctx,
                &StreamLine::ToolResult(ToolResultLine {
                    session_id,
                    turn_id,
                    item_id,
                    tool_call_id: text(item, "/payload/tool_call_id"),
                    is_error: item
                        .pointer("/payload/is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    output: text(item, "/payload/output"),
                    truncated: item
                        .pointer("/payload/truncated")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    event_sequence: sequence,
                }),
            ),
            _ => Ok(()),
        }
    }

    fn permission_line(&self, payload: &Value, subtype: &str, sequence: u64) -> PermissionLine {
        let approval = &payload["approval"];
        let approval_id = text(approval, "/id");
        let execution = text(approval, "/tool_execution_id");
        let reason = self.decided.get(&approval_id).cloned();
        PermissionLine {
            subtype: subtype.to_owned(),
            session_id: self.spec.session_id.clone(),
            turn_id: self.turn_id.clone(),
            action: text(approval, "/action_description"),
            risk_level: text(approval, "/risk_level"),
            permissions: approval["requested_permissions"]
                .as_array()
                .map(|all| {
                    all.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
            tool_name: self.tools.get(&execution).cloned(),
            decided_by: (subtype != "requested" && reason.is_some()).then(|| DECIDER.to_owned()),
            reason: reason.filter(|_| subtype != "requested"),
            approval_id,
            event_sequence: sequence,
        }
    }

    async fn permission_requested(
        &mut self,
        ctx: &mut Ctx,
        client: &Client,
        payload: &Value,
        sequence: u64,
    ) -> Result<(), CliError> {
        let line = self.permission_line(payload, "requested", sequence);
        self.line(ctx, &StreamLine::Permission(line.clone()))?;
        let decision = if self.forced.is_some() {
            // The run is already ending: never approve anything more.
            Decision::Reject("craft -p: the run is ending".to_owned())
        } else {
            self.policy
                .decide(&line.permissions, line.tool_name.as_deref())
        };
        let (approve, comment) = match &decision {
            Decision::Approve(why) => (true, why.clone()),
            Decision::Reject(why) | Decision::Fail(why) => (false, why.clone()),
        };
        self.decided
            .insert(line.approval_id.clone(), comment.clone());
        let request = json!({"approval_id": line.approval_id, "comment": comment});
        let result = if approve {
            let mut request = request;
            request["scope"] = json!("once");
            client
                .permissions()
                .approve(params(request)?)
                .await
                .map(|_| ())
        } else {
            client
                .permissions()
                .reject(params(request)?)
                .await
                .map(|_| ())
        };
        if let Err(error) = result {
            // Someone else may have decided first; the daemon's events say
            // what happened. Never treat a failed decision as an approval.
            ctx.out.note(&format!(
                "could not decide approval {}: {error}",
                line.approval_id
            ));
        }
        if !approve {
            self.denials.push(PermissionDenial {
                approval_id: line.approval_id.clone(),
                tool_name: line.tool_name.clone(),
                action: line.action.clone(),
            });
        }
        if let Decision::Fail(why) = decision {
            let message = format!("approval required: {} ({why})", line.action);
            self.stop(client, true, Outcome::ApprovalRequired, message)
                .await;
        }
        Ok(())
    }

    fn stream_update(&self, ctx: &mut Ctx, update: &StreamUpdate) -> Result<(), CliError> {
        if !(self.spec.stream && self.spec.include_partial)
            || update.kind != "item.delta"
            || update.turn_id.as_ref().map(ToString::to_string).as_deref() != Some(&self.turn_id)
        {
            return Ok(());
        }
        let payload = &update.payload;
        if payload
            .get("field")
            .and_then(Value::as_str)
            .is_some_and(|field| field != "text")
        {
            return Ok(());
        }
        let item_id = update
            .item_id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| text(payload, "/item_id"));
        emit(
            ctx,
            &StreamLine::StreamEvent(StreamEventLine {
                event: "text_delta".to_owned(),
                session_id: self.spec.session_id.clone(),
                turn_id: self.turn_id.clone(),
                item_id,
                offset: payload.get("offset").and_then(Value::as_u64).unwrap_or(0),
                text: text(payload, "/delta"),
            }),
        )
    }

    fn connection(&self, ctx: &mut Ctx, state: &str, detail: String) -> Result<(), CliError> {
        ctx.out.note(&format!("connection {state}: {detail}"));
        self.line(
            ctx,
            &StreamLine::System(SystemLine::Connection {
                session_id: self.spec.session_id.clone(),
                state: state.to_owned(),
                detail,
            }),
        )
    }
}

/// Runs one turn and returns its report. Errors are failures to talk to the
/// daemon; a turn that fails is a report with a non-success outcome.
///
/// # Errors
/// Protocol failures before or while following the turn.
pub async fn run(
    ctx: &mut Ctx,
    client: &Client,
    policy: &HeadlessPolicy,
    spec: &TurnSpec,
) -> Result<TurnReport, CliError> {
    let request: TurnStartParams = params(json!({
        "session_id": spec.session_id,
        "input": {"text": spec.text},
    }))?;
    // Subscribe first (live from the head) so no event of the turn is missed.
    let mut sub = client
        .subscribe_session(request.session_id.clone(), SubscribeOptions::default())
        .await?;
    let key = IdempotencyKey::generate();
    let started_at = Instant::now();
    let started = match client
        .turns()
        .start(request)
        .idempotency_key(key.clone())
        .await
    {
        Ok(started) => started,
        Err(error) => {
            sub.close().await;
            let mut error = CliError::from(error);
            if matches!(error.code, ExitCode::Connection | ExitCode::Timeout) {
                error.hint = Some(format!(
                    "the turn may or may not have started (idempotency key {}); check with: \
                     craft turn list {}",
                    key.as_str(),
                    spec.session_id
                ));
            }
            return Err(error);
        }
    };
    let mut follow = Follow {
        spec,
        policy,
        turn_id: started.turn.id.to_string(),
        last_text: String::new(),
        num_turns: 0,
        tools: HashMap::new(),
        decided: HashMap::new(),
        seen: HashSet::new(),
        denials: Vec::new(),
        forced: None,
        stop_deadline: None,
    };
    follow.line(
        ctx,
        &StreamLine::User(UserLine {
            session_id: spec.session_id.clone(),
            turn_id: follow.turn_id.clone(),
            item_id: started.input_item.id.to_string(),
            text: spec.text.clone(),
        }),
    )?;

    let mut interrupt = Box::pin(crate::commands::interrupted());
    let mut interrupts = 0_u32;
    let mut final_status: Option<String> = None;
    let followed: Result<(), CliError> = async {
        loop {
            let deadline = follow.stop_deadline;
            let grace = async move {
                match deadline {
                    Some(at) => tokio::time::sleep_until(at).await,
                    None => std::future::pending::<()>().await,
                }
            };
            let item = tokio::select! {
                biased;
                () = &mut interrupt => {
                    interrupts += 1;
                    if interrupts > 1 {
                        ctx.out.note("stopped waiting; the turn may still be stopping in the daemon");
                        if follow.forced.is_none() {
                            follow.forced = Some((Outcome::Interrupted, "interrupted".to_owned()));
                        }
                        return Ok(());
                    }
                    ctx.out.note("interrupting the turn (press Ctrl-C again to stop waiting)");
                    follow
                        .stop(client, false, Outcome::Interrupted, "interrupted from craft -p (Ctrl-C)".to_owned())
                        .await;
                    interrupt = Box::pin(crate::commands::interrupted());
                    continue;
                }
                () = grace => {
                    ctx.out.note("the turn did not stop in time; reporting its current state");
                    return Ok(());
                }
                item = sub.next() => item,
            };
            let Some(item) = item else {
                return Err(CliError::connection(
                    "the event stream ended before the turn finished; it keeps running in the daemon",
                )
                .with_hint(format!("check it with: craft turn inspect {}", follow.turn_id)));
            };
            match item? {
                SessionEvent::Event(event) => {
                    if let Some(status) = follow.event(ctx, client, event).await? {
                        final_status = Some(status);
                        return Ok(());
                    }
                }
                SessionEvent::Stream(update) => follow.stream_update(ctx, &update)?,
                SessionEvent::Reconnecting { attempt, cause } => {
                    follow.connection(ctx, "reconnecting", format!("attempt {attempt}: {cause}"))?;
                }
                SessionEvent::Reconnected { resumed_after } => {
                    follow.connection(ctx, "reconnected", format!("resumed after sequence {resumed_after}"))?;
                }
                SessionEvent::Resynced { snapshot, .. } => {
                    follow.connection(
                        ctx,
                        "resynced",
                        format!("events up to sequence {} were skipped", snapshot.last_event_sequence),
                    )?;
                    // The final event may be among the skipped ones.
                    let turn = client
                        .turns()
                        .get(params(json!({"turn_id": follow.turn_id}))?)
                        .await?
                        .turn;
                    if turn.status.is_terminal() {
                        final_status = Some(wire(&turn.status));
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
    }
    .await;
    sub.close().await;
    followed?;
    let duration_ms = u64::try_from(started_at.elapsed().as_millis()).unwrap_or(u64::MAX);

    // The daemon's record is authoritative for status, usage and cost.
    let turn = client
        .turns()
        .get(params(json!({"turn_id": follow.turn_id}))?)
        .await
        .map(|r| r.turn)
        .ok();
    let status = turn
        .as_ref()
        .map(|t| wire(&t.status))
        .or(final_status)
        .unwrap_or_else(|| "unknown".to_owned());
    let completed = status == "completed";
    let (outcome, why) = match follow.forced.take() {
        Some((Outcome::ApprovalRequired, why)) => (Outcome::ApprovalRequired, Some(why)),
        Some((outcome, why)) if !completed => (outcome, Some(why)),
        _ if completed => (Outcome::Success, None),
        _ => (Outcome::Failed, None),
    };
    let error = match outcome {
        Outcome::Success => None,
        Outcome::Failed => Some(match turn.as_ref().and_then(|t| t.error.as_ref()) {
            Some(error) => ResultError {
                kind: wire(&error.kind),
                message: error.message.clone(),
            },
            None => ResultError {
                kind: ExitCode::TurnFailed.name().to_owned(),
                message: format!("the turn ended as {status}"),
            },
        }),
        other => Some(ResultError {
            kind: other.exit_code().name().to_owned(),
            message: why.unwrap_or_default(),
        }),
    };
    let usage = turn
        .as_ref()
        .and_then(|t| t.token_usage)
        .map(|u| Usage {
            input_tokens: u.input_tokens,
            output_tokens: u.output_tokens,
            cached_tokens: u.cached_tokens,
            reasoning_tokens: u.reasoning_tokens,
        })
        .unwrap_or_default();
    let cost = turn
        .as_ref()
        .and_then(|t| t.cost_usage.as_ref())
        .map(|c| Cost {
            currency: c.currency.clone(),
            micros: c.micros,
        });
    #[allow(clippy::cast_precision_loss)]
    let total_cost_usd = cost
        .as_ref()
        .filter(|c| c.currency.eq_ignore_ascii_case("USD"))
        .map(|c| c.micros as f64 / 1_000_000.0);
    let result = ResultLine {
        subtype: outcome.subtype().to_owned(),
        is_error: outcome != Outcome::Success,
        schema_version: SCHEMA_VERSION,
        session_id: spec.session_id.clone(),
        turn_id: follow.turn_id.clone(),
        status,
        result: follow.last_text.clone(),
        num_turns: follow.num_turns,
        duration_ms,
        usage,
        total_cost_usd,
        cost,
        permission_denials: follow.denials.clone(),
        error,
    };
    Ok(TurnReport { outcome, result })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outcomes_map_to_subtypes_and_exit_codes() {
        let cases = [
            (Outcome::Success, "success", 0),
            (Outcome::Failed, "error_during_execution", 10),
            (Outcome::ApprovalRequired, "error_approval_required", 11),
            (Outcome::MaxTurns, "error_max_turns", 12),
            (Outcome::Interrupted, "interrupted", 130),
        ];
        for (outcome, subtype, code) in cases {
            assert_eq!(outcome.subtype(), subtype);
            assert_eq!(outcome.exit_code().code(), code);
        }
    }
}
