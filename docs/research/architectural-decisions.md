# Architectural decisions: index, roadmap and risk register

Research snapshot: 2026-12-01. All decisions are **Proposed** until reviewed by the project
owner (PRD 28 Phase 0 exit criterion "implementation roadmap approved"). Inputs:
`codex-architecture.md`, `opencode-architecture.md`, `architectural-comparison.md`.

## 1. Decision index

| ADR | Decision (one line) | Main drivers | Research basis |
|---|---|---|---|
| [0001](../adr/0001-headless-first-architecture.md) | Headless daemon first; modular monolith; control plane vs execution plane; every client uses the public protocol | PRD 1.2, 3.1, 34.1; AGENTS 2.2, 2.4 | Codex app-server (Verified); OpenCode server (Verified) |
| [0002](../adr/0002-durable-session-model.md) | Session, Runtime, Attachment are separate lifecycles; leases with fencing tokens; approvals are rows; tool executions are persisted state machines | PRD 3.2, 6.6, 7.4, 16.7 | OpenCode in-memory pending permissions (Verified); Codex approval replay for managed checkpoints (Verified) |
| [0003](../adr/0003-event-delivery.md) | Per-session gapless event log is authoritative; at-least-once delivery; subscribe-then-read-then-merge handoff; defined cursor errors; delta coalescing | PRD 8, 34.3 | OpenCode V1 bus and V2 volatile stream plus durable log (Verified) |
| [0004](../adr/0004-execution-supervision.md) | Supervisor, scheduler, workers, executors; lease and heartbeat; recovery table per failure class; bounded shutdown | PRD 7, 15; AGENTS 10 | Codex exec-server (Verified); OpenCode process-daemon owner model (Verified) |
| [0005](../adr/0005-client-server-protocol.md) | Strict JSON-RPC 2.0 over WS/Unix socket, plus HTTP and SSE mapping; `system.initialize` negotiation; durable approvals; idempotency keys; versioning | PRD 9, 10 | Codex JSON-RPC lite and capabilities (Verified); OpenCode REST/OpenAPI (Verified) |
| [0006](../adr/0006-persistence-sqlite-sqlx.md) | SQLite via SQLx behind ports; one transactional store; forward-only migrations; Postgres as a second adapter later | PRD 20; AGENTS 3.3 | Codex JSONL + SQLite dual store (Verified); OpenCode JSON then SQLite (Verified/Inferred) |
| [0007](../adr/0007-crate-boundaries-and-dependency-direction.md) | Planned crate set, allowlist of edges, forbidden edges, standalone `craft-protocol`, `craft-server` as sole composition root | AGENTS 4; PRD 4.3 | Codex public protocol crate depends on internals (Verified) |
| [0008](../adr/0008-technology-choices.md) | Tokio, Axum, SQLx, Ratatui, hand-rolled JSON-RPC envelope, UUID v7, no broker | PRD 4.2 | Codex workspace uses tokio, axum, sqlx, ratatui, tokio-tungstenite, uuid (Verified) |
| [0009](../adr/0009-nox-vs-cargo-automation.md) | Makefile plus scripts is canonical; Nox optional wrapper | PRD 31.1 | n/a |

### 1.1 Decisions made inside documents (not separate ADRs)

| Topic | Decision | Document |
|---|---|---|
| Approval delivery | Event plus client mutation; optional `permission.prompt` convenience | `protocol-architecture.md` section 7, `runtime-lifecycle.md` section 4 |
| Heartbeats not appended per beat | Runtime row updated; events on threshold trips | `runtime-lifecycle.md` section 2 |
| Delegation limits; a child inherits unset settings and is never clamped to its parent | Depth 2, fan-out 8, descendants 16 (tentative) | `orchestration.md` sections 4 and 5 |
| Presence is ephemeral | Never replayable, never controls execution | `multi-client-architecture.md` section 5 |
| Mapper lives in `craft-server` | Domain and protocol types are separate | ADR 0007 |

### 1.2 Open decisions (need an owner and, where noted, an ADR)

| Topic | Question | Needed by |
|---|---|---|
| Worker channel | Dedicated `worker.*` namespace on a separate listener (proposed) vs internal-only IPC | Wave 3 design |
| Permission DSL | Exact rule syntax and precedence (adopt last-match-wins with deny-wins for multi-resource ops, per OpenCode V2, Verified) vs craft-specific | Wave 2 (`craft-permissions`) |
| Event payload compaction | Exact retention floor and snapshot cadence | Wave 3 (benchmark first) |
| Windows | Named pipe server and job-object process control timeline | Wave 5 |
| Secrets storage | OS keyring vs encrypted file for provider credentials | Wave 2 |
| Postgres | When to start the second storage adapter | After wave 4 |
| `craft-runtime` split | Whether to split control and worker crates | Review at end of wave 4 |
| Skills/workflows model | Definition formats | Wave 6 |

## 2. Implementation roadmap

Waves align with `docs/roadmap.md` and PRD 28. Each wave ends in a merged, tested, documented
state. Gates mirror AGENTS 19 and CLAUDE 13. AC numbers refer to PRD 29.

### 2.1 Waves

| Wave | Crates and work | PRD phases | Exit criteria | Acceptance criteria advanced |
|---|---|---|---|---|
| 1. Contracts | `craft-domain`, `craft-protocol`, `craft-config`, `craft-observability`; research, ADRs, architecture docs; `Makefile`, `scripts/check-crate-deps.sh`; CI skeleton | 0, 1 (domain) | Crates compile with unit tests; state-transition tables tested; protocol JSON round-trip and golden fixtures; dependency check passes; docs reconciled with code | AC-013, AC-023 (groundwork) |
| 2. Ports and leaf infrastructure | `craft-application` (ports, core services skeleton), `craft-storage` (SQLite, migrations, contract tests), `craft-provider` (trait, mock, OpenAI-compatible, Anthropic), `craft-execution` (local executor, process manager), `craft-git`, `craft-permissions` (policy engine, broker) | 1, 3 (provider), 5, 7 | Session lifecycle works **without an LLM** against SQLite; migration tests on fresh and N-1 databases; shared adapter contract suites pass for in-memory and SQLite stores; mock provider scripts a turn; local executor tests incl. cancellation and tree kill | AC-015, AC-016, AC-018, AC-022 |
| 3. Services and server | Session, turn, event, approval, client services; `craft-server` (HTTP, WS, JSON-RPC, SSE, Unix socket, auth, daemon lock); `craft-client` | 2 | A standalone program creates and inspects sessions; multiple clients subscribe; replay after reconnect; no TUI dependency; replay-to-live property tests pass | AC-001, AC-003, AC-004, AC-005, AC-011, AC-014, AC-019, AC-023 |
| 4. Runtime | `craft-tools`, `craft-runtime` (agent loop, context engine, supervisor, scheduler, worker host, recovery, orchestrator), `craft-worker` | 3, 4, 5, 6 | PRD Phase 4 scenario passes with the real client process killed; approval persisted and resolved by a second client; crash and restart recovery table covered by fault injection; child sessions with limits | AC-002, AC-006, AC-007, AC-008, AC-009, AC-010, AC-012 |
| 5. Clients | `craft-cli` (`craft`), `craft-tui`, daemon management commands, diagnostics | 8, 18 | TUI fully usable through `craft-client` only; dependency check proves no privileged access; TUI reconnect recovers state | AC-017, AC-021 |
| 6. Extensibility and hardening | `craft-mcp`, `craft-skills`, `craft-workflows`, container and SSH/worker-proxy executors, security review, benchmarks, packaging, CI, final PRD 36 scenario in integration tests | 9, 10 | All AC pass; release builds reproducible; installation verified; recovery and migration tests in CI | All |

### 2.2 Recommended sequencing refinements

1. **Walking skeleton early.** By the end of wave 3, run one end-to-end path with a mock
   provider and an echo tool: daemon, CLI, create session, run a turn, kill the client, replay.
   This validates ADR 0003 and 0005 before the heavy runtime work.
2. **Split wave 4** into 4a (agent loop, tools, embedded worker, background execution), 4b
   (supervisor, leases, recovery, `craft-worker`), 4c (approvals end-to-end, orchestration). The
   boundary between control plane and worker host should be exercised in 4a even though the
   worker is embedded, so 4b is not a rewrite.
3. **Contract tests first.** Write the storage, executor, provider and gateway contract suites
   before the second implementation of each trait.
4. **Benchmark the event writer in wave 2** (group commit, delta coalescing, replay paging)
   so risk R2 is retired early.
5. **Dependency script in wave 1** so boundaries are enforced from the first crate.

### 2.3 Critical path

`craft-domain` -> `craft-application` ports -> `craft-storage` -> services -> `craft-server`
-> walking skeleton -> `craft-runtime` agent loop -> leases and recovery -> approvals ->
orchestration -> TUI. `craft-provider`, `craft-execution`, `craft-git` and `craft-permissions`
are parallelisable leaf work from wave 2.

## 3. Risk register

Likelihood (L) and impact (I): H high, M medium, L low.

| ID | Risk | L | I | Mitigation | Early signal | Wave |
|---|---|---|---|---|---|---|
| R1 | Replay-to-live handoff drops or duplicates events under concurrency | M | H | Subscribe-then-read-then-merge, gapless per-session sequence, dedupe by sequence, property and stress tests, fault injection on commit/publish | Gap detected in tests; flaky replay tests | 3 |
| R2 | SQLite single writer cannot sustain token-delta write rates across many sessions | M | H | Group commit, delta coalescing, process output outside event table, compaction, early benchmark; Postgres adapter as pressure valve | Writer queue latency; busy timeouts | 2 |
| R3 | Lease or fencing bugs let a stale worker mutate state | M | H | Fencing token on every gateway write, DB-clock leases, self-fencing worker, chaos tests that pause workers | Duplicate tool execution in fault tests | 4 |
| R4 | Non-idempotent tool re-executed after crash | M | H | Persist `running` before effect, `needs_intervention` default, per-tool idempotency declaration, recovery table tests | Recovery tests with side-effect probes | 4 |
| R5 | Domain/protocol drift or internal types leaking into the public contract | M | M | Separate crates, mapper tests, golden fixtures, schema export in CI, dependency check | Fixture diffs in PRs | 1-3 |
| R6 | `craft-server` or `craft-runtime` becomes a god crate; control/worker code entangled | M | M | Module rules, boundary script, review at end of wave 4, ADR 0007 split option (`craft-daemon`, split runtime) | Growing cross-module imports | 3-4 |
| R7 | Hand-rolled JSON-RPC has spec or interop bugs | L | M | Implement full 2.0 spec, conformance tests with spec examples, fuzz envelope parser, isolate module for replacement | Interop failures with third-party clients | 3 |
| R8 | Security: approval bypass, workspace escape, hostile repository execution, token leakage | M | H | Central broker only path, canonicalisation and symlink checks, git hardening flags, env allowlist, redaction, auth before initialize, Origin checks, security review in waves 2, 4, 6 | Failing negative tests; secrets in logs | 2-6 |
| R9 | Local executor mistaken for a sandbox by users | M | M | Plain documentation and UI wording; container executor; default ask policies | Support questions | 2, 6 |
| R10 | Unbounded delegation cost or recursion | M | M | Depth, fan-out and concurrency limits, per-session budgets, cascade cancel | Budget overruns in tests | 4 |
| R11 | Task and shutdown lifecycle leaks (detached tasks, hangs on shutdown) | M | M | Task registry with cancellation tokens, bounded channels, shutdown deadline, tests per component | Hanging tests; orphan tasks | 3-4 |
| R12 | Upstream references change (Codex and OpenCode move quickly; OpenCode V2 durable log is experimental) | H | L | Research dated and tagged; re-verify before copying wire details; do not depend on upstream compatibility | Divergence found during later reading | all |
| R13 | Postgres adapter diverges from SQLite semantics (sequence allocation, locking) | M | M | Contract test suite, port design driven by operations not tables, defer until wave 4 complete | Contract failures on second adapter | post-4 |
| R14 | Windows support gaps (named pipes, process trees) delay releases | M | M | Capability flags, CI cross-compile early, scoped Windows milestone, honest docs | Compile-only coverage | 5-6 |
| R15 | Scope: too many components at once; parallel agents produce inconsistent interfaces | H | M | Waves, walking skeleton, integration discipline (CLAUDE 5.4), dependency script, ADR amendments for deviations | Interface mismatches at merge | all |
| R16 | Event volume and retention complexity (compaction markers) surprise clients | M | M | Specify markers and cursor errors early, test with recorded fixtures, client SDK handles them | Client bugs on replay | 3 |

## 4. Research limits and freshness

- Codex: documentation and READMEs were read; internal state-machine source was not.
  Unverified items are listed in `codex-architecture.md` section 5.
- OpenCode: V2 documentation and V1 source were read; V2 source behaviour was largely
  not read. The `v1` documentation URL redirected to the V2 reference, so V1 documented
  behaviour (including auth) was not directly confirmed. See `opencode-architecture.md`
  section 12.
- Neither project's SDK was exercised. No performance data from either project was collected.
- Third-party crate claims in ADR 0008 beyond what Codex's manifest shows reflect general
  knowledge and must be re-verified at adoption time.
- Today's date for this snapshot is 2026-12-01; model names and version numbers that appear in
  upstream documentation are irrelevant to `craft`'s design and are not reproduced.
