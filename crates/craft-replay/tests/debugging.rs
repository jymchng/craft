//! Timelines, traces and diagnostic export over a real turn (PRD 04 §12, §14,
//! §20.6).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

mod support;

use std::sync::Arc;

use craft_application::ports::{ArtifactStore, PageRequest, SpanStore};
use craft_application::services::debug::{TimelineQuery, TimelineSeverity};
use craft_application::services::{ExportRequest, ExportSection, Principal, Services};
use craft_domain::entities::{CapturePolicy, SideEffectClass};
use craft_domain::ids::{ExecutionId, SessionId};
use craft_observability::Redactor;
use craft_provider_testing::provider::{MockToolCall, MockedProvider};
use craft_replay::RedactingSanitizer;
use craft_runtime::seam::TurnEnd;
use support::{CountingToolHost, TIME_OUTPUT, World};
use tokio_util::sync::CancellationToken;

/// A credential-shaped dummy value assembled at run time (never a literal).
fn dummy_secret() -> String {
    format!("{}-{}-{}", "dummy", "export", "c0ffee0123456789abcdef")
}

async fn traced_session(w: &World, prompt: &str) -> (SessionId, ExecutionId) {
    let provider = MockedProvider::builder()
        .id("scripted")
        .model("test-model")
        .scenario()
        .respond_with_tool_calls([MockToolCall::new("c1", "get_time")])
        .done()
        .scenario()
        .respond_with_text("It is noon.")
        .done()
        .build()
        .unwrap();
    let session = w.new_session("debug").await;
    let turn = w.start_turn(session.id, prompt).await;
    let (end, exec) = w
        .drive(
            &w.normal_runner(Arc::new(provider)),
            session.id,
            turn,
            CancellationToken::new(),
        )
        .await;
    assert_eq!(end, TurnEnd::Completed);
    (session.id, exec)
}

async fn world() -> World {
    World::new(
        CountingToolHost::new(Arc::new(craft_domain::clock::SystemClock)).with_tool(
            "get_time",
            TIME_OUTPUT,
            SideEffectClass::PureReadOnly,
        ),
        "test-model",
    )
    .await
}

#[tokio::test]
async fn execution_timeline_filters_and_pages() {
    let w = world().await;
    let (session, exec) = traced_session(&w, "what time is it?").await;
    let debug = &w.services.debug;

    let all = debug
        .execution_timeline(
            w.owner(),
            &session,
            &TimelineQuery {
                limit: 500,
                ..TimelineQuery::default()
            },
        )
        .await
        .unwrap();
    assert!(all.entries.len() > 5, "{}", all.entries.len());
    assert!(all.next_cursor.is_none());
    assert!(
        all.entries
            .windows(2)
            .all(|p| p[0].sequence < p[1].sequence)
    );
    // Summaries never carry content.
    assert!(all.entries.iter().all(|e| !e.summary.contains("what time")));

    // Type pattern + tool filter.
    let tools = debug
        .execution_timeline(
            w.owner(),
            &session,
            &TimelineQuery {
                types: vec!["tool.*".into()],
                tools: vec!["get_time".into()],
                limit: 50,
                ..TimelineQuery::default()
            },
        )
        .await
        .unwrap();
    assert!(!tools.entries.is_empty());
    assert!(
        tools
            .entries
            .iter()
            .all(|e| e.event_type.starts_with("tool.") && e.tool.as_deref() == Some("get_time"))
    );

    // Provider entries know the provider and model.
    let providers = debug
        .execution_timeline(
            w.owner(),
            &session,
            &TimelineQuery {
                types: vec!["provider.*".into()],
                execution_ids: vec![exec],
                limit: 50,
                ..TimelineQuery::default()
            },
        )
        .await
        .unwrap();
    assert!(!providers.entries.is_empty());
    assert!(
        providers
            .entries
            .iter()
            .all(|e| e.model.as_deref() == Some("test-model"))
    );

    // Pagination: pages of 3 reassemble the full timeline, both directions.
    let mut paged = Vec::new();
    let mut cursor = None;
    loop {
        let p = debug
            .execution_timeline(
                w.owner(),
                &session,
                &TimelineQuery {
                    limit: 3,
                    cursor: cursor.clone(),
                    ..TimelineQuery::default()
                },
            )
            .await
            .unwrap();
        assert!(p.entries.len() <= 3);
        paged.extend(p.entries.iter().map(|e| e.sequence));
        match p.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    let full: Vec<_> = all.entries.iter().map(|e| e.sequence).collect();
    assert_eq!(paged, full);
    let mut back = Vec::new();
    let mut cursor = None;
    loop {
        let p = debug
            .execution_timeline(
                w.owner(),
                &session,
                &TimelineQuery {
                    limit: 4,
                    descending: true,
                    cursor: cursor.clone(),
                    ..TimelineQuery::default()
                },
            )
            .await
            .unwrap();
        back.extend(p.entries.iter().map(|e| e.sequence));
        match p.next_cursor {
            Some(c) => cursor = Some(c),
            None => break,
        }
    }
    back.reverse();
    assert_eq!(back, full);

    // after_sequence and severity.
    let tail = debug
        .execution_timeline(
            w.owner(),
            &session,
            &TimelineQuery {
                after_sequence: Some(full[full.len() - 2].get()),
                limit: 50,
                ..TimelineQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(tail.entries.len(), 1);
    let errors = debug
        .execution_timeline(
            w.owner(),
            &session,
            &TimelineQuery {
                min_severity: Some(TimelineSeverity::Error),
                limit: 50,
                ..TimelineQuery::default()
            },
        )
        .await
        .unwrap();
    assert!(
        errors.entries.is_empty(),
        "a clean run has no error entries"
    );
    // Strangers cannot read it.
    assert!(
        debug
            .execution_timeline(&w.h.stranger(), &session, &TimelineQuery::default())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_real_turn_produces_a_navigable_trace_tree() {
    let w = world().await;
    let (session, exec) = traced_session(&w, "what time is it?").await;
    let spans =
        w.h.ctx
            .ports
            .spans
            .list_by_session(&session, &PageRequest::first(100))
            .await
            .unwrap()
            .items;
    assert!(!spans.is_empty());
    let trace = spans[0].trace_id;
    let view = w
        .services
        .debug
        .trace(w.owner(), &trace, true, &PageRequest::first(100))
        .await
        .unwrap();
    let root = view.overview.root_span_id.unwrap();
    assert_eq!(view.spans[0].span_id, root, "parents first");
    assert_eq!(view.spans[0].name, "agent.turn");
    assert!(
        view.spans[0].ended_at.is_some(),
        "finish_turn closed the turn span"
    );
    assert_eq!(view.overview.execution_id, Some(exec));
    let names: Vec<&str> = view.spans.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names
            .iter()
            .filter(|n| **n == "provider.invocation")
            .count(),
        2,
        "{names:?}"
    );
    assert_eq!(
        names.iter().filter(|n| **n == "tool.execution").count(),
        1,
        "{names:?}"
    );
    assert_eq!(view.overview.critical_path[0], root);
    assert_eq!(view.overview.error_count, 0);
    // Every child points at the turn span.
    assert!(
        view.spans[1..]
            .iter()
            .all(|s| s.parent_span_id == Some(root))
    );

    let span = w
        .services
        .debug
        .span(w.owner(), &root, None, true, 10)
        .await
        .unwrap();
    assert_eq!(span.children.len(), 3);
    assert!(!span.has_more_children);
    let limited = w
        .services
        .debug
        .span(w.owner(), &root, Some(&trace), true, 2)
        .await
        .unwrap();
    assert_eq!(limited.children.len(), 2);
    assert!(limited.has_more_children);
    // Invisible to strangers (reported as not found).
    assert!(
        w.services
            .debug
            .trace(&w.h.stranger(), &trace, false, &PageRequest::first(10))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn diagnostic_export_is_sanitized_and_respects_the_capture_policy() {
    let w = world().await;
    let secret = dummy_secret();
    let (session, _) = traced_session(&w, &format!("use api key {secret} to check the time")).await;
    let redactor = Arc::new(Redactor::new().unwrap());
    redactor.register_secret(&secret);
    let artifacts: Arc<dyn ArtifactStore> = Arc::new(w.h.store.clone());
    let services: Services = Services::new(Arc::clone(&w.h.ctx)).with_debugging(
        None,
        Some(Arc::new(RedactingSanitizer::new(redactor))),
        Some(Arc::clone(&artifacts)),
    );
    let debug = &services.debug;

    // Standard: content included, secret redacted.
    let bytes = debug
        .export_bytes(w.owner(), &ExportRequest::sanitized(session))
        .await
        .unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains(&secret), "the secret leaked into the bundle");
    assert!(
        text.contains("check the time"),
        "standard keeps sanitized content"
    );
    assert!(text.contains("\"craft.diagnostic-bundle\""));
    for section in [
        "session",
        "events",
        "transcript",
        "traces",
        "tool_invocations",
    ] {
        assert!(
            text.contains(&format!("\"{section}\"")),
            "missing {section}"
        );
    }

    // Minimal: no content at all.
    let minimal = debug
        .export_bytes(
            w.owner(),
            &ExportRequest {
                capture: CapturePolicy::Minimal,
                ..ExportRequest::sanitized(session)
            },
        )
        .await
        .unwrap();
    let minimal = String::from_utf8(minimal).unwrap();
    assert!(!minimal.contains("check the time"), "minimal drops content");
    assert!(!minimal.contains(&secret));

    // Stored bundle: metadata, then the stored bytes are the sanitized ones.
    let bundle = debug
        .export(
            w.owner(),
            &ExportRequest {
                sections: vec![ExportSection::Transcript, ExportSection::Logs],
                ndjson: true,
                ..ExportRequest::sanitized(session)
            },
        )
        .await
        .unwrap();
    assert!(bundle.sanitized && !bundle.includes_raw);
    assert!(bundle.values_redacted >= 1);
    assert_eq!(bundle.sections, vec![ExportSection::Transcript]);
    assert!(bundle.warnings.iter().any(|w| w.starts_with("logs")));
    let hash = craft_application::ports::ContentHash::new(bundle.artifact.sha256.clone().unwrap())
        .unwrap();
    let stored = String::from_utf8(artifacts.get(&hash).await.unwrap().to_vec()).unwrap();
    assert!(!stored.contains(&secret));
    assert!(stored.lines().count() >= 2, "ndjson: header + records");

    // Raw or diagnostic content needs the separate grant.
    let raw = ExportRequest {
        capture: CapturePolicy::Diagnostic,
        include_raw: true,
        reason: Some("debugging a provider issue".into()),
        ..ExportRequest::sanitized(session)
    };
    assert!(debug.export(w.owner(), &raw).await.is_err());
    let granted = w
        .owner()
        .clone()
        .with_grant(craft_application::services::Grant::RawPayloadRead);
    let ok = debug.export(&granted, &raw).await.unwrap();
    assert!(ok.includes_raw);
    // Strangers get nothing.
    assert!(
        debug
            .export(&w.h.stranger(), &ExportRequest::sanitized(session))
            .await
            .is_err()
    );
    let _ = Principal::system();
}
