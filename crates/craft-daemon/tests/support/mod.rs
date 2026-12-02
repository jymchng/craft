//! Shared harness of the end-to-end tests.
//!
//! Every test gets its own temporary root (`CraftPaths::rooted`), its own unix
//! socket and its own scripted LLM (`MockedProviderServer`, OpenAI wire
//! format) reached through the real adapter, the real reqwest transport and
//! the real router. Tests drive the daemon **only through the public
//! protocol**, with the `craft-client` SDK: no service, repository or runtime
//! type is touched after the daemon is built.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

pub mod memory;

use std::future::Future;
use std::path::{Path, PathBuf};
use std::time::Duration;

use craft_client::protocol::capabilities::{CapabilitySet, names};
use craft_client::protocol::events::EventEnvelope;
use craft_client::protocol::ids::SessionId;
use craft_client::protocol::methods as m;
use craft_client::{
    Auth, Client, ConnectOptions, Endpoint, SessionEvent, SessionSubscription, SubscribeOptions,
};
use craft_config::{
    CraftConfig, CraftPaths, CredentialRef, PermissionPolicy, PermissionRuleConfig, ProviderConfig,
};
use craft_daemon::{Daemon, DaemonHandle, Listen};
use craft_provider_testing::server::{MockedProviderServer, MockedProviderServerBuilder};
use futures::StreamExt;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tempfile::TempDir;

/// Model name the mock serves and the daemon is configured with.
pub const MODEL: &str = "mock-model";
/// The fake API key (never a real credential shape).
pub const API_KEY: &str = "test-key";
/// Upper bound for anything a test waits on.
pub const WAIT: Duration = Duration::from_secs(30);

/// `fut` must finish within [`WAIT`].
pub async fn within<T>(what: &str, fut: impl Future<Output = T>) -> T {
    match tokio::time::timeout(WAIT, fut).await {
        Ok(v) => v,
        Err(_) => panic!("timed out waiting for: {what}"),
    }
}

/// A scripted OpenAI-compatible provider. Add replies with the builder's
/// `stream_text`, `stream_tool_calls`, ... before `.build()`.
pub fn mock() -> MockedProviderServerBuilder {
    MockedProviderServer::builder()
        .openai()
        .require_api_key(API_KEY)
        .models([MODEL])
        .default_model(MODEL)
}

/// The JSON bodies of the chat requests the provider received, in order
/// (model-metadata lookups and other routes are left out).
pub fn chat_requests(provider: &MockedProviderServer) -> Vec<Value> {
    provider
        .received_requests()
        .iter()
        .filter(|r| r.method() == "POST" && r.path().ends_with("/chat/completions"))
        .map(|r| r.json_body().expect("chat requests are JSON"))
        .collect()
}

/// `body` (a chat request) must contain a message of `role` mentioning `needle`.
pub fn assert_message(body: &Value, role: &str, needle: &str) {
    let found = body["messages"].as_array().is_some_and(|messages| {
        messages
            .iter()
            .any(|m| m["role"] == json!(role) && m.to_string().contains(needle))
    });
    assert!(
        found,
        "no `{role}` message containing `{needle}` in {}",
        body["messages"]
    );
}

/// The tool names offered to the model in `body` (a chat request).
pub fn offered_tools(body: &Value) -> Vec<String> {
    body["tools"]
        .as_array()
        .map(|tools| {
            tools
                .iter()
                .filter_map(|t| t["function"]["name"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

/// One permission rule for [`config`].
pub fn rule(tool: &str, effect: PermissionPolicy) -> PermissionRuleConfig {
    PermissionRuleConfig {
        tool: Some(tool.to_owned()),
        effect,
        ..PermissionRuleConfig::default()
    }
}

/// A daemon configuration whose only provider is the mock at `base_url`.
/// The API key is read from a file under `root` (no process environment).
pub fn config(root: &Path, base_url: &str, rules: Vec<PermissionRuleConfig>) -> CraftConfig {
    let key_file = root.join("api-key");
    std::fs::write(&key_file, API_KEY).unwrap();
    // The file resolver refuses credential files readable by group or others.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let mut config = CraftConfig::default();
    config.providers.push(ProviderConfig {
        name: "mock".to_owned(),
        kind: "openai_compatible".to_owned(),
        base_url: Some(base_url.to_owned()),
        api_key: Some(CredentialRef::File(key_file)),
        default_model: Some(MODEL.to_owned()),
        ..ProviderConfig::default()
    });
    config.agent.default_provider = Some("mock".to_owned());
    config.agent.default_model = Some(MODEL.to_owned());
    config.permissions.default_policy = PermissionPolicy::Ask;
    config.permissions.rules = rules;
    config.shutdown.deadline_seconds = 20;
    config.shutdown.connection_drain_seconds = 5;
    // Must stay below the shutdown deadline (configuration validation).
    config.server.background.worker_shutdown_timeout_seconds = 10;
    // The agent loop retries with these delays; keep failures fast.
    config.retry.max_attempts = 2;
    config.retry.initial_backoff_ms = 10;
    config.retry.max_backoff_ms = 50;
    config
}

/// Write `config` as TOML (for tests that start the real binary).
pub fn write_config(root: &Path, config: &CraftConfig) -> PathBuf {
    let path = root.join("craft.toml");
    std::fs::write(&path, config.to_toml_string().unwrap()).unwrap();
    path
}

/// Build and start a daemon rooted at `root` (unix socket only).
pub async fn start(root: &Path, config: CraftConfig) -> DaemonHandle {
    let daemon = Daemon::builder(config, CraftPaths::rooted(root))
        .listen(Listen::Disabled)
        .build()
        .await
        .expect("daemon builds");
    assert!(
        daemon.providers().skipped.is_empty(),
        "a configured provider was not usable: {:?}",
        daemon.providers().skipped
    );
    daemon.start().await.expect("daemon starts")
}

/// Shut a daemon down and require a clean, complete shutdown.
pub async fn stop(handle: &DaemonHandle) {
    let report = within("daemon shutdown", handle.shutdown(Duration::from_secs(20))).await;
    assert!(report.clean, "shutdown was not clean: {report:?}");
    // An idle daemon has nothing to wait for: shutdown must not sit out
    // timeouts (a regression here would make every restart slow).
    assert!(
        report.elapsed < Duration::from_secs(8),
        "shutdown of an idle daemon took {:?}: {report:?}",
        report.elapsed
    );
    assert!(!handle.socket_path().exists(), "socket was not removed");
    assert!(!handle.pid_file().exists(), "pid file was not removed");
}

/// Capabilities the tests negotiate.
pub fn capabilities() -> CapabilitySet {
    CapabilitySet::try_from_names([
        names::TRANSCRIPT_READ,
        names::DEBUG_INSPECT,
        names::RUNTIME_INSPECT,
        // Without it the server withholds `permission.requested` events.
        names::INTERACTIVE_APPROVAL,
    ])
    .unwrap()
}

/// Connect over the unix socket as the local owner.
pub async fn connect(socket: &Path) -> Client {
    within(
        "client connect",
        Client::connect(
            ConnectOptions::new(Endpoint::Unix(socket.to_path_buf()))
                .with_auth(Auth::LocalOwnerSocket)
                .with_capabilities(capabilities())
                .with_request_timeout(Duration::from_secs(20)),
        ),
    )
    .await
    .expect("client connects")
}

/// Typed params from JSON (fills every defaulted field).
pub fn params<T: DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("params deserialize")
}

/// A temporary git repository with one commit and the given files.
pub fn git_repo(files: &[(&str, &str)]) -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    for (name, content) in files {
        let path = dir.path().join(name);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(path, content).unwrap();
    }
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_SYSTEM", "/dev/null")
            .env("GIT_AUTHOR_NAME", "craft test")
            .env("GIT_AUTHOR_EMAIL", "craft-test@example.invalid")
            .env("GIT_COMMITTER_NAME", "craft test")
            .env("GIT_COMMITTER_EMAIL", "craft-test@example.invalid")
            .output()
            .expect("git is installed");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };
    git(&["init", "-q", "-b", "main"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "--allow-empty", "-m", "initial"]);
    dir
}

/// Project + workspace (an existing directory) + session, through the protocol.
pub struct Scenario {
    pub project_id: String,
    pub workspace_id: String,
    pub session_id: SessionId,
}

/// Create a project, a workspace on `directory` and a session.
pub async fn scenario(client: &Client, directory: &Path, title: &str) -> Scenario {
    let project = client
        .projects()
        .create(params(json!({ "name": format!("{title}-project") })))
        .await
        .expect("project.create")
        .project;
    let workspace = client
        .workspaces()
        .create(params(json!({
            "project_id": project.id,
            "name": "main",
            "working_directory": directory.to_str().unwrap(),
        })))
        .await
        .expect("workspace.create")
        .workspace;
    let session = client
        .sessions()
        .create(params(json!({
            "project_id": project.id,
            "workspace_id": workspace.id,
            "title": title,
        })))
        .await
        .expect("session.create")
        .session;
    Scenario {
        project_id: project.id.to_string(),
        workspace_id: workspace.id.to_string(),
        session_id: session.id,
    }
}

/// Start a turn with `text`.
pub async fn start_turn(client: &Client, session: &SessionId, text: &str) -> m::TurnStartResult {
    client
        .turns()
        .start(params(json!({
            "session_id": session,
            "input": { "text": text },
        })))
        .await
        .expect("turn.start")
}

/// Subscribe to a session, replaying everything after `after`.
pub async fn subscribe(client: &Client, session: &SessionId, after: u64) -> SessionSubscription {
    within(
        "session.subscribe",
        client.subscribe_session(
            session.clone(),
            SubscribeOptions::default().after_sequence(after),
        ),
    )
    .await
    .expect("subscribe")
}

/// Read durable events until one of type `until` arrives (inclusive).
pub async fn events_until(sub: &mut SessionSubscription, until: &str) -> Vec<EventEnvelope> {
    events_until_matching(sub, until, |e| e.event_type == until).await
}

/// Read durable events until `done` accepts one (inclusive).
pub async fn events_until_matching(
    sub: &mut SessionSubscription,
    what: &str,
    mut done: impl FnMut(&EventEnvelope) -> bool,
) -> Vec<EventEnvelope> {
    let mut seen = Vec::new();
    loop {
        let next = match tokio::time::timeout(WAIT, sub.next()).await {
            Ok(n) => n,
            Err(_) => panic!(
                "timed out waiting for `{what}`; saw: {:?}",
                seen.iter()
                    .map(|e: &EventEnvelope| format!("{}:{}", e.sequence, e.event_type))
                    .collect::<Vec<_>>()
            ),
        };
        match next {
            Some(Ok(SessionEvent::Event(event))) => {
                let stop = done(&event);
                // A turn that failed while the test waits for something else
                // will never produce it: fail now, with the reasons.
                let dead_end = !stop && event.event_type == "turn.failed";
                seen.push(event);
                if stop {
                    return seen;
                }
                if dead_end {
                    let failures: Vec<String> = seen
                        .iter()
                        .filter(|e| e.event_type.ends_with(".failed"))
                        .map(|e| format!("{} {}", e.event_type, e.payload))
                        .collect();
                    panic!("the turn failed while waiting for `{what}`: {failures:#?}");
                }
            }
            Some(Ok(_)) => {}
            Some(Err(e)) => panic!("subscription failed while waiting for `{what}`: {e}"),
            None => panic!("subscription ended while waiting for `{what}`"),
        }
    }
}

/// The event type names of `events`, in order.
pub fn types(events: &[EventEnvelope]) -> Vec<&str> {
    events.iter().map(|e| e.event_type.as_str()).collect()
}

/// Delivered sequences must be strictly increasing: no repeat, no reordering.
///
/// They need not be consecutive: the server withholds events a client did not
/// negotiate a capability for (streaming deltas, for example) while keeping
/// the *coverage* of its batches contiguous. A real gap in that coverage is
/// detected by the SDK, which then recovers or ends the subscription with an
/// error; `events_until` panics on such an error, so every test that reads a
/// subscription also checks that no persisted event was silently skipped.
pub fn assert_ordered(events: &[EventEnvelope]) {
    for pair in events.windows(2) {
        assert!(
            pair[1].sequence > pair[0].sequence,
            "repeat or reordering between {} ({}) and {} ({})",
            pair[0].sequence,
            pair[0].event_type,
            pair[1].sequence,
            pair[1].event_type
        );
    }
}

/// Poll `session.get` until the session status is `status`.
pub async fn wait_for_status(client: &Client, session: &SessionId, status: &str) {
    within(&format!("session status `{status}`"), async {
        loop {
            let current = session_status(client, session).await;
            if current == status {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
}

/// Poll `runtime.list` until none of the session's runtimes is still live.
///
/// A turn becomes `completed` before the supervisor settles its runtime; that
/// later commit also clears the session's runtime pointer and so bumps the
/// session revision. Tests that compare a session "before and after" must
/// snapshot it only once this has happened.
#[allow(dead_code)]
pub async fn wait_for_runtime_settled(client: &Client, session: &SessionId) {
    const LIVE: [&str; 6] = [
        "created",
        "starting",
        "running",
        "stalled",
        "recovering",
        "stopping",
    ];
    within("runtime settled", async {
        loop {
            let listed = client
                .runtimes()
                .list(params(json!({ "session_id": session })))
                .await
                .expect("runtime.list");
            let live = listed
                .items
                .iter()
                .any(|runtime| LIVE.contains(&wire_name(&runtime.status).as_str()));
            if !live {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await;
}

/// The session's current status, as its wire name.
pub async fn session_status(client: &Client, session: &SessionId) -> String {
    let got = client
        .sessions()
        .get(params(json!({ "session_id": session })))
        .await
        .expect("session.get");
    wire_name(&got.session.status)
}

/// The `snake_case` wire name of a serialisable enum value.
pub fn wire_name<T: serde::Serialize>(value: &T) -> String {
    match serde_json::to_value(value).unwrap() {
        Value::String(s) => s,
        other => other.to_string(),
    }
}

/// The transcript of a session as `(kind, text)` pairs, oldest first.
pub async fn transcript(client: &Client, session: &SessionId) -> Vec<Value> {
    let result = client
        .transcripts()
        .get(m::TranscriptGetParams::new(session.clone()))
        .await
        .expect("transcript.get");
    result
        .entries
        .iter()
        .map(|e| serde_json::to_value(e).unwrap())
        .collect()
}
