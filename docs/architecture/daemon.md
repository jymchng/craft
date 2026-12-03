# The daemon (`craft-daemon`)

> Crate: `crates/craft-daemon` (library `craft_daemon`, binary `craft-daemon`).
> Related: ADR 0001 (headless first), ADR 0004 (execution supervision), ADR 0007 (crate
> boundaries), ADR 0014 (approval flow), `server.md`, `runtime-supervision.md`,
> `application-services.md`, `tool-execution.md`, `docs/operations/recovery.md`;
> PRD 01 §3.2, §7.4, §7.7, §28, §29.

`craft-daemon` is the **composition root**: the only crate that depends on every other crate,
and the only one that names concrete implementations. It contains no session logic. It also owns
the *process*: the instance lock, the pid file, signal handling and the ordered shutdown.

No library depends on `craft-daemon`. A client (TUI, CLI, SDK, web) reaches it only through the
public protocol served by `craft-server`; the runtime never learns which client started a turn.
The one dependent is `craft-worker`, the worker-process executable, which shares the execution
stack composition (`compose::stack`) and its process logic (`worker_process`) instead of
duplicating them (ADR 0018). With `[execution.workers] mode = "process"` the daemon composes a
`WorkerPool` (`workers/`) instead of the in-process worker; see `docs/deployment/workers.md`.

## 1. Composition

```mermaid
flowchart TB
    subgraph clients["clients (protocol only)"]
      CLI & TUI & SDK
    end
    CLI & TUI & SDK -- "unix socket / TCP" --> SRV

    subgraph daemon["craft-daemon (composition root)"]
      direction TB
      SRV["craft-server<br/>Server"]
      SVC["craft-application<br/>Services"]
      SUP["craft-runtime<br/>RuntimeSupervisor"]
      HOST["craft-runtime<br/>WorkerHost (in-process worker)"]
      RUN["craft-runtime<br/>AgentRunner"]
      GW["StoreGateway<br/>+ UsageAccountingGateway"]
      TOOLS["craft-tools<br/>ToolRuntime"]
      BROKER["craft-permissions<br/>PermissionBroker"]
      ROUTER["craft-provider<br/>ProviderRouter"]
      EXEC["WorkspaceExecutor<br/>(LocalExecutor per workspace)"]
      PM["craft-execution<br/>ProcessManager"]
      GIT["GitWorkspaceOps<br/>(craft-git)"]
      SINK["DurableApprovalSink<br/>StoredPolicyStore"]
      SRC["RepoConversationSource"]
      REC["ProcessEventRecorder"]
      RELAY["OutboxRelay"]
      SWEEP["ApprovalSweeper"]
    end

    DB[("SQLite<br/>craft-storage")]
    ART[("artifacts<br/>craft-artifacts")]
    LLM(["provider API"])

    SRV --> SVC
    SRV -- "process.*" --> PM
    SVC -- "TurnScheduler / RuntimeControl" --> SUP
    SVC -- "WorkspaceOps" --> GIT
    SUP -- "assign(TurnAssignment)" --> HOST
    HOST --> RUN
    HOST -- "fenced writes" --> GW
    RUN -- "fenced writes" --> GW
    RUN --> ROUTER --> LLM
    RUN --> TOOLS
    RUN --> SRC
    TOOLS --> BROKER --> SINK
    TOOLS --> EXEC
    TOOLS --> PM
    PM --> EXEC
    GIT --> EXEC
    PM --> REC
    SVC & SUP & GW & SINK & SRC & REC & RELAY & SWEEP --> DB
    TOOLS --> ART
    RELAY -- "live fan-out" --> SVC
```

### Construction order

Every arrow above points at something that already exists when its source is built. There is no
late binding, no global and no `unsafe`.

| Step | Module | Builds | Needs |
|---|---|---|---|
| 1 | `compose::storage` | `SqliteStore` (migrations, WAL), `Ports`, `FsArtifactStore` | configuration, paths |
| 2 | `compose::execution` | `WorkspaceExecutor`, `ExecutorRegistry`, `ProcessManager`, `GitWorkspaceOps`, `WorkspaceAdmission` | ports |
| 3 | `compose::runtime::supervisor` | `RuntimeSupervisor` | **ports only**, process manager |
| 4 | `compose` | `ServiceContext` | ports, supervisor (as `TurnScheduler` + `RuntimeControl`), workspace ops |
| 5 | `compose::providers` | `ProviderRegistry`, `ProviderRouter` | configuration, redactor |
| 5a | `compose` | `Services` with `ServiceExtensions` (`RegistryModelCatalog`, `UsageRepo`, `ExecutorWorkspaceInspector`, compaction threshold from `runtime::context_config`) | service context, providers, executor |
| 5b | `compose::runtime::store_gateway` | the one fenced `StoreGateway` (with the hub as its `EphemeralSink`) shared by the worker(s) and the tools' live output | ports, services (hub), clock, ids |
| 6 | `compose::tools` | the store-backed `StackPorts` (conversation, tool records, artifacts, `DurableApprovalSink`, the shared `StoredPolicyStore`, usage, workspaces, a `StoreEventPublisher` delivering live output through the fenced gateway, spans, replay records, `OrchestrationBackend`) and, through `compose::stack::tools`, the `PermissionBroker`, the `ToolRegistry` with the built-in and delegation tools and the `ToolRuntime` | service context, services (replay records), executors, artifacts, policy store |
| 6b | `compose::mcp` | `McpManager` over `[[mcp.servers]]` (nothing started; see `docs/extensions/mcp.md`) | tool registry, redactor, provider credential resolvers |
| 7 | `compose::runtime::worker` (in-process mode) or `compose::workers::pool` (process mode) | in-process: the runner from `compose::stack::runner` (context engine with skills, agent registry with the delegation types, span-recording tool host, replay-aware runner, workspace admission), the gateway wrapped in span recording and `UsageAccountingGateway`, `WorkerHost`; process mode: the worker channel's `ControlServices` over the same `StackPorts` and gateway, and the `WorkerPool` | providers, tools, supervisor, skills |
| 8 | `compose` | `ProcessEventRecorder`, `ManagedProcessControl` | service context, process manager |

The apparent cycle "services need the supervisor, the supervisor needs the services" does not
exist: the supervisor is built from the **ports** and, for its own use of services, builds a
detached context with inert out-calls (`craft_runtime::supervisor::detached_context`). The durable
approval sink needs `ApprovalService`, which is why the broker (step 6) comes after the services
(step 4).

### Adapters

Each adapter joins two crates that must not depend on each other; that is the only reason it
lives in the composition root.

| Adapter (`craft_daemon::adapters`) | Implements | Over | Notes |
|---|---|---|---|
| `FsArtifactStore` | `craft_application::ports::ArtifactStore` | `craft_artifacts::LocalFsArtifactStore` | The port is `hash -> bytes`; the backend addresses objects by `ArtifactRef`. A hash index (`<data>/artifacts/index`) written after the object bridges the two |
| `GitWorkspaceOps` | `services::WorkspaceOps` | `craft_git::WorkspaceManager` | Directories are used in place and never deleted; worktrees are created under `<data>/workspaces/worktrees`. No clone path exists in `WorkspaceSource` |
| `WorkspaceExecutor` | `craft_execution::Executor` | one `LocalExecutor` per workspace root | Routes by root; a path under no recorded workspace is denied before any I/O. `is_sensitive(path)` exposes the routed policy's sensitive-path check (unrouted paths count as sensitive) for paths learned outside the executor |
| `ExecutorWorkspaceInspector` | `services::WorkspaceInspector` | `WorkspaceExecutor` files + `craft_git` over `ExecutorGitRunner` | Git workspaces list with `git ls-files` (ignore rules apply), others with the executor's walk; status/diff are git-only (`unsupported` otherwise). Sensitive paths are dropped from every view, diff text is redacted, untracked files are read through the executor. Wired in `compose` (`ServiceExtensions`) |
| `WorkspaceAdmission`, `AdmittingRunner` | `TurnRunner` decorator | workspace records | Admits the assignment's recorded workspace directory before a turn runs |
| `RepoConversationSource` | `craft_runtime::context::ConversationSource` | repository ports, executor registry | Project instruction files are read through the executor's path guard |
| `DurableApprovalSink` | `craft_permissions::ApprovalSink` | `ApprovalRepo`, `UnitOfWork`, `ApprovalService`, `ConfigStore` | ADR 0014 |
| `StoredPolicyStore` | `craft_permissions::PolicyStore` | `[[permissions.rules]]` + `ConfigStore` | Configured rules are not persisted; grants are |
| `LogAuditSink` | `craft_permissions::AuditSink` | structured logs | Never logs targets |
| `StoreUsageSink` | `ports::ProviderUsageSink` | `UsageRepo` | Idempotent per provider attempt |
| `UsageAccountingGateway` | `ports::WorkerGateway` decorator | `UsageRepo` | Fills a completed turn's usage from the recorded attempts (`TurnEnd::Completed` carries none) |
| `StoreEventPublisher` | `ports::EventPublisher` | `EventStore`, the worker's `StoreGateway` | Durable event types are appended (with the caller's fencing token); the relay fans out. Ephemeral stream types (`tool.execution.output`, ...) are never stored: they go through the **same** `StoreGateway` the worker uses (`publish_events`), which validates the caller's fencing token with its cached verdict (ADR 0015 point 4), assigns `stream_seq` (the tool's `chunk_index`) and byte offsets per tool execution, and offers them to the hub's `EphemeralSink`. Updates without a fencing token are dropped and counted |
| `ManagedProcessControl` | `craft_server::ProcessControl` | `ProcessManager` | Authorizes against the session; cwd confined to the workspace |
| `ProcessEventRecorder` | owned task | `ProcessRepo`, `EventStore`, hub `EphemeralSink` | Persists process lifecycle; output stays in the manager's log buffer and is offered live as `process.output` (`stream_seq` per process from 1, the manager's byte offset), never stored. No fencing token: managed processes belong to the daemon, not to a worker |
| `RegistryModelCatalog` | `services::ModelCatalog` | `ProviderRegistry` + skipped entries | `provider.list` / `model.list` and model-selection validation. Listings cached (5 min; failures 30 s), each bounded by 10 s; never exposes credentials |

### Providers

`[[providers]]` entries are turned into adapters by `kind`: `openai` / `openai_compatible`,
`local` / `ollama` (OpenAI-compatible, no auth unless a key is set) and `anthropic`. Credentials
go through the resolver chain (environment, file, keyring) and are registered with the daemon's
redactor. An entry that cannot be used (unknown kind, unresolvable credential) is skipped with a
warning. **A daemon without a usable provider still starts**; turns then fail with a provider
configuration error that names what is missing (tested).

Retries live in one place: the agent loop, where each attempt is a durable `ProviderInvocation`
record. The router runs with `RetryPolicy::none()` and adds routing, fallback and circuit
breaking.

### Permissions

`[permissions] default_policy` is the broker's default; `[[permissions.rules]]` adds
installation-wide rules by tool name and/or category:

```toml
[permissions]
default_policy = "ask"

[[permissions.rules]]
tool = "fs_read"
effect = "allow"

[[permissions.rules]]
category = "shell_execution"
effect = "ask"
```

The most restrictive matching rule wins (deny, then ask, then allow). Rules can only come from
the system and user configuration layers: project and workspace layers are untrusted and may not
set `[permissions]`.

`[permissions] allow_bypass_mode` (default `false`) is the operator switch for the `bypass`
session permission mode. The composition root builds **one** `StoredPolicyStore` (configured
rules, persisted grants, the sessions' durable `permission_mode`) and shares it between the
broker and `PolicyAdmin`, the application's `ApprovalPolicyEngine` (grants after
`permission.approve`, `permission.list_policies`, the bypass switch), so configured rule ids are
the same in evaluations and in the listing. See
[permissions-and-approvals.md](permissions-and-approvals.md#permission-modes).

## 2. Process lifecycle

### Command line

The daemon always runs in the foreground. Backgrounding, service installation and log tailing
belong to the `craft` CLI, which starts this binary.

| Flag | Meaning |
|---|---|
| `--config <path>` | Use this file instead of the system and user files. `CRAFT_*` environment variables still apply |
| `--socket <path>` | Unix socket to listen on (default: `[server] unix_socket`, else `<runtime dir>/craft.sock`) |
| `--listen <host:port>` | TCP address (default: `[server] host` / `port`). Port `0` picks a free port |
| `--no-tcp` | No TCP listener at all |
| `--log-level <level>` | Override `[observability] log_level` |
| `--log-file <path>` | Write logs to exactly this file (appending, mode `0600`) instead of stderr |
| `--check` | Load and validate the configuration, print diagnostics, exit `0` or `1`. Starts nothing and takes no lock |
| `--trust-project-skills` | Trust the Agent Skills of every workspace (`.agents/skills/`): they enter the model's skill catalog and agent profiles may use them. Without it, project skills are used only when the user activates one for a turn. User skills (`$XDG_CONFIG_HOME/agents/skills`, `~/.agents/skills`) are always trusted. See `docs/extensions/skills.md` |

Directories come from `CraftPaths` (`CRAFT_CONFIG_DIR`, `CRAFT_DATA_DIR`, `CRAFT_STATE_DIR`,
then the XDG variables, then the home directory). The runtime directory is chosen and vetted, see
[Runtime directory](#runtime-directory).

### Exit codes

| Code | Meaning |
|---|---|
| 0 | Clean exit: graceful shutdown completed, or `--check` found no errors |
| 1 | Configuration invalid, or `--check` found errors |
| 2 | Command-line usage error |
| 3 | Another daemon already owns the runtime directory |
| 4 | Startup failed (runtime directory, socket, storage, server, composition) |
| 5 | Shutdown was forced by a second signal or exceeded its deadline. Durable state is consistent; the next start recovers |

### Runtime directory

The daemon **owns** its runtime directory; clients only resolve the same path to connect. Design,
acceptance criteria and security review: `docs/research/tui/claude-code-daemon-directories.md`
(Claude Code parity, after the sxh study `runtime-dirs.md`).

`DaemonBuilder::build` calls `lifecycle::runtime_dir::establish`, which tries the candidates in
order and uses the first acceptable one:

| # | Candidate | When refused |
|---|---|---|
| 1 | `PathOverrides::runtime_dir` (embedders; `CraftPaths::rooted`) | start fails (exit 4) |
| 2 | `CRAFT_RUNTIME_DIR` (the CLI always sets it for the daemon it starts) | start fails (exit 4) |
| 3 | `$XDG_RUNTIME_DIR/craft` | `WARN` logged, next |
| 4 | `$TMPDIR/craft-<uid>`, else `/tmp/craft-<uid>` (macOS `$TMPDIR/craft`) | `WARN` logged, next |
| 5 | `<state>/run` | start fails (exit 4) listing every refusal |

A directory is used only when it is a real directory (never a symlink) owned by the daemon's
user, under ancestors owned by the user or root that others cannot write unless sticky, and, for
`$XDG_RUNTIME_DIR/craft`, when `$XDG_RUNTIME_DIR` itself is the user's. Missing levels are created
`0700` whatever the umask; an automatic candidate the user owns with a wider mode is tightened
to `0700`; an explicit one is refused instead. Nothing another user owns is ever used, chmod-ed
or chown-ed. When a later candidate holds a running daemon's lock, it is used instead of an
earlier empty one, so clients and a second daemon find the daemon that runs. Each refusal is one
log line naming the component, its owner and mode and the remedy (`CRAFT_RUNTIME_DIR` /
`XDG_RUNTIME_DIR`). The daemon cannot serve without a private socket directory, so it never
degrades: no usable directory is a startup failure.

### Lifecycle files

All three live in the runtime directory. After the lock is taken, ownership is checked again
against the owner of a file the daemon itself just created (the lock file), not against `$HOME`
or an environment variable. Every mode below is set explicitly and does not depend on the umask.

| File | Written | Removed | Meaning |
|---|---|---|---|
| `craftd.lock` | at start, `O_NOFOLLOW`, regular file, mode `0600` (a leftover with a wider mode is restricted) | never (the *lock* is released, the file stays) | Exclusive advisory lock (`File::try_lock`) held for the process lifetime. The kernel releases it when the process dies, however it dies. This is the only proof that a daemon is alive |
| `craft.sock` | when the server binds, mode `0600` | at shutdown | The client endpoint |
| `craftd.pid` | **after** the server is listening: a new temporary file (`O_EXCL`), `fchmod 0600`, `rename` | at shutdown | Informational: `{"pid", "started_at" (RFC 3339), "exe", "socket", "version"}`. Its presence means "serving on `socket`" |

Stale files after a crash:

* the lock is free, so the next daemon takes it;
* a socket nobody listens on is removed (the new daemon holds the lock, so no other craft daemon
  can be using it); a socket something answers on, or a non-socket file or symlink at that path,
  makes the start fail instead of being deleted or followed;
* the pid file is replaced by a rename (a leftover temporary file is unlinked first, never
  written through).

### Startup order

```mermaid
flowchart TD
    A["runtime directory: candidates, vet, create 0700<br/>(refusals logged; none usable: exit 4)"] --> B["instance lock (exclusive)"]
    B -->|held by another daemon| X["exit 3"]
    B --> C["runtime directory owned by this user?"]
    C --> D["listeners valid? stale socket removed"]
    D --> E["open SQLite (migrations), artifact store"]
    E --> F["compose (section 1)"]
    F --> F2["resolve [server.auth] token (env / private file)"]
    F2 --> G0["background work: running tasks of the<br/>previous run marked lost (event + notice)"]
    G0 --> G["startup recovery pass"]
    G --> H["reconcile delegations; start outbox relay, approval sweeper,<br/>replay reconciler, delegation timeout sweeper; background notice dispatcher;<br/>process-log retention sweep; connect eager MCP servers (background)"]
    H --> H2["open the durable token store, import the configured token"]
    H2 --> I["bind unix socket (and TCP), serve"]
    I --> J["write pid file"]
    J --> K["install SIGTERM / SIGINT handlers"]
```

Steps A to F2 are `DaemonBuilder::build`; G to K are `Daemon::start`. With
`[server.auth] mode = "token"`, a token reference that cannot be resolved (missing variable,
file readable by group or others, keyring) stops the start; with `mode = "none"` it is only
warned about. The lock is taken before
the database is opened: two daemons must never run migrations or recovery on the same data.

The recovery pass is `RuntimeSupervisor::recover_on_startup`, which runs
`RecoveryService::recover` (see `docs/operations/recovery.md`): runtimes of the previous
incarnation are fenced, pending approvals stay pending, an interrupted side-effecting tool marks
its session `interrupted` (needs intervention) and is never re-run, queued turns are re-offered.
It runs before the server accepts a connection.

Background work (`docs/architecture/background-work.md`) is recovered just before that pass:
every background shell or monitor the previous incarnation left `running` becomes `lost` (never
`completed`), with its process record, a durable event and a notice that wakes the session. Doing
it first keeps the recovery pass from treating those processes as in-flight work of a turn.

### Shutdown order

Triggered by `SIGTERM` / `SIGINT`, by `system.shutdown` over the protocol, or by an embedder
(`DaemonHandle::request_shutdown`). All three run the same sequence, bounded by
`[shutdown] deadline_seconds`:

```mermaid
flowchart LR
    S1["server drain: stop accepting,<br/>refuse new requests, notify clients<br/>(subscriptions keep delivering)"] -->
    S1b["background work: stop watchers<br/>and the notice dispatcher"] -->
    S2["supervisor: stop assigning,<br/>cancel and park running turns (persisted),<br/>process manager per policy"] -->
    S2w["worker processes (process mode):<br/>wait, kill stragglers"] -->
    S2b["MCP servers: close, SIGTERM/SIGKILL<br/>stdio process groups"] -->
    S3["process recorder: drain"] -->
    S4["outbox relay: flush committed events to the hub"] -->
    S5["server close: flush subscriptions,<br/>close connections, remove socket"] -->
    S6["outbox relay and sweeper: stop"] -->
    S7["executors: release"] -->
    S8["SQLite: WAL checkpoint, close"] -->
    S9["remove pid file (and socket)"] -->
    S10["release the lock"]
```

This is the CLAUDE.md §8.2 order: stop accepting, stop assigning, persist (park), bounded
completion, then close. A client that stays subscribed receives the events that park its turn
(`runtime.recovering`, `session.status_changed`) and the final process lifecycle events
**before** its connection closes (tested: `e2e_shutdown`).

* A turn interrupted by shutdown is **not** finalized: it stays `running`, its session becomes
  `recovering`, and the next daemon resumes it (or stops for a human if a side effect is
  unresolved). A session waiting for an approval stays `waiting_for_approval`.
* **Second signal: fast path.** Every remaining step gets a short grace (500 ms) instead of its
  share of the deadline; storage is still checkpointed and closed. The process then exits with
  code 5. Whatever was cut short is recovered by the next start.
* `system.shutdown`: the daemon builds its server with `managed_shutdown(true)`, so the request
  only drains the server; the daemon observes `ServerHandle::shutdown_requested()` and runs the
  sequence above. Every trigger therefore takes one path.
* **Managed processes** are handled inside the supervisor step (`[shutdown] process_policy`),
  before the relay flush, so their final `process.*` events also reach connected subscribers.

### Task ownership

| Task | Owner | Stops on |
|---|---|---|
| server accept loops, connections | `ServerHandle` | shutdown steps 1 (accepting) and 5 (connections) |
| supervisor consumer and monitor | `RuntimeSupervisor` | step 2 |
| worker actor, heartbeat, one task per turn | `WorkerHost` | step 2 (the supervisor signals its workers) |
| background-work watchers, notice dispatcher | `BackgroundWork` | step 1b (before processes are terminated, so a shutdown is never reported as a task's end) |
| managed process supervisors | `ProcessManager` | step 2, per `[shutdown] process_policy` |
| process event recorder | `ProcessEventRecorder` | step 3 |
| outbox relay (session hub, then the agent-hub projection; ADR 0022) | `RelayHandle` | flushed in step 4, stopped in step 6 |
| approval sweeper | `SweeperHandle` | step 6 |
| replay reconciler (finishes replays whose turn ended; `docs/architecture/replay.md`) | `ReconcilerHandle` | step 6 |
| `system.shutdown` watcher, signal listener | `DaemonHandle` | step 9 |

Every channel between them is bounded. A panic inside a turn task is caught by the worker host,
fails that turn with `runtime.panic` (the panic message is logged, never persisted) and affects
nothing else (tested: `e2e_isolation`).

## 3. Security notes

* **Local trust boundary.** The unix socket is `0600` inside a `0700` directory owned by the
  daemon's user; peers are checked by uid and must still authenticate as the local owner. A TCP
  listener on a non-loopback address is refused unless `allow_remote` and token authentication
  are both configured.
* **Secrets.** Provider keys are resolved at start, held in `Secret<String>`, registered with the
  one `Redactor` shared by logs, provider adapters, tools and the broker, and never written to a
  record, an event or the pid file. API tokens are stored as salted SHA-256 digests in the
  `api_tokens` table (`DurableTokenStore`); the token is shown once at creation. The configured
  `[server.auth] token` is resolved at start (a `file` must be `0600`), registered with the
  redactor, imported as a salted digest and never logged.
* **Workspace boundary.** The executor serves only directories of recorded workspaces. Directories
  are admitted from the durable `Workspace` record, never from a path supplied by a client or the
  model. Routing is by root, not by caller: confinement of a session to *its own* workspace is the
  tool layer's lexical normalisation (`tool-execution.md` section 6).
* **Untrusted repository content.** Project instruction files are read through the executor's
  path guard and rendered as user-authored context that cannot grant permissions. Repository
  configuration layers cannot set `[permissions]`, `[server]` or `[[providers]]`.
* **Approvals.** A tool body never runs without a permit that only an approved, unexpired
  approval (or an allow rule) produces; see ADR 0014.
* **Stale daemons.** The lock, not the pid file, decides whether a daemon is alive, so a recycled
  pid cannot be mistaken for a daemon and a stale pid file cannot block a start.

## 4. What the end-to-end suite proves

`crates/craft-daemon/tests/` drives the daemon only through the public protocol with the
`craft-client` SDK. The LLM is `MockedProviderServer` (OpenAI wire format) configured as the
provider's `base_url`, so the real adapter, the real reqwest transport and the real router are
exercised. Every test has its own temporary root and socket.

| Test file | Scenario | Acceptance criteria |
|---|---|---|
| `e2e_basic` | Scripted turn to completion, transcript, second turn; daemon without a provider | AC-001, AC-015; Phase 3 exit |
| `e2e_tools` | Allowed tool; ask, approve from a second client, runs once; reject; policy deny | AC-010, AC-018; Phase 5 exit |
| `e2e_multiclient` | Identical ordered streams; client leaves mid-turn; replay after reconnect; unattended turn; idempotent `turn.start`; fork; inspection without attachment | AC-002, AC-003, AC-004, AC-005, AC-006, AC-011, AC-019, AC-024 |
| `e2e_restart` | Pending approval across a graceful restart; exclusive instance lock | AC-008, AC-009, AC-013; Phase 4 exit |
| `e2e_crash` | Real process: `kill -9` during a side-effecting tool; `SIGTERM`; `system.shutdown`; second process refused; `--check` | AC-007, AC-008, AC-022 (logical state) |
| `e2e_shutdown` | A turn running at shutdown is parked and resumed by the next daemon; a subscribed client receives the park events before its connection closes; a second shutdown request takes the fast path | AC-008; CLAUDE.md §8.2 |
| `e2e_live_output` | `shell_run` output reaches a `streaming` subscriber as `stream.notify` while the tool runs (never stored), `tool.execution.completed` follows; managed process output streams as `process.output` | ADR 0015 |
| `e2e_tokens` | Minted tokens and revocations survive a restart; revocation closes live connections; `[server.auth] token` imported from a private file and listed as `config` | PRD §21 |
| `e2e_processes` | `process.start` / `list` / `get` / `stop` through the protocol; working directory confined to the workspace; lifecycle persisted as `process.*` events | PRD 01 §7.6 |
| `e2e_children` | `agent.spawn`, independent child turn, parent unaffected by a failing child | AC-012 (partial) |
| `e2e_isolation` | A panicking turn fails alone | CLAUDE.md §8.3 |
| `adapters_approval` | The durable approval sink and policy store against the application ports (decide, expire, cancel, grants) | ADR 0014 |

The full table, with honest status per criterion, is `docs/development/acceptance-matrix.md`.

## 5. Known limitations

* **Configured token**: only `[server.auth] token` (one reference, `env` or `file`) is imported;
  keyring references are refused.
* **Worker processes** (`[execution.workers] mode = "process"`) do not offer MCP server tools
  or managed background processes; see `docs/deployment/workers.md`.
* **Executor isolation is per daemon, not per session** (see security notes).
* **Managed processes** started with `process.start` need a current runtime for the session
  (`ProcessRecord.runtime_id` is mandatory), so they can only be started while the session has
  one; `process.logs` is not implemented by the server.
* **Children**: `agent.spawn` creates the child and queues its first turn, which then runs like
  any other. Nothing reports the result back: `OrchestrationService::collect_result` /
  `fail_delegation` are not called by the runtime, so the delegation stays `running` and the
  parent never receives `agent.completed` / `agent.failed`. The agent loop has no delegation tool
  either: children are spawned by clients, not by a parent's model.
* **Live output without a worker token**: tool output published without a fencing token (a
  tool invoked outside a turn) is dropped, never delivered; tool output is truncated at the tool
  runtime's `max_output_events` per call, as before.
* **Steering**: the agent runner consumes `turn.steer` input at safe boundaries and starts a
  follow-up turn for input a completed turn never saw (`agent-runtime.md` §3.1). Steering input
  carries no author field.
* **Grants**: `permission.approve` cannot attach an "allow for ..." grant yet (ADR 0014).
* **No approval notifier**: a pending approval is announced by the durable `permission.requested`
  event only. The server-initiated `permission.request` to interactive clients
  (`ConnectionCtx::request_client`) is not wired; clients learn about approvals from their
  subscription or `permission.list`.
* **Artifact metadata**: tool outcome artifacts are stored by hash; the `Artifact` metadata rows
  are not created (no port for it yet), so `artifact.*` methods stay not-implemented.
