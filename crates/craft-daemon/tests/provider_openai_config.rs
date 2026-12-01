//! Selecting an OpenAI-compatible Chat Completions endpoint through configuration,
//! and a whole daemon turn against a live one.
//!
//! * `an_openai_compatible_entry_with_an_env_key_is_selected` (default suite): the
//!   TOML a user writes (`kind = "openai_compatible"`, `base_url`,
//!   `api_key = { env = "..." }`) loads into a provider entry; the daemon's provider
//!   composition turns it into `ProviderRouter` -> `OpenAiCompatibleProvider`, which
//!   reaches the configured base URL with the configured key and model.
//! * `live_daemon_turn_over_openai_compatible`: `#[ignore]` and gated on
//!   `CRAFT_LIVE_OPENAI_BASE_URL`. The real daemon (SQLite, supervisor, worker, agent
//!   loop, router, adapter, reqwest) runs one turn against the live endpoint, driven
//!   through the public protocol. See `docs/development/live-testing.md`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::sync::Arc;

use craft_config::{ConfigLoader, CredentialRef, LayerKind};
use craft_domain::names::ModelId;
use craft_observability::Redactor;
use craft_provider::{CallContext, ChatRequest, Message};
use support::{
    connect, events_until, git_repo, mock, scenario, start, start_turn, stop, subscribe,
    transcript, types, within,
};

const KEY_ENV: &str = "CRAFT_LIVE_OPENAI_API_KEY";

fn openai_toml(base_url: &str, model: &str) -> String {
    format!(
        r#"
[agent]
default_provider = "litellm"
default_model = "{model}"

[[providers]]
name = "litellm"
kind = "openai_compatible"
base_url = "{base_url}"
api_key = {{ env = "{KEY_ENV}" }}
default_model = "{model}"
"#
    )
}

#[tokio::test]
async fn an_openai_compatible_entry_with_an_env_key_is_selected() {
    let server = mock()
        .stream_text("configured")
        .respond_with_text("configured")
        .build()
        .await
        .unwrap();
    let loaded = ConfigLoader::new()
        .with_toml_str(
            LayerKind::User,
            "test config",
            &openai_toml(&server.openai_base_url(), support::MODEL),
        )
        .unwrap()
        .load()
        .unwrap();
    let mut config = loaded.config;
    let entry = &config.providers[0];
    assert_eq!(entry.kind, "openai_compatible");
    assert_eq!(
        entry.base_url.as_deref(),
        Some(server.openai_base_url().as_str())
    );
    assert_eq!(entry.api_key, Some(CredentialRef::Env(KEY_ENV.into())));
    assert_eq!(config.agent.default_provider.as_deref(), Some("litellm"));

    // The suite does not touch the process environment: the same entry with the key
    // in a file (the resolver chain treats both alike).
    let dir = tempfile::tempdir().unwrap();
    let key_file = dir.path().join("key");
    std::fs::write(&key_file, support::API_KEY).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    config.providers[0].api_key = Some(CredentialRef::File(key_file));

    let redactor = Arc::new(Redactor::new().unwrap());
    let stack = craft_daemon::compose::providers::build(&config, &redactor, None)
        .await
        .unwrap();
    assert!(stack.is_configured(), "{:?}", stack.skipped);
    assert_eq!(stack.provider.id().as_str(), "router");
    assert_eq!(stack.default_model.as_str(), support::MODEL);
    let request = ChatRequest::new(
        ModelId::new(support::MODEL).unwrap(),
        vec![Message::user("hi")],
    );
    let streamed = within(
        "stream",
        stack.provider.stream(request.clone(), &CallContext::new()),
    )
    .await
    .unwrap()
    .collect_response()
    .await
    .unwrap();
    assert_eq!(streamed.text(), "configured");
    assert_eq!(streamed.provider_metadata["routed_provider"], "litellm");
    let complete = within(
        "complete",
        stack.provider.complete(request, &CallContext::new()),
    )
    .await
    .unwrap();
    assert_eq!(complete.text(), "configured");
    for r in server.received_requests() {
        assert_eq!(r.path(), "/v1/chat/completions");
        assert_eq!(
            r.header("authorization").map(|h| h.expose().to_owned()),
            Some(format!("Bearer {}", support::API_KEY))
        );
    }
    // Both calls shared one pooled connection.
    assert_eq!(server.accepted_connections(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "live: needs CRAFT_LIVE_OPENAI_BASE_URL"]
async fn live_daemon_turn_over_openai_compatible() {
    let Ok(base) = std::env::var("CRAFT_LIVE_OPENAI_BASE_URL") else {
        println!("skipped: set CRAFT_LIVE_OPENAI_BASE_URL to run the live tests");
        return;
    };
    let base = base.trim().trim_end_matches('/').to_owned();
    assert!(
        base.starts_with("http://127.0.0.1:") || base.starts_with("http://localhost:"),
        "this test only talks to a loopback endpoint"
    );
    let base_url = if base.ends_with("/v1") {
        base
    } else {
        format!("{base}/v1")
    };
    let model = std::env::var("CRAFT_LIVE_OPENAI_MODEL").unwrap_or_else(|_| "gpt-6-luna".into());

    let root = tempfile::tempdir().unwrap();
    let mut config = support::config(root.path(), &base_url, vec![]);
    // The key comes from the environment when it is set, as a user configures it;
    // otherwise the endpoint's dummy key from a file.
    if std::env::var(KEY_ENV).is_ok() {
        config.providers[0].api_key = Some(CredentialRef::Env(KEY_ENV.into()));
    } else {
        let key_file = root.path().join("live-key");
        std::fs::write(&key_file, "unused").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
        }
        config.providers[0].api_key = Some(CredentialRef::File(key_file));
    }
    config.providers[0].default_model = Some(model.clone());
    config.agent.default_model = Some(model);

    let repo = git_repo(&[("README.md", "# demo\n")]);
    let daemon = start(root.path(), config).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "live-openai").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;
    start_turn(
        &client,
        &s.session_id,
        "Reply with one short greeting. Do not call any tool.",
    )
    .await;
    let events = events_until(&mut sub, "turn.completed").await;
    let seen = types(&events);
    for expected in [
        "provider.invocation.started",
        "provider.invocation.completed",
        "turn.completed",
    ] {
        assert!(seen.contains(&expected), "missing `{expected}` in {seen:?}");
    }
    let entries = transcript(&client, &s.session_id).await;
    let answer: Vec<&serde_json::Value> = entries
        .iter()
        .filter(|e| e["role"] == "assistant")
        .collect();
    assert!(!answer.is_empty(), "no assistant entry: {entries:?}");
    println!(
        "LIVE daemon turn over openai_compatible: passed ({} events)",
        events.len()
    );
    stop(&daemon).await;
}
