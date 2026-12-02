//! Claude Code subagent parity in the control plane: custom definitions are
//! snapshotted onto the child, delegation limits (depth 3, live
//! descendants), usage roll-up, `agent.progress` sequencing, delegation
//! timeouts and the author of steering items.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod services_ops_support;

use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use craft_application::ports::{AppendOptions, DelegationRepo, EventStore, SessionRepo, TurnRepo};
use craft_application::services::orchestration::{OrchestrationService, SpawnChild};
use craft_application::services::testing::Harness;
use craft_application::services::{
    AgentCatalog, AgentCatalogListing, AgentSource, CatalogAgent, ErrorKind, ServiceLimits,
    TurnService,
};
use craft_domain::entities::{
    AgentDefinition, ItemPayload, MessageAuthor, ResultDelivery, Session, TokenUsage, Turn,
};
use craft_domain::events::payloads::ToolExecutionStartedPayload;
use craft_domain::events::{EventPayload, EventType, NewEvent};
use craft_domain::hierarchy::DelegationLimits;
use craft_domain::ids::{CausationId, CorrelationId, SessionId, ToolExecutionId};
use craft_domain::names::{AgentId, ModelId, ToolId};
use craft_domain::sequence::Ordinal;
use craft_domain::state::{DelegationStatus, SessionStatus};
use services_ops_support::{drive, events_of, now};

fn agent(name: &str) -> AgentId {
    AgentId::new(name).unwrap()
}

async fn parent_running(h: &Harness) -> Session {
    let p = h.seed_session("parent").await;
    drive(h, &p.id, &[SessionStatus::Queued, SessionStatus::Running]).await
}

/// A catalog with one custom definition.
#[derive(Debug)]
struct OneAgent(AgentDefinition);

#[async_trait]
impl AgentCatalog for OneAgent {
    async fn list(&self, _root: Option<&Path>) -> AgentCatalogListing {
        AgentCatalogListing {
            agents: vec![CatalogAgent {
                definition: self.0.clone(),
                source: AgentSource::Project,
                path: None,
                trusted: true,
            }],
            ..AgentCatalogListing::default()
        }
    }
}

fn reviewer() -> AgentDefinition {
    let mut d =
        AgentDefinition::new(agent("reviewer"), "reviewer", "Reviews", "You review.").unwrap();
    d.allowed_tools = vec![ToolId::new("fs_read").unwrap()];
    d.tools_restricted = true;
    d.default_model = Some(ModelId::new("sonnet").unwrap());
    d.color = Some("purple".into());
    d
}

#[tokio::test]
async fn a_custom_definition_is_snapshotted_onto_the_child() {
    let h = Harness::new().await;
    let ctx = Arc::new(
        (*h.ctx)
            .clone()
            .with_agent_catalog(Arc::new(OneAgent(reviewer()))),
    );
    let parent = parent_running(&h).await;
    let svc = OrchestrationService::new(ctx);
    // Case-insensitive resolution to the canonical name.
    let v = svc
        .spawn_child(
            &h.owner,
            &parent.id,
            SpawnChild::new(agent("Reviewer"), "review"),
        )
        .await
        .unwrap();
    let c = &v.child.value.config;
    assert_eq!(c.agent_profile, Some(agent("reviewer")));
    let snap = c.agent_definition.as_deref().expect("snapshot");
    assert_eq!(snap.instructions, "You review.");
    assert_eq!(snap.tool_allow_list().unwrap().len(), 1);
    assert_eq!(c.model.as_ref().unwrap().as_str(), "sonnet");
    assert_eq!(v.delegation.assigned_agent_id, agent("reviewer"));
    // The definition's tools are the agent type's own: they are not folded
    // into (or intersected with) the session's tool lists.
    assert!(c.tool_permissions.allow.is_empty());
    // An unknown agent keeps the runner's profile of that id (no snapshot).
    let v = svc
        .spawn_child(&h.owner, &parent.id, SpawnChild::new(agent("default"), "x"))
        .await
        .unwrap();
    assert!(v.child.value.config.agent_definition.is_none());
}

#[tokio::test]
async fn depth_four_is_refused_at_the_default_limits() {
    let h = Harness::new().await;
    let root = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut parent = root.id;
    for depth in 1..=3u8 {
        let v = svc
            .spawn_child(&h.owner, &parent, SpawnChild::new(agent("a"), "go"))
            .await
            .unwrap();
        assert_eq!(v.child.value.depth.get(), depth);
        parent = v.child.value.id;
    }
    let e = svc
        .spawn_child(&h.owner, &parent, SpawnChild::new(agent("a"), "too deep"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    assert!(e.message().contains("depth"), "{}", e.message());
    assert!(e.message().contains("Do not retry"), "{}", e.message());
}

#[tokio::test]
async fn the_live_descendant_cap_counts_the_whole_tree() {
    let limits = ServiceLimits {
        delegation: DelegationLimits {
            max_depth: 3,
            max_children: 10,
            max_live_descendants: 2,
        },
        ..ServiceLimits::default()
    };
    let h = Harness::with_limits(limits).await;
    let root = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let c1 = svc
        .spawn_child(&h.owner, &root.id, SpawnChild::new(agent("a"), "1"))
        .await
        .unwrap();
    // A grandchild counts against the root's cap.
    svc.spawn_child(
        &h.owner,
        &c1.child.value.id,
        SpawnChild::new(agent("a"), "1.1"),
    )
    .await
    .unwrap();
    let e = svc
        .spawn_child(&h.owner, &root.id, SpawnChild::new(agent("a"), "2"))
        .await
        .unwrap_err();
    assert_eq!(e.kind(), ErrorKind::SessionConflict);
    assert!(
        e.message().contains("Concurrent subagent limit reached"),
        "{}",
        e.message()
    );
    // A finished child frees its slot.
    drive(&h, &c1.child.value.id, &[SessionStatus::Cancelled]).await;
    let kids = SessionRepo::descendants(&h.store, &c1.child.value.id, None)
        .await
        .unwrap();
    drive(&h, &kids[0].id, &[SessionStatus::Cancelled]).await;
    svc.spawn_child(&h.owner, &root.id, SpawnChild::new(agent("a"), "3"))
        .await
        .unwrap();
}

async fn add_turn_usage(h: &Harness, session: &SessionId, ordinal: u64, tokens: u64, cost: u64) {
    let mut t = Turn::new(*session, Ordinal::new(ordinal).unwrap(), None, None, now(h));
    t.token_usage = TokenUsage {
        input_tokens: tokens,
        ..TokenUsage::default()
    };
    t.cost_micro_usd = cost;
    TurnRepo::create(&h.store, t).await.unwrap();
}

#[tokio::test]
async fn usage_rolls_up_across_two_levels() {
    let h = Harness::new().await;
    let root = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let child = svc
        .spawn_child(&h.owner, &root.id, SpawnChild::new(agent("a"), "c"))
        .await
        .unwrap();
    let grandchild = svc
        .spawn_child(
            &h.owner,
            &child.child.value.id,
            SpawnChild::new(agent("a"), "g"),
        )
        .await
        .unwrap();
    add_turn_usage(&h, &child.child.value.id, 10, 100, 7).await;
    add_turn_usage(&h, &grandchild.child.value.id, 10, 40, 3).await;
    add_turn_usage(&h, &grandchild.child.value.id, 11, 2, 0).await;

    let a = svc.child_activity(&child).await.unwrap();
    assert_eq!(a.total_tokens, 100, "the child's own turns");
    assert_eq!(a.tree.total_tokens, 142, "child + grandchild");
    assert_eq!(a.tree.cost_micro_usd, 10);
    assert_eq!(a.tree.sessions, 1);
    assert_eq!(a.child_count, 1);
    let tree = svc.descendants_usage(&root.id).await.unwrap();
    assert_eq!(tree.total_tokens, 142);
    assert_eq!(tree.cost_micro_usd, 10);
    assert_eq!(tree.sessions, 2);
    assert_eq!(tree.active_sessions, 2);
}

fn tool_started(h: &Harness, session: SessionId, tool: &str) -> NewEvent {
    let ev = NewEvent::new(
        session,
        EventPayload::ToolExecutionStarted(ToolExecutionStartedPayload {
            tool_execution_id: ToolExecutionId::new(),
            tool_id: ToolId::new(tool).unwrap(),
            input_summary: String::new(),
        }),
        CorrelationId::new(),
        CausationId::new(),
        now(h),
    )
    .unwrap();
    h.ctx.ids.stamp(ev)
}

#[tokio::test]
async fn progress_is_sequenced_by_the_childs_durable_tool_count() {
    let h = Harness::new().await;
    let root = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut req = SpawnChild::new(agent("a"), "c");
    req.start_turn_input = Some("go".into());
    let child = svc.spawn_child(&h.owner, &root.id, req).await.unwrap();
    let cid = child.child.value.id;
    let mut seqs = Vec::new();
    for tool in ["fs_read", "fs_grep"] {
        let stored = EventStore::append(
            &h.store,
            &cid,
            vec![tool_started(&h, cid, tool)],
            AppendOptions::default(),
        )
        .await
        .unwrap();
        let update = svc
            .progress_for(&stored[0])
            .await
            .unwrap()
            .expect("progress for a child's tool call");
        assert_eq!(update.session_id, root.id, "delivered on the parent");
        let EventPayload::AgentProgress(p) = &update.event.payload else {
            panic!("not agent.progress");
        };
        assert_eq!(p.delegation_id, child.delegation.id);
        assert_eq!(p.last_tool.as_deref(), Some(tool));
        assert_eq!(p.tool_call_count, Some(update.stream_seq));
        seqs.push(update.stream_seq);
        // A redelivered batch yields the same position (receivers drop it).
        let again = svc.progress_for(&stored[0]).await.unwrap().unwrap();
        assert_eq!(again.stream_seq, update.stream_seq);
    }
    assert_eq!(seqs, vec![1, 2]);
    let a = svc.child_activity(&child).await.unwrap();
    assert_eq!(a.tool_call_count, 2, "activity agrees with the stream");
    // A root session's tool call is not a child's progress.
    let stored = EventStore::append(
        &h.store,
        &root.id,
        vec![tool_started(&h, root.id, "fs_read")],
        AppendOptions::default(),
    )
    .await
    .unwrap();
    assert!(svc.progress_for(&stored[0]).await.unwrap().is_none());
}

#[tokio::test]
async fn an_overdue_delegation_times_out_and_reports_to_the_parent() {
    let h = Harness::new().await;
    let root = parent_running(&h).await;
    let svc = OrchestrationService::new(h.ctx.clone());
    let mut req = SpawnChild::new(agent("a"), "slow work");
    req.start_turn_input = Some("slow work".into());
    req.delivery = ResultDelivery::WakeParent;
    req.timeout_secs = Some(5);
    let v = svc.spawn_child(&h.owner, &root.id, req).await.unwrap();
    assert_eq!(v.delegation.status, DelegationStatus::Running);
    assert_eq!(v.delegation.timeout_secs, Some(5));
    assert!(v.delegation.deadline.is_some());

    // Not yet due.
    h.clock.advance(chrono::Duration::seconds(4));
    assert_eq!(svc.time_out_overdue().await.unwrap(), 0);
    // Due.
    h.clock.advance(chrono::Duration::seconds(2));
    assert_eq!(svc.time_out_overdue().await.unwrap(), 1);
    let d = DelegationRepo::get(&h.store, &v.delegation.id)
        .await
        .unwrap();
    assert_eq!(d.status, DelegationStatus::TimedOut);
    assert_eq!(
        d.result_error.as_ref().map(|e| e.code.as_str()),
        Some("delegation.timed_out")
    );
    let child = SessionRepo::get(&h.store, &v.child.value.id).await.unwrap();
    assert_eq!(
        child.value.status,
        SessionStatus::Cancelled,
        "the child was stopped"
    );
    // The parent got the error event and a wake turn with the result.
    let failed = events_of(&h, &root.id, EventType::AgentFailed);
    assert_eq!(failed.len(), 1);
    assert!(matches!(
        failed[0].payload(),
        EventPayload::AgentFailed(p) if p.error.code == "delegation.timed_out"
    ));
    let created = events_of(&h, &root.id, EventType::ItemCreated);
    assert!(created.iter().any(|e| matches!(
        e.payload(),
        EventPayload::ItemCreated(p) if matches!(
            &p.payload,
            ItemPayload::AgentResult(r) if r.status == DelegationStatus::TimedOut
        )
    )));
    // Idempotent: a second sweep and the child's cancellation trigger change
    // nothing.
    assert_eq!(svc.time_out_overdue().await.unwrap(), 0);
    assert_eq!(svc.report_child(&v.child.value.id).await.unwrap(), 0);
    assert_eq!(events_of(&h, &root.id, EventType::AgentFailed).len(), 1);
}

#[tokio::test]
async fn steering_records_its_author() {
    let h = Harness::new().await;
    let session = parent_running(&h).await;
    let (rt, _) =
        services_ops_support::seed_runtime(&h, &session.id, chrono::Duration::seconds(60)).await;
    services_ops_support::seed_running_turn(&h, &session.id, &rt).await;
    let turns = TurnService::new(h.ctx.clone());
    turns
        .steer(&h.owner, &session.id, "from the user".into())
        .await
        .unwrap();
    let parent = SessionId::new();
    turns
        .steer_as(
            &h.owner,
            &session.id,
            "from the parent agent".into(),
            MessageAuthor::Agent {
                session_id: parent,
                delegation_id: None,
            },
        )
        .await
        .unwrap();
    let authors: Vec<_> = events_of(&h, &session.id, EventType::ItemCreated)
        .iter()
        .filter_map(|e| match e.payload() {
            EventPayload::ItemCreated(p) => match &p.payload {
                ItemPayload::UserMessage(m) => Some(m.author),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(
        authors,
        vec![
            Some(MessageAuthor::User {
                user_id: h.owner.user_id
            }),
            Some(MessageAuthor::Agent {
                session_id: parent,
                delegation_id: None
            }),
        ]
    );
}
