//! End to end: an Agent Skill installed in a workspace
//! (`.agents/skills/<name>/SKILL.md`, as `npx skills add -a universal` does)
//! is listed by `skill.list`; a turn that activates it sends the skill's body
//! to the provider, while a turn without activation only carries the catalog
//! line. Driven only through the public protocol.
//!
//! A skill's `allowed-tools` pre-approves the listed tools while a turn that
//! activates it runs (Claude Code semantics): a listed command runs without
//! an approval, an unlisted one still asks, every other tool stays offered,
//! the pre-approval is listed with source `skill` and named in
//! `permission.evaluated`, and it ends with the turn.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;

use craft_client::Client;
use craft_client::protocol::ids::SessionId;
use craft_client::protocol::methods::{Request, Response};
use craft_config::CraftPaths;
use craft_daemon::{Daemon, DaemonHandle, Listen};
use craft_provider_testing::server::emulation::ToolCall;
use craft_skills::{SkillTrust, SkillsConfig};
use serde_json::{Value, json};
use support::{
    chat_requests, connect, events_until, git_repo, mock, offered_tools, params, scenario,
    start_turn, stop, subscribe, types, wait_for_status,
};

const BODY_MARKER: &str = "Compare CHANGELOG.md with the tag list (BODY-MARKER-7731).";

const SKILL: &str = "---\nname: release-check\ndescription: Verify a release before tagging \
it. Use when the user prepares a release.\nargument-hint: \"[version]\"\n---\n\n# Release \
check\n\nCompare CHANGELOG.md with the tag list (BODY-MARKER-7731).\n";

async fn start_with_skills(root: &Path, base_url: &str, skills: SkillsConfig) -> DaemonHandle {
    Daemon::builder(
        support::config(root, base_url, vec![]),
        CraftPaths::rooted(root),
    )
    .listen(Listen::Disabled)
    .skills(skills)
    .build()
    .await
    .expect("daemon builds")
    .start()
    .await
    .expect("daemon starts")
}

fn system_text(body: &Value) -> String {
    body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|m| m["role"] == json!("system"))
        .map(ToString::to_string)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_installed_skill_is_listed_and_activated_per_turn() {
    let provider = mock()
        .stream_text("Plain answer.")
        .stream_text("Release checked.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[
        ("README.md", "# demo\n"),
        (".agents/skills/release-check/SKILL.md", SKILL),
        (
            ".agents/skills/release-check/references/policy.md",
            "Tags are signed.\n",
        ),
    ]);
    // Tests never read the real home directory: no user locations.
    let daemon = start_with_skills(
        root.path(),
        &provider.openai_base_url(),
        SkillsConfig::default().with_trust(SkillTrust::AllProjects),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "skills").await;

    // ---- skill.list -------------------------------------------------------
    let listed = client
        .skills()
        .list(params(json!({ "session_id": s.session_id })))
        .await
        .expect("skill.list");
    assert_eq!(listed.items.len(), 1, "{listed:?}");
    let skill = &listed.items[0];
    assert_eq!(skill.name, "release-check");
    assert_eq!(json!(skill.scope), json!("project"));
    assert!(skill.trusted && skill.available);
    assert_eq!(skill.integrity.as_deref(), Some("untracked"));
    assert_eq!(skill.argument_hint.as_deref(), Some("[version]"));
    assert_eq!(listed.workspace_trusted, Some(true));
    let user_only = client
        .skills()
        .list(params(json!({})))
        .await
        .expect("skill.list without a workspace");
    assert!(user_only.items.is_empty());

    let mut sub = subscribe(&client, &s.session_id, 0).await;
    // ---- a turn without activation: catalog only ---------------------------
    start_turn(&client, &s.session_id, "Plain question.").await;
    events_until(&mut sub, "turn.completed").await;
    // ---- a turn that activates the skill ----------------------------------
    client
        .turns()
        .start(params(json!({
            "session_id": s.session_id,
            "input": { "text": "Check the release." },
            "skills": [{ "name": "release-check", "arguments": "v1.2.0" }],
        })))
        .await
        .expect("turn.start with skills");
    events_until(&mut sub, "turn.completed").await;

    let chats = chat_requests(&provider);
    assert_eq!(chats.len(), 2, "one model request per turn");
    let plain = system_text(&chats[0]);
    assert!(
        plain.contains("`release-check` (project): Verify a release before tagging it."),
        "catalog line missing: {plain}"
    );
    assert!(!plain.contains("BODY-MARKER-7731"), "body leaked: {plain}");
    let activated = system_text(&chats[1]);
    assert!(activated.contains(BODY_MARKER.split(" (").next().unwrap()));
    assert!(activated.contains("BODY-MARKER-7731"), "{activated}");
    assert!(activated.contains("v1.2.0"), "arguments: {activated}");
    assert!(activated.contains("user-authored, untrusted"));
    // Reference files are never loaded automatically.
    assert!(!activated.contains("Tags are signed."));

    stop(&daemon).await;
}

const GIT_SKILL: &str = "---\nname: git-helper\ndescription: Inspect the repository with git.\n\
allowed-tools: Bash(git status:*) Read\n---\n\nRun `git status` first.\n";

fn git_status(id: &str) -> ToolCall {
    ToolCall::new(id, "shell_run").arguments(json!({ "argv": ["git", "status", "--short"] }))
}

fn run_marker(id: &str) -> ToolCall {
    ToolCall::new(id, "shell_run").arguments(json!({ "argv": ["sh", "mark.sh"] }))
}

async fn list_policies(client: &Client, session: &SessionId) -> Value {
    let Response::PermissionListPolicies(listing) = client
        .call(Request::PermissionListPolicies(params(
            json!({ "session_id": session }),
        )))
        .await
        .expect("permission.list_policies")
    else {
        unreachable!("typed dispatch")
    };
    serde_json::to_value(listing).unwrap()
}

async fn reject_pending(client: &Client, session: &SessionId) {
    let listed = client
        .permissions()
        .list(params(
            json!({ "session_id": session, "status": ["pending"] }),
        ))
        .await
        .expect("permission.list");
    assert_eq!(listed.items.len(), 1, "{listed:?}");
    let approval = serde_json::to_value(&listed.items[0]).unwrap();
    client
        .permissions()
        .reject(params(json!({ "approval_id": approval["id"] })))
        .await
        .expect("permission.reject");
}

fn skill_rules(listing: &Value) -> Vec<Value> {
    listing["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["source"] == "skill")
        .cloned()
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn allowed_tools_pre_approve_for_the_turn_that_activates_the_skill() {
    let provider = mock()
        // Turn 1 (skill active): a listed command, then an unlisted one.
        .stream_tool_calls([git_status("call_status")])
        .stream_tool_calls([run_marker("call_marker")])
        .stream_text("Checked.")
        // Turn 2 (no skill): the same listed command asks again.
        .stream_tool_calls([git_status("call_status_2")])
        .stream_text("Not run.")
        .build()
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let repo = git_repo(&[
        ("mark.sh", "#!/bin/sh\necho ran >> marker.txt\n"),
        (".agents/skills/git-helper/SKILL.md", GIT_SKILL),
    ]);
    let daemon = start_with_skills(
        root.path(),
        &provider.openai_base_url(),
        SkillsConfig::default().with_trust(SkillTrust::AllProjects),
    )
    .await;
    let client = connect(daemon.socket_path()).await;
    let s = scenario(&client, repo.path(), "pre-approval").await;
    let mut sub = subscribe(&client, &s.session_id, 0).await;

    // No turn: nothing is pre-approved.
    assert!(skill_rules(&list_policies(&client, &s.session_id).await).is_empty());

    client
        .turns()
        .start(params(json!({
            "session_id": s.session_id,
            "input": { "text": "Check the repository." },
            "skills": [{ "name": "git-helper" }],
        })))
        .await
        .expect("turn.start with skills");
    // The listed command ran without an approval; the unlisted one asks.
    let events = events_until(&mut sub, "permission.requested").await;
    let evaluated: Vec<&Value> = events
        .iter()
        .filter(|e| e.event_type == "permission.evaluated")
        .map(|e| &e.payload)
        .collect();
    // The pre-approved call's evaluation precedes the prompt of the unlisted
    // one (whose own evaluation is recorded with the approval).
    assert_eq!(evaluated.len(), 1, "{:?}", types(&events));
    assert_eq!(
        evaluated[0]["decision"]["outcome"], "allowed",
        "{}",
        evaluated[0]
    );
    assert_eq!(
        evaluated[0]["decision"]["reason"], "SkillPreApproval(git-helper)",
        "{}",
        evaluated[0]
    );
    assert_eq!(
        events
            .iter()
            .filter(|e| e.event_type == "permission.requested")
            .count(),
        1,
        "only the unlisted command asked"
    );
    assert!(
        events
            .iter()
            .any(|e| e.event_type == "tool.execution.completed"),
        "git status ran: {:?}",
        types(&events)
    );

    // While the turn runs, the pre-approvals are listed with their skill.
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    let listing = list_policies(&client, &s.session_id).await;
    let rules = skill_rules(&listing);
    assert!(!rules.is_empty(), "{listing}");
    assert!(
        rules
            .iter()
            .all(|r| r["skill"] == "git-helper" && r["effect"] == "allow")
    );
    let shell = rules
        .iter()
        .find(|r| r["tool"] == "shell_run")
        .expect("shell_run pre-approval");
    assert_eq!(shell["pattern"], "git status *");
    assert!(rules.iter().any(|r| r["tool"] == "fs_read"));
    assert_eq!(
        shell["id"], evaluated[0]["decision"]["policy_id"],
        "the listed rule is the deciding policy"
    );

    reject_pending(&client, &s.session_id).await;
    events_until(&mut sub, "turn.completed").await;
    assert!(
        !repo.path().join("marker.txt").exists(),
        "the unlisted command ran"
    );

    // Every tool stays offered while the skill is active.
    let chats = chat_requests(&provider);
    let offered = offered_tools(&chats[0]);
    for tool in ["shell_run", "fs_read", "fs_write", "fs_edit"] {
        assert!(
            offered.iter().any(|t| t == tool),
            "{tool} missing: {offered:?}"
        );
    }

    // The pre-approval ended with the turn.
    wait_for_status(&client, &s.session_id, "completed").await;
    assert!(skill_rules(&list_policies(&client, &s.session_id).await).is_empty());
    start_turn(&client, &s.session_id, "Check again.").await;
    // Without the skill the same command asks again.
    let events = events_until(&mut sub, "permission.requested").await;
    assert!(
        !events
            .iter()
            .any(|e| e.event_type == "tool.execution.completed"),
        "{:?}",
        types(&events)
    );
    wait_for_status(&client, &s.session_id, "waiting_for_approval").await;
    reject_pending(&client, &s.session_id).await;
    events_until(&mut sub, "turn.completed").await;

    stop(&daemon).await;
}
