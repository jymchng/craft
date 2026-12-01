# Architecture overview

> **Status of this document.** Everything below is the **target design**. Diagrams show where
> the system is going, not what exists. At the time of writing no crate directory exists in this
> branch; wave-1 crates (`craft-domain`, `craft-protocol`, `craft-config`,
> `craft-observability`) are being created in parallel. Components are labelled **planned**
> until a later reconciliation pass replaces this banner with verified implementation status
> (see `component-boundaries.md`, section 6).

## 1. Principle

**The UI is a client. The session is a durable resource. The runtime owns execution.**
(PRD 1.2.) A session never belongs to a terminal, tab, socket, or process. Clients attach and
detach; the daemon keeps working; any authorised client can resume.

Derived rules (details in the linked documents and ADRs):

| Rule | Where defined |
|---|---|
| Headless daemon first; modular monolith; process boundaries only for isolation | ADR 0001 |
| Session, Runtime and Attachment are separate lifecycles | ADR 0002 |
| Durable event log is authoritative; broadcast is an optimisation | ADR 0003, `event-architecture.md` |
| Fenced leases; recovery depends on the failed operation | ADR 0004, `runtime-lifecycle.md` |
| One public protocol for every client, including the TUI | ADR 0005, `protocol-architecture.md` |
| SQLite via SQLx behind ports | ADR 0006 |
| Strict crate boundaries, acyclic dependencies | ADR 0007, `component-boundaries.md` |

## 2. Overall architecture

```mermaid
flowchart TB
    subgraph CL["Clients (protocol consumers only)"]
        TUI["craft-tui (planned)"]
        CLI["craft-cli (planned)"]
        WEB["Web client (future)"]
        MOB["Mobile client (future)"]
        IDE["IDE client (future)"]
        SDKC["External SDK clients (future)"]
    end

    SDK["craft-client Rust SDK (planned)"]
    PROTO["craft-protocol: wire contract (planned)"]

    subgraph SRV["craft-server daemon (planned)"]
        TRANS["Transports: WebSocket, HTTP, SSE, Unix socket"]
        AUTHN["Authentication and client registry"]
        ROUTER["Command router and DTO mapping"]
    end

    subgraph CP["Control plane"]
        APP["craft-application: services and ports (planned)"]
        EVS["Event service and notifier"]
        SUP["Supervisor, scheduler, recovery (craft-runtime, planned)"]
        ORCH["Agent orchestrator (craft-runtime, planned)"]
        BRK["Permission broker (craft-permissions, planned)"]
    end

    subgraph EP["Execution plane"]
        WH["Worker host: agent loop, context engine (craft-runtime, planned)"]
        PRV["Provider adapters (craft-provider, planned)"]
        TLS["Tool registry (craft-tools, planned)"]
        EXE["Executors: local, container, ssh (craft-execution, planned)"]
        GITM["Git and workspace manager (craft-git, planned)"]
    end

    DB[("SQLite via craft-storage (planned)")]

    TUI --> SDK
    CLI --> SDK
    SDKC --> SDK
    WEB -.->|"WebSocket or HTTP"| TRANS
    MOB -.->|"WebSocket or HTTP"| TRANS
    IDE -.->|"WebSocket or HTTP"| TRANS
    SDK -->|"JSON-RPC over WS or Unix socket"| TRANS
    SDK --- PROTO
    TRANS --> AUTHN --> ROUTER --> APP
    APP --> EVS
    APP --> SUP
    SUP --> ORCH
    APP --> BRK
    SUP -->|"lease + WorkerGateway"| WH
    WH --> PRV
    WH --> TLS
    TLS --> EXE
    TLS --> GITM
    GITM --> EXE
    TLS --> BRK
    APP --> DB
    EVS --> DB
    SUP --> DB
    BRK --> DB
```

Reading the diagram:

- Solid arrows are in-process calls or the SDK's JSON-RPC connection. Dotted arrows are
  future clients that speak the same protocol without the Rust SDK.
- Only the control plane writes durable state. The execution plane reaches it through a
  fenced `WorkerGateway` (ADR 0004), even when the worker is embedded in the daemon.
- `craft-protocol` is shared by SDK and server as a standalone contract; it has no dependency on
  any other `craft-*` crate.

## 3. Control plane and execution plane

| Aspect | Control plane | Execution plane |
|---|---|---|
| Owns | Session, turn, item, event, approval, lease, runtime, attachment records | Nothing durable; in-memory loop state, child processes |
| Responsibilities | Session management, scheduling, worker coordination, runtime ownership, event persistence, approvals, attachments, recovery, configuration | Agent loop, model calls, tool execution, shell, repositories, file operations, containers, remote execution |
| Crates | `craft-application`, `craft-storage`, `craft-server`, `craft-runtime` (supervisor, scheduler, orchestrator modules), `craft-permissions` (policy side) | `craft-runtime` (worker host, agent loop, context engine), `craft-tools`, `craft-execution`, `craft-git`, `craft-provider` |
| Failure effect | Daemon restart triggers recovery; sessions remain | Worker loss is detected by missed heartbeats; runtime replaced under a new generation |
| Never | Execute tools or model calls itself in request handlers | Hold authoritative session state |

## 4. Core entities at a glance

Authoritative definitions live in `domain-model.md` and `session-lifecycle.md` (maintained
elsewhere); this table only fixes the vocabulary used by architecture documents.

| Entity | Identity | Lifetime | Notes |
|---|---|---|---|
| Session | `session_id` | Until deleted | Durable; may have no runtime; may have parent session |
| Turn | `turn_id` | Within a session | At most one active per session by default |
| Item | `item_id` | Within a turn | Typed unit: message, tool call, command, file change, approval request |
| Runtime | `runtime_id`, `generation` | Replaceable | Execution instance, owns the lease |
| Worker | `worker_id` | Registered process or embedded component | Hosts runtimes; not an agent |
| Lease | `(runtime_id, generation, lease_epoch)` | Until expiry or release | Fencing token for worker writes |
| Attachment | `attachment_id` | Per connection | Observer, controller or approver |
| Event | `(session_id, sequence)` | Retention-governed | Source of truth for history |
| Approval | `approval_id` | Until resolved or expired | Durable row, never an in-memory promise |

## 5. Deployment architecture

```mermaid
flowchart LR
    subgraph HOST["Developer machine or server host"]
        subgraph DAEMON["craft-server daemon process (planned)"]
            CTRL["Control plane services"]
            EMB["Embedded worker (default)"]
        end
        DBF[("craft.db SQLite file")]
        SOCK["Unix socket (loopback WS optional)"]
        WORK["craft-worker processes (planned, optional)"]
        PROCS["Managed processes and git worktrees"]
    end

    TUI2["craft TUI / CLI"] --> SOCK
    SOCK --> CTRL
    CTRL --> DBF
    CTRL --> EMB
    CTRL -->|"worker.* over local socket"| WORK
    EMB --> PROCS
    WORK --> PROCS

    subgraph REMOTE["Future: remote and hosted"]
        RW["Remote craft-worker over TLS WebSocket (future)"]
        CONT["Container executor (planned)"]
        PG[("PostgreSQL (future)")]
        WEBC["Web and mobile clients over TLS (future)"]
    end

    WEBC -.-> CTRL
    CTRL -.-> RW
    EMB --> CONT
    CTRL -.-> PG
```

| Topology | Components | Status |
|---|---|---|
| Local single user | One daemon, SQLite file, embedded worker, clients over Unix socket | Initial target |
| Local with isolated workers | Above plus out-of-process `craft-worker` per workspace or per container | Target after wave 4 |
| Remote workers | Workers connect to the daemon's authenticated `worker.*` endpoint over TLS | Design supported; not initial |
| Hosted multi-user | Postgres adapter, per-user authorisation, multiple daemons | Out of scope for the first releases; architecture must not preclude it |

## 6. Document map

| Document | Subject |
|---|---|
| `component-boundaries.md` | Responsibility matrix, crate set, dependency graph, forbidden edges |
| `runtime-lifecycle.md` | Runtime states, leases, background execution, approval flow, crash recovery, shutdown |
| `execution-architecture.md` | Executor abstraction, process manager, workspaces, git, security boundaries |
| `orchestration.md` | Parent/child sessions, delegation, budgets, result return |
| `multi-client-architecture.md` | Attachments, presence, conflicts, capability negotiation |
| `protocol-architecture.md` | Transports, handshake, methods, errors, versioning |
| `event-architecture.md` | Event log, replay-to-live handoff, snapshots, backpressure |
| `domain-model.md`, `session-lifecycle.md`, `event-model.md`, `security.md` | Maintained by other authors |
| `docs/adr/` | Decisions and rationale; `docs/research/` for upstream study and risk register |

Session lifecycle diagrams (PRD 32.3 item 2) live in `session-lifecycle.md`.
