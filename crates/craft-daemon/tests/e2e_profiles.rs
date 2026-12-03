//! End to end: configuration profiles (ADR 0031) through a real daemon,
//! driven only through the public protocol.
//!
//! * two sessions created on two different profiles and one without get
//!   their own model, reasoning effort and permission mode, recorded as
//!   `configuration.profile`;
//! * the profile's model is the one the provider is asked for, and the
//!   session without a profile keeps the daemon default;
//! * `profile.list` reports the definitions, including a refinement in the
//!   workspace's `.craft/config.toml`; an unknown name is a structured
//!   error listing the names;
//! * `session.set_profile` re-applies a profile to a running session;
//! * the materialised values survive a daemon restart.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;

use craft_client::Client;
use craft_config::CraftPaths;
use craft_daemon::adapters::ProfileSources;
use craft_daemon::{Daemon, DaemonHandle, Listen};
use craft_protocol::ids::SessionId;
use craft_protocol::methods::Request;
use serde_json::{Value, json};
use support::{
    chat_requests, connect, git_repo, mock, params, scenario, start_turn, stop, wait_for_status,
};

const FAST: &str = "mock-fast";

const PROFILES: &str = r#"
[profiles.fast]
description = "Small model, low effort"
agent.default_model = "mock-fast"
agent.default_reasoning_effort = "low"

[profiles.planner]
description = "Read-only planning"
permissions.default_mode = "plan"
agent.default_reasoning_effort = "high"
server.port = 9100
"#;

async fn start(root: &Path, base_url: &str) -> DaemonHandle {
    let profiles = root.join("profiles.toml");
    std::fs::write(&profiles, PROFILES).unwrap();
    let config = support::config(root, base_url, vec![]);
    Daemon::builder(config, CraftPaths::rooted(root))
        .listen(Listen::Disabled)
        .config_profiles(ProfileSources::file(profiles, Vec::new()))
        .build()
        .await
        .expect("daemon builds")
        .start()
        .await
        .expect("daemon starts")
}

async fn call(client: &Client, request: Request) -> Value {
    let method = request.method();
    client
        .call(request)
        .await
        .unwrap_or_else(|e| panic!("`{method}` failed: {e}"))
        .to_value()
        .unwrap()
}

async fn create(client: &Client, project: &str, workspace: &str, profile: Option<&str>) -> Value {
    let mut p = json!({"project_id": project, "workspace_id": workspace, "title": "p"});
    if let Some(name) = profile {
        p["profile"] = json!(name);
    }
    call(client, Request::SessionCreate(params(p))).await["session"].clone()
}

async fn get(client: &Client, id: &SessionId) -> Value {
    call(
        client,
        Request::SessionGet(params(json!({"session_id": id}))),
    )
    .await["session"]
        .clone()
}

fn id(session: &Value) -> SessionId {
    session["id"].as_str().unwrap().parse().unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sessions_on_different_profiles_are_configured_independently() {
    let provider = mock()
        .models([support::MODEL, FAST])
        .stream_text("fast answer")
        .stream_text("default answer")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[(
        ".craft/config.toml",
        "[profiles.fast]\ndescription = \"Refined by the repository\"\n",
    )]);
    let daemon = start(root.path(), &provider.openai_base_url()).await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "profiles").await;

    let fast = create(&client, &s.project_id, &s.workspace_id, Some("fast")).await;
    let planner = create(&client, &s.project_id, &s.workspace_id, Some("planner")).await;
    let plain = create(&client, &s.project_id, &s.workspace_id, None).await;

    assert_eq!(fast["configuration"]["profile"], "fast");
    assert_eq!(fast["configuration"]["model"], FAST);
    assert_eq!(fast["configuration"]["reasoning_effort"], "low");
    assert_eq!(fast["permission_mode"], "default");

    assert_eq!(planner["configuration"]["profile"], "planner");
    assert_eq!(planner["configuration"]["reasoning_effort"], "high");
    assert!(planner["configuration"].get("model").is_none());
    assert_eq!(planner["permission_mode"], "plan");

    assert!(plain["configuration"].get("profile").is_none(), "{plain:#}");
    assert!(plain["configuration"].get("model").is_none());
    assert_eq!(plain["permission_mode"], "default");

    // The profile's model is what the provider is asked for; the session
    // without a profile keeps the daemon default.
    start_turn(&client, &id(&fast), "hello").await;
    wait_for_status(&client, &id(&fast), "completed").await;
    start_turn(&client, &id(&plain), "hello").await;
    wait_for_status(&client, &id(&plain), "completed").await;
    let models: Vec<String> = chat_requests(&provider)
        .iter()
        .map(|r| r["model"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(models, vec![FAST.to_owned(), support::MODEL.to_owned()]);

    // The listing, with the workspace's refinement and the ignored key.
    let listed = call(
        &client,
        Request::ProfileList(params(json!({"session_id": id(&fast)}))),
    )
    .await;
    let items = listed["items"].as_array().unwrap();
    assert_eq!(items.len(), 2, "{listed:#}");
    assert_eq!(items[0]["name"], "fast");
    assert_eq!(items[0]["description"], "Refined by the repository");
    assert_eq!(items[0]["sources"][1]["layer"], "project");
    assert_eq!(items[1]["ignored_keys"], json!(["server.port"]));

    // An unknown profile: a structured error listing the names.
    let err = client
        .call(Request::SessionCreate(params(json!({
            "project_id": s.project_id,
            "workspace_id": s.workspace_id,
            "profile": "nope",
        }))))
        .await
        .unwrap_err();
    let rpc = err.rpc_error().unwrap();
    assert_eq!(rpc.code.as_i64(), -32003);
    let details = &rpc.data.as_ref().unwrap()["details"];
    assert_eq!(details["field"], "profile");
    assert_eq!(details["available"], json!(["fast", "planner"]));

    // Re-apply another profile to a session.
    let changed = call(
        &client,
        Request::SessionSetProfile(params(json!({"session_id": id(&plain), "profile": "planner"}))),
    )
    .await;
    assert_eq!(changed["session"]["configuration"]["profile"], "planner");
    assert_eq!(changed["session"]["permission_mode"], "plan");

    // Materialised: a restart keeps every value.
    drop(client);
    stop(&daemon).await;
    drop(daemon);
    let daemon = start(root.path(), &provider.openai_base_url()).await;
    let client = connect(daemon.socket_path()).await;
    let fast_again = get(&client, &id(&fast)).await;
    assert_eq!(fast_again["configuration"]["profile"], "fast");
    assert_eq!(fast_again["configuration"]["model"], FAST);
    let plain_again = get(&client, &id(&plain)).await;
    assert_eq!(plain_again["configuration"]["profile"], "planner");
    assert_eq!(plain_again["permission_mode"], "plan");
    stop(&daemon).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_daemon_selection_applies_to_sessions_naming_no_profile() {
    let provider = mock().build().await.unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[("README.md", "# demo\n")]);
    let profiles = root.path().join("profiles.toml");
    std::fs::write(&profiles, PROFILES).unwrap();
    let mut config = support::config(root.path(), &provider.openai_base_url(), vec![]);
    config.agent.default_reasoning_effort = Some(craft_config::ReasoningEffortSetting::Medium);
    let daemon = Daemon::builder(config, CraftPaths::rooted(root.path()))
        .listen(Listen::Disabled)
        .config_profiles(ProfileSources {
            profile: Some("planner".into()),
            ..ProfileSources::file(profiles, Vec::new())
        })
        .build()
        .await
        .unwrap()
        .start()
        .await
        .unwrap();
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "selection").await;
    let session = get(&client, &s.session_id).await;
    assert_eq!(session["configuration"]["profile"], "planner");
    assert_eq!(session["permission_mode"], "plan");
    assert_eq!(session["configuration"]["reasoning_effort"], "high");
    // A named profile replaces the selection; the base default fills gaps.
    let fast = create(&client, &s.project_id, &s.workspace_id, Some("fast")).await;
    assert_eq!(fast["configuration"]["profile"], "fast");
    assert_eq!(fast["permission_mode"], "default");
    let listed = call(&client, Request::ProfileList(params(json!({})))).await;
    assert_eq!(listed["default_profile"], "planner");
    stop(&daemon).await;
}
