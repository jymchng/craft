//! Session controls, catalog and workspace views over real sockets:
//! `session.set_model`, `session.compact`, `session.context`,
//! `session.usage`, `provider.list`, `model.list`, `workspace.list_files`,
//! `workspace.status`, `workspace.diff`.
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;
mod ns_support;

use std::sync::Arc;

use async_trait::async_trait;
use common::Options;
use craft_application::ports::{PortError, PortResult};
use craft_application::services::testing::Harness;
use craft_application::services::{
    ChangeKind, ControlsConfig, DiffQuery, DiffView, EntryKind, FileDiff, FileEntry, FileScan,
    ModelCatalog, ModelLookup, ProviderEntry, ScanRequest, ScanSource, ServiceExtensions,
    StatusView, WorkspaceInspector,
};
use craft_domain::entities::{ModelCapabilities, ModelInfo, Workspace};
use craft_domain::names::{ModelId, ProviderId};
use ns_support::{Fx, assert_err, ok_on};
use serde_json::json;

#[derive(Debug)]
struct Catalog;

fn model(id: &str, reasoning: bool) -> ModelInfo {
    ModelInfo {
        id: ModelId::new(id).unwrap(),
        provider_id: ProviderId::new("mock").unwrap(),
        display_name: id.to_owned(),
        capabilities: ModelCapabilities {
            context_window: 128_000,
            max_output_tokens: Some(4_096),
            tool_calling: true,
            streaming: true,
            image_input: false,
            reasoning,
            structured_output: false,
            provider_specific: Default::default(),
        },
    }
}

#[async_trait]
impl ModelCatalog for Catalog {
    async fn providers(&self) -> PortResult<Vec<ProviderEntry>> {
        Ok(vec![ProviderEntry {
            id: "mock".into(),
            name: "Mock".into(),
            configured: true,
            health: Some("ok".into()),
        }])
    }
    async fn models(&self, _: Option<&ProviderId>) -> PortResult<Vec<ModelInfo>> {
        Ok(vec![
            model("mock-a", false),
            model("mock-b", true),
            model("mock-c", false),
        ])
    }
    async fn lookup(&self, _: Option<&ProviderId>, m: &ModelId) -> PortResult<ModelLookup> {
        Ok(match m.as_str() {
            "mock-a" => ModelLookup::Listed(model("mock-a", false)),
            "mock-b" => ModelLookup::Listed(model("mock-b", true)),
            _ => ModelLookup::Unknown,
        })
    }
    fn default_model(&self) -> Option<(Option<ProviderId>, ModelId)> {
        Some((None, ModelId::new("mock-a").unwrap()))
    }
}

#[derive(Debug)]
struct Inspector;

#[async_trait]
impl WorkspaceInspector for Inspector {
    async fn list_files(&self, _: &Workspace, _: &ScanRequest) -> PortResult<FileScan> {
        Ok(FileScan {
            entries: ["b.rs", "a/x.rs", "a/y.md"]
                .into_iter()
                .map(|p| FileEntry {
                    path: p.into(),
                    kind: EntryKind::File,
                    size: Some(3),
                })
                .collect(),
            source: ScanSource::Git,
            truncated: false,
        })
    }
    async fn status(&self, _: &Workspace) -> PortResult<StatusView> {
        Err(PortError::Unsupported(
            "the workspace is not a git repository".into(),
        ))
    }
    async fn diff(&self, _: &Workspace, _: &DiffQuery) -> PortResult<DiffView> {
        Ok(DiffView {
            base: "0123abcd".into(),
            files: vec![FileDiff {
                path: "b.rs".into(),
                original_path: None,
                change: ChangeKind::Modified,
                additions: Some(2),
                deletions: Some(1),
                binary: false,
                diff: Some("diff --git a/b.rs b/b.rs\n-x\n+y\n+z\n".into()),
                truncated: false,
            }],
            truncated: false,
        })
    }
}

fn extensions(h: &Harness) -> ServiceExtensions {
    ServiceExtensions {
        catalog: Arc::new(Catalog),
        usage: Some(Arc::new(h.store.clone())),
        inspector: Arc::new(Inspector),
        controls: ControlsConfig {
            compaction_threshold: Some(0.8),
        },
    }
}

async fn fx() -> Fx {
    Fx::with(Options {
        extensions,
        ..Options::default()
    })
    .await
}

#[tokio::test]
async fn catalog_lists_providers_and_pages_models() {
    let fx = fx().await;
    let providers = fx.ok("provider.list", json!({})).await;
    assert_eq!(providers["items"][0]["id"], "mock");
    assert_eq!(providers["items"][0]["configured"], true);
    let page = fx.ok("model.list", json!({"limit": 2})).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    assert_eq!(page["items"][0]["id"], "mock-a");
    assert_eq!(page["items"][0]["context_window"], 128_000);
    assert_eq!(
        page["items"][1]["capabilities"],
        json!(["tools", "streaming", "reasoning"])
    );
    let rest = fx
        .ok(
            "model.list",
            json!({"limit": 2, "cursor": page["next_cursor"]}),
        )
        .await;
    assert_eq!(rest["items"][0]["id"], "mock-c");
    assert!(rest.get("next_cursor").is_none());
    let err = fx.err("model.list", json!({"cursor": "bogus"})).await;
    assert_err(&err, -32003, "validation");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn set_model_validates_persists_and_reports() {
    let fx = fx().await;
    let id = fx.session().await;
    let r = fx
        .ok(
            "session.set_model",
            json!({"session_id": id, "model": "mock-b", "reasoning_effort": "high"}),
        )
        .await;
    assert_eq!(r["session"]["configuration"]["model"], "mock-b");
    assert_eq!(r["session"]["configuration"]["reasoning_effort"], "high");
    assert_eq!(r["model"]["context_window"], 128_000);

    let err = fx
        .err(
            "session.set_model",
            json!({"session_id": id, "model": "gpt-nonexistent"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    assert_eq!(err["data"]["details"]["code"], "unknown_model", "{err:#}");
    let err = fx
        .err(
            "session.set_model",
            json!({"session_id": id, "model": "mock-a", "reasoning_effort": "high"}),
        )
        .await;
    assert_eq!(err["data"]["details"]["code"], "reasoning_unsupported");
    let err = fx
        .err(
            "session.set_model",
            json!({"session_id": id, "reasoning_effort": "turbo"}),
        )
        .await;
    assert_err(&err, -32003, "validation");

    // session.update replacing the configuration is validated the same way.
    let err = fx
        .err(
            "session.update",
            json!({"session_id": id, "configuration": {"model": "nope"}}),
        )
        .await;
    assert_eq!(err["data"]["details"]["code"], "unknown_model");

    // `null` clears.
    let r = fx
        .ok(
            "session.set_model",
            json!({"session_id": id, "model": null, "reasoning_effort": null}),
        )
        .await;
    assert!(r["session"]["configuration"].get("model").is_none());
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn context_and_usage_report_known_numbers_only() {
    let fx = fx().await;
    let id = fx.session().await;
    let ctx = fx.ok("session.context", json!({"session_id": id})).await;
    assert_eq!(ctx["model_id"], "mock-a");
    assert_eq!(ctx["model_source"], "default");
    assert_eq!(ctx["context_window"], 128_000);
    assert_eq!(ctx["compaction_threshold"], 0.8);
    assert_eq!(ctx["compaction_strategy"], "summarize");
    assert_eq!(ctx["summary_active"], false);
    assert!(ctx.get("last_input_tokens").is_none());
    let usage = fx.ok("session.usage", json!({"session_id": id})).await;
    assert_eq!(usage["requests"], 0);
    assert_eq!(usage["tokens"]["input_tokens"], 0);
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn compact_queues_a_turn_and_is_refused_while_busy() {
    let fx = fx().await;
    let id = fx.session().await;
    let r =
        fx.c.call_meta(
            "session.compact",
            json!({"session_id": id, "instructions": "keep decisions"}),
            json!({"idempotency_key": "compact-1"}),
        )
        .await["result"]
            .clone();
    ns_support::conform("session.compact", &r);
    assert_eq!(r["turn"]["status"], "queued");
    assert_eq!(r["session"]["status"], "queued");
    // The same key replays the recorded outcome.
    let again =
        fx.c.call_meta(
            "session.compact",
            json!({"session_id": id, "instructions": "keep decisions"}),
            json!({"idempotency_key": "compact-1"}),
        )
        .await["result"]
            .clone();
    assert_eq!(again["turn"]["id"], r["turn"]["id"]);
    // A new request while the compaction turn is queued is refused.
    let err = fx.err("session.compact", json!({"session_id": id})).await;
    assert_err(&err, -32005, "session_conflict");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn workspace_views_answer_through_the_inspector() {
    let fx = fx().await;
    let id = fx.session().await;
    let files = fx
        .ok(
            "workspace.list_files",
            json!({"session_id": id, "prefix": "a/", "include_directories": true}),
        )
        .await;
    let paths: Vec<&str> = files["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["path"].as_str().unwrap())
        .collect();
    assert_eq!(paths, ["a/x.rs", "a/y.md"]);
    assert_eq!(files["source"], "git");
    let globbed = fx
        .ok(
            "workspace.list_files",
            json!({"session_id": id, "glob": "**/*.rs", "limit": 1}),
        )
        .await;
    assert_eq!(globbed["items"].as_array().unwrap().len(), 1);
    assert!(globbed["next_cursor"].is_string());

    let err = fx.err("workspace.status", json!({"session_id": id})).await;
    assert_err(&err, -32009, "unsupported_capability");

    let diff = fx.ok("workspace.diff", json!({"session_id": id})).await;
    assert_eq!(diff["base"], "0123abcd");
    assert_eq!(diff["additions"], 2);
    assert_eq!(diff["files"][0]["change"], "modified");
    assert!(diff["files"][0]["diff"].as_str().unwrap().contains("+z"));
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn observers_cannot_switch_models_or_compact() {
    let fx = fx().await;
    let id = fx.session().await;
    let observer = fx.ts.unix_client(&[]).await;
    ok_on(
        &observer,
        "session.attach",
        json!({"session_id": id, "access_level": "observer"}),
    )
    .await;
    for (m, p) in [
        (
            "session.set_model",
            json!({"session_id": id, "model": "mock-b"}),
        ),
        ("session.compact", json!({"session_id": id})),
    ] {
        let err = observer.call(m, p).await.unwrap_err();
        assert_err(&err, -32002, "authorization");
    }
    for (m, p) in [
        ("session.context", json!({"session_id": id})),
        ("session.usage", json!({"session_id": id})),
        ("workspace.list_files", json!({"session_id": id})),
        ("workspace.diff", json!({"session_id": id})),
    ] {
        ok_on(&observer, m, p).await;
    }
    // Another user sees nothing.
    let other = fx.other_user(&[]).await;
    let err = other
        .call("workspace.list_files", json!({"session_id": id}))
        .await
        .unwrap_err();
    assert_err(&err, -32004, "not_found");
    fx.ts.shutdown().await;
}

#[tokio::test]
async fn without_extensions_the_controls_answer_unsupported_or_refuse() {
    let fx = Fx::new().await;
    let id = fx.session().await;
    let err = fx
        .err("workspace.list_files", json!({"session_id": id}))
        .await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx.err("session.usage", json!({"session_id": id})).await;
    assert_err(&err, -32009, "unsupported_capability");
    let err = fx
        .err(
            "session.set_model",
            json!({"session_id": id, "model": "anything"}),
        )
        .await;
    assert_err(&err, -32003, "validation");
    let providers = fx.ok("provider.list", json!({})).await;
    assert!(providers["items"].as_array().unwrap().is_empty());
    fx.ts.shutdown().await;
}
