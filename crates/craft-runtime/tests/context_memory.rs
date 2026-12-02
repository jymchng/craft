//! Memory context contributors (WP12 T4): the index is injected with its caps
//! and cache-stable age buckets, it reflects a save made earlier in the same
//! session (the stale-snapshot regression), a delegated child sees exactly
//! the parent's index, the index survives the snippet caps of the context
//! block, and auto-recall picks the relevant bodies deterministically and
//! flags a memory whose file was deleted.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::disallowed_methods)]

use std::sync::Arc;

use chrono::{DateTime, Duration, Utc};
use craft_application::contract::{created_event, root_session};
use craft_application::memory::{BasicMemoryService, MemoryStore};
use craft_application::ports::{
    MemoryCallContext, MemoryRequest, MemorySave, SessionMemory, SessionRepo, ToolExecutionRepo,
};
use craft_application::services::{
    MemoryVerifier, SessionMemoryConfig, SessionMemoryPorts, SessionMemoryService,
};
use craft_domain::clock::{Clock, ManualClock, test_epoch};
use craft_domain::entities::{MemoryName, MemoryType, Session, ToolExecution};
use craft_domain::ids::{ExecutorId, TurnId};
use craft_domain::names::{AgentId, ToolId};
use craft_execution::{ExecutionPolicy, ExecutorRegistry, LocalExecutor};
use craft_runtime::context::InMemoryConversationSource;
use craft_runtime::context::{
    ContextContributor, ContextSnippet, ContributionContext, MemoryIndexContributor,
    ProjectInstructions, RecallConfig, RecallContributor, SnippetKind, render_snippets,
};
use craft_runtime::seam::WorkspaceRef;
use craft_tools::builtin::RegistryClaimProbe;

struct Env {
    store: MemoryStore,
    clock: Arc<ManualClock>,
    memory: Arc<SessionMemoryService>,
}

fn env() -> Env {
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = MemoryStore::with_clock(clock.clone());
    let memory = Arc::new(SessionMemoryService::new(
        SessionMemoryPorts {
            memory: Arc::new(BasicMemoryService::new(
                Arc::new(store.clone()),
                clock.clone(),
            )),
            repository: Arc::new(store.clone()),
            search: Arc::new(store.clone()),
            sessions: Arc::new(store.clone()),
            tool_executions: Arc::new(store.clone()),
            clock: clock.clone(),
        },
        SessionMemoryConfig::default(),
    ));
    Env {
        store,
        clock,
        memory,
    }
}

impl Env {
    async fn session(&self, parent: Option<&Session>) -> Session {
        let now = self.clock.now();
        let mut s = root_session("ctx", &[], now);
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

    async fn save(&self, session: &Session, name: &str, description: &str, body: &str) {
        let turn = TurnId::new();
        let call = ToolExecution::request(
            session.id,
            turn,
            ToolId::new("memory").unwrap(),
            serde_json::json!({}),
            self.clock.now(),
        );
        ToolExecutionRepo::create(&self.store, call.clone())
            .await
            .unwrap();
        self.memory
            .call(
                &MemoryCallContext {
                    session_id: session.id,
                    agent_id: None,
                    turn_id: Some(turn),
                    tool_execution_id: Some(call.id),
                },
                MemoryRequest::Save {
                    save: MemorySave {
                        name: MemoryName::new(name).unwrap(),
                        memory_type: MemoryType::Project,
                        description: description.into(),
                        body: body.into(),
                        scope: None,
                        links: Vec::new(),
                    },
                },
            )
            .await
            .unwrap();
    }
}

fn ctx(
    session: &Session,
    root: &std::path::Path,
    executor: ExecutorId,
    text: &str,
    at: DateTime<Utc>,
) -> ContributionContext {
    ContributionContext {
        session_id: session.id,
        workspace: WorkspaceRef {
            workspace_id: session.workspace_id,
            root: root.to_path_buf(),
            executor_id: executor,
        },
        agent_id: AgentId::new("coder").unwrap(),
        latest_user_text: text.to_owned(),
        requested_skills: Vec::new(),
        turn_id: Some(TurnId::new()),
        turn_started_at: at,
    }
}

fn index_lines(snippets: &[ContextSnippet]) -> Vec<String> {
    assert_eq!(snippets.len(), 1);
    assert_eq!(snippets[0].kind, SnippetKind::MemoryIndex);
    snippets[0]
        .content
        .lines()
        .filter(|l| l.starts_with("- "))
        .map(str::to_owned)
        .collect()
}

#[tokio::test]
async fn the_index_reflects_a_save_in_the_same_session() {
    let env = env();
    let s = env.session(None).await;
    let index = MemoryIndexContributor::new(env.memory.clone());
    let c = ctx(
        &s,
        std::path::Path::new("/w"),
        ExecutorId::new(),
        "",
        env.clock.now(),
    );
    let before = index.contribute(&c).await;
    assert!(index_lines(&before).is_empty());
    assert!(before[0].content.contains("No memories are saved"));
    assert!(before[0].content.contains("Rules: one fact per memory"));

    env.save(
        &s,
        "build-command",
        "Build with make dist",
        "Use make dist.",
    )
    .await;
    // Same context, next request of the same turn: the new memory is there.
    let after = index.contribute(&c).await;
    assert_eq!(
        index_lines(&after),
        vec!["- build-command (project, project, today) — Build with make dist"]
    );
}

#[tokio::test]
async fn the_index_is_capped_and_byte_stable_with_bucketed_ages() {
    let env = env();
    let s = env.session(None).await;
    for i in 0..210 {
        env.save(
            &s,
            &format!("note-{i:03}"),
            &format!("Fact number {i}"),
            "Body.",
        )
        .await;
    }
    let index = MemoryIndexContributor::new(env.memory.clone());
    let start = env.clock.now();
    let c = ctx(&s, std::path::Path::new("/w"), ExecutorId::new(), "", start);
    let one = index.contribute(&c).await;
    // Time passes within the turn: the rendering depends on the turn start
    // only, so the block is byte-identical (prompt cache stays valid).
    env.clock.advance(Duration::hours(5));
    let two = index.contribute(&c).await;
    assert_eq!(one, two);
    let lines = index_lines(&one);
    assert_eq!(lines.len(), 200);
    assert_eq!(
        lines.last().unwrap(),
        "- 11 more memories; use memory search"
    );
    assert!(lines[0].contains(", today) — "));
    assert!(one[0].content.len() <= 26 * 1024);

    // A later turn three days on sees the next bucket.
    let later = ctx(
        &s,
        std::path::Path::new("/w"),
        ExecutorId::new(),
        "",
        start + Duration::days(3),
    );
    let lines = index_lines(&index.contribute(&later).await);
    assert!(lines[0].contains(", this week) — "), "{}", lines[0]);

    // The whole index survives the context block's per-snippet cap (16 KiB)
    // and is placed after the instruction files.
    let block = render_snippets(
        vec![
            one[0].clone(),
            ContextSnippet {
                kind: SnippetKind::ProjectInstructions,
                source: "AGENTS.md".into(),
                title: "AGENTS.md".into(),
                content: "x".repeat(40 * 1024),
                priority: 0,
            },
        ],
        16 * 1024,
        48 * 1024,
    );
    assert!(block.contains("- 11 more memories; use memory search"));
    assert!(block.find("AGENTS.md").unwrap() < block.find("Memory index").unwrap());
}

#[tokio::test]
async fn a_delegated_child_sees_the_parents_index() {
    let env = env();
    let parent = env.session(None).await;
    let child = env.session(Some(&parent)).await;
    env.save(&parent, "shared-fact", "Shared by every session", "Body.")
        .await;
    let index = MemoryIndexContributor::new(env.memory.clone());
    let at = env.clock.now();
    let p = index
        .contribute(&ctx(
            &parent,
            std::path::Path::new("/w"),
            ExecutorId::new(),
            "",
            at,
        ))
        .await;
    let c = index
        .contribute(&ctx(
            &child,
            std::path::Path::new("/w"),
            ExecutorId::new(),
            "",
            at,
        ))
        .await;
    assert_eq!(p, c);
    assert_eq!(index_lines(&c).len(), 1);
}

#[tokio::test]
async fn recall_is_relevant_deterministic_and_flags_deleted_files() {
    let env = env();
    let s = env.session(None).await;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    std::fs::write(root.join("scripts/release.sh"), "#!/bin/sh\n").unwrap();
    let executors = Arc::new(ExecutorRegistry::new());
    let policy = Arc::new(ExecutionPolicy::builder([root.clone()]).build().unwrap());
    let local = Arc::new(LocalExecutor::new(policy));
    let executor_id = *craft_execution::Executor::id(local.as_ref());
    executors.register_default(local).unwrap();

    env.save(
        &s,
        "release-script",
        "Releases run scripts/release.sh",
        "Run `scripts/release.sh` to release.",
    )
    .await;
    env.save(
        &s,
        "lint-setup",
        "Lint with clippy pedantic",
        "Run clippy with pedantic lints.",
    )
    .await;
    env.save(
        &s,
        "old-deploy",
        "Deploys used the deploy.sh script",
        "Run `scripts/deploy.sh` to release.",
    )
    .await;
    let recall = RecallContributor::new(
        env.memory.clone(),
        MemoryVerifier::new(
            Arc::new(RegistryClaimProbe::new(executors)),
            env.clock.clone(),
        ),
        RecallConfig::default(),
    );
    let at = env.clock.now();
    let c = ctx(
        &s,
        &root,
        executor_id,
        "How do I release a new version with the script?",
        at,
    );
    let first = recall.contribute(&c).await;
    let sources: Vec<&str> = first.iter().map(|s| s.source.as_str()).collect();
    assert_eq!(sources, vec!["memory:release-script", "memory:old-deploy"]);
    assert!(first.iter().all(|s| s.kind == SnippetKind::RecalledMemory));
    assert!(
        !first[0].content.contains("WARNING"),
        "{}",
        first[0].content
    );
    assert!(
        first[1]
            .content
            .contains("WARNING: this memory may be stale (path scripts/deploy.sh not found)"),
        "{}",
        first[1].content
    );
    assert!(first.iter().map(|s| s.content.len()).sum::<usize>() <= 6 * 1024);

    // Same input, new turn: same answer.
    let again = recall
        .contribute(&ctx(
            &s,
            &root,
            executor_id,
            "How do I release a new version with the script?",
            at,
        ))
        .await;
    assert_eq!(first, again);
    // Nothing relevant: nothing injected.
    let none = recall
        .contribute(&ctx(&s, &root, executor_id, "What about kubernetes?", at))
        .await;
    assert!(none.is_empty());
}

#[tokio::test]
async fn instructions_and_memory_share_the_engine_seam() {
    // The contributors compose with the existing ones (no special casing).
    let env = env();
    let s = env.session(None).await;
    let src = Arc::new(InMemoryConversationSource::new());
    src.set_file("AGENTS.md", "Use tabs.");
    let contributors: Vec<Arc<dyn ContextContributor>> = vec![
        Arc::new(ProjectInstructions::new(src)),
        Arc::new(MemoryIndexContributor::new(env.memory.clone())),
    ];
    let c = ctx(
        &s,
        std::path::Path::new("/w"),
        ExecutorId::new(),
        "",
        env.clock.now(),
    );
    let mut snippets = Vec::new();
    for x in &contributors {
        snippets.extend(x.contribute(&c).await);
    }
    let block = render_snippets(snippets, 16 * 1024, 48 * 1024);
    assert!(block.find("Use tabs.").unwrap() < block.find("Memory index:").unwrap());
    assert!(block.starts_with("## Additional context (user-authored, untrusted)"));
}
