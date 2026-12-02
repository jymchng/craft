//! A deterministic world: manual clock, in-memory store, seeded tenancy, and
//! stacks (supervisor + hosts + application services) built over it.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use craft_application::memory::MemoryStore;
use craft_application::ports::{
    EventFilter, MAX_PAGE_LIMIT, PageRequest, ProjectRepo, RandomIdGenerator, UserRepo,
    WorkerGateway, WorkspaceRepo,
};
use craft_application::services::testing::FakeWorkspaceOps;
use craft_application::services::{
    Collaborators, CreateSession, DomainRulesOnly, Ports, Principal, ServiceContext, ServiceLimits,
    Services, StartTurn,
};
use craft_domain::clock::ManualClock;
use craft_domain::entities::{Project, User, Workspace, WorkspaceKind};
use craft_domain::events::Event;
use craft_domain::ids::{SessionId, TurnId};
use craft_domain::state::{RuntimeStatus, SessionStatus, TurnStatus};
use craft_runtime::seam::TurnRunner;
use craft_runtime::supervisor::{
    RuntimeSupervisor, SupervisorConfig, SupervisorDeps, SupervisorMetrics,
};
use craft_runtime::worker::{
    EventFactory, GatewayConfig, HostConfig, HostDeps, StoreGateway, StoreWorkerDirectory,
    WorkerHost,
};

use super::remote::{self, RemoteWorker, TestGateway};
use craft_permissions::InMemoryPolicyStore;
use craft_runtime::worker::remote::ReportForwarder;

pub type GatewayWrap = Box<dyn FnOnce(Arc<dyn WorkerGateway>) -> Arc<dyn WorkerGateway>>;
pub type PortsWrap = Box<dyn FnOnce(Ports) -> Ports>;

pub struct World {
    pub clock: Arc<ManualClock>,
    pub store: MemoryStore,
    pub owner: Principal,
    pub project: Project,
    pub workspace: Workspace,
    /// The control plane's policy store (served to remote workers).
    pub policies: Arc<InMemoryPolicyStore>,
}

pub struct StackOptions {
    pub workers: usize,
    pub capacity: u32,
    pub supervisor: SupervisorConfig,
    pub host: HostConfig,
    pub runner: Arc<dyn TurnRunner>,
    /// Replace/wrap ports (fault injection on the unit of work).
    pub ports: Option<PortsWrap>,
    /// Wrap the gateway the hosts see.
    pub gateway: Option<GatewayWrap>,
    /// Metrics registry for the supervisor.
    pub metrics: Option<craft_observability::MetricsRegistry>,
    /// Managed-process supervision.
    pub process_manager: Option<Arc<craft_execution::ProcessManager>>,
    /// Connect the hosts over the worker channel (see `remote.rs`).
    pub remote: bool,
}

impl StackOptions {
    pub fn new(runner: Arc<dyn TurnRunner>) -> Self {
        let supervisor = SupervisorConfig {
            spawn_monitor: false,
            abandon_wait: Duration::from_millis(200),
            ..SupervisorConfig::default()
        };
        let host = HostConfig {
            spawn_heartbeat: false,
            cancel_grace: Duration::from_millis(200),
            ..HostConfig::default()
        };
        Self {
            workers: 1,
            capacity: 4,
            supervisor,
            host,
            runner,
            ports: None,
            gateway: None,
            metrics: None,
            process_manager: None,
            remote: option_env!("CRAFT_TEST_REMOTE_WORKERS").is_some(),
        }
    }

    pub fn workers(mut self, workers: usize, capacity: u32) -> Self {
        self.workers = workers;
        self.capacity = capacity;
        self
    }
}

pub struct Stack {
    pub sup: Arc<RuntimeSupervisor>,
    pub services: Services,
    pub hosts: Vec<Arc<WorkerHost>>,
    pub ports: Ports,
    /// The gateway tests call: the store gateway, or in remote mode the
    /// worker channel in front of it.
    pub gateway: Arc<TestGateway>,
    /// Remote mode: the connected workers.
    pub remote_workers: Vec<RemoteWorker>,
}

impl World {
    pub async fn new() -> Self {
        let clock = Arc::new(ManualClock::at_epoch());
        let store = MemoryStore::with_clock(clock.clone());
        let now = craft_domain::clock::Clock::now(clock.as_ref());
        let user = User::local_owner("owner", now).expect("user");
        UserRepo::put(&store, user.clone())
            .await
            .expect("seed user");
        let project = Project::new("demo", user.id, None, now).expect("project");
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
        .expect("workspace");
        WorkspaceRepo::create(&store, workspace.clone())
            .await
            .expect("seed workspace");
        Self {
            clock,
            store,
            owner: Principal::user(user.id),
            project,
            workspace,
            policies: Arc::new(InMemoryPolicyStore::new()),
        }
    }

    pub fn ports(&self) -> Ports {
        Ports::from_backend(Arc::new(self.store.clone()))
    }

    /// Build a supervisor, `workers` hosts and the application services over
    /// this world's store.
    pub async fn stack(&self, opts: StackOptions) -> Stack {
        let mut ports = self.ports();
        if let Some(f) = opts.ports {
            ports = f(ports);
        }
        let ids = Arc::new(RandomIdGenerator);
        let factory = EventFactory::new(self.clock.clone(), ids.clone());
        let sup = RuntimeSupervisor::new(
            SupervisorDeps {
                ports: ports.clone(),
                clock: self.clock.clone(),
                ids: ids.clone(),
                metrics: opts
                    .metrics
                    .as_ref()
                    .map_or_else(SupervisorMetrics::disabled, SupervisorMetrics::new),
                process_manager: opts.process_manager.clone(),
            },
            opts.supervisor.clone(),
        );
        let gateway = Arc::new(StoreGateway::new(
            ports.clone(),
            factory.clone(),
            GatewayConfig {
                lease_ttl: opts.supervisor.lease_ttl,
                ..GatewayConfig::default()
            },
        ));
        let host_gateway: Arc<dyn WorkerGateway> = match opts.gateway {
            Some(wrap) => wrap(gateway.clone()),
            None => gateway.clone(),
        };
        let directory = Arc::new(StoreWorkerDirectory::new(
            ports.workers.clone(),
            self.clock.clone(),
        ));
        let test_gateway = if opts.remote {
            TestGateway::Remote {
                store: gateway.clone(),
                remotes: std::sync::Mutex::default(),
                fallback: std::sync::Mutex::default(),
            }
        } else {
            TestGateway::Store(gateway.clone())
        };
        let mut hosts = Vec::new();
        let mut remote_workers = Vec::new();
        for i in 0..opts.workers {
            let mut cfg = opts.host.clone();
            cfg.name = format!("worker-{i}");
            cfg.capacity = opts.capacity;
            cfg.lease_ttl = opts.supervisor.lease_ttl;
            if opts.remote {
                // The host is a worker process in all but address space.
                let services = remote::services(
                    &ports,
                    &self.store,
                    self.clock.clone(),
                    host_gateway.clone(),
                    self.policies.clone(),
                );
                let rw = remote::connect(&format!("slot-{i}"), services, sup.clone()).await;
                let forwarder = ReportForwarder::start(rw.peer.clone(), 64);
                let host = Arc::new(
                    WorkerHost::start(
                        HostDeps {
                            runner: opts.runner.clone(),
                            gateway: rw.gateway(),
                            directory: rw.directory(),
                            events_tx: forwarder.sender(),
                            clock: self.clock.clone(),
                            factory: factory.clone(),
                        },
                        cfg,
                    )
                    .await
                    .expect("remote host starts"),
                );
                rw.agent.set_host(host.clone(), forwarder);
                test_gateway.add_remote(host.id(), rw.gateway());
                hosts.push(host);
                remote_workers.push(rw);
                continue;
            }
            let host = Arc::new(
                WorkerHost::start(
                    HostDeps {
                        runner: opts.runner.clone(),
                        gateway: host_gateway.clone(),
                        directory: directory.clone(),
                        events_tx: sup.host_events(),
                        clock: self.clock.clone(),
                        factory: factory.clone(),
                    },
                    cfg,
                )
                .await
                .expect("host starts"),
            );
            sup.register_worker(host.clone()).await;
            hosts.push(host);
        }
        let ctx = Arc::new(ServiceContext::new(
            ports.clone(),
            Collaborators {
                runtime_control: sup.clone(),
                scheduler: sup.clone(),
                workspace_ops: Arc::new(FakeWorkspaceOps::default()),
                approval_policy: Arc::new(DomainRulesOnly),
            },
            self.clock.clone(),
            ids,
            ServiceLimits {
                queue_policy: craft_application::services::QueuePolicy::Queue { max_queued: 64 },
                ..ServiceLimits::default()
            },
        ));
        Stack {
            sup,
            services: Services::new(ctx),
            hosts,
            ports,
            gateway: Arc::new(test_gateway),
            remote_workers,
        }
    }
}

impl Stack {
    pub async fn create_session(&self, world: &World) -> SessionId {
        self.services
            .sessions
            .create(
                &world.owner,
                CreateSession {
                    project_id: Some(world.project.id),
                    workspace_id: Some(world.workspace.id),
                    title: Some("t".into()),
                    ..CreateSession::default()
                },
            )
            .await
            .expect("create session")
            .value
            .id
    }

    pub async fn start_turn(&self, world: &World, session: SessionId, text: &str) -> TurnId {
        self.services
            .turns
            .start(
                &world.owner,
                StartTurn {
                    session_id: session,
                    text: text.to_owned(),
                    idempotency_key: None,
                    queue_if_busy: true,
                    skills: Vec::new(),
                },
            )
            .await
            .expect("start turn")
            .turn
            .value
            .id
    }

    pub async fn session_status(&self, session: SessionId) -> SessionStatus {
        self.ports
            .sessions
            .get(&session)
            .await
            .expect("session")
            .value
            .status
    }

    pub async fn turn_status(&self, turn: TurnId) -> TurnStatus {
        self.ports
            .turns
            .get(&turn)
            .await
            .expect("turn")
            .value
            .status
    }

    pub async fn runtime_status(&self, session: SessionId) -> Option<RuntimeStatus> {
        self.ports
            .runtimes
            .current_for_session(&session)
            .await
            .expect("runtimes")
            .map(|r| r.status)
    }

    pub async fn events(&self, session: SessionId) -> Vec<Event> {
        self.ports
            .events
            .read_range(
                &session,
                None,
                None,
                MAX_PAGE_LIMIT,
                &EventFilter::default(),
            )
            .await
            .expect("events")
    }

    pub async fn event_types(&self, session: SessionId) -> Vec<String> {
        self.events(session)
            .await
            .iter()
            .map(|e| e.envelope.event_type.to_string())
            .collect()
    }

    pub async fn count_events(&self, session: SessionId, ty: &str) -> usize {
        self.event_types(session)
            .await
            .iter()
            .filter(|t| *t == ty)
            .count()
    }

    /// All runtimes ever created for the session (any status), via events.
    pub async fn turns_of(&self, session: SessionId) -> Vec<TurnId> {
        self.ports
            .turns
            .list_by_session(&session, &PageRequest::first(MAX_PAGE_LIMIT))
            .await
            .expect("turns")
            .items
            .iter()
            .map(|t| t.value.id)
            .collect()
    }

    /// Wait for `cond`, re-checking whenever the supervisor signals activity
    /// and at a short poll interval for conditions it cannot signal.
    pub async fn eventually<F, Fut>(&self, what: &str, mut cond: F)
    where
        F: FnMut() -> Fut,
        Fut: Future<Output = bool>,
    {
        let mut rx = self.sup.subscribe();
        let outcome = tokio::time::timeout(Duration::from_secs(30), async {
            loop {
                if cond().await {
                    return;
                }
                tokio::select! {
                    _ = rx.changed() => {}
                    () = tokio::time::sleep(Duration::from_millis(5)) => {}
                }
            }
        })
        .await;
        assert!(outcome.is_ok(), "timed out waiting for: {what}");
    }

    pub async fn wait_turn(&self, turn: TurnId, status: TurnStatus) {
        self.eventually(&format!("turn {status}"), || async move {
            self.turn_status(turn).await == status
        })
        .await;
    }

    pub async fn wait_session(&self, session: SessionId, status: SessionStatus) {
        self.eventually(&format!("session {status}"), || async move {
            self.session_status(session).await == status
        })
        .await;
    }

    pub async fn shutdown_all(&self) {
        let _ = self.sup.shutdown(Some(Duration::from_secs(5))).await;
    }
}
