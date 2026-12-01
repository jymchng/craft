//! End to end: an Agent Skill installed in a workspace
//! (`.agents/skills/<name>/SKILL.md`, as `npx skills add -a universal` does)
//! is listed by `skill.list`; a turn that activates it sends the skill's body
//! to the provider, while a turn without activation only carries the catalog
//! line. Driven only through the public protocol.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;

use craft_config::CraftPaths;
use craft_daemon::{Daemon, DaemonHandle, Listen};
use craft_skills::{SkillTrust, SkillsConfig};
use serde_json::{Value, json};
use support::{
    chat_requests, connect, events_until, git_repo, mock, params, scenario, start_turn, stop,
    subscribe,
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
    assert_eq!(skill.integrity.as_deref(), Some("no_lock_file"));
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
