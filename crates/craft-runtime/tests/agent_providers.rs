//! Provider interaction: attempt records, retries, failures, usage, capture
//! policy.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support_agent;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use craft_domain::entities::{ArtifactRef, CapturePolicy, ItemPayload, RetryReason, TokenUsage};
use craft_domain::events::EventType;
use craft_domain::ids::{ArtifactId, ProviderInvocationId, SessionId};
use craft_domain::state::{ItemStatus, ProviderInvocationStatus};
use craft_provider_testing::provider::{MockError, MockResponse, MockStreamChunk, MockedProvider};
use craft_runtime::agent::{CaptureKind, PayloadCapture};
use craft_runtime::seam::TurnEnd;
use support_agent::{ScriptedToolHost, World, WorldOptions};

#[tokio::test(start_paused = true)]
async fn provider_error_is_retried_with_separate_attempt_records() {
    let provider = MockedProvider::builder()
        .scenario()
        .fail_with(MockError::Server { status: 500 })
        .scenario()
        .fail_with(MockError::RateLimited { retry_after: None })
        .scenario()
        .respond_with(MockResponse::text("finally").usage_tokens(5, 2))
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("hi").await;

    assert_eq!(w.run().await, TurnEnd::Completed);

    // Three attempts, each its own record; the failed ones are untouched by
    // the retry (ADR 0010 section 4).
    let invs = w.invocations().await;
    assert_eq!(invs.len(), 3);
    assert_eq!(
        invs.iter().map(|i| i.attempt).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    assert_eq!(invs[0].status, ProviderInvocationStatus::Failed);
    assert_eq!(invs[1].status, ProviderInvocationStatus::Failed);
    assert_eq!(invs[2].status, ProviderInvocationStatus::Completed);
    assert!(invs[0].error.as_ref().unwrap().retryable);
    assert_eq!(invs[0].error.as_ref().unwrap().code, "provider.server");
    assert_eq!(
        invs[1].error.as_ref().unwrap().code,
        "provider.rate_limited"
    );
    // The retry chain is visible: original id and per-attempt retry info.
    assert_eq!(invs[0].original_invocation_id, None);
    assert_eq!(invs[1].original_invocation_id, Some(invs[0].id));
    assert_eq!(invs[2].original_invocation_id, Some(invs[0].id));
    let r1 = invs[1].retry.as_ref().unwrap();
    assert_eq!(r1.previous_invocation_id, invs[0].id);
    assert_eq!(r1.reason, RetryReason::ServerError);
    assert!(r1.backoff_ms > 0);
    assert_eq!(
        invs[2].retry.as_ref().unwrap().reason,
        RetryReason::RateLimited
    );
    assert_eq!(w.count_events(EventType::ProviderRetryScheduled), 2);
    assert_eq!(w.count_events(EventType::ProviderInvocationFailed), 2);
    assert_eq!(w.count_events(EventType::ProviderInvocationStarted), 3);
    // Exactly one assistant message, from the successful attempt.
    let texts: Vec<_> = w
        .items()
        .await
        .into_iter()
        .filter_map(|i| match i.payload {
            ItemPayload::AssistantMessage(m) => Some(m.content.text().to_owned()),
            _ => None,
        })
        .collect();
    assert_eq!(texts, vec!["finally"]);
}

#[tokio::test(start_paused = true)]
async fn provider_failure_after_retries_fails_the_turn() {
    let provider = MockedProvider::builder()
        .scenario()
        .fail_with(MockError::Server { status: 500 })
        .repeat_forever()
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("hi").await;

    let end = w.run().await;
    let TurnEnd::Failed {
        code, retryable, ..
    } = end
    else {
        panic!("expected Failed, got {end:?}");
    };
    assert_eq!(code, "provider.server");
    assert!(retryable, "a 5xx is retryable at the turn level");
    // max_attempts = 3 in the test config.
    provider.assert_invocation_count(3);
    let invs = w.invocations().await;
    assert_eq!(invs.len(), 3);
    assert!(
        invs.iter()
            .all(|i| i.status == ProviderInvocationStatus::Failed)
    );
    // No retry is scheduled after the last attempt.
    assert_eq!(w.count_events(EventType::ProviderRetryScheduled), 2);
}

#[tokio::test(start_paused = true)]
async fn non_retryable_errors_do_not_retry() {
    let provider = MockedProvider::builder()
        .scenario()
        .fail_with(MockError::Authentication)
        .repeat_forever()
        .build()
        .unwrap();
    let w = World::new(provider.clone(), ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    let TurnEnd::Failed {
        code, retryable, ..
    } = w.run().await
    else {
        panic!("expected Failed");
    };
    assert_eq!(code, "provider.authentication");
    assert!(!retryable);
    provider.assert_invocation_count(1);
    assert_eq!(w.count_events(EventType::ProviderRetryScheduled), 0);
}

#[tokio::test(start_paused = true)]
async fn stream_failing_midway_keeps_the_partial_item_failed_and_retries() {
    let provider = MockedProvider::builder()
        .scenario()
        .stream_chunks([
            MockStreamChunk::text("partial te"),
            MockStreamChunk::error(MockError::StreamInterrupted),
        ])
        .scenario()
        .respond_with_text("complete text")
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);

    let items = w.items().await;
    let assistants: Vec<_> = items
        .iter()
        .filter(|i| matches!(i.payload, ItemPayload::AssistantMessage(_)))
        .collect();
    assert_eq!(assistants.len(), 2);
    assert_eq!(assistants[0].status, ItemStatus::Failed);
    assert_eq!(
        assistants[0].payload.streaming_text().unwrap().text(),
        "partial te",
        "partial content is kept un-finalized"
    );
    assert_eq!(assistants[1].status, ItemStatus::Completed);
    assert_eq!(w.count_events(EventType::ItemFailed), 1);
    let invs = w.invocations().await;
    assert_eq!(invs.len(), 2);
    assert_eq!(invs[0].status, ProviderInvocationStatus::Failed);
}

#[tokio::test]
async fn estimated_usage_is_recorded_when_the_provider_reports_none() {
    let provider = MockedProvider::builder()
        .without_default_usage()
        .respond_with(MockResponse::text("some answer text").no_usage())
        .build()
        .unwrap();
    let w = World::new(provider, ScriptedToolHost::new()).await;
    w.user_says("hello world").await;
    assert_eq!(w.run().await, TurnEnd::Completed);
    let inv = &w.invocations().await[0];
    assert!(inv.usage.reported.is_none());
    let est: TokenUsage = inv.usage.estimated.unwrap();
    assert!(est.input_tokens > 0 && est.output_tokens > 0);
    assert!(inv.usage.is_estimate());
}

#[derive(Debug, Default)]
struct RecordingCapture {
    calls: Mutex<Vec<CaptureKind>>,
}

#[async_trait]
impl PayloadCapture for RecordingCapture {
    async fn capture(
        &self,
        _session: SessionId,
        _invocation: ProviderInvocationId,
        kind: CaptureKind,
        body: serde_json::Value,
    ) -> Option<ArtifactRef> {
        // Bodies arrive redacted and structured.
        assert!(body.is_object());
        self.calls.lock().unwrap().push(kind);
        Some(ArtifactRef::new(ArtifactId::new()))
    }
}

async fn capture_world(
    policy: CapturePolicy,
    hook: Option<Arc<RecordingCapture>>,
) -> (World, Option<Arc<RecordingCapture>>) {
    let provider = MockedProvider::builder()
        .respond_with_text("ok")
        .build()
        .unwrap();
    let hook_clone = hook.clone();
    let w = World::with_options(
        provider,
        ScriptedToolHost::new(),
        WorldOptions {
            customize: Box::new(move |b| match hook {
                Some(h) => b.payload_capture(h),
                None => b,
            }),
            ..WorldOptions::default()
        },
    )
    .await;
    w.source.configure(|i| i.capture_policy = policy);
    (w, hook_clone)
}

#[tokio::test]
async fn capture_policy_minimal_never_records_content_refs() {
    let hook = Arc::new(RecordingCapture::default());
    let (w, hook) = capture_world(CapturePolicy::Minimal, Some(hook)).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);
    let inv = &w.invocations().await[0];
    assert!(inv.normalized_request.is_none() && inv.raw_request.is_none());
    assert!(inv.normalized_response.is_none() && inv.raw_response.is_none());
    assert!(hook.unwrap().calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn capture_policy_standard_stores_normalized_payloads_only() {
    let hook = Arc::new(RecordingCapture::default());
    let (w, hook) = capture_world(CapturePolicy::Standard, Some(hook)).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);
    let inv = &w.invocations().await[0];
    assert!(inv.normalized_request.is_some());
    assert!(inv.normalized_response.is_some());
    assert!(inv.raw_request.is_none() && inv.raw_response.is_none());
    let calls = hook.unwrap().calls.lock().unwrap().clone();
    assert_eq!(
        calls,
        vec![
            CaptureKind::NormalizedRequest,
            CaptureKind::NormalizedResponse
        ]
    );
}

#[tokio::test]
async fn capture_policy_diagnostic_attaches_raw_refs_only_with_a_hook() {
    // With a hook: raw refs are attached.
    let hook = Arc::new(RecordingCapture::default());
    let (w, _) = capture_world(CapturePolicy::Diagnostic, Some(hook)).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);
    let inv = &w.invocations().await[0];
    assert!(inv.raw_request.is_some() && inv.raw_response.is_some());

    // Without a hook: no references at all, and the turn still works.
    let (w, _) = capture_world(CapturePolicy::Diagnostic, None).await;
    w.user_says("hi").await;
    assert_eq!(w.run().await, TurnEnd::Completed);
    let inv = &w.invocations().await[0];
    assert!(inv.normalized_request.is_none() && inv.raw_request.is_none());
}
