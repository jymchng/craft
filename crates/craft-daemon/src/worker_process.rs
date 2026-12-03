//! The `craft-worker` process (ADR 0018): an execution-plane process that
//! runs turns for the daemon that spawned it.
//!
//! It holds **no** storage handle. Everything durable goes through the worker
//! channel to the daemon, which validates every write against the fencing
//! token. The execution stack (providers, tool runtime with the local
//! executor, context engine, agent runner) is built by the same code the
//! daemon uses for its in-process worker ([`crate::compose::stack`]), from the
//! configuration the daemon hands over in the handshake.
//!
//! # Life cycle
//!
//! 1. read the registration secret from stdin (one line), connect to the
//!    worker socket, handshake;
//! 2. build the stack, start a [`WorkerHost`] (it registers through the
//!    channel and starts heartbeating);
//! 3. serve the daemon's commands until it asks for a shutdown, which runs
//!    the host's graceful shutdown and exits `0`;
//! 4. on losing the channel: reconnect (same identity) within the reconnect
//!    window; when the window is over, stop every turn (nothing is written:
//!    the turns settle as shutdown-interrupted) and exit
//!    [`WorkerExit::ControlPlaneLost`]. The daemon's lease expiry and recovery
//!    own what happens to those turns.
//!
//! # Ownership
//!
//! | Task | Owner | Stops when |
//! |---|---|---|
//! | channel reader / writer | the current `RpcPeer` | channel closed; closed at exit |
//! | report forwarder | [`ReportForwarder`] | exit (after a bounded flush) |
//! | host actor, heartbeat, turn tasks | [`WorkerHost`] | host shutdown |

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use craft_application::ports::{IdGenerator, RandomIdGenerator};
use craft_config::CraftConfig;
use craft_domain::clock::{Clock, SystemClock};
use craft_domain::ids::WorkerId;
use craft_execution::{Executor, ExecutorRegistry};
use craft_observability::logging::{InitOptions, init_tracing_with};
use craft_observability::{MetricsRegistry, Redactor};
use craft_runtime::worker::remote::{
    ControlLink, Hello, PeerConfig, RemoteApprovalSink, RemoteArtifacts, RemoteConversationSource,
    RemoteDelegationBackend, RemoteDirectory, RemoteEventPublisher, RemoteFileMutationHook,
    RemoteGateway, RemoteMessagingBackend, RemotePolicyStore, RemoteReplayRecords, RemoteSpanStore,
    RemoteToolCommits, RemoteToolExecutions, RemoteUsageSink, RemoteWorkspaces, ReportForwarder,
    RpcPeer, Secret, SwitchableLink, VersionRange, Welcome, WorkerAgent, WorkerSettings,
    worker_handshake,
};
use craft_runtime::worker::{EventFactory, HostConfig, HostDeps, WorkerEndpoint, WorkerHost};
use tokio::net::UnixStream;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};

use crate::adapters::{ExecutorProjectFiles, WorkspaceExecutor};
use crate::compose::providers;
use crate::compose::stack::{self, StackExecution, StackPorts, StackShared};

/// Exit codes of `craft-worker`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum WorkerExit {
    /// Shut down on the daemon's request (or `SIGTERM`).
    Clean = 0,
    /// Could not start (bad arguments, configuration, stack).
    Startup = 1,
    /// Usage error.
    Usage = 2,
    /// The channel was lost and could not be re-established in time.
    ControlPlaneLost = 3,
    /// The daemon refused the worker (wrong secret, version mismatch).
    Refused = 4,
}

impl From<WorkerExit> for std::process::ExitCode {
    fn from(e: WorkerExit) -> Self {
        Self::from(e as u8)
    }
}

/// Command-line arguments of `craft-worker`.
#[derive(Debug, Clone)]
pub struct WorkerArgs {
    /// The daemon's worker socket.
    pub socket: PathBuf,
    /// The slot the daemon assigned.
    pub slot: String,
}

/// Longest handshake.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Pause between reconnect attempts.
const RECONNECT_PAUSE: Duration = Duration::from_millis(250);

/// Read the registration secret: the first line of stdin, at most 512 bytes.
///
/// # Errors
///
/// stdin is closed, empty or too long.
pub async fn read_secret() -> Result<Secret, String> {
    use tokio::io::AsyncReadExt;
    let mut stdin = tokio::io::stdin();
    let mut buf = Vec::with_capacity(80);
    let mut byte = [0u8; 1];
    loop {
        match stdin.read(&mut byte).await {
            Ok(0) => break,
            Ok(_) if byte[0] == b'\n' => break,
            Ok(_) => {
                if buf.len() >= 512 {
                    return Err("registration secret too long".to_owned());
                }
                buf.push(byte[0]);
            }
            Err(e) => return Err(format!("cannot read the registration secret: {e}")),
        }
    }
    let secret =
        String::from_utf8(buf).map_err(|_| "registration secret is not text".to_owned())?;
    if secret.is_empty() {
        return Err("no registration secret on stdin".to_owned());
    }
    Ok(Secret::new(secret))
}

enum ConnectError {
    Refused(String),
    Failed(String),
}

async fn connect(
    args: &WorkerArgs,
    secret: &Secret,
    resume: Option<WorkerId>,
) -> Result<(Welcome, OwnedReadHalf, OwnedWriteHalf), ConnectError> {
    let stream = UnixStream::connect(&args.socket)
        .await
        .map_err(|e| ConnectError::Failed(format!("cannot connect: {e}")))?;
    let (mut reader, mut writer) = stream.into_split();
    let hello = Hello {
        protocol: VersionRange::current(),
        worker_version: env!("CARGO_PKG_VERSION").to_owned(),
        slot: args.slot.clone(),
        secret: secret.clone(),
        resume,
    };
    match worker_handshake(&mut reader, &mut writer, &hello, HANDSHAKE_TIMEOUT).await {
        Ok(w) => Ok((w, reader, writer)),
        Err(craft_runtime::worker::remote::HandshakeError::Refused(e)) => {
            Err(ConnectError::Refused(e.to_string()))
        }
        Err(e) => Err(ConnectError::Failed(e.to_string())),
    }
}

fn peer_config(settings: &WorkerSettings) -> PeerConfig {
    PeerConfig {
        call_timeout: settings.call_timeout(),
        ..PeerConfig::default()
    }
}

/// Run the worker until the daemon stops it or the channel is lost for good.
pub async fn run(args: WorkerArgs, secret: Secret) -> WorkerExit {
    let (welcome, reader, writer) = match connect(&args, &secret, None).await {
        Ok(c) => c,
        Err(ConnectError::Refused(e)) => {
            eprintln!("craft-worker: refused by the daemon: {e}");
            return WorkerExit::Refused;
        }
        Err(ConnectError::Failed(e)) => {
            eprintln!("craft-worker: {e}");
            return WorkerExit::Startup;
        }
    };
    let settings = welcome.settings;
    let config: CraftConfig = match serde_json::from_value(settings.config.clone()) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("craft-worker: the daemon sent an unreadable configuration: {e}");
            return WorkerExit::Startup;
        }
    };
    let redactor = match Redactor::from_config(&config.observability.redaction) {
        Ok(r) => Arc::new(r),
        Err(e) => {
            eprintln!("craft-worker: observability.redaction: {e}");
            return WorkerExit::Startup;
        }
    };
    let mut observability = config.observability.clone();
    // stderr is the worker's log file (opened by the daemon).
    observability.log_to_file = false;
    let _tracing = init_tracing_with(
        &observability,
        InitOptions {
            redactor: Some(Arc::clone(&redactor)),
            ..InitOptions::default()
        },
    )
    .map_err(|e| eprintln!("craft-worker: logging disabled: {e}"))
    .ok();

    let link = Arc::new(SwitchableLink::new(settings.call_timeout()));
    let agent = Arc::new(WorkerAgent::new());
    let peer = Arc::new(RpcPeer::start(
        reader,
        writer,
        Arc::clone(&agent) as _,
        peer_config(&settings),
    ));
    link.connect(Arc::clone(&peer));

    let running = match start(&config, &settings, &link, &agent, redactor).await {
        Ok(r) => r,
        Err(e) => {
            tracing::error!(component = "craft_worker", error = %e, "worker could not start");
            let _ = peer.close(Duration::from_millis(500)).await;
            return WorkerExit::Startup;
        }
    };
    tracing::info!(
        component = "craft_worker",
        worker_id = %running.host.id(),
        slot = %args.slot,
        pid = std::process::id(),
        "worker is serving"
    );
    let exit = supervise(&args, &secret, &settings, &link, &agent, &running, peer).await;

    // Teardown: the host is stopped by now; deliver what is left, close.
    if !agent.shutdown_token().is_cancelled() {
        let _ = running.host.shutdown(settings.cancel_grace()).await;
    }
    running.forwarder.stop(Duration::from_secs(2)).await;
    if let Some(p) = link.disconnect() {
        let _ = p.close(Duration::from_millis(500)).await;
    }
    for (id, error) in running.executors.shutdown_all().await {
        tracing::warn!(component = "craft_worker", executor = %id, error = %error, "executor shutdown failed");
    }
    tracing::info!(component = "craft_worker", exit = ?exit, "worker stopped");
    exit
}

struct Running {
    host: Arc<WorkerHost>,
    forwarder: Arc<ReportForwarder>,
    executors: Arc<ExecutorRegistry>,
}

/// The instruction adapter of a worker process: the daemon's settings
/// (operator locations, limits) over this worker's executors, labelled with
/// the daemon's workspace trust.
fn instruction_files(
    config: &CraftConfig,
    settings: &WorkerSettings,
    executors: &Arc<ExecutorRegistry>,
    redactor: &Arc<Redactor>,
) -> Result<Option<Arc<dyn craft_runtime::context::InstructionFiles>>, String> {
    let instructions: crate::adapters::InstructionSettings = if settings.instructions.is_null() {
        crate::adapters::InstructionSettings::from_config(
            &config.instructions,
            craft_instructions::OperatorSources::default(),
        )
    } else {
        serde_json::from_value(settings.instructions.clone())
            .map_err(|e| format!("the daemon sent unreadable instruction settings: {e}"))?
    };
    if !instructions.enabled {
        return Ok(None);
    }
    let trust = if settings.skills.is_null() {
        craft_skills::SkillTrust::default()
    } else {
        serde_json::from_value::<craft_skills::SkillsConfig>(settings.skills.clone())
            .map(|s| s.trust)
            .unwrap_or_default()
    };
    Ok(Some(Arc::new(
        crate::adapters::ExecutorInstructionFiles::new(
            Arc::clone(executors),
            &config.execution,
            redactor,
            instructions,
            trust,
        ),
    )))
}

async fn start(
    config: &CraftConfig,
    settings: &WorkerSettings,
    link: &Arc<SwitchableLink>,
    agent: &Arc<WorkerAgent>,
    redactor: Arc<Redactor>,
) -> Result<Running, String> {
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let ids: Arc<dyn IdGenerator> = Arc::new(RandomIdGenerator);
    let metrics = MetricsRegistry::with_catalog();

    let executor = Arc::new(
        WorkspaceExecutor::new(
            settings.executor_id,
            config.execution.clone(),
            Arc::clone(&redactor),
            &settings.managed_root,
        )
        .map_err(|e| format!("the local executor: {e}"))?,
    );
    executor
        .check_consistency()
        .map_err(|e| format!("the local executor: {e}"))?;
    let executors = Arc::new(ExecutorRegistry::new());
    executors
        .register_default(Arc::clone(&executor) as Arc<dyn Executor>)
        .map_err(|e| format!("the executor registry: {e}"))?;

    let control: Arc<dyn ControlLink> = Arc::clone(link) as _;
    let ports = StackPorts {
        conversation: Arc::new(RemoteConversationSource::new(
            Arc::clone(&control),
            Arc::new(ExecutorProjectFiles::new(Arc::clone(&executors))),
        )),
        tool_executions: Arc::new(RemoteToolExecutions::new(Arc::clone(&control))),
        uow: Arc::new(RemoteToolCommits::new(Arc::clone(&control))),
        artifacts: Arc::new(RemoteArtifacts::new(Arc::clone(&control))),
        approvals: Arc::new(RemoteApprovalSink::new(Arc::clone(&control))),
        policies: Arc::new(RemotePolicyStore::new(Arc::clone(&control))),
        usage: Arc::new(RemoteUsageSink::new(Arc::clone(&control))),
        workspaces: Arc::new(RemoteWorkspaces::new(Arc::clone(&control))),
        // Live tool output goes to the daemon's fenced gateway as stream
        // frames with the tool call's fencing token, like the in-process
        // `StoreEventPublisher` hands it to the same gateway.
        events: Some(Arc::new(RemoteEventPublisher::new(Arc::clone(&control)))),
        spans: Arc::new(RemoteSpanStore::new(Arc::clone(&control))),
        replay: Arc::new(RemoteReplayRecords::new(Arc::clone(&control))),
        delegation: Arc::new(RemoteDelegationBackend::new(
            Arc::clone(&control),
            stack::delegation_agent_types(config).map_err(|e| e.to_string())?,
        )),
        messaging: Arc::new(RemoteMessagingBackend::new(Arc::clone(&control))),
        // Checkpoints: the daemon records pre-images (unless it disabled
        // them, then the calls record nothing).
        file_hook: Some(Arc::new(RemoteFileMutationHook::new(Arc::clone(&control)))),
        // Instruction files: read through this worker's executors with the
        // daemon's settings; activations go over the channel.
        instructions: instruction_files(config, settings, &executors, &redactor)?,
    };
    let executor_for_scratch = Arc::clone(&executor);
    let execution = StackExecution {
        executor,
        executor_id: settings.executor_id,
        executors: Arc::clone(&executors),
        // Background processes stay with the daemon, which can control and
        // reconcile them; a worker process does not offer them.
        process_manager: None,
        // The daemon's scratch root on this host: the worker creates and
        // admits session directories, the daemon removes and sweeps them.
        scratch: settings.scratch_root.clone().map(|root| {
            crate::adapters::ScratchStore::new(
                craft_tools::ScratchDirs::new(root),
                Arc::clone(&executor_for_scratch),
            )
        }),
    };
    let shared = StackShared {
        clock: Arc::clone(&clock),
        ids: Arc::clone(&ids),
        redactor: Arc::clone(&redactor),
        metrics: metrics.clone(),
    };
    let providers = providers::build(config, &redactor, Some(&metrics))
        .await
        .map_err(|e| e.to_string())?;
    for skipped in &providers.skipped {
        tracing::warn!(component = "craft_worker", provider = %skipped.name, reason = %skipped.reason, "configured provider is not usable");
    }
    let tools = stack::tools(config, &ports, &execution, &shared).map_err(|e| e.to_string())?;
    // Agent Skills: the daemon's configuration (locations, workspace trust,
    // integrity policy), read from this host's file system.
    let skills_config: craft_skills::SkillsConfig = if settings.skills.is_null() {
        craft_skills::SkillsConfig::default()
    } else {
        serde_json::from_value(settings.skills.clone())
            .map_err(|e| format!("the daemon sent an unreadable skills configuration: {e}"))?
    };
    let skills = crate::compose::skills::build(&skills_config);
    let runner = stack::runner(
        config,
        &providers,
        tools.host,
        &ports,
        &execution,
        &shared,
        Arc::new(skills),
        None,
    )
    .map_err(|e| e.to_string())?;

    let forwarder = ReportForwarder::start(Arc::clone(&control), 64);
    let capacity = settings.capacity.max(1);
    let host = WorkerHost::start(
        HostDeps {
            runner,
            gateway: Arc::new(RemoteGateway::new(Arc::clone(&control))),
            directory: Arc::new(RemoteDirectory::new(Arc::clone(&control))),
            events_tx: forwarder.sender(),
            clock: Arc::clone(&clock),
            factory: EventFactory::new(clock, ids),
        },
        HostConfig {
            name: settings.name.clone(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
            capacity,
            executor_ids: vec![settings.executor_id],
            heartbeat_interval: settings.heartbeat_interval(),
            heartbeat_timeout: settings.heartbeat_interval(),
            lease_ttl: settings.lease_ttl(),
            cancel_grace: settings.cancel_grace(),
            intake_capacity: usize::try_from(capacity)
                .unwrap_or(usize::MAX)
                .saturating_mul(4),
            ..HostConfig::default()
        },
    )
    .await
    .map_err(|e| format!("registration failed: {e}"))?;
    let host = Arc::new(host);
    agent.set_host(Arc::clone(&host), Arc::clone(&forwarder));
    Ok(Running {
        host,
        forwarder,
        executors,
    })
}

#[cfg(unix)]
async fn terminated(signal: &mut Option<tokio::signal::unix::Signal>) {
    match signal {
        Some(s) => {
            s.recv().await;
        }
        None => std::future::pending::<()>().await,
    }
}

async fn supervise(
    args: &WorkerArgs,
    secret: &Secret,
    settings: &WorkerSettings,
    link: &Arc<SwitchableLink>,
    agent: &Arc<WorkerAgent>,
    running: &Running,
    mut peer: Arc<RpcPeer>,
) -> WorkerExit {
    #[cfg(unix)]
    let mut sigterm =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
    let shutdown = agent.shutdown_token();
    loop {
        #[cfg(unix)]
        let term = terminated(&mut sigterm);
        #[cfg(not(unix))]
        let term = std::future::pending::<()>();
        tokio::select! {
            () = shutdown.cancelled() => {
                // The answer to the shutdown request is on its way; the daemon
                // closes the channel once it has it.
                let _ = tokio::time::timeout(Duration::from_secs(3), peer.closed()).await;
                return WorkerExit::Clean;
            }
            () = term => {
                tracing::info!(component = "craft_worker", "SIGTERM: stopping");
                let _ = running.host.shutdown(settings.cancel_grace()).await;
                running.forwarder.flush(Duration::from_secs(2)).await;
                return WorkerExit::Clean;
            }
            () = peer.closed() => {
                if shutdown.is_cancelled() {
                    return WorkerExit::Clean;
                }
                link.disconnect();
                tracing::warn!(
                    component = "craft_worker",
                    reason = ?peer.close_reason(),
                    "lost the channel to the daemon; reconnecting"
                );
                match reconnect(args, secret, settings, agent, running.host.id()).await {
                    Some(p) => {
                        link.connect(Arc::clone(&p));
                        peer = p;
                        tracing::info!(component = "craft_worker", "reconnected to the daemon");
                    }
                    None => {
                        tracing::error!(
                            component = "craft_worker",
                            "could not reconnect within the window; stopping every turn"
                        );
                        let _ = running.host.shutdown(settings.cancel_grace()).await;
                        return WorkerExit::ControlPlaneLost;
                    }
                }
            }
        }
    }
}

async fn reconnect(
    args: &WorkerArgs,
    secret: &Secret,
    settings: &WorkerSettings,
    agent: &Arc<WorkerAgent>,
    worker: WorkerId,
) -> Option<Arc<RpcPeer>> {
    let deadline = tokio::time::Instant::now() + settings.reconnect_window();
    while tokio::time::Instant::now() < deadline {
        match connect(args, secret, Some(worker)).await {
            Ok((_welcome, reader, writer)) => {
                return Some(Arc::new(RpcPeer::start(
                    reader,
                    writer,
                    Arc::clone(agent) as _,
                    peer_config(settings),
                )));
            }
            Err(ConnectError::Refused(e)) => {
                // A new daemon (or a revoked slot): this identity is gone.
                tracing::warn!(component = "craft_worker", error = %e, "reconnect refused");
                return None;
            }
            Err(ConnectError::Failed(_)) => {}
        }
        tokio::time::sleep(RECONNECT_PAUSE).await;
    }
    None
}
