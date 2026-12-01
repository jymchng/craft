# ADR 0007: Crate boundaries and dependency direction

- Status: Proposed
- Date: 2026-12-01
- Related: ADR 0001, 0005, 0006; PRD 4.3; AGENTS 4, 4.1; CLAUDE 6, 7;
  `docs/architecture/component-boundaries.md` (responsibility matrix and dependency graph)

## Context

AGENTS 4 lists a target set of crates and says to create a crate only for a meaningful
ownership boundary. The workspace `Cargo.toml` already declares path dependencies for 15
crates. At the time of writing no crate directory exists in this branch; wave-1 crates are
being created in parallel by other agents. This ADR fixes the target set, their allowed
dependencies, and the forbidden edges, so integration work has an objective check.

Lesson from research: Codex's client-facing protocol crate depends on internal crates
(Verified, S7), which couples wire evolution to internals. We keep the wire crate standalone.

## Decision

### 7.1 Planned crate set

Status column is accurate as of this document. "Not created" means no directory exists in this
branch. Wave numbers refer to `docs/roadmap.md`.

| Crate | Kind | Wave | Status |
|---|---|---|---|
| `craft-domain` | lib, pure | 1 | not created here (in flight elsewhere) |
| `craft-protocol` | lib, standalone wire contract | 1 | not created here (in flight elsewhere) |
| `craft-config` | lib | 1 | not created here (in flight elsewhere) |
| `craft-observability` | lib | 1 | not created here (in flight elsewhere) |
| `craft-application` | lib: ports + services | 2 | not created |
| `craft-storage` | lib: SQLx SQLite adapters | 2 | not created |
| `craft-provider` | lib: `Provider` trait + adapters (OpenAI-compatible, Anthropic, mock) | 2 | not created |
| `craft-execution` | lib: `Executor` trait, local/container/ssh adapters, process manager | 2 | not created |
| `craft-git` | lib: git CLI wrapper, worktrees, workspace manager | 2 | not created |
| `craft-permissions` | lib: policy engine + broker | 2 | not created |
| `craft-tools` | lib: tool registry + built-in tools | 4 | not created |
| `craft-runtime` | lib: agent loop, context engine, supervisor, worker host, scheduler, orchestrator | 4 | not created |
| `craft-server` | lib + bin `craft-server`: axum HTTP/WS/JSON-RPC/Unix socket, auth, daemon, composition root | 3 | not created |
| `craft-client` | lib: Rust SDK | 3 | not created |
| `craft-tui` | lib: ratatui client | 5 | not created |
| `craft-cli` | bin `craft` | 5 | not created |
| `craft-worker` | bin `craft-worker` | 4 | not created |
| `craft-mcp`, `craft-skills`, `craft-workflows` | libs: extensibility | 6 | not created (optional until needed) |

Crates listed in AGENTS 4 but intentionally **not** planned as separate crates (folded in until
a boundary proves necessary): `craft-core`, `craft-daemon` (inside `craft-server`),
`craft-agent` (inside `craft-runtime`), `craft-events` (ports in `craft-application`, SQL in
`craft-storage`), `craft-workspace` (inside `craft-git`), `craft-artifacts`, `craft-auth`
(inside `craft-server`/`craft-application`).

### 7.2 Allowed dependencies (normative)

A crate may depend only on the crates listed. Everything else is forbidden. Third-party
dependencies are governed separately (AGENTS 14).

| Crate | May depend on (craft-*) |
|---|---|
| `craft-domain` | none |
| `craft-protocol` | none |
| `craft-config` | none |
| `craft-observability` | none |
| `craft-application` | domain |
| `craft-storage` | application, domain |
| `craft-provider` | domain |
| `craft-execution` | domain |
| `craft-git` | domain, execution |
| `craft-permissions` | domain |
| `craft-tools` | domain, execution, git, permissions |
| `craft-skills` | domain |
| `craft-workflows` | domain |
| `craft-mcp` | domain, tools |
| `craft-runtime` | domain, application, provider, execution, git, permissions, tools, skills, workflows, observability |
| `craft-server` | application, protocol, domain, config, observability, and, in its `daemon` composition module only: storage, runtime, provider, execution, git, permissions, tools, skills, workflows, mcp |
| `craft-client` | protocol |
| `craft-tui` | client, protocol |
| `craft-cli` | client, protocol, tui, config, observability |
| `craft-worker` | runtime, client, protocol, config, observability, plus adapters needed at composition: provider, execution, git, tools, permissions, mcp |

Notes:

- Adapter crates (`provider`, `execution`) depend on `craft-domain` only for shared value types
  (ids, budgets, capabilities). They define their own request/response types for their trait.
- `craft-permissions` is a pure policy engine plus a broker that talks to a small
  `ApprovalSink` trait it defines. The control plane implements the sink with application
  services and storage; a remote worker implements it through the worker gateway. Hence no
  dependency on `craft-application`.
- `craft-application` defines the `WorkerGateway` trait: the control plane contract offered to
  workers. `craft-runtime::worker` may use only that trait and domain types from it; it must
  not touch repository ports (checked by the boundary script, section 7.4).
- `craft-server` is the **single composition root** of the daemon. Transport code
  (`craft-server::api`) depends only on application services and protocol types; only
  `craft-server::daemon` names concrete adapters. If this grows unwieldy, extract
  `craft-daemon` (the dependency table is unaffected).

### 7.3 Forbidden edges (non-exhaustive, all enforced)

| Edge | Reason |
|---|---|
| `domain` to any `craft-*`, `tokio`, `sqlx`, `axum`, `reqwest`, `ratatui`, `crossterm` | Domain purity (AGENTS 4.1) |
| `protocol` to any `craft-*` | Standalone wire contract; no leaking internals |
| `application` to `storage`, `server`, `runtime`, `provider`, `execution`, `tools`, `protocol` | Application defines ports; mapping to protocol belongs to `server` |
| `runtime` to `server`, `client`, `tui`, `cli`, `storage`, `protocol`, `config` | Runtime must not depend on the client that controls it (CLAUDE 6) |
| `storage` to `runtime`, `server`, `provider`, `execution`, `tools`, `protocol` | Infrastructure adapters implement ports only |
| `provider`, `execution`, `git`, `permissions`, `tools`, `skills`, `workflows`, `mcp` to `application`, `runtime`, `server`, `storage`, `client`, `tui`, `cli` | Leaf adapters stay leaf |
| `client` to anything except `protocol` | The SDK is what external users will also use |
| `tui` to anything except `client`, `protocol` | TUI has no privileged access (AGENTS 2.4) |
| `cli` to `domain`, `application`, `runtime`, `storage`, `server`, `execution`, `provider` | CLI is a protocol client; it may launch `craft-server` as a child process but never link it |
| `worker` to `storage`, `server`, `tui`, `cli`, `application` repository ports | Execution plane does not own durable state |
| Any crate to `craft-cli`, `craft-worker`, or (outside tests) `craft-server` | Binaries/composition roots are not libraries |
| Cycles of any kind | Graph must be a DAG |

Dev-dependencies for tests may add `craft-server` to client or e2e test crates (embedding the
daemon in-process) because it creates no cycle; they must not be used to bypass the table in
normal builds.

### 7.4 Enforcement

- `scripts/check-crate-deps.sh` (to be added by the build-infrastructure workstream) parses
  `cargo metadata` and fails if any workspace edge is outside the 7.2 allowlist, or if a cycle
  exists. It runs in `make check` and CI.
- A second check greps `craft-runtime/src/worker/**` for imports of repository port modules.
- `cargo-deny` (`bans` with `wrappers`) is an optional second line of defence for third-party
  crates (for example forbidding `sqlx` outside `craft-storage`).
- Adding a crate or an edge requires updating this ADR and `component-boundaries.md`.

## Consequences

- Positive: the TUI/CLI cannot accidentally reach internals; runtime cannot import server code;
  the wire contract can be reused by SDKs and generated clients.
- Positive: leaf adapters (`provider`, `execution`) can be developed and tested in parallel
  by independent workstreams.
- Negative: a mapping layer (domain to protocol DTO) must be written and kept in sync; tests
  must assert round-trips and fixture compatibility.
- Negative: `craft-runtime` hosts both control-plane (supervisor, scheduler, orchestrator) and
  execution-plane (agent loop, worker host) code. They are separated by module, not by crate.
  If `craft-worker` must stay slim or the separation erodes, split `craft-runtime` into
  control and worker crates (risk R6).
- Negative: the allowlist is strict and will cause friction when features cross layers; each
  exception must be argued in an ADR amendment.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| Create all 25 crates from AGENTS 4 now | Empty crates add noise (AGENTS 4); boundaries unproven |
| Single `craft-core` crate with modules | Boundaries not compiler-enforced; recreates god-crate risk |
| `craft-protocol` re-exporting domain types | Leaks internals into public contract (CLAUDE 10) |
| Let `craft-client` depend on `craft-domain` for shared types | Couples SDK consumers to domain churn; duplicate DTOs are cheaper than coupling |
| Merge `craft-permissions` into `craft-application` | Permission engine must be usable by workers without control-plane ports |

## Amendment (2026-12-01): `craft-daemon` is the composition root

Section 7.2 allowed `craft-server` to name concrete adapters "in its `daemon` composition module
only" and foresaw extracting `craft-daemon` "if this grows unwieldy". The extraction happened
with the integration wave, before any composition code was written in `craft-server`:

| Crate | May depend on (craft-*) |
|---|---|
| `craft-server` | application, protocol, domain, config, observability (**no** storage, runtime, provider, execution, git, permissions, tools) |
| `craft-daemon` | every crate except the clients: domain, protocol, application, storage, config, observability, provider, execution, git, permissions, artifacts, tools, runtime, server. `craft-client` and `craft-provider-testing` only as dev-dependencies (end-to-end tests) |

Rules:

- Nothing depends on `craft-daemon`.
- `craft-daemon` holds no session logic: it builds, wires and owns the process lifecycle
  (`docs/architecture/daemon.md`). Adapters that join two crates which must not depend on each
  other (for example the broker's `ApprovalSink` over the application repositories, ADR 0014)
  live in `craft_daemon::adapters`.
- The dependency table of every other crate is unchanged. `craft-server` loses the "composition
  only" edges drawn in `component-boundaries.md`; they now start at `craft-daemon`.
- `craft-config` stays a leaf. The names of the permission categories accepted by
  `[[permissions.rules]]` are therefore duplicated there as strings; a test in `craft-daemon`
  keeps them equal to the domain's `PermissionCategory`.

## Amendment (2026-12-01): `craft-worker`, a second composition root (ADR 0018)

| Crate | May depend on (craft-*) |
|---|---|
| `craft-worker` | `craft-daemon` (its shared composition: `compose::stack`, `worker_process`). Clients and test helpers only as dev-dependencies |

The rule "nothing depends on `craft-daemon`" becomes "no **library** depends on
`craft-daemon`": `craft-worker` is an executable at the top of the graph that shares the
daemon's composition code instead of duplicating it. Nothing depends on `craft-worker`. The
graph stays acyclic and no client depends on a runtime crate.
