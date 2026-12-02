//! Recording fakes for the out-call ports, and (with the `memory` feature) a
//! ready-made [`Harness`] that wires every service against
//! [`MemoryStore`](crate::memory::MemoryStore).
//!
//! The fakes are public so server, runtime and adapter tests can reuse them.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use async_trait::async_trait;
use craft_domain::entities::{ApprovalRequest, DecisionKind, Project, Workspace};
use craft_domain::ids::{ApprovalId, RuntimeId, SessionId, TurnId, UserId};
use craft_domain::state::ApprovalStatus;

use super::external::{
    ApprovalPolicyEngine, ControlAck, GrantOutcome, GrantRequest, PolicyVerdict, RuntimeControl,
    SteerInput, TurnScheduler, WorkspaceOps, WorkspaceProvision, WorkspaceSource,
};
use crate::ports::{PortError, PortResult};

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// One recorded [`RuntimeControl`] call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlCall {
    /// `interrupt_turn`
    InterruptTurn(SessionId, TurnId),
    /// `cancel_work`
    CancelWork(SessionId),
    /// `terminate_runtime`
    TerminateRuntime(SessionId, RuntimeId),
    /// `deliver_input`
    DeliverInput(SessionId, TurnId, String),
    /// `notify_approval_resolved`
    ApprovalResolved(SessionId, ApprovalId, ApprovalStatus),
}

/// A [`RuntimeControl`] that records calls and answers with a scripted ack.
#[derive(Debug)]
pub struct FakeRuntimeControl {
    calls: Mutex<Vec<ControlCall>>,
    ack: Mutex<ControlAck>,
    fail: AtomicBool,
}

impl Default for FakeRuntimeControl {
    fn default() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            ack: Mutex::new(ControlAck::Delivered),
            fail: AtomicBool::new(false),
        }
    }
}

impl FakeRuntimeControl {
    /// Calls so far, in order.
    #[must_use]
    pub fn calls(&self) -> Vec<ControlCall> {
        lock(&self.calls).clone()
    }

    /// Answer subsequent stop commands with `ack`.
    pub fn set_ack(&self, ack: ControlAck) {
        *lock(&self.ack) = ack;
    }

    /// Make subsequent calls fail with `Unavailable`.
    pub fn set_failing(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }

    fn record(&self, call: ControlCall) -> PortResult<ControlAck> {
        lock(&self.calls).push(call);
        if self.fail.load(Ordering::SeqCst) {
            return Err(PortError::Unavailable("runtime control down".into()));
        }
        Ok(*lock(&self.ack))
    }
}

#[async_trait]
impl RuntimeControl for FakeRuntimeControl {
    async fn interrupt_turn(
        &self,
        session: &SessionId,
        turn: &TurnId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        self.record(ControlCall::InterruptTurn(*session, *turn))
    }

    async fn cancel_work(
        &self,
        session: &SessionId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        self.record(ControlCall::CancelWork(*session))
    }

    async fn terminate_runtime(
        &self,
        session: &SessionId,
        runtime: &RuntimeId,
        _reason: Option<&str>,
    ) -> PortResult<ControlAck> {
        self.record(ControlCall::TerminateRuntime(*session, *runtime))
    }

    async fn deliver_input(
        &self,
        session: &SessionId,
        turn: &TurnId,
        input: &SteerInput,
    ) -> PortResult<ControlAck> {
        self.record(ControlCall::DeliverInput(
            *session,
            *turn,
            input.text.clone(),
        ))
    }

    async fn notify_approval_resolved(
        &self,
        session: &SessionId,
        approval: &ApprovalRequest,
    ) -> PortResult<()> {
        self.record(ControlCall::ApprovalResolved(
            *session,
            approval.id,
            approval.status,
        ))
        .map(|_| ())
    }
}

/// A [`TurnScheduler`] that records enqueues and withdrawals.
#[derive(Debug, Default)]
pub struct FakeScheduler {
    enqueued: Mutex<Vec<(SessionId, TurnId)>>,
    withdrawn: Mutex<Vec<(SessionId, TurnId)>>,
    fail: AtomicBool,
}

impl FakeScheduler {
    /// Turns handed over, in order (duplicates preserved).
    #[must_use]
    pub fn enqueued(&self) -> Vec<(SessionId, TurnId)> {
        lock(&self.enqueued).clone()
    }

    /// Turns withdrawn, in order.
    #[must_use]
    pub fn withdrawn(&self) -> Vec<(SessionId, TurnId)> {
        lock(&self.withdrawn).clone()
    }

    /// Make `enqueue` fail with `Unavailable`.
    pub fn set_failing(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }
}

#[async_trait]
impl TurnScheduler for FakeScheduler {
    async fn enqueue(&self, session: &SessionId, turn: &TurnId) -> PortResult<()> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(PortError::Unavailable("scheduler down".into()));
        }
        lock(&self.enqueued).push((*session, *turn));
        Ok(())
    }

    async fn withdraw(&self, session: &SessionId, turn: &TurnId) -> PortResult<()> {
        lock(&self.withdrawn).push((*session, *turn));
        Ok(())
    }
}

/// A [`WorkspaceOps`] that fabricates paths and records calls.
#[derive(Debug, Default)]
pub struct FakeWorkspaceOps {
    provisioned: Mutex<Vec<String>>,
    removed: Mutex<Vec<(String, bool)>>,
    fail: AtomicBool,
}

impl FakeWorkspaceOps {
    /// Names provisioned so far.
    #[must_use]
    pub fn provisioned(&self) -> Vec<String> {
        lock(&self.provisioned).clone()
    }

    /// `(working_directory, discard_changes)` of each removal.
    #[must_use]
    pub fn removed(&self) -> Vec<(String, bool)> {
        lock(&self.removed).clone()
    }

    /// Make subsequent calls fail with `Unavailable`.
    pub fn set_failing(&self, fail: bool) {
        self.fail.store(fail, Ordering::SeqCst);
    }
}

#[async_trait]
impl WorkspaceOps for FakeWorkspaceOps {
    async fn provision(
        &self,
        _project: &Project,
        name: &str,
        source: &WorkspaceSource,
    ) -> PortResult<WorkspaceProvision> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(PortError::Unavailable("git unavailable".into()));
        }
        lock(&self.provisioned).push(name.to_owned());
        Ok(match source {
            WorkspaceSource::LocalDirectory { path } => WorkspaceProvision {
                working_directory: path.clone(),
                repository_root: None,
                git_branch: None,
                git_worktree_id: None,
            },
            WorkspaceSource::GitWorktree {
                repository_root,
                branch,
                ..
            } => WorkspaceProvision {
                working_directory: format!("{repository_root}/.craft/worktrees/{name}"),
                repository_root: Some(repository_root.clone()),
                git_branch: Some(branch.clone()),
                git_worktree_id: Some(format!("wt-{name}")),
            },
        })
    }

    async fn remove(&self, workspace: &Workspace, discard_changes: bool) -> PortResult<()> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(PortError::Unavailable("git unavailable".into()));
        }
        lock(&self.removed).push((workspace.working_directory.clone(), discard_changes));
        Ok(())
    }
}

/// An [`ApprovalPolicyEngine`] that denies the listed users, records the
/// grants it is asked for (creating each one) and has a scriptable bypass
/// switch.
#[derive(Debug, Default)]
pub struct DenyUsersPolicy {
    denied: Mutex<Vec<UserId>>,
    grants: Mutex<Vec<(ApprovalId, GrantRequest)>>,
    bypass: AtomicBool,
}

impl DenyUsersPolicy {
    /// Deny every decision by `user`.
    pub fn deny(&self, user: UserId) {
        lock(&self.denied).push(user);
    }

    /// The grants requested so far.
    #[must_use]
    pub fn grants(&self) -> Vec<(ApprovalId, GrantRequest)> {
        lock(&self.grants).clone()
    }

    /// Enable or disable the bypass mode.
    pub fn set_bypass(&self, enabled: bool) {
        self.bypass.store(enabled, Ordering::SeqCst);
    }
}

#[async_trait]
impl ApprovalPolicyEngine for DenyUsersPolicy {
    async fn check_decision(
        &self,
        _request: &ApprovalRequest,
        _decision: DecisionKind,
        approver_user: UserId,
    ) -> PortResult<PolicyVerdict> {
        if lock(&self.denied).contains(&approver_user) {
            Ok(PolicyVerdict::Deny {
                reason: "denied by policy".to_owned(),
            })
        } else {
            Ok(PolicyVerdict::Allow)
        }
    }

    async fn create_grant(
        &self,
        approval: &ApprovalRequest,
        grant: &GrantRequest,
        _approver: UserId,
        _now: chrono::DateTime<chrono::Utc>,
    ) -> PortResult<GrantOutcome> {
        lock(&self.grants).push((approval.id, *grant));
        Ok(GrantOutcome::created(
            grant.scope,
            vec![craft_domain::ids::PolicyId::new()],
        ))
    }

    fn bypass_mode_enabled(&self) -> bool {
        self.bypass.load(Ordering::SeqCst)
    }
}

#[cfg(feature = "memory")]
pub use harness::{Harness, service_context, session_memory};

#[cfg(feature = "memory")]
mod harness {
    use std::sync::Arc;

    use craft_domain::authz::AccessLevel;
    use craft_domain::clock::ManualClock;
    use craft_domain::entities::{
        ExecutionMode, NewSession, Project, Session, User, Workspace, WorkspaceKind,
    };
    use craft_domain::events::EventPayload;
    use craft_domain::events::payloads::SessionCreatedPayload;
    use craft_domain::ids::UserId;

    use super::{DenyUsersPolicy, FakeRuntimeControl, FakeScheduler, FakeWorkspaceOps};
    use crate::memory::MemoryStore;
    use crate::ports::{ProjectRepo, RandomIdGenerator, SessionRepo, UserRepo, WorkspaceRepo};
    use crate::services::context::{Collaborators, Ports, ServiceContext, ServiceLimits};
    use crate::services::principal::{Grant, Principal};

    /// A [`MemoryStore`] plus fakes plus a seeded owner, project and
    /// workspace. Deterministic time via [`ManualClock`].
    #[derive(Debug)]
    pub struct Harness {
        /// The shared in-memory backend.
        pub store: MemoryStore,
        /// Manual clock shared with the store.
        pub clock: Arc<ManualClock>,
        /// Service context over the store.
        pub ctx: Arc<ServiceContext>,
        /// Recording runtime control.
        pub control: Arc<FakeRuntimeControl>,
        /// Recording scheduler.
        pub scheduler: Arc<FakeScheduler>,
        /// Recording workspace adapter.
        pub workspace_ops: Arc<FakeWorkspaceOps>,
        /// Scriptable approval policy.
        pub policy: Arc<DenyUsersPolicy>,
        /// The owner of the seeded project and sessions.
        pub owner: Principal,
        /// Seeded project.
        pub project: Project,
        /// Seeded workspace.
        pub workspace: Workspace,
    }

    impl Harness {
        /// Default limits.
        pub async fn new() -> Self {
            Self::with_limits(ServiceLimits::default()).await
        }

        /// Custom limits.
        #[allow(clippy::expect_used)]
        pub async fn with_limits(limits: ServiceLimits) -> Self {
            let clock = Arc::new(ManualClock::at_epoch());
            let store = MemoryStore::with_clock(clock.clone());
            let control = Arc::new(FakeRuntimeControl::default());
            let scheduler = Arc::new(FakeScheduler::default());
            let workspace_ops = Arc::new(FakeWorkspaceOps::default());
            let policy = Arc::new(DenyUsersPolicy::default());
            let ctx = Arc::new(ServiceContext::new(
                Ports::from_backend(Arc::new(store.clone())),
                Collaborators {
                    runtime_control: control.clone(),
                    scheduler: scheduler.clone(),
                    workspace_ops: workspace_ops.clone(),
                    approval_policy: policy.clone(),
                },
                clock.clone(),
                Arc::new(RandomIdGenerator),
                limits,
            ));
            let now = craft_domain::clock::Clock::now(clock.as_ref());
            let user = User::local_owner("owner", now).expect("valid user");
            UserRepo::put(&store, user.clone())
                .await
                .expect("seed user");
            let project = Project::new("demo", user.id, None, now).expect("valid project");
            ProjectRepo::create(&store, project.clone())
                .await
                .expect("seed project");
            let workspace = Workspace::new(
                project.id,
                "main",
                WorkspaceKind::LocalDirectory,
                "/work/demo",
                now,
            )
            .expect("valid workspace");
            WorkspaceRepo::create(&store, workspace.clone())
                .await
                .expect("seed workspace");
            Self {
                store,
                clock,
                ctx,
                control,
                scheduler,
                workspace_ops,
                policy,
                owner: Principal::user(user.id),
                project,
                workspace,
            }
        }

        /// A principal with no access to anything.
        #[must_use]
        pub fn stranger(&self) -> Principal {
            Principal::user(UserId::new())
        }

        /// A principal holding `level` on `session` through a grant.
        #[must_use]
        pub fn member(&self, session: &Session, level: AccessLevel) -> Principal {
            Principal::user(UserId::new()).with_grant(Grant::Session {
                session_id: session.id,
                level,
            })
        }

        /// Create a root session owned by [`owner`](Self::owner) directly in
        /// the store, with its `session.created` event (as `SessionService`
        /// would).
        #[allow(clippy::expect_used)]
        pub async fn seed_session(&self, title: &str) -> Session {
            let now = craft_domain::clock::Clock::now(self.clock.as_ref());
            let session = Session::new_root(
                self.project.id,
                self.workspace.id,
                self.owner.user_id,
                NewSession {
                    title: Some(title.to_owned()),
                    description: String::new(),
                    execution_mode: ExecutionMode::Foreground,
                    config: Default::default(),
                    tags: vec![],
                },
                now,
            )
            .expect("valid session");
            let cmd = self.ctx.system_command("test.seed");
            let created = self
                .ctx
                .event(
                    &cmd,
                    session.id,
                    EventPayload::SessionCreated(SessionCreatedPayload {
                        project_id: session.project_id,
                        workspace_id: session.workspace_id,
                        owner_id: session.owner_id,
                        parent_session_id: None,
                        title: session.title.clone(),
                        execution_mode: session.execution_mode,
                    }),
                )
                .expect("event");
            let (stored, _) = SessionRepo::create(&self.store, session, vec![created])
                .await
                .expect("seed session");
            stored.value
        }
    }

    /// A service context over `store` with recording fakes for the
    /// collaborators: for tests of services that only need ports and time
    /// (the agentic memory service under the memory tool and contributors).
    #[must_use]
    pub fn service_context(store: &MemoryStore, clock: Arc<ManualClock>) -> Arc<ServiceContext> {
        Arc::new(ServiceContext::new(
            Ports::from_backend(Arc::new(store.clone())),
            Collaborators {
                runtime_control: Arc::new(FakeRuntimeControl::default()),
                scheduler: Arc::new(FakeScheduler::default()),
                workspace_ops: Arc::new(FakeWorkspaceOps::default()),
                approval_policy: Arc::new(DenyUsersPolicy::default()),
            },
            clock,
            Arc::new(RandomIdGenerator),
            ServiceLimits::default(),
        ))
    }

    /// The control-plane session memory (WP12 T4) over `store`: the agentic
    /// memory service, the store's search index and tool-call records.
    #[must_use]
    pub fn session_memory(
        store: &MemoryStore,
        clock: Arc<ManualClock>,
        config: crate::services::SessionMemoryConfig,
    ) -> crate::services::SessionMemoryService {
        let service = Arc::new(crate::services::AgenticMemoryService::new(
            service_context(store, clock.clone()),
            Arc::new(store.clone()),
        ));
        crate::services::SessionMemoryService::new(
            crate::services::SessionMemoryPorts {
                memory: service.clone(),
                callers: service,
                repository: Arc::new(store.clone()),
                search: Arc::new(store.clone()),
                tool_executions: Arc::new(store.clone()),
                clock,
            },
            config,
        )
    }
}
