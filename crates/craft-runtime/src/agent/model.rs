//! One model round trip: streaming (or complete) call, attempt records,
//! retries, usage and cancellation.
//!
//! Every provider **attempt** gets its own durable [`ProviderInvocation`]
//! record (PRD 04 §3.7): a retry never overwrites the failed attempt, it
//! creates the next one in the chain (`attempt + 1`,
//! `original_invocation_id`). The record is created *before* the request is
//! sent (status `Sent`), so a crash leaves an identifiable in-flight attempt
//! that resume closes as failed.

use std::time::Duration;

use craft_application::ports::ToolSpec;
use craft_domain::entities::{
    ArtifactRef, CapturePolicy, ErrorInfo, FinishReason as DomainFinish, ProviderInvocation,
    ProviderUsage, RetryReason, TokenUsage, UsageRecord,
};
use craft_domain::events::EventPayload;
use craft_domain::events::payloads::{
    ProviderFirstTokenPayload, ProviderInvocationCancelledPayload,
    ProviderInvocationCompletedPayload, ProviderInvocationFailedPayload,
    ProviderInvocationStartedPayload, ProviderRequestPreparedPayload, ProviderRequestSentPayload,
    ProviderRetryScheduledPayload,
};
use craft_domain::state::ProviderInvocationStatus;
use craft_observability::metrics::catalog;
use craft_provider::{
    CallContext, ChatRequest, ChatResponse, FinishReason, GenerationParams, ProviderError,
    ProviderErrorKind, StreamAccumulator, StreamEvent, ToolChoice, Usage, UsageSource,
    normalize_item,
};
use futures::StreamExt;
use serde_json::{Value, json};
use tracing::Instrument;

use super::assistant::AssistantStream;
use super::hooks::CaptureKind;
use super::stop::{Flow, Stop};
use super::turn::{TurnRun, forced};
use crate::context::BuiltContext;

/// A tool call as the model wrote it. Untrusted.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ParsedCall {
    pub name: String,
    pub arguments: Value,
}

/// What a successful round trip produced.
#[derive(Debug)]
pub(crate) struct ModelOutput {
    pub calls: Vec<ParsedCall>,
    pub has_text: bool,
}

enum AttemptResult {
    Done(Box<ChatResponse>),
    Failed(ProviderError),
    Cancelled,
}

enum StreamEnd {
    Finished,
    Cancelled,
    Failed(ProviderError),
}

fn internal<E: std::fmt::Display>(e: E) -> Stop {
    Stop::failed("internal_error", e.to_string(), false)
}

fn map_finish(reason: FinishReason, raw: Option<&str>) -> DomainFinish {
    match reason {
        FinishReason::Stop => DomainFinish::Stop,
        FinishReason::Length => DomainFinish::Length,
        FinishReason::ToolCalls => DomainFinish::ToolCalls,
        FinishReason::ContentFilter => DomainFinish::ContentFilter,
        FinishReason::Refusal => DomainFinish::Other("refusal".to_owned()),
        FinishReason::Other => DomainFinish::Other(raw.unwrap_or("other").to_owned()),
    }
}

fn to_tokens(u: &Usage) -> TokenUsage {
    TokenUsage {
        input_tokens: u.input_tokens,
        output_tokens: u.output_tokens,
        cached_input_tokens: u.cache_read_tokens.unwrap_or(0),
        reasoning_tokens: u.reasoning_tokens.unwrap_or(0),
    }
}

fn retry_reason(e: &ProviderError) -> RetryReason {
    match e.kind() {
        ProviderErrorKind::RateLimited { .. } => RetryReason::RateLimited,
        ProviderErrorKind::Timeout => RetryReason::Timeout,
        ProviderErrorKind::Server { status } if *status == 529 || *status == 503 => {
            RetryReason::Overloaded
        }
        ProviderErrorKind::Server { .. } => RetryReason::ServerError,
        ProviderErrorKind::Network | ProviderErrorKind::StreamInterrupted => RetryReason::Transport,
        _ => RetryReason::Other,
    }
}

fn is_retryable(e: &ProviderError) -> bool {
    // A garbled response (for example truncated tool-call arguments) is worth
    // one more attempt even though the provider crate does not classify it so.
    e.is_retryable() || matches!(e.kind(), ProviderErrorKind::ResponseParse)
}

impl TurnRun<'_> {
    fn make_request(&self, built: &BuiltContext) -> ChatRequest {
        let mut req = ChatRequest::new(self.model.clone(), built.messages.clone());
        if !built.system.is_empty() {
            req.system = Some(built.system.clone());
        }
        if self.supports_tools {
            req.tools = built.tools.clone();
        }
        req.tool_choice = ToolChoice::Auto;
        req.params = GenerationParams {
            temperature: self.session.config.temperature,
            max_tokens: self.window.max_output_tokens,
            reasoning_effort: if self.supports_reasoning {
                self.session
                    .config
                    .reasoning_effort
                    .or(self.profile.reasoning_effort)
            } else {
                None
            },
            ..GenerationParams::default()
        };
        req.metadata.insert(
            "session_id".to_owned(),
            Value::String(self.io.session_id.to_string()),
        );
        req.metadata.insert(
            "turn_id".to_owned(),
            Value::String(self.io.turn_id.to_string()),
        );
        req
    }

    /// Invoke the model for `built`, retrying under the runner's policy.
    pub(crate) async fn call_model(
        &mut self,
        built: &BuiltContext,
        _specs: &[ToolSpec],
    ) -> Flow<ModelOutput> {
        let request = self.make_request(built);
        let mut chain: Option<(ProviderInvocation, RetryReason, u64)> =
            self.interrupted_attempt.take().map(|failed| {
                // Found in flight on resume: the new attempt is its retry.
                (failed, RetryReason::Other, 0)
            });
        let mut tries: u32 = 0;
        loop {
            self.check_cancelled()?;
            tries += 1;
            let mut inv = self.new_attempt(chain.take(), &request)?;
            inv.context = Some(built.accounting);
            self.attempt_started(&mut inv, &request).await?;
            let span = tracing::info_span!(
                "provider.call",
                invocation_id = %inv.id,
                attempt = inv.attempt,
                provider = %self.provider_id,
                model = %self.model,
                streaming = self.streaming,
                trace_id = %self.io.trace_id,
            );
            let started = std::time::Instant::now();
            let result = self
                .run_attempt(&request, &mut inv)
                .instrument(span)
                .await?;
            self.r.count(
                &catalog::PROVIDER_REQUESTS_TOTAL,
                &[self.provider_id.as_str(), self.model.as_str()],
            );
            self.r.observe(
                &catalog::PROVIDER_REQUEST_DURATION_SECONDS,
                &[self.provider_id.as_str(), self.model.as_str()],
                started.elapsed().as_secs_f64(),
            );
            match result {
                AttemptResult::Done(resp) => {
                    self.attempt_completed(&mut inv, &resp, built).await?;
                    let calls = resp
                        .tool_calls()
                        .into_iter()
                        .map(|(_, name, args)| ParsedCall {
                            name: name.to_owned(),
                            arguments: args.clone(),
                        })
                        .collect();
                    return Ok(ModelOutput {
                        calls,
                        has_text: !resp.text().trim().is_empty(),
                    });
                }
                AttemptResult::Cancelled => {
                    let now = self.io.now();
                    inv.cancel(now).map_err(internal)?;
                    self.io
                        .put_invocation(&inv, Some(ProviderInvocationStatus::Sent))
                        .await?;
                    self.io
                        .publish(vec![EventPayload::ProviderInvocationCancelled(
                            ProviderInvocationCancelledPayload {
                                invocation_id: inv.id,
                                reason: Some("turn interrupted".to_owned()),
                            },
                        )])
                        .await?;
                    return Err(Stop::Interrupted);
                }
                AttemptResult::Failed(err) => {
                    let retryable = is_retryable(&err);
                    self.attempt_failed(&mut inv, &err).await?;
                    self.r.count(
                        &catalog::PROVIDER_FAILURES_TOTAL,
                        &[self.provider_id.as_str(), err.kind().label()],
                    );
                    if !(retryable && tries < self.r.config.retry.max_attempts()) {
                        return Err(Stop::failed(
                            format!("provider.{}", err.kind().label()),
                            self.r.redactor.redact_str(&err.to_string()).into_owned(),
                            err.is_retryable(),
                        ));
                    }
                    let mut delay = self.r.config.retry.delay_for(tries);
                    if let Some(after) = err.retry_after() {
                        delay = delay.max(after);
                    }
                    let backoff_ms = u64::try_from(delay.as_millis()).unwrap_or(u64::MAX);
                    let reason = retry_reason(&err);
                    self.io
                        .publish(vec![EventPayload::ProviderRetryScheduled(
                            ProviderRetryScheduledPayload {
                                failed_invocation_id: inv.id,
                                original_invocation_id: inv
                                    .original_invocation_id
                                    .unwrap_or(inv.id),
                                next_attempt: inv.attempt.saturating_add(1),
                                reason,
                                policy: self.r.config.retry_policy_name.clone(),
                                backoff_ms,
                            },
                        )])
                        .await?;
                    self.r.count(
                        &catalog::PROVIDER_RETRIES_TOTAL,
                        &[self.provider_id.as_str()],
                    );
                    self.sleep_or_cancel(delay).await?;
                    chain = Some((inv, reason, backoff_ms));
                }
            }
        }
    }

    async fn sleep_or_cancel(&self, delay: Duration) -> Flow<()> {
        tokio::select! {
            biased;
            () = self.cancel.cancelled() => Err(Stop::Interrupted),
            () = tokio::time::sleep(delay) => Ok(()),
        }
    }

    fn new_attempt(
        &self,
        chain: Option<(ProviderInvocation, RetryReason, u64)>,
        request: &ChatRequest,
    ) -> Flow<ProviderInvocation> {
        let now = self.io.now();
        let mut inv = match chain {
            None => ProviderInvocation::start(
                self.io.session_id,
                self.io.execution_id,
                self.provider_id.clone(),
                self.model.clone(),
                json!({
                    "streaming": self.streaming,
                    "temperature": request.params.temperature,
                    "max_tokens": request.params.max_tokens,
                    "tool_count": request.tools.len(),
                    "message_count": request.messages.len(),
                }),
                now,
            ),
            Some((failed, reason, backoff_ms)) => failed
                .retry_after_failure(
                    reason,
                    self.r.config.retry_policy_name.clone(),
                    backoff_ms,
                    now,
                )
                .map_err(internal)?,
        };
        inv.turn_id = Some(self.io.turn_id);
        inv.runtime_id = Some(self.io.token.runtime_id);
        inv.trace_id = Some(self.io.trace_id);
        inv.span_id = Some(self.io.span_id);
        Ok(inv)
    }

    /// Create the attempt record (status `Sent`) and announce it.
    async fn attempt_started(
        &mut self,
        inv: &mut ProviderInvocation,
        request: &ChatRequest,
    ) -> Flow<()> {
        let policy = self.session.capture_policy;
        let mut normalized: Option<ArtifactRef> = None;
        let mut raw: Option<ArtifactRef> = None;
        if let Some(hook) = &self.r.capture
            && policy.captures_normalized_payloads()
        {
            let body = self
                .r
                .redactor
                .redact_value(&serde_json::to_value(request).unwrap_or(Value::Null));
            normalized = hook
                .capture(
                    self.io.session_id,
                    inv.id,
                    CaptureKind::NormalizedRequest,
                    body.clone(),
                )
                .await;
            if policy.captures_raw_payloads() {
                raw = hook
                    .capture(self.io.session_id, inv.id, CaptureKind::RawRequest, body)
                    .await;
            }
        }
        let now = self.io.now();
        inv.mark_prepared(normalized.clone(), now)
            .map_err(internal)?;
        inv.mark_sent(now).map_err(internal)?;
        if raw.is_some() {
            inv.attach_raw_payloads(policy, raw, None)
                .map_err(internal)?;
        }
        self.io.put_invocation(inv, None).await?;
        self.io
            .publish(vec![
                EventPayload::ProviderInvocationStarted(ProviderInvocationStartedPayload {
                    invocation_id: inv.id,
                    execution_id: self.io.execution_id,
                    provider_id: self.provider_id.clone(),
                    model_id: self.model.clone(),
                    attempt: inv.attempt,
                    original_invocation_id: inv.original_invocation_id,
                }),
                EventPayload::ProviderRequestPrepared(ProviderRequestPreparedPayload {
                    invocation_id: inv.id,
                    normalized_request: if policy == CapturePolicy::Minimal {
                        None
                    } else {
                        normalized
                    },
                    message_count: u32::try_from(request.messages.len()).unwrap_or(u32::MAX),
                    tool_count: u32::try_from(request.tools.len()).unwrap_or(u32::MAX),
                }),
                EventPayload::ProviderRequestSent(ProviderRequestSentPayload {
                    invocation_id: inv.id,
                    endpoint_id: None,
                }),
            ])
            .await?;
        Ok(())
    }

    async fn on_first_token(&mut self, inv: &mut ProviderInvocation) -> Flow<()> {
        let now = self.io.now();
        inv.mark_first_token(now).map_err(internal)?;
        self.io
            .publish(vec![EventPayload::ProviderFirstToken(
                ProviderFirstTokenPayload {
                    invocation_id: inv.id,
                    time_to_first_token_ms: inv.time_to_first_token_ms.unwrap_or(0),
                },
            )])
            .await?;
        Ok(())
    }

    async fn run_attempt(
        &mut self,
        request: &ChatRequest,
        inv: &mut ProviderInvocation,
    ) -> Flow<AttemptResult> {
        let ctx = self
            .call_context(self.cancel.child_token(), &inv.id.to_string())
            .with_timeout(self.r.config.provider_call_timeout);
        if self.streaming {
            self.run_stream(request, &ctx, inv).await
        } else {
            self.run_complete(request, &ctx).await
        }
    }

    async fn run_complete(
        &mut self,
        request: &ChatRequest,
        ctx: &CallContext,
    ) -> Flow<AttemptResult> {
        let cancel = self.cancel.clone();
        let grace = self.r.config.cancel_grace;
        let call = self.r.provider.complete(request.clone(), ctx);
        match forced(&cancel, grace, call).await {
            None => Ok(AttemptResult::Cancelled),
            Some(Err(e)) if e.is_cancelled() && cancel.is_cancelled() => {
                Ok(AttemptResult::Cancelled)
            }
            Some(Err(e)) => Ok(AttemptResult::Failed(e)),
            Some(Ok(resp)) => {
                let text = resp.text();
                if !text.trim().is_empty() {
                    self.assistant_whole(&text).await?;
                }
                Ok(AttemptResult::Done(Box::new(resp)))
            }
        }
    }

    async fn run_stream(
        &mut self,
        request: &ChatRequest,
        ctx: &CallContext,
        inv: &mut ProviderInvocation,
    ) -> Flow<AttemptResult> {
        let cancel = self.cancel.clone();
        let grace = self.r.config.cancel_grace;
        let opened = forced(&cancel, grace, self.r.provider.stream(request.clone(), ctx)).await;
        let mut stream = match opened {
            None => return Ok(AttemptResult::Cancelled),
            Some(Err(e)) if e.is_cancelled() && cancel.is_cancelled() => {
                return Ok(AttemptResult::Cancelled);
            }
            Some(Err(e)) => return Ok(AttemptResult::Failed(e)),
            Some(Ok(s)) => s,
        };
        let mut acc = StreamAccumulator::new();
        let mut asst: Option<AssistantStream> = None;
        let mut first_token = false;
        let flush_every = self.r.config.flush.max_interval;

        let end = loop {
            let deadline = asst.as_ref().and_then(|a| a.flush_deadline(flush_every));
            let next = tokio::select! {
                biased;
                () = cancel.cancelled() => break StreamEnd::Cancelled,
                () = async {
                    match deadline {
                        Some(d) => tokio::time::sleep_until(d).await,
                        None => std::future::pending::<()>().await,
                    }
                } => {
                    if let Some(a) = asst.as_mut() {
                        self.assistant_flush(a).await?;
                    }
                    continue;
                }
                item = stream.next() => item,
            };
            let Some(item) = next else {
                break StreamEnd::Finished;
            };
            let event = match normalize_item(item) {
                Ok(ev) => ev,
                Err(e) if e.is_cancelled() && cancel.is_cancelled() => break StreamEnd::Cancelled,
                Err(e) => break StreamEnd::Failed(e),
            };
            let is_content = matches!(
                event,
                StreamEvent::TextDelta { .. }
                    | StreamEvent::ToolCallDelta { .. }
                    | StreamEvent::ReasoningSummaryDelta { .. }
            );
            if is_content && !first_token {
                first_token = true;
                self.on_first_token(inv).await?;
            }
            if let StreamEvent::TextDelta { text } = &event
                && !text.is_empty()
            {
                if asst.is_none() {
                    asst = Some(self.assistant_begin().await?);
                }
                if let Some(a) = asst.as_mut() {
                    self.assistant_push(a, text).await?;
                }
            }
            if let Err(e) = acc.push(event) {
                break StreamEnd::Failed(e);
            }
        };
        // Dropping the stream closes the connection (PRD 01 §11.4).
        drop(stream);

        match end {
            StreamEnd::Finished => match acc.finish() {
                Ok(resp) => {
                    let text = resp.text();
                    match asst {
                        Some(a) => {
                            self.assistant_complete(a, &text).await?;
                        }
                        None if !text.trim().is_empty() => {
                            self.assistant_whole(&text).await?;
                        }
                        None => {}
                    }
                    Ok(AttemptResult::Done(Box::new(resp)))
                }
                Err(e) => {
                    self.fail_partial(asst, &e).await?;
                    Ok(AttemptResult::Failed(e))
                }
            },
            StreamEnd::Cancelled => {
                if let Some(a) = asst {
                    self.assistant_interrupt(a, "cancelled").await?;
                }
                Ok(AttemptResult::Cancelled)
            }
            StreamEnd::Failed(e) => {
                self.fail_partial(asst, &e).await?;
                Ok(AttemptResult::Failed(e))
            }
        }
    }

    async fn fail_partial(&mut self, asst: Option<AssistantStream>, e: &ProviderError) -> Flow<()> {
        if let Some(a) = asst {
            let info = ErrorInfo::new(
                format!("provider.{}", e.kind().label()),
                self.r.redactor.redact_str(&e.to_string()).into_owned(),
            );
            self.assistant_fail(a, info).await?;
        }
        Ok(())
    }

    async fn attempt_failed(
        &mut self,
        inv: &mut ProviderInvocation,
        e: &ProviderError,
    ) -> Flow<()> {
        let now = self.io.now();
        let mut info = ErrorInfo::new(
            format!("provider.{}", e.kind().label()),
            self.r.redactor.redact_str(&e.to_string()).into_owned(),
        );
        if is_retryable(e) {
            info = info.retryable();
        }
        inv.fail(info.clone(), e.status(), ProviderUsage::default(), now)
            .map_err(internal)?;
        self.io
            .put_invocation(inv, Some(ProviderInvocationStatus::Sent))
            .await?;
        self.io
            .publish(vec![EventPayload::ProviderInvocationFailed(
                ProviderInvocationFailedPayload {
                    invocation_id: inv.id,
                    error: info,
                    http_status: e.status(),
                    attempt: inv.attempt,
                },
            )])
            .await?;
        Ok(())
    }

    async fn attempt_completed(
        &mut self,
        inv: &mut ProviderInvocation,
        resp: &ChatResponse,
        built: &BuiltContext,
    ) -> Flow<()> {
        let now = self.io.now();
        let (usage, tokens) = match &resp.usage {
            Some(u) if u.source == UsageSource::Reported => {
                let t = to_tokens(u);
                self.r
                    .context
                    .counter()
                    .observe(built.input_tokens, t.input_tokens);
                (ProviderUsage::reported(t), t)
            }
            other => {
                let counter = self.r.context.counter();
                let mut out = counter.count_text(&resp.text());
                for (_, name, args) in resp.tool_calls() {
                    out = out
                        .saturating_add(counter.count_text(name))
                        .saturating_add(counter.count_text(&args.to_string()));
                }
                let t = other.as_ref().map_or(
                    TokenUsage {
                        input_tokens: built.input_tokens,
                        output_tokens: out,
                        ..TokenUsage::default()
                    },
                    to_tokens,
                );
                (ProviderUsage::estimated(t), t)
            }
        };
        let finish = map_finish(resp.finish_reason, resp.raw_finish_reason.as_deref());
        inv.provider_request_id = resp.request_id.clone();
        if let Some(hook) = &self.r.capture
            && self.session.capture_policy.captures_normalized_payloads()
        {
            let body = self
                .r
                .redactor
                .redact_value(&serde_json::to_value(resp).unwrap_or(Value::Null));
            inv.normalized_response = hook
                .capture(
                    self.io.session_id,
                    inv.id,
                    CaptureKind::NormalizedResponse,
                    body.clone(),
                )
                .await;
            if self.session.capture_policy.captures_raw_payloads() {
                let raw = hook
                    .capture(self.io.session_id, inv.id, CaptureKind::RawResponse, body)
                    .await;
                inv.attach_raw_payloads(self.session.capture_policy, None, raw)
                    .map_err(internal)?;
            }
        }
        inv.complete(finish.clone(), usage, now).map_err(internal)?;
        self.io
            .put_invocation(inv, Some(ProviderInvocationStatus::Sent))
            .await?;
        self.io
            .publish(vec![EventPayload::ProviderInvocationCompleted(
                ProviderInvocationCompletedPayload {
                    invocation_id: inv.id,
                    finish_reason: finish,
                    usage,
                    latency_ms: inv.latency_ms.unwrap_or(0),
                    time_to_first_token_ms: inv.time_to_first_token_ms,
                },
            )])
            .await?;

        self.usage = self.usage.saturating_add(tokens);
        let price = self
            .r
            .cost
            .as_ref()
            .and_then(|c| c.price(&self.provider_id, &self.model, &tokens));
        let cost = price.as_ref().map_or(0, |p| p.cost_micro_usd);
        self.cost_micro_usd = self.cost_micro_usd.saturating_add(cost);
        let labels_in = [self.provider_id.as_str(), self.model.as_str(), "input"];
        let labels_out = [self.provider_id.as_str(), self.model.as_str(), "output"];
        self.r.count_by(
            &catalog::PROVIDER_TOKENS_TOTAL,
            &labels_in,
            tokens.input_tokens as f64,
        );
        self.r.count_by(
            &catalog::PROVIDER_TOKENS_TOTAL,
            &labels_out,
            tokens.output_tokens as f64,
        );
        if let Some(sink) = &self.r.usage_sink {
            let record = UsageRecord {
                session_id: self.io.session_id,
                turn_id: Some(self.io.turn_id),
                runtime_id: Some(self.io.token.runtime_id),
                provider_id: self.provider_id.clone(),
                model_id: self.model.clone(),
                tokens,
                cost_micro_usd: cost,
                duration_ms: inv.latency_ms.unwrap_or(0),
                recorded_at: now,
                price_source: price.map(|p| p.source),
            };
            if let Err(e) = sink.record_usage(record, Some(inv.id)).await {
                // Usage reporting is accounting, not correctness.
                tracing::warn!(error = %e, "usage not recorded");
            }
        }
        Ok(())
    }
}
