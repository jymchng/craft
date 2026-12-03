//! Differential tests: the same scenario runs against the in-memory reference backend and the
//! SQLite adapter with identical inputs, and the normalised traces must be equal.
//!
//! The contract suites in `craft-application` pin the event store, sessions, turns, approvals
//! and idempotency. This file covers the ports they do not (tenancy, runtimes, workers, leases,
//! clients, attachments, executions, provider invocations, tools, processes, policies,
//! delegations, items and the transcript, usage, configuration, checkpoints, snapshots,
//! replays), so "services tested on memory behave the same on SQLite" holds for them too.
//! Errors are compared by kind (messages are backend-specific); values by `Debug`.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::too_many_lines)]

use std::fmt::Debug;
use std::sync::Arc;

use chrono::Duration;
use craft_application::contract::{created_event, queued_event, seq};
use craft_application::memory::MemoryStore;
use craft_application::ports::{
    AppendOptions, ApprovalRepo, AttachmentRepo, CheckpointStore, ClientRepo, ConfigScope,
    ConfigStore, DelegationRepo, EventStore, ExecutionRepo, ItemRepo, LeaseRepo, OrganizationRepo,
    PageRequest, PolicyRepo, PortResult, ProcessRepo, ProjectRepo, ProviderInvocationRepo,
    RedactionStore, ReplayStore, Revision, RuntimeRepo, SessionRepo, SnapshotStore,
    ToolExecutionRepo, TranscriptAnchor, TranscriptFilter, TranscriptStore, TurnRepo, UsageRepo,
    UserRepo, WorkerRepo, WorkspaceRepo,
};
use craft_domain::authz::AccessLevel;
use craft_domain::clock::{ManualClock, test_epoch};
use craft_domain::entities::{
    AgentDelegation, Attachment, CategoryFilter, Checkpoint, CheckpointKind, CheckpointPayload,
    Client, ClientType, DelegationContext, Execution, ExecutionKind, ExecutionLease, FencingToken,
    Item, ItemKind, ItemPayload, NewReplay, NewSession, Organization, OutputContract,
    PermissionPolicy, PolicyEffect, PolicyScope, ProcessRecord, Project, ProviderInvocation,
    ReplayConfiguration, ReplayManifest, ReplayMode, Runtime, Session, SessionSnapshot, Snapshot,
    SnapshotKind, StreamingText, TargetFilter, TokenUsage, ToolExecution, Turn, UsageRecord, User,
    UserMessage, Worker, Workspace, WorkspaceKind,
};
use craft_domain::entities::{AssistantMessage, ExecutionMode, RetryReason};
use craft_domain::idempotency::IdempotencyKey;
use craft_domain::ids::{ConnectionId, SessionId, WorkerId};
use craft_domain::names::{AgentId, ModelId, ProviderId, ToolId};
use craft_domain::sequence::{Generation, Ordinal};
use craft_storage::{SqliteStore, StorageConfig};

/// One handle per port of the backend under test.
struct Backend {
    clock: Arc<ManualClock>,
    orgs: Arc<dyn OrganizationRepo>,
    users: Arc<dyn UserRepo>,
    projects: Arc<dyn ProjectRepo>,
    workspaces: Arc<dyn WorkspaceRepo>,
    sessions: Arc<dyn SessionRepo>,
    turns: Arc<dyn TurnRepo>,
    items: Arc<dyn ItemRepo>,
    transcript: Arc<dyn TranscriptStore>,
    runtimes: Arc<dyn RuntimeRepo>,
    workers: Arc<dyn WorkerRepo>,
    leases: Arc<dyn LeaseRepo>,
    clients: Arc<dyn ClientRepo>,
    attachments: Arc<dyn AttachmentRepo>,
    executions: Arc<dyn ExecutionRepo>,
    invocations: Arc<dyn ProviderInvocationRepo>,
    tools: Arc<dyn ToolExecutionRepo>,
    processes: Arc<dyn ProcessRepo>,
    policies: Arc<dyn PolicyRepo>,
    delegations: Arc<dyn DelegationRepo>,
    approvals: Arc<dyn ApprovalRepo>,
    checkpoints: Arc<dyn CheckpointStore>,
    snapshots: Arc<dyn SnapshotStore>,
    replays: Arc<dyn ReplayStore>,
    redactions: Arc<dyn RedactionStore>,
    usage: Arc<dyn UsageRepo>,
    config: Arc<dyn ConfigStore>,
    events: Arc<dyn EventStore>,
}

macro_rules! backend {
    ($store:expr, $clock:expr) => {{
        let s = $store;
        Backend {
            clock: $clock,
            orgs: Arc::new(s.clone()),
            users: Arc::new(s.clone()),
            projects: Arc::new(s.clone()),
            workspaces: Arc::new(s.clone()),
            sessions: Arc::new(s.clone()),
            turns: Arc::new(s.clone()),
            items: Arc::new(s.clone()),
            transcript: Arc::new(s.clone()),
            runtimes: Arc::new(s.clone()),
            workers: Arc::new(s.clone()),
            leases: Arc::new(s.clone()),
            clients: Arc::new(s.clone()),
            attachments: Arc::new(s.clone()),
            executions: Arc::new(s.clone()),
            invocations: Arc::new(s.clone()),
            tools: Arc::new(s.clone()),
            processes: Arc::new(s.clone()),
            policies: Arc::new(s.clone()),
            delegations: Arc::new(s.clone()),
            approvals: Arc::new(s.clone()),
            checkpoints: Arc::new(s.clone()),
            snapshots: Arc::new(s.clone()),
            replays: Arc::new(s.clone()),
            redactions: Arc::new(s.clone()),
            usage: Arc::new(s.clone()),
            config: Arc::new(s.clone()),
            events: Arc::new(s),
        }
    }};
}

async fn memory() -> Backend {
    let clock = Arc::new(ManualClock::new(test_epoch()));
    backend!(MemoryStore::with_clock(clock.clone()), clock)
}

async fn sqlite(dir: &tempfile::TempDir) -> Backend {
    let clock = Arc::new(ManualClock::new(test_epoch()));
    let store = SqliteStore::open_with_clock(
        StorageConfig::file(dir.path().join("parity.db")),
        clock.clone(),
    )
    .await
    .unwrap();
    backend!(store, clock)
}

/// Trace entry: errors by kind, values by `Debug`.
fn n<T: Debug>(label: &str, r: PortResult<T>) -> String {
    match r {
        Ok(v) => format!("{label}: ok {v:?}"),
        Err(e) => format!("{label}: err {:?}", e.kind()),
    }
}

/// Replace every prefixed id (`ses_<uuid>`) by `prefix#N`, numbering ids by first appearance in
/// the trace, so two runs that created different random ids but behaved identically compare equal.
fn normalise(trace: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    trace
        .iter()
        .map(|line| {
            let bytes = line.as_bytes();
            let mut out = String::with_capacity(line.len());
            let mut i = 0;
            while i < bytes.len() {
                let is_id = i + 40 <= bytes.len()
                    && bytes[i..i + 3].iter().all(u8::is_ascii_lowercase)
                    && bytes[i + 3] == b'_'
                    && bytes[i + 4..i + 40]
                        .iter()
                        .enumerate()
                        .all(|(k, c)| match k {
                            8 | 13 | 18 | 23 => *c == b'-',
                            _ => c.is_ascii_hexdigit() && !c.is_ascii_uppercase(),
                        })
                    && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric());
                if is_id {
                    let id = &line[i..i + 40];
                    let n = seen.iter().position(|x| x == id).unwrap_or_else(|| {
                        seen.push(id.to_owned());
                        seen.len() - 1
                    });
                    out.push_str(&format!("{}#{n}", &line[i..i + 3]));
                    i += 40;
                } else {
                    out.push(bytes[i] as char);
                    i += 1;
                }
            }
            out
        })
        .collect()
}

fn compare(name: &str, mem: &[String], sql: &[String]) {
    let (mem, sql) = (normalise(mem), normalise(sql));
    if std::env::var_os("PARITY_TRACE").is_some() {
        for (i, l) in sql.iter().enumerate() {
            eprintln!(
                "[{name}] {i:03} {}",
                l.chars().take(110).collect::<String>()
            );
        }
    }
    for (i, (a, b)) in mem.iter().zip(&sql).enumerate() {
        assert_eq!(a, b, "{name}: step {i} differs between memory and sqlite");
    }
    assert_eq!(
        mem.len(),
        sql.len(),
        "{name}: traces have different lengths"
    );
    assert!(!mem.is_empty());
}

/// Inputs shared by both runs so ids are identical.
struct Fx {
    now: chrono::DateTime<chrono::Utc>,
    org: Organization,
    org_dup: Organization,
    user: User,
    project: Project,
    workspace: Workspace,
    session: Session,
    child: Session,
    other_session: Session,
}

fn session_in(
    project: &Project,
    ws: &Workspace,
    user: &User,
    title: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Session {
    Session::new_root(
        project.id,
        ws.id,
        user.id,
        NewSession {
            title: Some(title.to_owned()),
            description: String::new(),
            execution_mode: ExecutionMode::Foreground,
            config: Default::default(),
            tags: vec![],
        },
        now,
    )
    .unwrap()
}

fn fixtures() -> Fx {
    let now = test_epoch();
    let user = User::local_owner("me", now).unwrap();
    let project = Project::new("proj", user.id, None, now).unwrap();
    let workspace = Workspace::new(
        project.id,
        "ws",
        WorkspaceKind::LocalDirectory,
        "/tmp/ws",
        now,
    )
    .unwrap();
    let session = session_in(&project, &workspace, &user, "main", now);
    let other_session = session_in(&project, &workspace, &user, "other", now);
    let child = Session::new_child(
        &session,
        workspace.id,
        NewSession {
            title: Some("child".to_owned()),
            description: String::new(),
            execution_mode: ExecutionMode::Foreground,
            config: Default::default(),
            tags: vec![],
        },
        &[],
        0,
        &craft_domain::hierarchy::DelegationLimits::default(),
        now,
    )
    .unwrap();
    Fx {
        now,
        org: Organization::new("Acme", "acme", now).unwrap(),
        org_dup: Organization::new("Acme 2", "acme", now).unwrap(),
        user,
        project,
        workspace,
        session,
        child,
        other_session,
    }
}

// ---------------------------------------------------------------------------------------------

async fn tenancy(b: &Backend, f: &Fx) -> Vec<String> {
    let mut t = Vec::new();
    t.push(n("org put", b.orgs.put(f.org.clone()).await));
    t.push(n("org put same slug", b.orgs.put(f.org_dup.clone()).await));
    t.push(n("org put again", b.orgs.put(f.org.clone()).await));
    t.push(n("org get", b.orgs.get(&f.org.id).await));
    t.push(n("org find", b.orgs.find_by_slug("acme").await));
    t.push(n("org find missing", b.orgs.find_by_slug("nope").await));
    t.push(n("org list", b.orgs.list(&PageRequest::first(10)).await));
    t.push(n("user put", b.users.put(f.user.clone()).await));
    t.push(n("user get", b.users.get(&f.user.id).await));
    let ident = &f.user.authentication_identity;
    t.push(n(
        "user find",
        b.users
            .find_by_identity(&ident.provider, &ident.subject)
            .await,
    ));
    t.push(n(
        "user find missing",
        b.users.find_by_identity("x", "y").await,
    ));

    t.push(n(
        "project create",
        b.projects.create(f.project.clone()).await,
    ));
    t.push(n(
        "project create dup",
        b.projects.create(f.project.clone()).await,
    ));
    let mut renamed = f.project.clone();
    renamed.name = "renamed".to_owned();
    t.push(n(
        "project update",
        b.projects.update(renamed.clone()).await,
    ));
    t.push(n(
        "project update missing",
        b.projects
            .update(Project::new("x", f.user.id, None, f.now).unwrap())
            .await,
    ));
    t.push(n("project get", b.projects.get(&f.project.id).await));
    t.push(n(
        "project list",
        b.projects
            .list_by_owner(&f.user.id, &PageRequest::first(10))
            .await,
    ));

    let ghost = Workspace::new(
        craft_domain::ids::ProjectId::new(),
        "ghost",
        WorkspaceKind::LocalDirectory,
        "/tmp/g",
        f.now,
    )
    .unwrap();
    t.push(n(
        "workspace create orphan",
        b.workspaces.create(ghost).await,
    ));
    t.push(n(
        "workspace create",
        b.workspaces.create(f.workspace.clone()).await,
    ));
    t.push(n(
        "workspace create dup",
        b.workspaces.create(f.workspace.clone()).await,
    ));
    t.push(n("workspace get", b.workspaces.get(&f.workspace.id).await));
    t.push(n(
        "workspace list",
        b.workspaces
            .list_by_project(&f.project.id, &PageRequest::first(10))
            .await,
    ));
    t.push(n(
        "session create",
        b.sessions
            .create(f.session.clone(), vec![created_event(&f.session, f.now)])
            .await
            .map(|(v, e)| (v.revision, e.len())),
    ));
    t.push(n(
        "workspace delete in use",
        b.workspaces.delete(&f.workspace.id).await,
    ));
    t.push(n(
        "project delete in use",
        b.projects.delete(&f.project.id).await,
    ));
    t
}

async fn runtime_plane(b: &Backend, f: &Fx) -> Vec<String> {
    let mut t = Vec::new();
    let now = f.now;
    b.sessions
        .create(f.session.clone(), vec![created_event(&f.session, now)])
        .await
        .unwrap();

    // Runtimes.
    let mut rt = Runtime::new(f.session.id, None, now);
    t.push(n("runtime create", b.runtimes.create(rt.clone()).await));
    t.push(n("runtime create dup", b.runtimes.create(rt.clone()).await));
    let second = Runtime::new(f.session.id, None, now);
    t.push(n("runtime second live", b.runtimes.create(second).await));
    t.push(n("runtime get", b.runtimes.get(&rt.id).await));
    t.push(n(
        "runtime current",
        b.runtimes.current_for_session(&f.session.id).await,
    ));

    // Workers.
    let mut w = Worker::register("w1", "1.0", 2, vec![], now).unwrap();
    t.push(n("worker register", b.workers.register(w.clone()).await));
    t.push(n(
        "worker register live again",
        b.workers.register(w.clone()).await,
    ));
    w.mark_ready().unwrap();
    t.push(n("worker update", b.workers.update(w.clone()).await));
    t.push(n(
        "worker heartbeat",
        b.workers
            .heartbeat(&w.id, now + Duration::seconds(5), None, Some("op".into()))
            .await,
    ));
    for i in 0..3 {
        t.push(n(
            &format!("worker reserve {i}"),
            b.workers.reserve_slot(&w.id).await.map(|x| x.capacity),
        ));
    }
    t.push(n(
        "worker release",
        b.workers.release_slot(&w.id).await.map(|x| x.capacity),
    ));
    t.push(n(
        "worker list",
        b.workers.list(None, &PageRequest::first(10)).await,
    ));
    t.push(n(
        "worker list stale",
        b.workers.list_stale(now + Duration::hours(1)).await,
    ));
    t.push(n(
        "worker list fresh",
        b.workers.list_stale(now - Duration::hours(1)).await,
    ));
    t.push(n("worker missing", b.workers.get(&WorkerId::new()).await));

    // Runtime lifecycle.
    rt.assign_worker(w.id).unwrap();
    rt.begin_start().unwrap();
    rt.mark_running(now).unwrap();
    t.push(n(
        "runtime update",
        b.runtimes.update(rt.clone(), rt.generation).await,
    ));
    t.push(n(
        "runtime update stale generation",
        b.runtimes
            .update(rt.clone(), Generation::new(9).unwrap())
            .await,
    ));
    t.push(n(
        "runtime heartbeat",
        b.runtimes
            .record_heartbeat(&rt.id, rt.generation, now + Duration::seconds(10))
            .await,
    ));
    t.push(n(
        "runtime heartbeat stale",
        b.runtimes
            .record_heartbeat(&rt.id, Generation::new(5).unwrap(), now)
            .await,
    ));
    t.push(n(
        "runtime stalled (old deadline)",
        b.runtimes.list_stalled(now).await.map(|v| v.len()),
    ));
    t.push(n(
        "runtime stalled (late deadline)",
        b.runtimes
            .list_stalled(now + Duration::hours(1))
            .await
            .map(|v| v.len()),
    ));

    // Leases.
    let token = FencingToken {
        session_id: f.session.id,
        runtime_id: rt.id,
        generation: rt.generation,
        worker_id: w.id,
    };
    let lease = ExecutionLease::issue(token, now, Duration::seconds(60)).unwrap();
    t.push(n("lease issue", b.leases.issue(lease, now).await));
    t.push(n("lease issue again", b.leases.issue(lease, now).await));
    let other_worker = FencingToken {
        worker_id: WorkerId::new(),
        ..token
    };
    t.push(n(
        "lease issue other holder",
        b.leases
            .issue(
                ExecutionLease::issue(other_worker, now, Duration::seconds(60)).unwrap(),
                now,
            )
            .await,
    ));
    t.push(n("lease get", b.leases.get(&f.session.id).await));
    t.push(n(
        "lease validate",
        b.leases.validate(&token, now + Duration::seconds(1)).await,
    ));
    t.push(n(
        "lease validate other",
        b.leases.validate(&other_worker, now).await,
    ));
    t.push(n(
        "lease renew",
        b.leases
            .renew(&token, now + Duration::seconds(10), Duration::seconds(60))
            .await,
    ));
    t.push(n(
        "lease expired list",
        b.leases
            .list_expired(now + Duration::seconds(30))
            .await
            .map(|v| v.len()),
    ));
    t.push(n(
        "lease expired list late",
        b.leases
            .list_expired(now + Duration::hours(1))
            .await
            .map(|v| v.len()),
    ));
    t.push(n(
        "lease renew expired",
        b.leases
            .renew(&token, now + Duration::hours(1), Duration::seconds(60))
            .await,
    ));

    // Recovery: generation bump is a compare-and-set.
    rt.mark_stalled().unwrap();
    rt.begin_recovery().unwrap();
    t.push(n(
        "runtime recovering",
        b.runtimes.update(rt.clone(), rt.generation).await,
    ));
    let new_worker = WorkerId::new();
    t.push(n(
        "bump",
        b.runtimes
            .bump_generation(&rt.id, rt.generation, new_worker)
            .await,
    ));
    t.push(n(
        "bump stale",
        b.runtimes
            .bump_generation(&rt.id, rt.generation, new_worker)
            .await,
    ));
    t.push(n(
        "lease issue stale generation",
        b.leases
            .issue(
                ExecutionLease::issue(token, now + Duration::hours(2), Duration::seconds(60))
                    .unwrap(),
                now + Duration::hours(2),
            )
            .await,
    ));
    t.push(n(
        "lease release",
        b.leases.release(&token, now + Duration::seconds(1)).await,
    ));

    // Clients and attachments.
    let client = Client::new(
        f.user.id,
        ClientType::Tui,
        "1.0",
        1,
        Default::default(),
        now,
    )
    .unwrap();
    t.push(n("client put", b.clients.put(client.clone()).await));
    t.push(n("client get", b.clients.get(&client.id).await));
    t.push(n(
        "client touch",
        b.clients
            .touch(&client.id, now + Duration::seconds(3))
            .await,
    ));
    t.push(n("client list", b.clients.list_by_user(&f.user.id).await));
    let att = Attachment::new(
        f.session.id,
        client.id,
        f.user.id,
        ConnectionId::new(),
        AccessLevel::Owner,
        None,
        now,
    );
    t.push(n("attach create", b.attachments.create(att.clone()).await));
    let att2 = Attachment::new(
        f.session.id,
        client.id,
        f.user.id,
        ConnectionId::new(),
        AccessLevel::Owner,
        None,
        now,
    );
    t.push(n(
        "attach duplicate",
        b.attachments.create(att2.clone()).await,
    ));
    t.push(n(
        "attach find",
        b.attachments
            .find_connected(&f.session.id, &client.id)
            .await,
    ));
    t.push(n(
        "attach list",
        b.attachments.list_by_session(&f.session.id, true).await,
    ));
    b.events
        .append(
            &f.session.id,
            vec![
                queued_event(f.session.id, now),
                queued_event(f.session.id, now),
            ],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    t.push(n(
        "attach ack 2",
        b.attachments.acknowledge(&att.id, seq(2), now).await,
    ));
    t.push(n(
        "attach ack back",
        b.attachments.acknowledge(&att.id, seq(1), now).await,
    ));
    t.push(n(
        "attach ack beyond head",
        b.attachments.acknowledge(&att.id, seq(99), now).await,
    ));
    t.push(n("attach detach", b.attachments.detach(&att.id, now).await));
    t.push(n(
        "attach detach again",
        b.attachments.detach(&att.id, now).await,
    ));
    t.push(n(
        "attach create after detach",
        b.attachments.create(att2).await,
    ));
    t.push(n(
        "attach list all",
        b.attachments
            .list_by_session(&f.session.id, false)
            .await
            .map(|v| v.len()),
    ));
    t.push(n("client remove", b.clients.remove(&client.id).await));
    t.push(n("client remove again", b.clients.remove(&client.id).await));
    t.push(n("client gone", b.clients.get(&client.id).await));
    t
}

async fn execution_plane(b: &Backend, f: &Fx) -> Vec<String> {
    let mut t = Vec::new();
    let now = f.now;
    b.sessions
        .create(f.session.clone(), vec![created_event(&f.session, now)])
        .await
        .unwrap();
    let mut turn = Turn::new(f.session.id, Ordinal::FIRST, None, None, now);
    turn.queue(now).unwrap();
    b.turns.create(turn.clone()).await.unwrap();

    // Executions.
    let e1 = Execution::initial(f.session.id, "v1", now).unwrap();
    t.push(n("exec create", b.executions.create(e1.clone()).await));
    t.push(n("exec create dup", b.executions.create(e1.clone()).await));
    let ghost = Execution::initial(SessionId::new(), "v1", now).unwrap();
    t.push(n("exec create orphan", b.executions.create(ghost).await));
    let mut e1r = e1.clone();
    e1r.start(now).unwrap();
    t.push(n(
        "exec update",
        b.executions.update(e1r.clone(), Revision::INITIAL).await,
    ));
    t.push(n(
        "exec update stale",
        b.executions.update(e1r.clone(), Revision::INITIAL).await,
    ));
    let e2 = Execution::derived(
        &e1r,
        ExecutionKind::Continuation,
        "v1",
        now + Duration::seconds(1),
    )
    .unwrap();
    t.push(n(
        "exec create child",
        b.executions.create(e2.clone()).await,
    ));
    t.push(n("exec get", b.executions.get(&e1.id).await));
    t.push(n(
        "exec list",
        b.executions
            .list_by_session(&f.session.id, &PageRequest::first(10))
            .await,
    ));
    t.push(n("exec children", b.executions.children(&e1.id).await));
    t.push(n(
        "exec active",
        b.executions.list_active(&f.session.id).await,
    ));

    // Provider invocations: one record per attempt.
    let provider = ProviderId::new("anthropic").unwrap();
    let model = ModelId::new("model-x").unwrap();
    let mut a1 = ProviderInvocation::start(
        f.session.id,
        e1.id,
        provider.clone(),
        model.clone(),
        serde_json::json!({"temperature": 0.2}),
        now,
    );
    a1.turn_id = Some(turn.id);
    t.push(n("inv create", b.invocations.create(a1.clone()).await));
    t.push(n("inv create dup", b.invocations.create(a1.clone()).await));
    let started = a1.status;
    a1.mark_prepared(None, now).unwrap();
    t.push(n(
        "inv update",
        b.invocations.update(a1.clone(), started).await,
    ));
    t.push(n(
        "inv update wrong expected",
        b.invocations.update(a1.clone(), started).await,
    ));
    t.push(n(
        "inv incomplete",
        b.invocations
            .list_incomplete(&f.session.id)
            .await
            .map(|v| v.len()),
    ));
    let prepared = a1.status;
    a1.mark_sent(now).unwrap();
    let sent = a1.status;
    t.push(n(
        "inv update sent",
        b.invocations.update(a1.clone(), prepared).await,
    ));
    a1.fail(
        craft_domain::entities::ErrorInfo::new("provider.rate_limited", "slow down").retryable(),
        Some(429),
        Default::default(),
        now,
    )
    .unwrap();
    t.push(n(
        "inv update failed",
        b.invocations.update(a1.clone(), sent).await,
    ));
    let a2 = a1
        .retry_after_failure(
            RetryReason::RateLimited,
            "exponential",
            250,
            now + Duration::seconds(1),
        )
        .unwrap();
    t.push(n(
        "inv retry create",
        b.invocations.create(a2.clone()).await,
    ));
    let mut clash = a2.clone();
    clash.id = craft_domain::ids::ProviderInvocationId::new();
    t.push(n(
        "inv same attempt twice",
        b.invocations.create(clash).await,
    ));
    t.push(n(
        "inv chain from retry",
        b.invocations.attempt_chain(&a2.id).await,
    ));
    t.push(n(
        "inv chain from first",
        b.invocations.attempt_chain(&a1.id).await.map(|v| v.len()),
    ));
    t.push(n(
        "inv list by execution",
        b.invocations
            .list_by_execution(&e1.id, &PageRequest::first(10))
            .await,
    ));
    t.push(n(
        "inv list by turn",
        b.invocations.list_by_turn(&turn.id).await.map(|v| v.len()),
    ));
    t.push(n(
        "inv incomplete after",
        b.invocations
            .list_incomplete(&f.session.id)
            .await
            .map(|v| v.len()),
    ));

    // Tool executions: terminal records are immutable.
    let mut tool = ToolExecution::request(
        f.session.id,
        turn.id,
        ToolId::new("shell").unwrap(),
        serde_json::json!({"cmd": "ls"}),
        now,
    );
    tool.execution_id = Some(e1.id);
    t.push(n("tool create", b.tools.create(tool.clone()).await));
    t.push(n("tool create dup", b.tools.create(tool.clone()).await));
    let requested = tool.status;
    tool.start(craft_domain::ids::RuntimeId::new(), now)
        .unwrap();
    let running = tool.status;
    t.push(n(
        "tool update wrong expected",
        b.tools.update(tool.clone(), running).await,
    ));
    t.push(n(
        "tool update",
        b.tools.update(tool.clone(), requested).await,
    ));
    t.push(n(
        "tool incomplete",
        b.tools
            .list_incomplete(&f.session.id)
            .await
            .map(|v| v.len()),
    ));
    tool.complete(now).unwrap();
    t.push(n(
        "tool complete",
        b.tools.update(tool.clone(), running).await,
    ));
    t.push(n(
        "tool update terminal",
        b.tools.update(tool.clone(), tool.status).await,
    ));
    t.push(n("tool get", b.tools.get(&tool.id).await));
    t.push(n("tool by turn", b.tools.list_by_turn(&turn.id).await));
    t.push(n(
        "tool by execution",
        b.tools
            .list_by_execution(&e1.id, &PageRequest::first(5))
            .await,
    ));
    t.push(n(
        "tool incomplete after",
        b.tools
            .list_incomplete(&f.session.id)
            .await
            .map(|v| v.len()),
    ));

    // Processes.
    let rt = craft_domain::ids::RuntimeId::new();
    let mut p = ProcessRecord::new(
        rt,
        f.session.id,
        "cargo",
        vec!["test".into()],
        "/tmp/ws",
        None,
        now,
    )
    .unwrap();
    t.push(n("proc create", b.processes.create(p.clone()).await));
    t.push(n("proc create dup", b.processes.create(p.clone()).await));
    let initial = p.status;
    p.mark_running(4242, now).unwrap();
    t.push(n(
        "proc update",
        b.processes.update(p.clone(), initial).await,
    ));
    t.push(n(
        "proc update stale",
        b.processes.update(p.clone(), initial).await,
    ));
    t.push(n(
        "proc by runtime",
        b.processes.list_by_runtime(&rt, false).await,
    ));
    t.push(n(
        "proc active",
        b.processes
            .list_active(&f.session.id)
            .await
            .map(|v| v.len()),
    ));
    let running = p.status;
    p.mark_exited(0, now).unwrap();
    t.push(n("proc exit", b.processes.update(p.clone(), running).await));
    t.push(n(
        "proc by runtime active only",
        b.processes
            .list_by_runtime(&rt, true)
            .await
            .map(|v| v.len()),
    ));
    t.push(n(
        "proc active after",
        b.processes
            .list_active(&f.session.id)
            .await
            .map(|v| v.len()),
    ));
    t
}

async fn permissions(b: &Backend, f: &Fx) -> Vec<String> {
    let mut t = Vec::new();
    let now = f.now;
    b.sessions
        .create(f.session.clone(), vec![created_event(&f.session, now)])
        .await
        .unwrap();
    b.sessions
        .create(f.child.clone(), vec![created_event(&f.child, now)])
        .await
        .unwrap();

    let policy = |scope, expires| PermissionPolicy {
        id: craft_domain::ids::PolicyId::new(),
        scope,
        category: CategoryFilter::Any,
        target: TargetFilter::Any,
        effect: PolicyEffect::Allow,
        expires_at: expires,
        reason: None,
        created_by: f.user.id,
        created_at: now,
    };
    let p1 = policy(
        PolicyScope::Session(f.session.id),
        Some(now + Duration::hours(1)),
    );
    let p2 = policy(PolicyScope::Global, None);
    let p3 = policy(PolicyScope::Session(f.other_session.id), None);
    for p in [&p1, &p2, &p3] {
        t.push(n("policy put", b.policies.put(p.clone()).await));
    }
    t.push(n("policy put again", b.policies.put(p1.clone()).await));
    t.push(n("policy get", b.policies.get(&p1.id).await));
    let scopes = [PolicyScope::Session(f.session.id), PolicyScope::Global];
    t.push(n(
        "policy applicable",
        b.policies.list_applicable(&scopes, now).await,
    ));
    t.push(n(
        "policy applicable later",
        b.policies
            .list_applicable(&scopes, now + Duration::hours(2))
            .await,
    ));
    t.push(n(
        "policy applicable none",
        b.policies.list_applicable(&[], now).await,
    ));
    t.push(n("policy delete", b.policies.delete(&p1.id).await));
    t.push(n("policy delete again", b.policies.delete(&p1.id).await));
    t.push(n("policy gone", b.policies.get(&p1.id).await));

    // Approvals: sweep.
    use craft_domain::entities::{
        ApprovalRequest, ApprovalRule, NewApprovalRequest, PermissionCategory, RiskLevel,
    };
    let mk = |ttl| {
        ApprovalRequest::new(
            NewApprovalRequest {
                session_id: f.session.id,
                turn_id: craft_domain::ids::TurnId::new(),
                runtime_id: craft_domain::ids::RuntimeId::new(),
                tool_execution_id: None,
                requesting_agent: AgentId::new("coder").unwrap(),
                action_description: "do it".to_owned(),
                risk_level: RiskLevel::Low,
                requested_permissions: vec![PermissionCategory::ShellExecution],
                request_payload_summary: "s".to_owned(),
                rule: ApprovalRule::AnyApprover,
                expires_at: now + ttl,
            },
            now,
        )
        .unwrap()
    };
    let (soon, later) = (mk(Duration::minutes(1)), mk(Duration::hours(1)));
    t.push(n("approval create", b.approvals.create(soon.clone()).await));
    t.push(n(
        "approval create",
        b.approvals.create(later.clone()).await,
    ));
    t.push(n(
        "approval create dup",
        b.approvals.create(soon.clone()).await,
    ));
    t.push(n(
        "approval pending",
        b.approvals
            .list_pending(&f.session.id)
            .await
            .map(|v| v.len()),
    ));
    t.push(n("approval expire none", b.approvals.expire_due(now).await));
    t.push(n(
        "approval expire",
        b.approvals.expire_due(now + Duration::minutes(5)).await,
    ));
    t.push(n(
        "approval expire again",
        b.approvals
            .expire_due(now + Duration::minutes(5))
            .await
            .map(|v| v.len()),
    ));
    t.push(n(
        "approval cancel",
        b.approvals.cancel(&later.id, now).await,
    ));
    t.push(n(
        "approval cancel again",
        b.approvals.cancel(&later.id, now).await,
    ));
    t.push(n(
        "approval all",
        b.approvals.list_by_session(&f.session.id).await,
    ));

    // Delegations.
    let d = AgentDelegation::new(
        f.session.id,
        f.child.id,
        AgentId::new("reviewer").unwrap(),
        "review it",
        DelegationContext::default(),
        OutputContract::default(),
        now,
    )
    .unwrap();
    t.push(n(
        "delegation create",
        b.delegations.create(d.clone()).await,
    ));
    t.push(n(
        "delegation create dup",
        b.delegations.create(d.clone()).await,
    ));
    t.push(n("delegation get", b.delegations.get(&d.id).await));
    t.push(n(
        "delegation by child",
        b.delegations.find_by_child(&f.child.id).await,
    ));
    t.push(n(
        "delegation no child",
        b.delegations.find_by_child(&f.session.id).await,
    ));
    t.push(n(
        "delegation active",
        b.delegations.list_active_by_parent(&f.session.id).await,
    ));
    let mut running = d.clone();
    running
        .transition(craft_domain::state::DelegationStatus::Running, now)
        .unwrap_or(());
    t.push(n(
        "delegation update wrong status",
        b.delegations
            .update(
                running.clone(),
                craft_domain::state::DelegationStatus::Completed,
            )
            .await,
    ));
    t.push(n(
        "delegation update",
        b.delegations.update(running.clone(), d.status).await,
    ));
    t.push(n(
        "delegation list",
        b.delegations.list_by_parent(&f.session.id).await,
    ));
    t
}

fn item_for(
    session: &Session,
    turn: &Turn,
    ordinal: u64,
    now: chrono::DateTime<chrono::Utc>,
) -> Item {
    let payload = if ordinal % 2 == 1 {
        ItemPayload::UserMessage(UserMessage {
            text: format!("question {ordinal}"),
            author: None,
            file_references: Vec::new(),
        })
    } else {
        ItemPayload::AssistantMessage(AssistantMessage {
            content: StreamingText::finalized(format!("answer {ordinal}")).unwrap(),
            model: None,
        })
    };
    let mut item = Item::new(
        session.id,
        turn.id,
        Ordinal::new(ordinal).unwrap(),
        payload,
        now,
    );
    item.complete(None, now).unwrap();
    item
}

async fn transcript(b: &Backend, f: &Fx) -> Vec<String> {
    let mut t = Vec::new();
    let now = f.now;
    b.sessions
        .create(f.session.clone(), vec![created_event(&f.session, now)])
        .await
        .unwrap();
    let mut turn = Turn::new(
        f.session.id,
        Ordinal::FIRST,
        None,
        Some(IdempotencyKey::new("k").unwrap()),
        now,
    );
    turn.queue(now).unwrap();
    b.turns.create(turn.clone()).await.unwrap();
    let mut turn2 = Turn::new(f.session.id, Ordinal::new(2).unwrap(), None, None, now);
    turn2.queue(now).unwrap();
    b.turns.create(turn2.clone()).await.unwrap();

    t.push(n(
        "next ordinal empty",
        b.items.next_ordinal(&f.session.id).await,
    ));
    let nofilter = TranscriptFilter::default();
    let page = |a, l| b.transcript.page(&f.session.id, a, l, &nofilter);
    t.push(n("page empty", page(TranscriptAnchor::Latest, 5).await));
    let mut ids = Vec::new();
    for ordinal in 1..=12 {
        let owner = if ordinal <= 8 { &turn } else { &turn2 };
        let item = item_for(&f.session, owner, ordinal, now);
        ids.push(item.id);
        t.push(n(
            "item append",
            b.items
                .append(item)
                .await
                .map(|v| (v.revision, v.value.ordinal)),
        ));
    }
    t.push(n("next ordinal", b.items.next_ordinal(&f.session.id).await));
    let clash = item_for(&f.session, &turn, 5, now);
    t.push(n("item ordinal clash", b.items.append(clash).await));
    t.push(n("item get", b.items.get(&ids[4]).await));
    t.push(n(
        "item get missing",
        b.items.get(&craft_domain::ids::ItemId::new()).await,
    ));
    t.push(n(
        "by turn 1",
        b.items.list_by_turn(&turn.id).await.map(|v| v.len()),
    ));
    t.push(n(
        "by turn 2",
        b.items.list_by_turn(&turn2.id).await.map(|v| v.len()),
    ));
    t.push(n("count", b.transcript.count(&f.session.id).await));
    let mut changed = b.items.get(&ids[0]).await.unwrap();
    t.push(n(
        "item update stale",
        b.items
            .update(changed.value.clone(), Revision::from_raw(9))
            .await
            .map(|v| v.revision),
    ));
    changed.value.completed_at = Some(now + Duration::seconds(5));
    t.push(n(
        "item update",
        b.items
            .update(changed.value.clone(), changed.revision)
            .await
            .map(|v| v.revision),
    ));

    for (label, anchor, limit) in [
        ("latest 5", TranscriptAnchor::Latest, 5),
        ("latest 100", TranscriptAnchor::Latest, 100),
        ("latest 1", TranscriptAnchor::Latest, 1),
        (
            "after 3 / 4",
            TranscriptAnchor::After(Ordinal::new(3).unwrap()),
            4,
        ),
        (
            "after 12",
            TranscriptAnchor::After(Ordinal::new(12).unwrap()),
            4,
        ),
        (
            "after 0.. first page",
            TranscriptAnchor::After(Ordinal::new(1).unwrap()),
            50,
        ),
        (
            "before 9 / 4",
            TranscriptAnchor::Before(Ordinal::new(9).unwrap()),
            4,
        ),
        (
            "before 1",
            TranscriptAnchor::Before(Ordinal::new(1).unwrap()),
            4,
        ),
        (
            "before 13",
            TranscriptAnchor::Before(Ordinal::new(13).unwrap()),
            3,
        ),
        ("around 5 / 5", TranscriptAnchor::AroundItem(ids[4]), 5),
        ("around 1 / 6", TranscriptAnchor::AroundItem(ids[0]), 6),
        ("around 12 / 6", TranscriptAnchor::AroundItem(ids[11]), 6),
        ("around 7 / 1", TranscriptAnchor::AroundItem(ids[6]), 1),
    ] {
        t.push(n(label, page(anchor, limit).await));
    }
    t.push(n(
        "around missing",
        page(
            TranscriptAnchor::AroundItem(craft_domain::ids::ItemId::new()),
            5,
        )
        .await,
    ));
    t.push(n(
        "no such session",
        b.transcript
            .page(
                &SessionId::new(),
                TranscriptAnchor::Latest,
                5,
                &TranscriptFilter::default(),
            )
            .await,
    ));
    let users_only = TranscriptFilter {
        kinds: vec![ItemKind::UserMessage],
        ..Default::default()
    };
    t.push(n(
        "filter kind",
        b.transcript
            .page(&f.session.id, TranscriptAnchor::Latest, 100, &users_only)
            .await,
    ));
    t.push(n(
        "filter kind before",
        b.transcript
            .page(
                &f.session.id,
                TranscriptAnchor::Before(Ordinal::new(10).unwrap()),
                2,
                &users_only,
            )
            .await,
    ));
    let turn2_only = TranscriptFilter {
        turn_id: Some(turn2.id),
        ..Default::default()
    };
    t.push(n(
        "filter turn",
        b.transcript
            .page(&f.session.id, TranscriptAnchor::Latest, 100, &turn2_only)
            .await,
    ));
    t.push(n(
        "filter turn around",
        b.transcript
            .page(
                &f.session.id,
                TranscriptAnchor::AroundItem(ids[9]),
                3,
                &turn2_only,
            )
            .await,
    ));
    t.push(n(
        "filter excludes anchor",
        b.transcript
            .page(
                &f.session.id,
                TranscriptAnchor::AroundItem(ids[0]),
                3,
                &turn2_only,
            )
            .await,
    ));
    t.push(n("policy", Ok(b.transcript.partial_stream_policy())));

    // AroundEvent: anchored through an item event.
    use craft_domain::events::{EventPayload, NewEvent, payloads::ItemRefPayload};
    let ev = |item: craft_domain::ids::ItemId| {
        NewEvent::new(
            f.session.id,
            EventPayload::ItemStarted(ItemRefPayload { item_id: item }),
            craft_domain::ids::CorrelationId::new(),
            craft_domain::ids::CausationId::new(),
            now,
        )
        .unwrap()
    };
    let before = b
        .events
        .last_sequence(&f.session.id)
        .await
        .unwrap()
        .unwrap();
    b.events
        .append(
            &f.session.id,
            vec![ev(ids[3]), queued_event(f.session.id, now), ev(ids[8])],
            AppendOptions::default(),
        )
        .await
        .unwrap();
    let base = before.get();
    for off in 1..=3 {
        t.push(n(
            &format!("around event +{off}"),
            page(TranscriptAnchor::AroundEvent(seq(base + off)), 3).await,
        ));
    }
    t.push(n(
        "around event before any",
        page(TranscriptAnchor::AroundEvent(seq(1)), 3).await,
    ));
    t
}

async fn usage_and_config(b: &Backend, f: &Fx) -> Vec<String> {
    let mut t = Vec::new();
    let now = f.now;
    let turn = craft_domain::ids::TurnId::new();
    let inv = craft_domain::ids::ProviderInvocationId::new();
    let rec = |tokens: u64, turn: Option<craft_domain::ids::TurnId>| UsageRecord {
        session_id: f.session.id,
        turn_id: turn,
        runtime_id: None,
        provider_id: ProviderId::new("anthropic").unwrap(),
        model_id: ModelId::new("model-x").unwrap(),
        tokens: TokenUsage {
            input_tokens: tokens,
            output_tokens: tokens / 2,
            cached_input_tokens: 0,
            reasoning_tokens: 0,
        },
        cost_micro_usd: tokens,
        duration_ms: 10,
        recorded_at: now,
        price_source: None,
    };
    t.push(n(
        "usage record",
        b.usage.record(rec(100, Some(turn)), Some(inv)).await,
    ));
    t.push(n(
        "usage record same attempt",
        b.usage.record(rec(100, Some(turn)), Some(inv)).await,
    ));
    t.push(n(
        "usage record no attempt",
        b.usage.record(rec(40, None), None).await,
    ));
    t.push(n(
        "usage record no attempt again",
        b.usage.record(rec(40, None), None).await,
    ));
    t.push(n(
        "usage session",
        b.usage.totals_for_session(&f.session.id).await,
    ));
    t.push(n("usage turn", b.usage.totals_for_turn(&turn).await));
    t.push(n(
        "usage unknown",
        b.usage.totals_for_session(&SessionId::new()).await,
    ));
    let mut cursor = None;
    for i in 0..5 {
        let page = b
            .usage
            .list_by_session(
                &f.session.id,
                &PageRequest {
                    cursor: cursor.clone(),
                    limit: 2,
                },
            )
            .await;
        match &page {
            Ok(p) => {
                t.push(format!(
                    "usage page {i}: {:?} more={}",
                    p.items,
                    p.next_cursor.is_some()
                ));
                cursor = p.next_cursor.clone();
            }
            Err(e) => t.push(format!("usage page {i}: err {:?}", e.kind())),
        }
        if cursor.is_none() {
            break;
        }
    }

    let g = ConfigScope::Global;
    let s = ConfigScope::Session(f.session.id);
    t.push(n("cfg get none", b.config.get(&g, "ui.theme").await));
    t.push(n(
        "cfg put new",
        b.config
            .put(&g, "ui.theme", serde_json::json!("dark"), None)
            .await,
    ));
    t.push(n(
        "cfg put new again",
        b.config
            .put(&g, "ui.theme", serde_json::json!("x"), None)
            .await,
    ));
    t.push(n(
        "cfg put cas",
        b.config
            .put(
                &g,
                "ui.theme",
                serde_json::json!("light"),
                Some(Revision::INITIAL),
            )
            .await,
    ));
    t.push(n(
        "cfg put cas stale",
        b.config
            .put(
                &g,
                "ui.theme",
                serde_json::json!("x"),
                Some(Revision::INITIAL),
            )
            .await,
    ));
    t.push(n(
        "cfg put cas missing",
        b.config
            .put(&g, "other", serde_json::json!(1), Some(Revision::INITIAL))
            .await,
    ));
    t.push(n(
        "cfg put session",
        b.config
            .put(&s, "ui.theme", serde_json::json!({"a": [1, 2]}), None)
            .await,
    ));
    t.push(n(
        "cfg put invalid key",
        b.config
            .put(&g, "BAD KEY", serde_json::json!(1), None)
            .await,
    ));
    t.push(n("cfg get", b.config.get(&g, "ui.theme").await));
    t.push(n("cfg list global", b.config.list(&g).await));
    t.push(n("cfg list session", b.config.list(&s).await));
    t.push(n("cfg delete", b.config.delete(&g, "ui.theme").await));
    t.push(n("cfg delete again", b.config.delete(&g, "ui.theme").await));
    t.push(n(
        "cfg get after delete",
        b.config.get(&g, "ui.theme").await,
    ));
    t
}

async fn recovery_records(b: &Backend, f: &Fx) -> Vec<String> {
    let mut t = Vec::new();
    let now = f.now;
    b.sessions
        .create(f.session.clone(), vec![created_event(&f.session, now)])
        .await
        .unwrap();

    // Checkpoints.
    let mk = |sequence: u64, offset: i64, tamper: bool| {
        let id = craft_domain::ids::CheckpointId::new();
        let mut payload = CheckpointPayload::new(
            id,
            f.session.id,
            seq(sequence),
            "v1",
            now + Duration::seconds(offset),
        );
        payload.seal().unwrap();
        let mut c = Checkpoint::from_payload(
            CheckpointKind::BeforeTurn,
            &payload,
            now + Duration::seconds(offset),
        )
        .unwrap();
        c.id = id;
        if tamper {
            c.state["runtime_version"] = serde_json::json!("tampered");
        }
        c
    };
    let (c1, c2, c3, bad) = (
        mk(3, 1, false),
        mk(7, 2, false),
        mk(5, 3, false),
        mk(9, 4, true),
    );
    for (label, c) in [("c1", &c1), ("c2", &c2), ("c3", &c3), ("bad", &bad)] {
        t.push(n(
            &format!("cp put {label}"),
            b.checkpoints.put(c.clone()).await,
        ));
    }
    t.push(n("cp put dup", b.checkpoints.put(c1.clone()).await));
    t.push(n(
        "cp get",
        b.checkpoints.get(&c2.id).await.map(|c| c.id == c2.id),
    ));
    t.push(n(
        "cp latest valid skips tampered",
        b.checkpoints
            .latest_valid(&f.session.id)
            .await
            .map(|c| c.map(|c| c.id == c2.id)),
    ));
    t.push(n(
        "cp at or before 6",
        b.checkpoints
            .latest_valid_at_or_before(&f.session.id, seq(6))
            .await
            .map(|c| c.map(|c| c.id == c3.id)),
    ));
    t.push(n(
        "cp at or before 2",
        b.checkpoints
            .latest_valid_at_or_before(&f.session.id, seq(2))
            .await
            .map(|c| c.is_some()),
    ));
    t.push(n(
        "cp list",
        b.checkpoints
            .list(&f.session.id, &PageRequest::first(10))
            .await
            .map(|p| p.items.iter().map(|c| c.id == c1.id).collect::<Vec<_>>()),
    ));
    t.push(n("cp delete", b.checkpoints.delete(&c2.id).await));
    t.push(n("cp delete again", b.checkpoints.delete(&c2.id).await));
    t.push(n(
        "cp latest valid after delete",
        b.checkpoints
            .latest_valid(&f.session.id)
            .await
            .map(|c| c.map(|c| c.id == c3.id)),
    ));
    t.push(n(
        "cp latest valid other session",
        b.checkpoints
            .latest_valid(&SessionId::new())
            .await
            .map(|c| c.is_some()),
    ));

    // Snapshots.
    let mut snap_session = f.session.clone();
    snap_session.last_event_sequence = Some(seq(4));
    let body = SessionSnapshot {
        schema_version: craft_domain::entities::SESSION_SNAPSHOT_SCHEMA_VERSION,
        session: snap_session,
        turns: vec![],
        items: vec![],
        runtime: None,
        pending_approvals: vec![],
        active_agents: vec![],
        active_processes: vec![],
        last_event_sequence: Some(seq(4)),
        taken_at: now,
    };
    let snap = |sequence: Option<u64>, offset: i64| Snapshot {
        id: craft_domain::ids::SnapshotId::new(),
        session_id: f.session.id,
        workspace_id: None,
        kind: SnapshotKind::Session,
        last_event_sequence: sequence.map(seq),
        schema_version: 1,
        artifact_id: None,
        created_at: now + Duration::seconds(offset),
    };
    let (s1, s2) = (snap(Some(4), 1), snap(Some(8), 2));
    t.push(n(
        "snap put",
        b.snapshots.put(s1.clone(), body.clone()).await,
    ));
    t.push(n(
        "snap put",
        b.snapshots.put(s2.clone(), body.clone()).await,
    ));
    t.push(n(
        "snap put again",
        b.snapshots.put(s2.clone(), body.clone()).await,
    ));
    t.push(n(
        "snap latest",
        b.snapshots
            .latest(&f.session.id)
            .await
            .map(|o| o.map(|(s, _)| s.id == s2.id)),
    ));
    t.push(n(
        "snap get",
        b.snapshots
            .get(&s1.id)
            .await
            .map(|(s, b)| (s.id == s1.id, b.last_event_sequence)),
    ));
    t.push(n(
        "snap get missing",
        b.snapshots
            .get(&craft_domain::ids::SnapshotId::new())
            .await
            .map(|_| ()),
    ));
    t.push(n(
        "snap latest none",
        b.snapshots
            .latest(&SessionId::new())
            .await
            .map(|o| o.is_some()),
    ));

    // Replay manifests.
    let exec = craft_domain::ids::ExecutionId::new();
    let mut r = ReplayManifest::new(
        NewReplay {
            source_session_id: f.session.id,
            source_execution_id: exec,
            source_checkpoint_id: None,
            source_event_sequence: seq(4),
            mode: ReplayMode::Inspection,
            configuration: ReplayConfiguration::default(),
            runtime_version: "v1".to_owned(),
            requested_by: None,
        },
        now,
    )
    .unwrap();
    t.push(n("replay create", b.replays.create(r.clone()).await));
    t.push(n("replay create dup", b.replays.create(r.clone()).await));
    let before = r.status;
    let started = r.start(None, now).is_ok();
    t.push(format!("replay started {started}"));
    t.push(n(
        "replay update",
        b.replays.update(r.clone(), before).await,
    ));
    t.push(n(
        "replay update stale",
        b.replays.update(r.clone(), before).await,
    ));
    let mut moved = r.clone();
    moved.source_execution_id = craft_domain::ids::ExecutionId::new();
    t.push(n(
        "replay update changes source",
        b.replays.update(moved, r.status).await,
    ));
    t.push(n("replay get", b.replays.get(&r.id).await));
    t.push(n(
        "replay by execution",
        b.replays.list_by_source_execution(&exec).await,
    ));
    t.push(n(
        "replay by session",
        b.replays
            .list_by_session(&f.session.id, &PageRequest::first(5))
            .await,
    ));
    let _ = (&mut r, &b.redactions);
    t
}

macro_rules! parity {
    ($name:ident, $scenario:ident) => {
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn $name() {
            let fx = fixtures();
            let mem = $scenario(&memory().await, &fx).await;
            let dir = tempfile::tempdir().unwrap();
            let sql = $scenario(&sqlite(&dir).await, &fx).await;
            compare(stringify!($name), &mem, &sql);
        }
    };
}

parity!(tenancy_matches_memory, tenancy);
parity!(runtime_plane_matches_memory, runtime_plane);
parity!(execution_plane_matches_memory, execution_plane);
parity!(permissions_and_delegations_match_memory, permissions);
parity!(transcript_matches_memory, transcript);
parity!(usage_and_config_match_memory, usage_and_config);
parity!(recovery_records_match_memory, recovery_records);

/// Silence "unused" for helpers only some scenarios need.
#[allow(dead_code)]
fn _uses(b: &Backend) -> &ManualClock {
    &b.clock
}
#[allow(dead_code)]
fn _more() -> Option<ExecutionMode> {
    None
}
