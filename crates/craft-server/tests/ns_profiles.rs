//! Configuration profiles (ADR 0031) over real sockets: `profile.list`,
//! `profile` on `session.create`, `configuration.profile` in session DTOs
//! and `session.set_profile`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use common::Options;
use craft_application::ports::{
    ConfigProfileCatalog, ConfigProfileKey, ConfigProfileKeyScope, ConfigProfileListing,
    ConfigProfileResolution, ConfigProfileSource, ConfigProfileSummary, PortResult,
    ProfileSessionValues, SessionProfileDefaults,
};
use craft_domain::entities::{PermissionMode, ReasoningEffort};
use craft_domain::names::ModelId;
use ns_support::{Fx, assert_err, conform};
use serde_json::json;

#[derive(Debug)]
struct Profiles;

#[async_trait]
impl ConfigProfileCatalog for Profiles {
    async fn list(&self, workspace: Option<&Path>) -> PortResult<ConfigProfileListing> {
        let mut sources = vec![ConfigProfileSource {
            layer: "user".into(),
            source: "/home/me/.config/craft/config.toml".into(),
        }];
        if let Some(w) = workspace {
            sources.push(ConfigProfileSource {
                layer: "project".into(),
                source: w.join(".craft/config.toml").display().to_string(),
            });
        }
        Ok(ConfigProfileListing {
            items: vec![
                ConfigProfileSummary {
                    name: "cautious".into(),
                    description: Some("Read-only planning".into()),
                    sources: sources.clone(),
                    keys: vec![ConfigProfileKey {
                        key: "permissions.default_mode".into(),
                        scope: ConfigProfileKeyScope::Session,
                    }],
                    ignored_keys: Vec::new(),
                    problems: Vec::new(),
                },
                ConfigProfileSummary {
                    name: "ops".into(),
                    description: None,
                    sources,
                    keys: vec![ConfigProfileKey {
                        key: "server.port".into(),
                        scope: ConfigProfileKeyScope::Daemon,
                    }],
                    ignored_keys: vec!["server.port".into()],
                    problems: Vec::new(),
                },
            ],
            default_profile: None,
        })
    }

    async fn resolve(&self, _: Option<&Path>, name: &str) -> PortResult<ConfigProfileResolution> {
        Ok(match name {
            "cautious" => ConfigProfileResolution::Resolved(ProfileSessionValues {
                reasoning_effort: Some(ReasoningEffort::High),
                permission_mode: Some(PermissionMode::Plan),
                ..ProfileSessionValues::default()
            }),
            "small" => ConfigProfileResolution::Resolved(ProfileSessionValues {
                model: Some(ModelId::new("small-model").unwrap()),
                ..ProfileSessionValues::default()
            }),
            "ops" => ConfigProfileResolution::Resolved(ProfileSessionValues::default()),
            _ => ConfigProfileResolution::Unknown {
                available: vec!["cautious".into(), "ops".into(), "small".into()],
            },
        })
    }

    fn defaults(&self) -> SessionProfileDefaults {
        SessionProfileDefaults::default()
    }
}

async fn fx() -> Fx {
    Fx::with(Options {
        profiles: Some(Arc::new(Profiles)),
        ..Options::default()
    })
    .await
}

#[tokio::test]
async fn profile_list_reports_definitions_and_a_session_workspace() {
    let fx = fx().await;
    let all = fx.ok("profile.list", json!({})).await;
    conform("profile.list", &all);
    assert_eq!(all["items"][0]["name"], "cautious");
    assert_eq!(all["items"][0]["keys"][0]["scope"], "session");
    assert_eq!(all["items"][1]["ignored_keys"], json!(["server.port"]));
    assert_eq!(all["items"][0]["sources"].as_array().unwrap().len(), 1);

    let session = fx.session().await;
    let scoped = fx.ok("profile.list", json!({"session_id": session})).await;
    assert_eq!(scoped["items"][0]["sources"][1]["layer"], "project");

    let err = fx
        .err("profile.list", json!({"workspace_id": "wks_01JNOPE"}))
        .await;
    assert_err(&err, -32004, "not_found");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn session_create_applies_a_profile_and_reports_it() {
    let fx = fx().await;
    let created = fx
        .ok(
            "session.create",
            json!({
                "project_id": fx.project,
                "workspace_id": fx.workspace,
                "profile": "cautious",
            }),
        )
        .await;
    conform("session.create", &created);
    let s = &created["session"];
    assert_eq!(s["configuration"]["profile"], "cautious");
    assert_eq!(s["configuration"]["reasoning_effort"], "high");
    assert_eq!(s["permission_mode"], "plan");

    let id = s["id"].as_str().unwrap();
    let got = fx.ok("session.get", json!({"session_id": id})).await;
    assert_eq!(got["session"]["configuration"]["profile"], "cautious");
    let listed = fx.ok("session.list", json!({})).await;
    assert!(
        listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["configuration"]["profile"] == "cautious"),
        "{listed:#}"
    );

    let err = fx
        .err(
            "session.create",
            json!({"project_id": fx.project, "workspace_id": fx.workspace, "profile": "nope"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    assert_eq!(err["data"]["details"]["field"], "profile", "{err:#}");
    assert_eq!(err["data"]["details"]["code"], "unknown_profile");
    assert_eq!(
        err["data"]["details"]["available"],
        json!(["cautious", "ops", "small"])
    );

    // Without a profile: as before, and the member stays absent.
    let plain = fx.session().await;
    let got = fx.ok("session.get", json!({"session_id": plain})).await;
    assert!(got["session"]["configuration"].get("profile").is_none());
    assert_eq!(got["session"]["permission_mode"], "default");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn set_profile_applies_clears_and_is_guarded() {
    let fx = fx().await;
    let id = fx.session().await;
    let r = fx
        .ok(
            "session.set_profile",
            json!({"session_id": id, "profile": "cautious"}),
        )
        .await;
    conform("session.set_profile", &r);
    assert_eq!(r["session"]["configuration"]["profile"], "cautious");
    assert_eq!(r["session"]["permission_mode"], "plan");

    // `session.update` with a configuration cannot change the label.
    let updated = fx
        .ok(
            "session.update",
            json!({"session_id": id, "configuration": {"reasoning_effort": "high", "profile": "ops"}}),
        )
        .await;
    assert_eq!(updated["session"]["configuration"]["profile"], "cautious");

    let cleared = fx
        .ok(
            "session.set_profile",
            json!({"session_id": id, "profile": null}),
        )
        .await;
    assert!(
        cleared["session"]["configuration"].get("profile").is_none(),
        "{cleared:#}"
    );
    assert_eq!(cleared["session"]["configuration"]["reasoning_effort"], "high");
    assert_eq!(cleared["session"]["permission_mode"], "plan");

    let err = fx
        .err(
            "session.set_profile",
            json!({"session_id": id, "profile": "../etc"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let err = fx
        .err(
            "session.set_profile",
            json!({"session_id": id, "profile": "ops", "expected_revision": 1}),
        )
        .await;
    assert_eq!(err["data"]["kind"], "conflict", "{err:#}");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn without_a_catalog_profiles_are_unsupported_and_create_is_unchanged() {
    let fx = Fx::new().await;
    let err = fx.err("profile.list", json!({})).await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx
        .err(
            "session.create",
            json!({"project_id": fx.project, "workspace_id": fx.workspace, "profile": "x"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let id = fx.session().await;
    let got = fx.ok("session.get", json!({"session_id": id})).await;
    assert!(got["session"]["configuration"].get("profile").is_none());
    fx.ts.shutdown().await;
}
