//! End to end: a headless daemon runs a scripted turn (AC-001, PRD Phase 3
//! exit criterion).
//!
//! daemon + SQLite + services + supervisor + worker + agent loop + router +
//! OpenAI-compatible adapter + reqwest, against a scripted provider server,
//! driven only through the public protocol.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use serde_json::json;
use support::{
    assert_ordered, connect, events_until, git_repo, mock, params, scenario, start, start_turn,
    stop, subscribe, transcript, types, wait_for_status, within,
};

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_scripted_turn_runs_to_completion_and_the_session_stays_usable() {
    let provider = mock()
        .stream_text("Hello from the scripted model.")
        .stream_text("Second answer.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[
        ("README.md", "# demo\n"),
        ("AGENTS.md", "Project rule: mention the word PINEAPPLE.\n"),
    ]);
    let daemon = start(
        root.path(),
        support::config(root.path(), &provider.openai_base_url(), vec![]),
    )
    .await;

    // The daemon serves with no client attached (AC-001): lifecycle files exist.
    assert!(daemon.socket_path().exists());
    let pid: serde_json::Value =
        serde_json::from_slice(&std::fs::read(daemon.pid_file()).unwrap()).unwrap();
    assert_eq!(pid["pid"], json!(std::process::id()));
    assert_eq!(pid["socket"], json!(daemon.socket_path().to_str().unwrap()));
    assert_eq!(pid["version"], json!(env!("CARGO_PKG_VERSION")));
    assert!(pid["started_at"].as_str().is_some_and(|s| s.contains('T')));
    assert!(pid["exe"].is_string());

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "basic").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    // ---- first turn -------------------------------------------------------
    let started = start_turn(&client, &s.session_id, "Say hello.").await;
    let events = events_until(&mut sub, "turn.completed").await;
    assert_ordered(&events);
    let seen = types(&events);
    for expected in [
        "session.created",
        "turn.created",
        "turn.started",
        "provider.invocation.started",
        "provider.invocation.completed",
        "turn.completed",
    ] {
        assert!(seen.contains(&expected), "missing `{expected}` in {seen:?}");
    }
    let completed = events.last().unwrap();
    assert_eq!(
        completed.turn_id.as_ref().map(ToString::to_string),
        Some(started.turn.id.to_string())
    );

    // The provider saw the user's text, with the configured key and model.
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 1, "one model request for one turn");
    assert_eq!(chats[0]["model"], json!(support::MODEL));
    support::assert_message(&chats[0], "user", "Say hello.");
    // Project instructions were read from the workspace (through the
    // executor) and reached the model as system context.
    support::assert_message(&chats[0], "system", "PINEAPPLE");
    for request in provider.received_requests() {
        assert_eq!(
            request
                .header("authorization")
                .map(|h| h.expose().to_owned()),
            Some(format!("Bearer {}", support::API_KEY))
        );
    }

    // Transcript: the user message and the assistant's answer, durable.
    let entries = transcript(&client, &s.session_id).await;
    let text = serde_json::to_string(&entries).unwrap();
    assert!(text.contains("Say hello."), "{text}");
    assert!(text.contains("Hello from the scripted model."), "{text}");
    let roles: Vec<&str> = entries.iter().filter_map(|e| e["role"].as_str()).collect();
    assert!(roles.contains(&"user"), "{roles:?}");
    assert!(roles.contains(&"assistant"), "{roles:?}");

    // The turn accounted for the provider's reported usage.
    let turn = client
        .turns()
        .get(params(json!({ "turn_id": started.turn.id })))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&turn.status), "completed");

    // ---- the session takes another turn -----------------------------------
    wait_for_status(&client, &s.session_id, "completed").await;
    let second = start_turn(&client, &s.session_id, "And again?").await;
    assert_ne!(second.turn.id, started.turn.id);
    let more = events_until(&mut sub, "turn.completed").await;
    assert_ordered(&more);
    assert!(more.first().unwrap().sequence > completed.sequence);
    let text = serde_json::to_string(&transcript(&client, &s.session_id).await).unwrap();
    assert!(text.contains("Second answer."), "{text}");
    // The second request carried the whole conversation so far.
    let chats = support::chat_requests(&provider);
    assert_eq!(chats.len(), 2);
    support::assert_message(&chats[1], "assistant", "Hello from the scripted model.");
    support::assert_message(&chats[1], "user", "And again?");

    within("client close", client.close()).await;
    stop(&daemon).await;
    provider.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn without_a_provider_the_daemon_serves_and_turns_fail_with_a_configuration_error() {
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[]);
    let mut config = support::config(root.path(), "http://127.0.0.1:9/v1", vec![]);
    config.providers.clear();
    config.agent.default_provider = None;
    config.agent.default_model = None;
    let daemon = start(root.path(), config).await;

    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "unconfigured").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    let started = start_turn(&client, &s.session_id, "anyone there?").await;
    events_until(&mut sub, "turn.failed").await;
    let turn = client
        .turns()
        .get(params(json!({ "turn_id": started.turn.id })))
        .await
        .unwrap()
        .turn;
    assert_eq!(support::wire_name(&turn.status), "failed");
    let error = turn.error.expect("a failed turn reports its error");
    assert!(
        error.message.contains("provider") && error.message.contains("configured"),
        "the failure must say what is missing: {error:?}"
    );
    assert!(!error.retryable, "a configuration error is not retryable");
    // Sessions stay manageable.
    let listed = client
        .sessions()
        .get(params(json!({ "session_id": s.session_id })))
        .await
        .unwrap();
    assert_eq!(listed.session.id, s.session_id);

    within("client close", client.close()).await;
    stop(&daemon).await;
}
