# Component boundaries

> Target design. Status values (`planned`, `not created`) describe this branch at the time of
> writing and will be reconciled with the implementation by a later pass. The normative
> dependency rules are in ADR 0007; this document adds the responsibility matrix and graph.

## 1. Planes and layers

```text
Clients            craft-tui   craft-cli   (web / mobile / IDE / SDK users)
                       \          |          /
Protocol/Transport     craft-client  --  craft-protocol  --  craft-server (transports)
                                                  |
Application            craft-application  (services + ports)         <- control plane
                           |         \
Domain                 craft-domain   \
                           ^           \
Infrastructure         craft-storage, craft-provider, craft-execution, craft-git,
adapters               craft-permissions, craft-tools, craft-skills, craft-workflows, craft-mcp,
                       craft-memory (pure memory core)
                                                  ^
Runtime                craft-runtime  (supervisor/scheduler/orchestrator + worker host)
```

`craft-domain` is the center: every other crate that holds business concepts depends on it, and
it depends on nothing.

## 2. Component responsibility matrix

Components follow the PRD 3.1 logical architecture. "Module" is the proposed location inside
the owning crate. All entries are **planned**.

| Component | Plane | Owning crate / module | Responsibility | Durable state it owns |
|---|---|---|---|---|
| Transport adapters (HTTP, WS, SSE, Unix socket, named pipe) | gateway | `craft-server::api::transport` | Frame, decode, encode; connection lifecycle; backpressure; no business logic | none |
| Authentication and authorisation | gateway | `craft-server::auth` + `craft-application::auth` | Authenticate transport credentials; evaluate principal access to resources | users, tokens, pairing codes (via ports) |
| Command router / API mapping | gateway | `craft-server::api::rpc` | Map protocol methods to application services; DTO <-> domain mapping; error mapping | none |
| Client registry | gateway | `craft-application::clients` | Register clients, capabilities, protocol versions, presence | `clients` |
| Connection and subscription manager | gateway | `craft-server::api::subscriptions` | Per-connection subscriptions, replay-to-live handoff driver, ack tracking, slow-consumer handling | `attachments` (via ports) |
| Session manager | control | `craft-application::sessions` | Create, update, archive, fork sessions; enforce state transitions; optimistic concurrency; idempotency | `sessions`, `idempotency_keys` |
| Turn service | control | `craft-application::turns` | Accept turns, queue, interrupt, steer; request execution | `turns`, `items` |
| Event service and notifier | control | `craft-application::events` (port) + `craft-storage::events` | Append events with state change, allocate sequences, query, replay, snapshot; publish wake-ups | `events`, `snapshots` |
| Approval service | control | `craft-application::approvals` | Create approval requests, atomic decisions, expiry, multi-approver rules | `approval_requests`, `approval_decisions` |
| Runtime supervisor | control | `craft-runtime::control::supervisor` | Runtime creation, leases, heartbeats, generations, orphan detection, graceful shutdown | `runtimes`, `workers`, leases |
| Scheduler | control | `craft-runtime::control::scheduler` | Select next runnable turn, worker capacity, concurrency policy, scheduled and background modes | queue state in `turns`/leases |
| Recovery manager | control | `craft-runtime::control::recovery` | Startup scan, per-operation recovery rules, mark `needs_intervention` | updates runtimes, tool executions |
| Agent orchestrator | control | `craft-runtime::control::orchestrator` | Child sessions, delegation records, budgets, depth and fan-out limits, result collection | `agent_delegations`, `agent_executions` |
| Resource manager | control | `craft-runtime::control::resources` | Global limits (concurrent runtimes, processes, tokens), budget accounting | `usage_records` |
| Worker gateway (control side) | control | `craft-application::worker_gateway` (trait + service) | Fenced entry point for worker writes | via other services |
| Worker host | execution | `craft-runtime::worker` and `craft-worker` | Registers, hosts runtimes, heartbeats, calls the gateway | none |
| Agent loop | execution | `craft-runtime::worker::agent_loop` | Model request/response cycle, tool dispatch, cancellation, retries, checkpoints | none (emits through gateway) |
| Context engine | execution | `craft-runtime::worker::context` | Build model context, token counting, compaction without destroying history | summaries via gateway |
| Provider router and adapters | execution | `craft-provider` (+ routing in `craft-runtime`) | Provider trait, capabilities, streaming, usage, credentials lookup | none |
| Tool registry and built-in tools | execution | `craft-tools` | Tool definitions, schema validation, execution contract, permission requests | none (state through gateway) |
| Policy engine | both | `craft-permissions::policy` | Evaluate rules, scopes, precedence, risk; pure and deterministic | none |
| Permission broker | both | `craft-permissions::broker` | Ask flow through an `ApprovalSink`; wait for decision; deny on expiry | via sink |
| Executor and process manager | execution | `craft-execution` | Run commands, long-running processes, file ops, output capture, limits, termination | `processes` (via gateway) |
| Workspace manager and git | execution | `craft-git` | Workspaces, branches, worktrees, status, diff, commits | `workspaces` (via gateway) |
| Skill registry | execution | `craft-skills` | Agent Skills discovery, parsing, lock-file integrity, progressive disclosure (ADR 0016) | `SkillsAdapter` in the daemon (runtime `SkillProvider`, application `SkillCatalog`) |
| Workflow engine | execution | `craft-workflows` (planned, wave 6) | Persistable workflow definitions and stepping | workflow runs (via gateway) |
| Agent and session messaging | control (delivery, guards, idle watches) + execution (merge at the tool round, delivery mark, envelope) | `craft-application::services::messaging`, `craft-runtime` (`agent/steer.rs`, `context/envelope.rs`, gateway `put_item` delivery rule), `craft-tools::messaging`, `craft-daemon::adapters::messaging`; ADR 0023, `messaging.md` | `send_message` / `list_agents`, `session.peers` / `session.message.send` / `session.notify_when_idle` | `message` items; `Session::idle_watches` (session document) |
| Checkpoints and rewind | control | `craft-application::services::rewind` (service, ports), `craft-storage` (migration 0004), `craft-daemon` (local file and blob adapters); ADR 0021, `checkpoints-and-rewind.md` | pre-image snapshots of file tools, retention, `session.rewind` / `session.checkpoints.list` / `files.changed` | `file_snapshots`, `file_snapshot_caveats`, `file_rewinds`; blobs under `<data>/snapshots/blobs` |
| Agentic memory | control | `craft-domain::entities::memory` (aggregate), `craft-memory` (pure core: codec, sanitiser, links, claims, index renderer), `craft-application::ports::memory` (`MemoryRepository`, `MemoryService`), `craft-application::services::memory` (`AgenticMemoryService`: scope authorization, limits, provenance, `memory.*` events, export/import), `craft-storage` (migration 0020), `craft-server` (`memory.*` handlers); WP12, `memory.md` | durable, revisioned, scoped notes written by the model or the user; global change feed with cursors | `memory_entries`, `memory_revisions`, `memory_links`, `memory_claims`, `memory_changes`, `memory_feed` |
| MCP client | execution | `craft-mcp` (implemented; see `docs/extensions/mcp.md`, ADR 0017) | MCP protocol client (stdio, Streamable HTTP), supervised server connections, MCP tools through the `Tool` trait | none (tool calls persist through `ToolRuntime`) |
| Session DB, event store, checkpoint store | persistence | `craft-storage` | SQLx implementations of application ports | all relational data |
| Artifact store | persistence | `craft-storage` initially | Blobs and large outputs by reference | `artifacts` |
| Configuration | cross-cutting | `craft-config` | Layered config loading and validation | none |
| Logs, metrics, traces | cross-cutting | `craft-observability` | `tracing` setup, metric names, span conventions | none |
| Rust SDK | client side | `craft-client` | Connection, auth, typed requests/events, reconnect with replay, idempotency keys | local cursor cache only |
| TUI | client side | `craft-tui` | Presentation only | none (local view state) |
| CLI | client side | `craft-cli` | Commands, daemon lifecycle (spawns `craft-server`), scripting | none |

## 3. Crate set and status

See ADR 0007 section 7.1 for the table with kinds and waves. In this branch every crate is
**not created** or in flight; no crate has been reconciled with the implementation.

## 4. Dependency graph

An arrow `A --> B` means "A depends on B". Dashed arrows are composition-time dependencies that
exist only in the daemon's `daemon` module (or the worker binary's `main`). To limit clutter,
edges to `craft-domain` are shown only for crates whose main relationship is to the domain;
every crate except `protocol`, `config`, `observability`, `client`, `tui` and `cli` depends on
`craft-domain`, directly or transitively.

```mermaid
flowchart BT
    domain["craft-domain (pure)"]
    protocol["craft-protocol (standalone)"]
    config["craft-config"]
    obs["craft-observability"]

    application["craft-application"]
    storage["craft-storage"]
    provider["craft-provider"]
    execution["craft-execution"]
    git["craft-git"]
    permissions["craft-permissions"]
    tools["craft-tools"]
    skills["craft-skills"]
    memory["craft-memory"]
    workflows["craft-workflows (wave 6)"]
    mcp["craft-mcp"]
    runtime["craft-runtime"]
    server["craft-server"]
    worker["craft-worker (bin)"]
    client["craft-client"]
    tui["craft-tui"]
    cli["craft-cli (bin craft)"]

    application --> domain
    application --> memory
    storage --> application
    provider --> domain
    execution --> domain
    git --> execution
    permissions --> domain
    tools --> execution
    tools --> git
    tools --> permissions
    skills --> domain
    memory --> domain
    workflows --> domain
    mcp --> tools
    mcp --> permissions
    mcp --> config
    runtime --> application
    runtime --> provider
    runtime --> tools
    runtime --> permissions
    runtime --> git
    runtime --> execution
    runtime --> skills
    runtime --> workflows
    runtime --> obs
    server --> application
    server --> protocol
    server --> config
    server --> obs
    server -.->|"composition only"| storage
    server -.->|"composition only"| runtime
    server -.->|"composition only"| provider
    server -.->|"composition only"| mcp
    client --> protocol
    tui --> client
    tui --> protocol
    cli --> tui
    cli --> client
    cli --> config
    cli --> obs
    worker --> runtime
    worker --> client
    worker --> protocol
    worker --> config
    worker --> obs
```

Properties to check mechanically (`scripts/check-crate-deps.sh`, ADR 0007):

1. Acyclic.
2. Every workspace edge appears in the ADR 0007 allowlist.
3. `craft-runtime` has no path to `craft-server`, `craft-client`, `craft-tui`, `craft-cli`,
   `craft-storage` or `craft-protocol`.
4. `craft-tui` and `craft-client` have no path to any control-plane or execution crate.
5. `craft-protocol` has no `craft-*` dependency.

## 5. Boundary rules inside crates

| Crate | Internal boundary | How enforced |
|---|---|---|
| `craft-runtime` | `control::*` (supervisor, scheduler, recovery, orchestrator, resources) may use application ports; `worker::*` (agent loop, context engine, worker host) may use only the `WorkerGateway` trait and domain types | Module visibility, boundary-grep check in CI, review. Split into two crates if it erodes |
| `craft-server` | `api::*` and `auth` use only application services and protocol types; only `daemon::*` names concrete adapters | Module visibility; review |
| `craft-application` | Ports (traits) separate from services; services depend only on ports | Module layout |
| `craft-storage` | One module per aggregate; no business logic beyond transactional composition | Review |
| `craft-protocol` | Method params/results, event payloads, errors, envelope in separate modules; no domain imports | Dependency check |
| `craft-tools` | Tools never call `std::process`/`tokio::process` or `std::fs` directly for workspace operations; they use `Executor` | Clippy `disallowed-methods` plus review (PRD 34.7) |

## 5.1 Ports implemented in `craft-application` (Wave 1c)

The `craft-application::ports` module is the single boundary infrastructure crates
implement. Trait names in the table above are now real: `EventStore`, `OutboxStore`,
`UnitOfWork`, `ApprovalSink`, `WorkerGateway`, `EventPublisher`, `ProviderUsageSink`,
`TelemetrySink`, `ArtifactStore`, `TranscriptStore`, `CheckpointStore`, `SnapshotStore`,
`ReplayStore`, plus one repository per aggregate (`SessionRepo`, `TurnRepo`, `ItemRepo`,
`RuntimeRepo`, `WorkerRepo`, `LeaseRepo`, `AttachmentRepo`, `ClientRepo`, `ExecutionRepo`,
`ProviderInvocationRepo`, `ToolExecutionRepo`, `ProcessRepo`, `ApprovalRepo`, `PolicyRepo`,
`DelegationRepo`, `UsageRepo`, `ConfigStore`, `IdempotencyStore`, tenancy repos). The
control-plane/execution-plane split is visible in the types: execution-plane code sees only
`WorkerGateway` (every method fenced by a `FencingToken` validated atomically with the write)
and domain types. See ADR 0011 for the unit-of-work and outbox design, and
`craft_application::contract` for the suites every backend must pass. The in-memory backend
(`memory` feature) implements all repository ports for tests.

## 6. Reconciliation checklist (for the later verification pass)

- [ ] Replace "planned" labels with actual status per crate.
- [ ] Confirm `scripts/check-crate-deps.sh` exists and runs in CI.
- [ ] Compare actual `cargo metadata` edges to ADR 0007 section 7.2; amend either side.
- [ ] Verify that the trait names used here (`WorkerGateway`, `ApprovalSink`, `Executor`,
      `Provider`, `EventStore`) match the code, and update documents if they differ.
- [ ] Re-check the diagrams in `overview.md` against the real module layout.
