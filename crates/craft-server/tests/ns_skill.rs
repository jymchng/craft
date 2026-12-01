//! `skill.*` conformance: `skill.list` maps the `SkillCatalog` port, resolves
//! the workspace from `session_id` / `workspace_id` with authorization, and
//! answers `unsupported_capability` without a catalog.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::Options;
use craft_application::ports::{
    PortResult, ShadowedSkill, SkillCatalog, SkillListing, SkillProblem, SkillProvenance,
    SkillReload, SkillSummary,
};
use craft_domain::names::SkillId;
use ns_support::{Fx, assert_err};
use serde_json::json;

#[derive(Debug, Default)]
struct FakeCatalog {
    seen: Mutex<Vec<Option<PathBuf>>>,
}

fn summary(name: &str, provenance: SkillProvenance, trusted: bool) -> SkillSummary {
    SkillSummary {
        name: SkillId::new(name).unwrap(),
        description: format!("The {name} skill."),
        provenance,
        trusted,
        available: true,
        problem: None,
        integrity: "tracked".to_owned(),
        lock_source: Some("owner/repo".to_owned()),
        lock_source_type: Some("github".to_owned()),
        argument_hint: Some("[file]".to_owned()),
        allowed_tools: vec!["fs_read".to_owned()],
        user_invocable_only: false,
        path: PathBuf::from(format!("/skills/{name}")),
        file_count: 2,
        size_bytes: 42,
    }
}

#[async_trait]
impl SkillCatalog for FakeCatalog {
    async fn list(&self, workspace: Option<&Path>) -> PortResult<SkillListing> {
        self.seen
            .lock()
            .unwrap()
            .push(workspace.map(Path::to_path_buf));
        let mut skills = vec![summary("notes", SkillProvenance::User, true)];
        if workspace.is_some() {
            skills.insert(0, summary("deploy", SkillProvenance::Project, false));
        }
        Ok(SkillListing {
            skills,
            shadowed: vec![ShadowedSkill {
                name: SkillId::new("notes").unwrap(),
                path: PathBuf::from("/ws/.agents/skills/notes"),
                provenance: SkillProvenance::Project,
                shadowed_by: PathBuf::from("/skills/notes"),
            }],
            missing: vec![craft_application::ports::MissingSkill {
                name: "gone".to_owned(),
                provenance: SkillProvenance::Project,
                source: None,
                source_type: Some("local".to_owned()),
            }],
            problems: vec![SkillProblem {
                severity: "error".to_owned(),
                code: "missing_description".to_owned(),
                path: PathBuf::from("/ws/.agents/skills/broken/SKILL.md"),
                skill: Some("broken".to_owned()),
                message: "the required field `description` is missing".to_owned(),
            }],
            workspace_trusted: false,
        })
    }

    async fn get(&self, _: Option<&Path>, _: &SkillId) -> PortResult<Option<SkillSummary>> {
        Ok(None)
    }

    async fn reload(&self, _: Option<&Path>) -> PortResult<SkillReload> {
        Ok(SkillReload::default())
    }
}

async fn fx_with_catalog() -> (Fx, Arc<FakeCatalog>) {
    let catalog = Arc::new(FakeCatalog::default());
    let fx = Fx::with(Options {
        skills: Some(catalog.clone()),
        ..Options::default()
    })
    .await;
    (fx, catalog)
}

#[tokio::test]
async fn skill_list_without_a_catalog_is_unsupported() {
    let fx = Fx::new().await;
    let err = fx.err("skill.list", json!({})).await;
    assert_err(&err, -32009, "unsupported_capability");
}

#[tokio::test]
async fn skill_list_without_a_workspace_lists_user_skills() {
    let (fx, catalog) = fx_with_catalog().await;
    let v = fx.ok("skill.list", json!({})).await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let notes = &v["items"][0];
    assert_eq!(notes["name"], "notes");
    assert_eq!(notes["scope"], "user");
    assert_eq!(notes["trusted"], true);
    assert_eq!(notes["available"], true);
    assert_eq!(notes["integrity"], "tracked");
    assert_eq!(notes["lock_source_type"], "github");
    assert_eq!(v["missing"][0]["name"], "gone");
    assert_eq!(v["missing"][0]["scope"], "project");
    assert_eq!(notes["argument_hint"], "[file]");
    assert_eq!(notes["allowed_tools"], json!(["fs_read"]));
    assert_eq!(notes["path"], "/skills/notes");
    assert!(v.get("workspace_trusted").is_none());
    assert_eq!(v["shadowed"][0]["scope"], "project");
    assert_eq!(v["problems"][0]["code"], "missing_description");
    assert_eq!(catalog.seen.lock().unwrap().as_slice(), [None]);
}

#[tokio::test]
async fn skill_list_resolves_the_workspace_of_a_session_or_workspace() {
    let (fx, catalog) = fx_with_catalog().await;
    let dir = PathBuf::from(&fx.ts.harness.workspace.working_directory);
    let s = fx.session().await;
    let v = fx.ok("skill.list", json!({"session_id": s})).await;
    assert_eq!(v["items"][0]["name"], "deploy");
    assert_eq!(v["items"][0]["scope"], "project");
    assert_eq!(v["items"][0]["trusted"], false);
    assert_eq!(v["workspace_trusted"], false);
    fx.ok("skill.list", json!({"workspace_id": fx.workspace}))
        .await;
    fx.ok("skill.list", json!({"project_id": fx.project})).await;
    assert_eq!(
        catalog.seen.lock().unwrap().as_slice(),
        [Some(dir.clone()), Some(dir), None]
    );
}

#[tokio::test]
async fn skill_list_rejects_bad_and_foreign_ids() {
    let (fx, _) = fx_with_catalog().await;
    let e = fx
        .err("skill.list", json!({"session_id": "wks_nope"}))
        .await;
    ns_support::assert_invalid_params(&e);
    let unknown = craft_domain::ids::WorkspaceId::new().to_string();
    let e = fx.err("skill.list", json!({"workspace_id": unknown})).await;
    assert_err(&e, -32004, "not_found");
    let other = fx.other_user(&[]).await;
    let e = other
        .call("skill.list", json!({"workspace_id": fx.workspace}))
        .await
        .expect_err("foreign workspace");
    assert_eq!(common::kind(&e), "not_found", "{e:#}");
}

#[tokio::test]
async fn turn_start_records_activated_skills_and_validates_them() {
    let fx = Fx::new().await;
    let s = fx.session().await;
    let v = fx
        .ok(
            "turn.start",
            json!({
                "session_id": s,
                "input": {"text": "release"},
                "skills": [{"name": "release-check", "arguments": "v1.2.0"}],
            }),
        )
        .await;
    let turn_id: craft_domain::ids::TurnId = v["turn"]["id"].as_str().unwrap().parse().unwrap();
    let stored = craft_application::ports::TurnRepo::get(&fx.ts.harness.store, &turn_id)
        .await
        .unwrap();
    assert_eq!(stored.value.activated_skills.len(), 1);
    assert_eq!(
        stored.value.activated_skills[0].name.as_str(),
        "release-check"
    );
    assert_eq!(
        stored.value.activated_skills[0].arguments.as_deref(),
        Some("v1.2.0")
    );

    let bad = fx
        .err(
            "turn.start",
            json!({"session_id": s, "input": {"text": "x"}, "skills": [{"name": "bad name"}],
                   "queue_if_busy": true}),
        )
        .await;
    assert_err(&bad, -32003, "validation");
    let dup = fx
        .err(
            "turn.start",
            json!({"session_id": s, "input": {"text": "x"}, "queue_if_busy": true,
                   "skills": [{"name": "a"}, {"name": "a"}]}),
        )
        .await;
    assert_err(&dup, -32003, "validation");
}
