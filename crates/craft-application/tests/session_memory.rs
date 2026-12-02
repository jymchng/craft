//! `SessionMemoryService` (WP12 T4) over the in-memory backend and the test
//! memory service: scope resolution (every session equivalent, session scope
//! visible to descendants), write provenance and taint, index freshness after
//! a write (the stale-snapshot regression), near-duplicate hints, claim
//! checks feeding the index, deterministic recall, and the search contract.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use chrono::Duration;
use craft_application::contract::{created_event, root_session};
use craft_application::memory::{BasicMemoryService, MemoryStore};
use craft_application::ports::{
    IndexedMemory, MemoryCallContext, MemoryRequest, MemoryResponse, MemorySave, MemorySearch,
    MemorySearchQuery, MemoryTarget, SessionMemory, SessionMemoryError, SessionRepo,
    ToolExecutionRepo,
};
use craft_application::services::{SessionMemoryConfig, SessionMemoryPorts, SessionMemoryService};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::entities::{
    ClaimCheckResult, MemoryClaimCheck, MemoryName, MemoryScope, MemoryScopeKind, MemoryType,
    Session, ToolExecution,
};
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::names::ToolId;

struct Env {
    store: MemoryStore,
    clock: Arc<ManualClock>,
    memory: SessionMemoryService,
}

fn env() -> Env {
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = MemoryStore::with_clock(clock.clone());
    let service = BasicMemoryService::new(Arc::new(store.clone()), clock.clone());
    let memory = SessionMemoryService::new(
        SessionMemoryPorts {
            memory: Arc::new(service),
            repository: Arc::new(store.clone()),
            search: Arc::new(store.clone()),
            sessions: Arc::new(store.clone()),
            tool_executions: Arc::new(store.clone()),
            clock: clock.clone(),
        },
        SessionMemoryConfig::default(),
    );
    Env {
        store,
        clock,
        memory,
    }
}

impl Env {
    async fn session(&self, parent: Option<&Session>) -> Session {
        let now = self.clock.now();
        let mut s = root_session("memory", &[], now);
        if let Some(p) = parent {
            s.project_id = p.project_id;
            s.workspace_id = p.workspace_id;
            s.owner_id = p.owner_id;
            s.parent_session_id = Some(p.id);
        }
        SessionRepo::create(&self.store, s.clone(), vec![created_event(&s, now)])
            .await
            .unwrap();
        s
    }

    /// A recorded tool call of `session` in `turn` (the `memory` call itself
    /// or an earlier call of the turn).
    async fn call(&self, session: SessionId, turn: TurnId, tool: &str) -> ToolExecution {
        let t = ToolExecution::request(
            session,
            turn,
            ToolId::new(tool).unwrap(),
            serde_json::json!({}),
            self.clock.now(),
        );
        ToolExecutionRepo::create(&self.store, t.clone())
            .await
            .unwrap();
        t
    }

    async fn tool_ctx(&self, session: &Session) -> MemoryCallContext {
        let turn = TurnId::new();
        let call = self.call(session.id, turn, "memory").await;
        MemoryCallContext {
            session_id: session.id,
            agent_id: None,
            turn_id: Some(turn),
            tool_execution_id: Some(call.id),
        }
    }

    async fn save(
        &self,
        ctx: &MemoryCallContext,
        name: &str,
        description: &str,
        body: &str,
    ) -> Result<MemoryResponse, SessionMemoryError> {
        self.memory
            .call(
                ctx,
                MemoryRequest::Save {
                    save: MemorySave {
                        name: MemoryName::new(name).unwrap(),
                        memory_type: MemoryType::Project,
                        description: description.to_owned(),
                        body: body.to_owned(),
                        scope: None,
                        links: Vec::new(),
                    },
                },
            )
            .await
    }

    async fn index(&self, session: &Session) -> Vec<IndexedMemory> {
        match self
            .memory
            .call(
                &MemoryCallContext::session(session.id),
                MemoryRequest::Index,
            )
            .await
            .unwrap()
        {
            MemoryResponse::Index(s) => {
                let mut e = s.entries;
                e.sort_by(|a, b| a.name.cmp(&b.name));
                e
            }
            other => panic!("unexpected {other:?}"),
        }
    }
}

fn names(index: &[IndexedMemory]) -> Vec<&str> {
    index.iter().map(|e| e.name.as_str()).collect()
}

#[tokio::test]
async fn a_save_is_in_the_very_next_index_of_every_session() {
    let env = env();
    let a = env.session(None).await;
    let other = env.session(Some(&a)).await;
    // Prime the index cache of both sessions: it must not serve this
    // snapshot again after the write (the stale-snapshot regression).
    assert!(env.index(&a).await.is_empty());
    assert!(env.index(&other).await.is_empty());
    let ctx = env.tool_ctx(&a).await;
    env.save(
        &ctx,
        "release-steps",
        "Release uses cargo dist",
        "Run `cargo dist build`.",
    )
    .await
    .unwrap();
    assert_eq!(names(&env.index(&a).await), vec!["release-steps"]);
    assert_eq!(names(&env.index(&other).await), vec!["release-steps"]);
}

#[tokio::test]
async fn every_session_of_a_project_resolves_the_same_scopes() {
    let env = env();
    let parent = env.session(None).await;
    let child = env.session(Some(&parent)).await;
    let ctx = env.tool_ctx(&parent).await;
    env.save(&ctx, "shared-fact", "A project fact", "Body.")
        .await
        .unwrap();
    // Session scope: visible to the session and its descendants only.
    env.memory
        .call(
            &ctx,
            MemoryRequest::Save {
                save: MemorySave {
                    name: MemoryName::new("parent-scratch").unwrap(),
                    memory_type: MemoryType::Project,
                    description: "Scratch note of the parent session".into(),
                    body: "Body.".into(),
                    scope: Some(MemoryScopeKind::Session),
                    links: Vec::new(),
                },
            },
        )
        .await
        .unwrap();
    let child_ctx = env.tool_ctx(&child).await;
    env.memory
        .call(
            &child_ctx,
            MemoryRequest::Save {
                save: MemorySave {
                    name: MemoryName::new("child-scratch").unwrap(),
                    memory_type: MemoryType::Project,
                    description: "Scratch note of the child session".into(),
                    body: "Body.".into(),
                    scope: Some(MemoryScopeKind::Session),
                    links: Vec::new(),
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(
        names(&env.index(&parent).await),
        vec!["parent-scratch", "shared-fact"]
    );
    assert_eq!(
        names(&env.index(&child).await),
        vec!["child-scratch", "parent-scratch", "shared-fact"]
    );
}

#[tokio::test]
async fn writes_need_a_recorded_call_and_record_provenance_and_taint() {
    let env = env();
    let s = env.session(None).await;
    let err = env
        .save(&MemoryCallContext::session(s.id), "x-note", "d", "b")
        .await
        .unwrap_err();
    assert!(matches!(err, SessionMemoryError::Invalid { .. }), "{err:?}");

    // A call of another session is refused.
    let other = env.session(None).await;
    let mut forged = env.tool_ctx(&other).await;
    forged.session_id = s.id;
    assert_eq!(
        env.save(&forged, "x-note", "d", "b").await.unwrap_err(),
        SessionMemoryError::Forbidden
    );

    // Taint: the turn fetched a web page and called an MCP tool first.
    let turn = TurnId::new();
    env.call(s.id, turn, "http_fetch").await;
    env.call(s.id, turn, "mcp__docs__search").await;
    env.call(s.id, turn, "fs_read").await;
    let call = env.call(s.id, turn, "memory").await;
    let ctx = MemoryCallContext {
        session_id: s.id,
        agent_id: None,
        turn_id: Some(turn),
        tool_execution_id: Some(call.id),
    };
    let MemoryResponse::Saved(saved) = env
        .save(&ctx, "web-fact", "From the web", "Body.")
        .await
        .unwrap()
    else {
        panic!("not saved")
    };
    let origin = &saved.entry.origin;
    assert_eq!(origin.session_id, Some(s.id));
    assert_eq!(origin.turn_id, Some(turn));
    assert_eq!(origin.tool_execution_id, Some(call.id));
    let tainted: Vec<&str> = origin.tainted_by.iter().map(|t| t.as_str()).collect();
    assert_eq!(tainted, vec!["http_fetch", "mcp__docs__search"]);
}

#[tokio::test]
async fn save_reports_near_duplicates_and_refuses_a_taken_name() {
    let env = env();
    let s = env.session(None).await;
    let ctx = env.tool_ctx(&s).await;
    env.save(
        &ctx,
        "release-process",
        "Release process uses cargo dist and signed tags",
        "Run cargo dist.",
    )
    .await
    .unwrap();
    env.save(&ctx, "ci-cache", "CI caches the target directory", "Body.")
        .await
        .unwrap();
    let MemoryResponse::Saved(second) = env
        .save(
            &ctx,
            "release-steps",
            "Release steps: cargo dist, signed tags",
            "Sign the tag.",
        )
        .await
        .unwrap()
    else {
        panic!("not saved")
    };
    let dups: Vec<&str> = second
        .near_duplicates
        .iter()
        .map(|e| e.content.name.as_str())
        .collect();
    assert_eq!(dups, vec!["release-process"]);

    let err = env
        .save(&ctx, "release-steps", "Again", "Body.")
        .await
        .unwrap_err();
    let SessionMemoryError::AlreadyExists {
        name,
        near_duplicates,
    } = err
    else {
        panic!("{err:?}")
    };
    assert_eq!(name.as_str(), "release-steps");
    assert_eq!(near_duplicates[0].content.name.as_str(), "release-steps");
}

#[tokio::test]
async fn recorded_claim_checks_mark_the_index_line_suspect() {
    let env = env();
    let s = env.session(None).await;
    let ctx = env.tool_ctx(&s).await;
    let MemoryResponse::Saved(saved) = env
        .save(
            &ctx,
            "probe-helper",
            "Where the probe helper lives",
            "The helper is `build_probe_helper` in `src/memprobe_helper.py`.",
        )
        .await
        .unwrap()
    else {
        panic!("not saved")
    };
    assert!(env.index(&s).await[0].suspect.is_none());
    let entry = saved.entry;
    let checks: Vec<MemoryClaimCheck> = entry
        .content
        .claims
        .iter()
        .map(|c| MemoryClaimCheck {
            claim: c.clone(),
            result: ClaimCheckResult::Missing,
            checked_at: env.clock.now(),
        })
        .collect();
    assert_eq!(checks.len(), 2);
    let MemoryResponse::Checked(checked) = env
        .memory
        .call(
            &MemoryCallContext::session(s.id),
            MemoryRequest::RecordChecks {
                memory_id: entry.id,
                revision: entry.revision,
                checks,
                mark_verified: false,
            },
        )
        .await
        .unwrap()
    else {
        panic!("not checked")
    };
    let reason = checked.suspect.unwrap();
    assert!(
        reason.contains("src/memprobe_helper.py not found"),
        "{reason}"
    );
    // The cached index is refreshed by the claim-check epoch.
    let line = &env.index(&s).await[0];
    assert_eq!(line.suspect.as_deref(), Some(reason.as_str()));

    // Marking verified is a write: it needs the tool call.
    let err = env
        .memory
        .call(
            &MemoryCallContext::session(s.id),
            MemoryRequest::RecordChecks {
                memory_id: entry.id,
                revision: entry.revision,
                checks: Vec::new(),
                mark_verified: true,
            },
        )
        .await
        .unwrap_err();
    assert!(matches!(err, SessionMemoryError::Invalid { .. }));
}

#[tokio::test]
async fn recall_is_deterministic_and_relevant() {
    let env = env();
    let s = env.session(None).await;
    let ctx = env.tool_ctx(&s).await;
    env.save(
        &ctx,
        "deploy-fridays",
        "No deploys on Fridays",
        "Deploys are frozen on Fridays.",
    )
    .await
    .unwrap();
    env.clock.advance(Duration::minutes(1));
    env.save(
        &ctx,
        "db-migrations",
        "Migrations run with sqlx",
        "Use sqlx migrate run.",
    )
    .await
    .unwrap();
    env.save(
        &ctx,
        "deploy-tool",
        "Deploy with the release script",
        "Deploy runs scripts/release.sh.",
    )
    .await
    .unwrap();
    let recall = |text: &'static str| {
        let memory = &env.memory;
        let id = s.id;
        async move {
            match memory
                .call(
                    &MemoryCallContext::session(id),
                    MemoryRequest::Recall {
                        text: text.into(),
                        max_entries: 3,
                    },
                )
                .await
                .unwrap()
            {
                MemoryResponse::Hits { hits } => hits
                    .into_iter()
                    .map(|h| h.entry.content.name.to_string())
                    .collect::<Vec<_>>(),
                other => panic!("unexpected {other:?}"),
            }
        }
    };
    let first = recall("Can we deploy on Fridays?").await;
    assert_eq!(first.first().map(String::as_str), Some("deploy-fridays"));
    assert!(!first.contains(&"db-migrations".to_owned()));
    assert_eq!(recall("Can we deploy on Fridays?").await, first);
    assert!(recall("the of and").await.is_empty());
}

#[tokio::test]
async fn search_never_returns_deleted_or_foreign_entries() {
    let env = env();
    let s = env.session(None).await;
    let stranger = env.session(None).await;
    let ctx = env.tool_ctx(&s).await;
    let sctx = env.tool_ctx(&stranger).await;
    env.save(&ctx, "alpha-note", "Alpha topic", "alpha")
        .await
        .unwrap();
    env.save(&ctx, "alpha-gone", "Alpha old", "alpha")
        .await
        .unwrap();
    env.save(&sctx, "alpha-theirs", "Alpha elsewhere", "alpha")
        .await
        .unwrap();
    env.memory
        .call(
            &ctx,
            MemoryRequest::Delete {
                target: MemoryTarget::Name {
                    name: MemoryName::new("alpha-gone").unwrap(),
                    scope: None,
                },
                expected_revision: None,
                reason: Some("obsolete".into()),
            },
        )
        .await
        .unwrap();
    let MemoryResponse::Hits { hits } = env
        .memory
        .call(
            &MemoryCallContext::session(s.id),
            MemoryRequest::Search {
                query: "alpha".into(),
                scope: None,
                types: Vec::new(),
                limit: 10,
            },
        )
        .await
        .unwrap()
    else {
        panic!()
    };
    let found: Vec<&str> = hits.iter().map(|h| h.entry.content.name.as_str()).collect();
    assert_eq!(found, vec!["alpha-note"]);
    assert_eq!(env.index(&s).await.len(), 1);

    // The port itself: empty scopes or terms match nothing.
    let none = MemorySearch::search(
        &env.store,
        &MemorySearchQuery {
            scopes: Vec::new(),
            types: Vec::new(),
            terms: vec!["alpha".into()],
            limit: 10,
        },
    )
    .await
    .unwrap();
    assert!(none.is_empty());
    let scope = MemoryScope::Project {
        project_id: s.project_id,
    };
    let none = MemorySearch::search(
        &env.store,
        &MemorySearchQuery {
            scopes: vec![scope],
            types: Vec::new(),
            terms: vec!["\"alpha OR".into()],
            limit: 10,
        },
    )
    .await
    .unwrap();
    assert!(none.is_empty());
}

#[tokio::test]
async fn disabled_memory_answers_disabled() {
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = MemoryStore::with_clock(clock.clone());
    let memory = SessionMemoryService::new(
        SessionMemoryPorts {
            memory: Arc::new(BasicMemoryService::new(
                Arc::new(store.clone()),
                clock.clone(),
            )),
            repository: Arc::new(store.clone()),
            search: Arc::new(store.clone()),
            sessions: Arc::new(store.clone()),
            tool_executions: Arc::new(store),
            clock,
        },
        SessionMemoryConfig {
            enabled: false,
            ..SessionMemoryConfig::default()
        },
    );
    assert_eq!(
        memory
            .call(
                &MemoryCallContext::session(SessionId::new()),
                MemoryRequest::Index
            )
            .await
            .unwrap_err(),
        SessionMemoryError::Disabled
    );
}
