//! [`RecordedProvider`]: a [`Provider`] that serves recorded responses in
//! order. It never opens a connection and needs no credentials: deterministic
//! simulation runs without network access.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use craft_domain::entities::{Metadata, ModelCapabilities, ModelInfo};
use craft_domain::names::{ModelId, ProviderId};
use craft_provider::{
    CallContext, ChatRequest, ChatResponse, ChatStream, ContentBlock, Provider,
    ProviderCapabilities, ProviderError, ProviderResult, StreamEvent,
};

use crate::script::RecordedResponse;

/// Error message when the recording has no further response.
pub const EXHAUSTED: &str =
    "replay: the recording has no further provider response (the replayed run diverged)";

/// Serves recorded responses in order.
pub struct RecordedProvider {
    id: ProviderId,
    responses: Mutex<VecDeque<RecordedResponse>>,
    calls: AtomicUsize,
}

impl std::fmt::Debug for RecordedProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RecordedProvider")
            .field("id", &self.id)
            .field("calls", &self.calls.load(Ordering::Relaxed))
            .finish_non_exhaustive()
    }
}

impl RecordedProvider {
    /// A provider reporting `id` (the original provider's id, so records
    /// compare) and serving `responses`.
    #[must_use]
    pub fn new(id: ProviderId, responses: Vec<RecordedResponse>) -> Self {
        Self {
            id,
            responses: Mutex::new(responses.into()),
            calls: AtomicUsize::new(0),
        }
    }

    /// Requests served so far (including failed ones).
    #[must_use]
    pub fn calls(&self) -> usize {
        self.calls.load(Ordering::Acquire)
    }

    /// Responses not served yet.
    #[must_use]
    pub fn remaining(&self) -> usize {
        self.lock().len()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, VecDeque<RecordedResponse>> {
        self.responses
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn next(&self, ctx: &CallContext) -> ProviderResult<ChatResponse> {
        self.calls.fetch_add(1, Ordering::AcqRel);
        if ctx.cancel.is_cancelled() {
            return Err(ProviderError::cancelled());
        }
        self.lock()
            .pop_front()
            .map(|r| r.response)
            .ok_or_else(|| ProviderError::invalid_request(EXHAUSTED))
    }

    fn info(&self, model: &ModelId) -> ModelInfo {
        ModelInfo {
            id: model.clone(),
            provider_id: self.id.clone(),
            display_name: format!("{model} (recorded)"),
            capabilities: ModelCapabilities {
                context_window: 1_000_000,
                max_output_tokens: None,
                tool_calling: true,
                streaming: true,
                image_input: true,
                reasoning: true,
                structured_output: true,
                provider_specific: Metadata::new(),
            },
        }
    }
}

/// The stream events that rebuild `response`.
#[must_use]
pub fn stream_events(response: &ChatResponse) -> Vec<ProviderResult<StreamEvent>> {
    let mut events = vec![Ok(StreamEvent::Start {
        id: response.id.clone(),
        model: Some(response.model.clone()),
        request_id: None,
    })];
    let mut index = 0u32;
    for block in &response.content {
        match block {
            ContentBlock::Text { text } => {
                events.push(Ok(StreamEvent::TextDelta { text: text.clone() }))
            }
            ContentBlock::ToolCall {
                id,
                name,
                arguments,
            } => {
                events.push(Ok(StreamEvent::ToolCallDelta {
                    index,
                    id: Some(id.clone()),
                    name: Some(name.clone()),
                    arguments_delta: arguments.to_string(),
                }));
                index += 1;
            }
            ContentBlock::Reasoning {
                text,
                signature,
                redacted_data,
            } => events.push(Ok(StreamEvent::ReasoningSummaryDelta {
                text: text.clone(),
                signature: signature.clone(),
                redacted_data: redacted_data.clone(),
            })),
            ContentBlock::ToolResult { .. } | ContentBlock::Image { .. } => {}
        }
    }
    if let Some(u) = &response.usage {
        events.push(Ok(StreamEvent::Usage(u.clone())));
    }
    events.push(Ok(StreamEvent::Finish {
        reason: response.finish_reason,
        raw_reason: response.raw_finish_reason.clone(),
    }));
    events
}

#[async_trait]
impl Provider for RecordedProvider {
    fn id(&self) -> &ProviderId {
        &self.id
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities {
            streaming: true,
            tool_calling: true,
            image_input: true,
            reasoning: true,
            structured_output: true,
            model_listing: false,
            stream_usage: true,
        }
    }

    async fn list_models(&self, _ctx: &CallContext) -> ProviderResult<Vec<ModelInfo>> {
        Ok(Vec::new())
    }

    async fn model_metadata(
        &self,
        model: &ModelId,
        _ctx: &CallContext,
    ) -> ProviderResult<ModelInfo> {
        Ok(self.info(model))
    }

    async fn complete(
        &self,
        _request: ChatRequest,
        ctx: &CallContext,
    ) -> ProviderResult<ChatResponse> {
        self.next(ctx)
    }

    async fn stream(&self, _request: ChatRequest, ctx: &CallContext) -> ProviderResult<ChatStream> {
        let response = self.next(ctx)?;
        Ok(ChatStream::from_items(stream_events(&response)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_provider::{FinishReason, StreamAccumulator};
    use serde_json::json;

    fn resp() -> ChatResponse {
        ChatResponse {
            id: None,
            model: "m".into(),
            content: vec![
                ContentBlock::text("hello"),
                ContentBlock::tool_call("c1", "get_time", json!({"tz": "UTC"})),
            ],
            finish_reason: FinishReason::ToolCalls,
            raw_finish_reason: None,
            usage: None,
            request_id: None,
            provider_metadata: Default::default(),
        }
    }

    #[test]
    fn stream_events_rebuild_the_response() {
        let mut acc = StreamAccumulator::new();
        for e in stream_events(&resp()) {
            acc.push(e.unwrap()).unwrap();
        }
        let back = acc.finish().unwrap();
        assert_eq!(back.text(), "hello");
        assert_eq!(back.finish_reason, FinishReason::ToolCalls);
        let calls = back.tool_calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, "get_time");
        assert_eq!(calls[0].2, &json!({"tz": "UTC"}));
    }

    #[tokio::test]
    async fn serves_in_order_then_fails_without_network() {
        let p = RecordedProvider::new(
            ProviderId::new("recorded").unwrap(),
            vec![RecordedResponse {
                invocation_id: None,
                response: resp(),
            }],
        );
        let ctx = CallContext::default();
        let r = p
            .complete(
                ChatRequest::new(ModelId::new("m").unwrap(), Vec::new()),
                &ctx,
            )
            .await
            .unwrap();
        assert_eq!(r.text(), "hello");
        let e = p
            .complete(
                ChatRequest::new(ModelId::new("m").unwrap(), Vec::new()),
                &ctx,
            )
            .await
            .unwrap_err();
        assert!(!e.is_retryable());
        assert_eq!(p.calls(), 2);
        assert_eq!(p.remaining(), 0);
    }
}
