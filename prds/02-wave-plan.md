# Wave Plan — Implementing `prds/01-initial-full-prd.md`

Status: living document. Updated at the end of every wave.
Owner: main agent (integration, architecture, final verification).

## 0. Working method

- **Waves** group work that can proceed in parallel once its shared interfaces exist. A wave ends only when every branch is reviewed, merged into `master`, and the workspace passes the quality gates.
- **Subagents** each get one workstream with explicit file ownership, deliverables, acceptance criteria and required tests (CLAUDE.md §5.3). They report: inspected / changed / decisions / tests / limitations / remaining.
- **Git worktrees**: each subagent works in its own worktree and branch (`feat/<area>`, `docs/<area>`, ...). The main agent reviews the diff, merges into `master` (no force-push, no branch/worktree deletion without authorization), and resolves conflicts centrally.
- **Commits**: conventional commits, focused, committed regularly on every branch and on `master` after each merge.
- **Shared contracts first**: domain types, wire protocol and ports are defined before dependants start. No two agents define the same type.
- **Quality gates after each merge**:
  `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets --all-features -- -D warnings`, `cargo test --workspace --all-features`, `cargo check --workspace --all-targets --all-features`.
- **Honesty rule**: a PRD item is marked done only when implemented *and* verified by a test or a demonstrated run. Gaps are listed in the wave report and in `docs/roadmap.md`, not hidden.

## 1. Crate map (target)

| Layer | Crate | Notes |
|---|---|---|
| Domain | `craft-domain` | Pure: ids, entities, state machines, event model, authz matrix |
| Wire | `craft-protocol` | Standalone (no `craft-*` deps): JSON-RPC, DTOs, methods, events, errors, versioning |
| Application | `craft-application` | Ports (repository/event-store/executor-facing traits) + services (session, turn, event, approval, attachment, orchestration) |
| Infra | `craft-storage` | SQLx SQLite (Postgres-ready schema), migrations, event store, outbox |
| Infra | `craft-config`, `craft-observability` | Layered config + validation; tracing, redaction, metrics, retry/circuit breaker |
| Infra | `craft-provider` | `Provider` trait, OpenAI-compatible, Anthropic, mock, router |
| Infra | `craft-execution` | `Executor` trait; local, container (Docker CLI), SSH adapter; process manager |
| Infra | `craft-git` | Git CLI wrapper, worktrees, workspace manager |
| App-level | `craft-permissions` | Policy engine + permission broker |
| App-level | `craft-tools` | Tool registry + built-in tools |
| Runtime | `craft-runtime` | Agent loop, context engine, supervisor, worker host, scheduler, orchestrator |
| Transport | `craft-server` | Axum HTTP/WS/JSON-RPC/unix socket, auth, daemon lifecycle |
| Clients | `craft-client` | Rust SDK on `craft-protocol` only |
| Clients | `craft-tui`, `craft-cli` (bin `craft`), `craft-worker` (bin) | Clients depend on `craft-client` + `craft-protocol` only |
| Extensions | `craft-mcp`, `craft-skills`, `craft-workflows` | Phase 9 |

Forbidden edges: domain → anything infra; runtime → tui/server; tui/cli → runtime/storage/domain; protocol → any `craft-*`.

## 2. Waves

### Wave 0 — Scaffolding (DONE)
Workspace root, lints, toolchain, rustfmt/clippy config, CHANGELOG, roadmap, initial commit. Repo-local git identity set.

### Wave 1 — Contracts (DONE — merged; fmt/clippy/test green)
Parallel worktrees:
| Workstream | Output | PRD |
|---|---|---|
| Domain engineer | `craft-domain` + domain-model / session-lifecycle / event-model docs | §5, §6, §7.2–7.6, §8, §14, §16, §27.2 |
| Protocol engineer | `craft-protocol` + `docs/api/*` | §8.2–8.6, §9, §10, §19.3, §24.1 |
| Foundations engineer | `craft-config`, `craft-observability`, config/monitoring/security(secrets) docs | §12.5, §21.4, §22, §23, §24.2–24.3 |
| Architecture researcher | `docs/research/*`, `docs/adr/*`, architecture docs (verified vs unverified claims) | §2, §28 Phase 0, §32.3 |

Exit: all four merged; workspace builds; domain/protocol/config/observability tests pass; ADRs + diagrams present.
Then (main agent, small): `craft-application` **ports** (traits only) once the domain API is merged — this unblocks Wave 2.

### Wave 1b — PRD 04 contract addendum (domain, protocol, ports)
The Wave 1 domain/protocol agents were briefed before PRD 04 existed. After they merge, one follow-up pass (domain engineer + protocol engineer, sequential on the merged code) reconciles the contracts with `prds/04-telemetry-and-transcript-management.md`:
- **Domain**: add the `Execution` entity (logical attempt: initial / continuation / retry / replay / branch; `parent_execution_id`; distinct from Runtime and Turn), `TraceId`/`SpanId`/`ProviderInvocationId`/`ToolInvocationId`/`ReplayId`, `ProviderInvocation` (attempts as separate records, reported vs estimated usage), `ToolInvocation` (+ `ReplayPolicy`: ReplayRecordedResult / ReexecuteReadOnly / ReexecuteWithApproval / NeverReexecute / Custom; side-effect class), transcript `Message` lifecycle (Created/Streaming/Finalized/Interrupted/Failed/Redacted) mapped onto Items, `occurred_at` vs `recorded_at` on events, `trace_id` on events, `ReplayManifest` + `ReplayMode`, `CapturePolicy` (Minimal/Standard/Diagnostic), retention policy types, versioned `CheckpointPayload` + incomplete-operation classification (SafelyRetryable / Reconstructable / RequiresIntervention / CannotResume).
- **Event taxonomy**: PRD 04 §4.1 names (e.g. `ProviderInvocationStarted`) map to dotted wire names (`provider.invocation.started`) in the existing catalog; extend the catalog rather than creating a second event system. Record the mapping in `docs/architecture/event-model.md`.
- **Protocol**: transcript, event-range, execution timeline, provider/tool invocation inspection, trace/span, checkpoint, replay (create/get/timeline/start/cancel) and diagnostic-export methods + DTOs, using the existing JSON-RPC conventions (REST-style routes in PRD 04 §13 are mapped to `transcript.*`, `execution.*`, `trace.*`, `checkpoint.*`, `replay.*`, `diagnostics.*` methods plus read-only HTTP mirrors).

### Wave 1c — Ports
`craft-application` ports (traits only): repositories, `EventStore` (append with atomic sequence allocation + outbox, range/type/turn queries), `TranscriptStore`, `ArtifactStore`, `CheckpointStore`, `ReplayStore`, `TelemetrySink`, plus retention/redaction hooks.

### Wave 2 — Ports, persistence, leaf infrastructure
Parallel (disjoint crates):
| Workstream | Crate | Key deliverables | PRD |
|---|---|---|---|
| Persistence | `craft-storage` | Migrations (all §20.2 tables), SQLite repos, transactional event append + per-session sequence allocation (`occurred_at`/`recorded_at`, schema-version upcasting, unknown-type preservation), turn lease acquisition, optimistic concurrency, idempotency keys, outbox, snapshots, checkpoints, transcript store (stable message ids, partial-stream persistence policy, cursor/range/around-message pagination), provider/tool invocation + replay-manifest tables with debugging indexes, retention + explicit redaction/deletion workflow; migration tests from earlier schema versions; crash/rollback tests (AC-022) | §8.1, §20, §6.6 |
| Providers (core) | `craft-provider` | `Provider` trait + capabilities + production streaming event types, `HttpTransport` abstraction (production impl on reqwest, cancellation/timeouts), OpenAI-compatible (also local endpoints) and Anthropic adapters, router with fallback, retry + circuit breaker use, usage tracking, credential resolution (env/file refs). Must expose transport + provider seams so test doubles can reuse the production abstractions (PRD 03 §2.2). No test-only code in production paths. | §12, PRD 03 |
| Execution | `craft-execution` | `Executor` trait (capability-based), local executor (cwd, env filtering, timeouts, output limits, cancellation, process-tree kill), process manager (start/stop/restart/signal/logs), container executor (Docker CLI), SSH adapter (honestly scoped) | §7.6, §15 |
| Git/workspace | `craft-git` | Repo detection, status/diff, branch, worktree create/remove, commit inspect/create, workspace manager, snapshot/restore; isolation tests (AC-020) | §15.3–15.4 |
| Artifacts | `craft-artifacts` | Content-addressed local-FS artifact store (hash, content type, size, ownership, retention metadata, optional compression, orphan cleanup), trait ready for remote object storage; no dedup/compression complexity beyond what a benchmark justifies | PRD 04 §9.3–9.4 |
| Permissions | `craft-permissions` | Policy engine (scopes, time-limited, command match), broker, approval lifecycle rules (multi-approver, expiry never → approved), audit records | §16 |

Exit: each crate tested in isolation; storage integration tests pass on file and in-memory SQLite; no cross-crate cycles.

### Wave 2b — Provider testing foundation (PRD 03)
Starts once `craft-provider` is merged. Crate: `craft-provider-testing` (axum + reqwest only here; production crates never depend on it, except as dev-dependency from integration tests in `craft-provider/tests/` or `craft-provider-testing/tests/`, which avoids duplicate-type problems). I create the crate skeleton and public module layout first (`transport/`, `provider/`, `server/`, `fixtures/`, `diagnostics/`), then three agents work in parallel worktrees with module-level ownership:
| Workstream | Module | PRD 03 |
|---|---|---|
| MockedTransport | `transport/`: request capture, composable matchers, JSON/raw/text/empty/delayed/error/timeout/streaming responses, ordered sequences with documented concurrent selection, strict/permissive modes, assertions, secret redaction | §4, §8.1 |
| MockedProvider | `provider/`: implements production `Provider`; text/tool-call/multi-tool/structured/finish/usage; scenarios (exhaustion, fallback, concurrency); streaming incl. partial tool-call args, delays, mid-stream errors, cancellation; structured errors distinguishing provider/transport/runtime; invocation recording | §5, §8.2 |
| MockedProviderServer | `server/`: ephemeral loopback port, base URL, route matching, sequences, delays, SSE streaming without buffering, request recording + `wait_for_request`, assertions, graceful shutdown with documented Drop behavior, OpenAI + Anthropic wire emulation | §6, §8.3 |
Then sequentially: **compatibility agent** (fixtures per provider, MockedTransport + MockedProviderServer integration tests for every adapter, §7 matrix, timeout/cancellation tests) and **docs/review agent** (`docs/development/provider-testing.md`, compiling examples, ergonomics + concurrency review).
Exit: PRD 03 §14.1–14.4 and §14.6 checked; §14.5 (runtime coverage) and §8.5/8.6 (agent-runtime + end-to-end) are completed in Waves 3–4 once the runtime and server exist, using `MockedProvider` / `MockedProviderServer`.

### Wave 3 — Application services and server (Phase 2)
| Workstream | Deliverables |
|---|---|
| Application services | Session/turn/attachment/approval/event services over ports; domain↔DTO mapping; authz enforcement on every operation; idempotent commands; fork/clone/archive semantics; session tree queries |
| Server | `craft-server`: Axum HTTP + WebSocket + JSON-RPC, Unix socket, API-token + local-owner auth, client registry/presence, event subscription (replay → high-watermark → live, ack, gap detection), cancellation, version negotiation |
| Client SDK | `craft-client`: connection, auth, typed requests/events, auto-reconnect, replay, cancel |
| Transcript/debug APIs | Transcript, event-range, execution timeline, provider/tool inspection, checkpoint, trace and diagnostic-export endpoints with pagination, authz (artifact/raw-payload access is a separate permission from session access), capture-policy enforcement, sanitized export |
| QA | Independent protocol integration tests (not the TUI): multi-client, reconnect, duplicate commands, out-of-order acks, replay after gap (AC-003/004/005/019/023) |

Exit (PRD Phase 2): a standalone program can create/inspect sessions, subscribe, replay after reconnection; no TUI dependency.

### Wave 4 — Agent runtime, supervision, orchestration (Phases 3, 4, 6, 5-integration)
| Workstream | Deliverables |
|---|---|
| Agent loop | Loop, context engine (token counting, truncation, compaction preserving durable history), streaming events, cancellation, usage/budgets |
| Tools | Registry + lifecycle (validate → permission → record → execute → persist → publish); fs, shell, git, search, http built-ins; all via executor + broker (§34.5, §34.7) |
| Supervisor/worker | Worker registration, heartbeats, execution leases + fencing generations, scheduler, runtime recovery rules (never re-run side-effecting commands), checkpoints at §7.5 boundaries, graceful shutdown with deadline; `craft-worker` binary |
| Orchestration | Agent registry, child sessions, delegation, budgets, depth limits, result aggregation, child event subscription |
| Telemetry | Trace/span propagation across tasks, children and worker handoffs; instrumentation of scheduler, supervisor, agent loop, provider router/adapters, tools, permissions, event/transcript stores (central macros, no ad hoc metrics); OpenTelemetry-compatible optional exporter (feature-gated, works without a collector), sampling policies, bounded queues with drop counters (never for durable events), local trace store |
| Checkpoint/recovery | Versioned checkpoints with content hash + exact event sequence, policies (per turn / every N events / before risky op / before shutdown / explicit), recovery from checkpoint + subsequent events, incomplete-operation classification |
| Replay (`craft-replay`) | Manifest, inspection replay, deterministic simulation from recorded provider responses/tool outputs (no network/credentials; scripted via `MockedProvider`), replay branching, provider re-execution, tool replay policies + side-effect protection, structural divergence detection and comparison |
| Fault injection | Worker crash, lease expiry, daemon restart with pending approval, duplicate tool execution prevention (AC-007/008/009/010/012/013) |

Exit (PRD Phases 3, 4, 5, 6): scripted-provider end-to-end turn; approval pause/resume from a second client; parent spawns children; daemon restart recovery test.

### Wave 5 — Clients (Phases 8, §18)
| Workstream | Deliverables |
|---|---|
| CLI | `craft` commands per §18 (daemon start/stop/restart/status/logs/install/uninstall, project/workspace/session/agent/process/permission/provider/model/config/doctor/diagnostics/init), all over the public protocol |
| TUI | Ratatui dashboard, session view with streaming, approvals, child-session tree, process/diff/runtime views, multiline input, slash commands, terminal-safe init/restore, reconnect |
| Debugging clients | CLI: `session inspect/transcript/events`, `execution inspect/trace`, `replay create/inspect/compare`, `diagnostics export`; TUI: timeline, provider/tool inspector, trace view, replay timeline — all via the public protocol |
| Daemon mgmt | PID/lock files, stale detection, socket ownership validation, foreground/background modes |

Exit: real client **process** killed and reattached in an integration test (Phase 4 exit criterion, AC-017); TUI has no runtime dependency.

### Wave 6 — Extensibility and hardening (Phases 9, 10)
| Workstream | Deliverables |
|---|---|
| Extensions | `craft-mcp` (client, same permission lifecycle), `craft-skills` (deterministic loading), custom tool registration, failure isolation. (`craft-workflows` moved to Wave 7 — PRD 05 supersedes the one-line workflow item of PRD 01 §13.5.) |
| Hardening | PRD 04 crash-boundary tests (§16.6), storage/transcript/replay benchmarks (§16.7), privacy/redaction + retention tests, historical-event fixture compatibility tests, Security review (§12 of CLAUDE.md checklist), proptest suites, Criterion benchmarks (§25.7), fault-injection suite (§25.5), migration tests, diagnostics (AC-021/024) |
| Release | CI workflow, `Makefile`/scripts (Nox decision per ADR 0009), packaging, installation docs, full docs set (§32), Mermaid diagrams reconciled with implementation, CHANGELOG |
| Final acceptance | Automated "session that survives everything" scenario (§36) in integration tests |

Exit: AC-001…AC-024 each mapped to a passing test (matrix kept in `docs/development/acceptance-matrix.md`).

### Wave 7 — Durable workflow engine (PRD 05)
Starts after the integration wave (needs a working daemon: storage + services + server + runtime supervisor + agent loop). Rule: **a workflow owns orchestration, not execution** — phases run through the existing `TurnRunner`/supervisor path, permissions through `craft-permissions`, ownership through the existing lease/fencing, history through the existing event store/checkpoints/replay. No second agent runtime, no second permission system, no workflow-specific branches in session/turn services.
| Step | Scope | PRD 05 |
|---|---|---|
| 7.0 Investigation + contracts (main agent + one investigator) | Map reusable abstractions and gaps; ADR `workflow-engine`; decide definition format (TOML/JSON via serde — YAML only if justified), how a phase turn is requested from the runtime (phase instructions and agent role passed through `TurnAssignment`/agent profile), how run ownership maps onto session leases | §26 Phase 0, §3, §22 |
| 7.1 Contracts (single agent, sequential) | Domain: `WorkflowId/RunId/PhaseId/PhaseAttemptId/FrameId/InvocationId`, definition/version/fingerprint, run + status machine, phase attempt, failure kinds, return packet, workflow checkpoint payload; events `workflow.*`/`workflow.phase.*`/`workflow.checkpoint.*` added to BOTH domain and protocol catalogs (catalog-identity test stays green); protocol methods `workflow.list/get/versions`, `workflow_run.start/get/list/phases/attempts/timeline/checkpoints/children/pause/resume/cancel/retry/skip/input/approval` + DTOs + capabilities; ports `WorkflowRunRepo`, `PhaseAttemptRepo`, `WorkflowCheckpointStore`, `WorkflowDefinitionStore` (+ memory impl + contract suite) | §4, §6, §20, §26 Phase 1 |
| 7.2 Parallel (worktrees, module ownership in `craft-workflows`) | (a) definition model + validation + static graph analysis + registry (sources, provenance, lazy descriptors, precedence); (b) phase lifecycle + generic declarative runner + retry/progress-aware policies + error finalizer; (c) storage: SQLite tables/migration `0002` + port impls; (d) policy resolver (capability intersection, approval/input gates, headless policy) | §7–§11, §21, §26 Phases 2–4 |
| 7.3 Parallel | (a) recovery coordinator + run ownership via leases + definition compatibility; (b) workflow stack, nested invocation, return packets, budgets inheritance, depth/cycle limits; (c) custom runner trait + factory + context codecs, validated with `goal_flow` | §12, §14, §17, §26 Phases 5–7 |
| 7.4 Parallel | (a) agent-facing tools (`list_workflows`, `get_workflow`, `workflow_status`, `enter_workflow`) registered through `craft-tools`, safe-boundary invocation, invocation policy; (b) workflow timeline + replay integration (inspection, deterministic simulation via `MockedProvider`, branch, comparison, diagnostic export); (c) server handlers + SDK + CLI (`craft workflow ...`) + TUI views | §13, §15, §20, §26 Phases 8, 9, 11 |
| 7.5 Built-ins | `code_plan` (declarative), `parallel_code_plan` (uses worktrees + supervisor, no private worker lifecycle), `goal_flow` (custom), `create_workflow` (staged publication + sandboxed validation). `create_skill` and the §18.6 list are out of scope for this milestone | §18, §26 Phase 10 |
| 7.6 Verification | PRD 05 §23.10 scenarios A–F as integration tests against the real daemon wiring, crash/recovery + duplicate-resume tests, security tests (no privilege escalation), benchmarks with measured baselines only, docs (authoring, invocation, recovery, replay) | §23, §24, §28–§30 |
Scheduling (§19) stays a separate subsystem: the workflow engine only exposes programmatic invocation with an occurrence idempotency key; cron/recurrence is not implemented in this wave.

## 3. Integration protocol per wave

1. Launch agents with disjoint crate ownership and a written delegation contract.
2. On completion: inspect diff, check public API against the contract, check dependency direction (`cargo metadata`), run gates in the agent worktree.
3. Merge into `master` one branch at a time; resolve `Cargo.toml` / `Cargo.lock` conflicts centrally; rerun workspace gates after each merge.
4. Fix integration mismatches (naming, error types, duplicated abstractions) before the next wave starts.
5. Update this file, `docs/roadmap.md` and `CHANGELOG.md`; commit.

## 4. Additional PRDs

- `prds/03-provider-testing-strategy.md` — full PRD now present. Implemented in Wave 2b (testing crate + provider compatibility) with runtime/e2e coverage (§8.5, §8.6, §14.5) finishing in Waves 3–4. Its acceptance checklist (§14) is tracked in `docs/development/acceptance-matrix.md` alongside AC-001…AC-024.
- `prds/04-telemetry-and-transcript-management.md` — added during Wave 1. Impacts every wave (see Wave 1b, the Wave 2 `craft-artifacts` and storage rows, and the Wave 3–6 additions). New crate: `craft-artifacts`, `craft-replay`. Its acceptance checklist (§20) is tracked in `docs/development/acceptance-matrix.md`. Key reconciliation decisions to record as ADRs: Execution vs Runtime vs Turn; PascalCase PRD event names vs dotted wire names; Item vs Message; durable events vs ephemeral stream deltas vs best-effort telemetry.
- `prds/05-workflows.md` — added after the pause checkpoint. Implemented as Wave 7 (`craft-workflows`), after the integration wave. Acceptance checklist (§28) and scenarios A–F (§23.10) tracked in `docs/development/acceptance-matrix.md`. Depends on Wave 4 replay/checkpoint pieces and on the supervisor's lease model.
- `prds/06-tui-architecture.md` — TUI architecture PRD, added while the TUI was being (re)built from the skeleton. There is no legacy TUI to refactor, so its migration phases collapse: the Wave 5 TUI agent builds directly to this architecture (three state layers + `AppState` sub-states, typed `TuiAction` + central dispatcher, central event loop, structured activity model, navigation registry, command palette, keybinding registry, reusable components, theme system with 4 built-ins, terminal capability detection, in-process `TuiExtension` registration, headless + snapshot + event-sequence tests, architecture dependency test, benches). Items the first TUI pass does not finish (artifact browser, settings screen, custom themes/keybindings from config via `craft-config`, diagnostics mode, benches, component/extension docs) become a Wave 6 TUI follow-up; workflow screens come with Wave 7. Acceptance checklist (§21) tracked in `docs/development/acceptance-matrix.md`.
- `prds/07-tui-implementation.md` — Claude Code-inspired TUI implementation prompt (hands-on UX research mandatory before substantial UI work; tmux as optional first-class integration). TUI track, in order: **T1 research** (started: nested Claude Code in an isolated tmux server against the configured local endpoint, exact launch command; deliverables `docs/tui/ux-research.md` + ADR for TUI dependencies and tmux approach) → **T2 foundation** (the running TUI agent, restricted to PRD 06 core architecture + headless tests, no visual design yet) → **T3 visual interface** (shell, conversation, markdown + syntax highlighting, tool activity, composer, status line, themes — designed from T1 findings) → **T4 interactive** (slash-command registry with the §6.7 list, completion, permission prompt, queued input, plan mode only as far as the application layer enforces it, session navigation, background tasks) → **T5 tmux** (isolated module, argv-only process abstraction, ownership tracking, `/tmux`, tests against an isolated tmux server) → **T6 quality/docs**. PRD 06 is the architecture, PRD 07 the product/UX and tmux scope; where they differ on layout (PRD 06 lists dashboard-like screens, PRD 07 says conversation-first, no permanent sidebar, overlays), PRD 07 wins for presentation and PRD 06 for structure.
- Agent-loop (Wave 4) and server (Wave 3) tests consume `MockedProvider` / `MockedProviderServer` instead of any real provider.

## 5. Known scope risks

- The PRD describes a multi-quarter product. Each wave reports what is verified vs. still missing; nothing is claimed production-ready while acceptance criteria remain unmet.
- Windows named pipes, real container/remote executors and OS keyring integration need platforms/tools that may be unavailable in this environment; these are implemented behind traits with documented limits and tests where possible.
- Real provider calls need credentials; providers are verified against mock HTTP servers and a scripted mock provider.
- Research claims about Codex/OpenCode are labelled Verified/Unverified in `docs/research/`.

## 6. Status log

- Wave 0 done. Wave 1 merged into `main`: `craft-domain` (225+ tests), `craft-protocol` (100 tests + doctests, standalone), `craft-config`, `craft-observability`, research/ADR/architecture docs. Workspace gates green.
- Wave 1b (PRD 04 domain/protocol addendum) + Wave 1c (application ports) and the Wave 2 leaf crates that only need `craft-domain` (provider, execution, git, permissions, artifacts) run in parallel next; `craft-storage` follows once ports + domain addendum are merged.
- Merged & pushed: `craft-git`, `craft-protocol` PRD 04 addendum (112 methods, 85 event types), `craft-permissions`, `craft-artifacts`, `craft-execution`, `craft-provider`, `craft-domain` PRD 04 extension + `craft-application` ports (+ in-memory backend + contract suites). Domain and protocol event catalogs verified identical by test. Workspace clippy (`-D warnings`, all features) clean.
- Wave 2b in flight: `craft-provider-testing` (MockedTransport + common, MockedProvider). Next: MockedProviderServer + compatibility tests; `craft-storage` (SQLite, runs `craft_application::contract::run_all`); Wave 3 services/server/client.
- Open follow-ups: amend ADR 0007/component-boundaries for extra edges (`craft-provider`→observability/config, `craft-permissions`→observability etc.); reconcile `craft-permissions::ApprovalSink` with `craft-application::ApprovalSink`; update CHANGELOG.
- **Checkpoint (paused by user):** `main` pushed through the craft-tui skeleton. Merged: domain, protocol (+PRD04), config, observability, application (ports + services), storage (SQLite), client SDK, provider, provider-testing (transport/provider/server mocks), execution, git, permissions, artifacts, tools, runtime agent loop + context engine.
  - **In flight when paused (worktrees under `.claude/worktrees/`, branches `worktree-agent-*`, NOT merged):** `craft-server` (a0057cd1…), runtime supervisor + worker host (a888bac0…), `craft-tui` (ad0f8f4d…), `craft-cli` (a24a4441…). If the agents died, inspect each worktree (`git -C <wt> status/log`), finish gates, then merge.
  - **Next:** merge the four above; integration wave (`craft-daemon` binary wiring storage + services + server + runtime, `ConversationSource` impl, out-of-process `craft-worker`); PRD03 compatibility-matrix docs/tests; Wave 6 (MCP, skills, workflows, diagnostics, benchmarks, fault injection, CI/packaging, docs set, §36 acceptance scenario, acceptance matrix).
  - **Merge procedure:** `git merge --no-ff <branch>`; branches created before the history rewrite need `git rebase --onto main 2278999` first; never push the `pre-rewrite-main` tag; no secret-shaped literals (GitHub push protection).
- **Resumed:** server + supervisor agents resumed in their worktrees; TUI + CLI relaunched from scratch (first attempts left nothing on disk). PRD 05 (workflows) added → Wave 7. Order now: merge server/supervisor/TUI/CLI → integration wave (`craft-daemon`, `ConversationSource`, `craft-worker`) → Wave 6 (MCP, skills, hardening, CI, docs, §36 scenario) → Wave 7 (workflows).
- PRD 06 (TUI architecture) added; running TUI agent redirected to build to it.
- PRD 07 (Claude Code-inspired TUI + tmux) added; UX research (T1) started, TUI agent limited to foundation until research lands.
- Merged & pushed: `craft-server` (75/112 methods implemented, status table generated + tested), runtime supervisor + worker host + `StoreGateway` integrated with the agent loop (154 runtime tests green together).
- **Integration wave in flight** (worktrees): (a) `craft-daemon` composition root + lifecycle (lock/pid/signals) + e2e suite through the SDK against `MockedProviderServer` + `docs/development/acceptance-matrix.md`; (b) live stream delivery: ephemeral `stream.notify` end to end (gateway → hub → server → SDK), ADR 0015 — the server previously dropped ephemeral deltas; (c) **live record/replay** (user request): `RecordingTransport` + cassettes recorded from the local Anthropic-compatible endpoint (`127.0.0.1:18765`, model `gpt-6-luna`; no OpenAI route there), replayed offline through MockedTransport / MockedProviderServer / MockedProvider and through the agent loop; live tests are `#[ignore]` + env-gated (`CRAFT_LIVE_ANTHROPIC_BASE_URL`), default suite stays offline.
- Also running: TUI foundation (PRD 06/07 Phase 2), CLI, Claude Code UX research (PRD 07 Phase 1). Deferred: out-of-process `craft-worker` binary (host/gateway are transport-agnostic), supervisor limits in `craft-config`.
- Follow-up once daemon + CLI + TUI land: live end-to-end smoke of the real clients against the daemon using the live endpoint, with the session transcript captured as a replayable cassette (extends (c) to the client level).
- **TUI T1 done** (merged): `docs/tui/ux-research.md` (hands-on Claude Code 2.1.333 study in an isolated tmux 3.6 server, exact PRD 07 launch command, sizes 120x40/80x24/60x20/160x50), 52 trimmed captures, ADR 0013 (deps + tmux). Decisions adopted for T3–T5: alternate screen + app-owned scroll; one-row header, single transcript column, composer pinned and capped at rows/3, one status row, approvals/pickers replace the composer region; tool grammar with 3-line preview + per-item expand; approval default focus by `risk_level`; `/exit` detaches only; deps `ratatui-textarea`, `pulldown-cmark` (own renderer), `syntect` (pure-Rust features), `ansi-to-tui`, `insta`; fuzzy matcher: MIT-licensed option (`frizbee`) or in-crate scorer — `nucleo-matcher` is MPL-2.0 and is not adopted without the owner's licence decision; tmux via plain CLI + `-F` formats on a dedicated socket, ownership = per-object id tags + local registry.
- **Capability backlog from the UX research** (needed for PRD 07 commands; each must be an application-level capability, not a TUI toggle): plan/read-only mode enforcement; server-side approval modes; manual compaction trigger; durable session-level model change; read-only policy-rule listing; grant-refusal reason in `PermissionDecisionResult`; workspace file listing for `@` completion; workspace diff method; user shell command into context. Until each exists the matching slash command is listed but disabled with the named missing capability.
- **TUI animation study (user request)**: research agent resumed for `docs/tui/animation-research.md` — timed recordings of Claude Code's motion (spinner, shimmer, streaming reveal, tool-state transitions, popups, toasts; frame intervals, glyph/colour cycles, redraw strategy) and a recommended Craft animation system. The TUI interface agent builds the animation subsystem now (single clock ticking only while something animates, data-driven `AnimationSpec`s, full/reduced/off modes, every animation bound to real state, own glyph sets) with provisional timings to be replaced by measured values.
- In flight: daemon, stream delivery, live record/replay, TUI interface (T3/T4 + animation), tmux (T5), animation study. CLI + TUI foundation merged on local branch `integrate/clients` (gates running), not yet on `main`.
- Merged & pushed: `craft-cli` (bin `craft`, 122 tests) + `craft-tui` foundation (129 tests); together clippy clean, 251 tests green on the integration branch.
- **Full workspace run on `main` @2010fd0 (before CLI/TUI), machine under heavy parallel-build load (load avg 30–45 on 8 cores):** clippy `-D warnings` clean; tests 2325 passed, 7 failed, 4 ignored across 174 suites. All 7 failures are wall-clock assertions: `craft-client --test http` (2 tests, 10 s guard elapsed), `craft-server` `live_event_delivery_latency_is_within_budget` (p50 181 ms ok, max 988 ms), `latency_targets` (p50s 1–5 ms, max up to 1.08 s), `per_connection_rate_limit_returns_retry_after` (burst timing), `craft-storage` `hot_queries_use_indexes_on_a_large_session` (plan assertions passed; timing bound exceeded after a 629 s seed), `sixty_four_appenders…` (pool acquire timeout). NOT yet re-run on a quiet machine, so "load-induced" is the working hypothesis, not a verified result. Hardening task (Wave 6): make these deterministic (injected clocks for rate limiting, p50-only or ignored perf assertions moved to benches, larger pool timeouts in stress tests) and re-run the six targets in isolation.
- Isolated rerun of the quick timing-sensitive targets: `craft-client --test http` 3/3, `craft-server` events 15/15, limits 13/13, protocol 8/8 — contention during the parallel full run confirmed for those; the two slow `craft-storage` targets still to rerun in isolation.
- Merged: **live record/replay** — `craft_provider_testing::recording` (`RecordingTransport`, versioned sanitized `Cassette`, replay through MockedTransport / MockedProviderServer / MockedProvider, goldens), 12 live cassettes from the local endpoint (`gpt-6-luna`, Anthropic route) + 1 agent-loop cassette, offline suite (agent's run: 449 passed, 13 live tests ignored + env-gated), `docs/development/live-testing.md`. Not coverable live on this endpoint: OpenAI adapter, truncation (`max_tokens` ignored), malformed-request errors (no validation), auth errors (no auth), parallel tool calls.
- **Adapter/router findings from live testing (to fix in hardening, with tests):** (1) `AnthropicProvider` maps a 404 carrying an unrecognised `error.type` to `ModelNotFound`, so a wrong base-URL path reads as a missing model; (2) adapter stops at `message_stop` and drops the body, so the connection is probably not reused (unmeasured); (3) `ProviderRouter` adds `routed_provider`/`routed_attempt` metadata on `complete()` only, not on streams; (4) `AgentRunner` uses its own `ToolExecutionId` as the wire `tool_use` id (works; ids differ per run, replay matcher ignores them).
- Merged: Claude Code animation study (`docs/tui/animation-research.md`); measured-derived specs handed to the TUI interface agent.
- Merged: **ephemeral stream delivery** (`stream.notify`, ADR 0015): deltas no longer stored or sequenced; gateway → `EphemeralSink` (hub) → server bridge (capability `streaming`, droppable, `gap` marker) → SDK `SessionEvent::Stream` + rebuilt `ItemTextTracker`. Post-merge on `main`: workspace clippy `-D warnings` clean; CLI + TUI tests 251 passed. Recorded-cassette replay confirmed on `main` (19 + 3 passed).
- Open from that work: (a) server emits domain-shaped durable event payloads instead of documented wire payloads — fix in progress (total domain→wire event mapping + per-event-type conformance tests); (b) `craft-tools` publishes tool output through `EventPublisher`, which has no production impl — daemon adapter must route ephemeral types to the hub sink, never the store; (c) event store still accepts ephemeral types from writers that bypass the gateway; (d) daemon must call `StoreGateway::with_ephemeral_sink(hub)`.
- Merged: **tmux integration module** (`craft_tui::tmux`, PRD 07 phase 5): argv-only exec, detection, typed client, ownership guard (own-id tags + local registry + server identity; destructive ops need proof + confirmation), managed workspace on a dedicated socket, opt-in session-scoped config, `TmuxService` + `command_specs()`; 126 tests in the agent's worktree (12 against real tmux 3.6 on private servers). Architecture test updated: the "no tmux yet" assertion replaced by an isolation rule (tmux module may not use other crate modules); 13/13 on `main`. **Not done:** `/tmux` command wiring into the TUI (checklist in `docs/tui/tmux.md` §11) — after the interface agent's branch lands; note in `docs/architecture/tui.md` that the tmux registry is a client-local file.
- **tmux integration removed (owner decision, 2026-12-01).** `craft_tui::tmux`, its tests and `docs/tui/tmux.md` deleted; PRD 07 §8 / §16.5 descoped (note added to ADR 0013). Rationale: no functional need — daemon provides persistence, executors run tools, TUI works inside tmux as-is. Remaining cleanup on the TUI interface branch: drop the reserved `/tmux` slash command and any `TuiConfig.tmux` passthrough. The research notes on Claude Code's behaviour inside tmux stay in `docs/tui/ux-research.md` as observation.
- Merged: **`craft-daemon`** (composition root, lock/pid/signal lifecycle, `[[permissions.rules]]` in craft-config, ADR 0014 single approval record, `docs/development/acceptance-matrix.md`); agent's worktree run: 43 unit + 4 adapter + 18 e2e passed, 1 ignored (child result reporting to parent not implemented). E2E-proven per matrix: AC-001/002/003/004/006/008/009/010/011/013/014/018/019; partial: 005/007/012/015/016/020–024; not yet: 017 (needs the real TUI). Daemon findings to fix: server shutdown lacks drain/close phases; only an in-memory token store; `permission.requested` withheld unless `interactive_approval` negotiated; no child-result reporting / `agent.delegate`; `AgentRunner` ignores the steer inbox; `permission.approve` cannot pass a grant scope; no out-of-process worker.
- **TUI feature research across harnesses (user request):** four product inventories under `docs/research/tui/` — Codex CLI 0.172.0 (source + sandboxed hands-on with an isolated `CODEX_HOME`, never the user's `~/.codex`), OpenCode 2.4.3 (source + isolated XDG dirs), Claude Code (gap-filling inventory on top of the two existing studies; look-only), and the "DeepSeek harness" (identity to be established by the researcher; **desk study only — nothing installed or executed**, after a first brief that allowed installing/running it was refused by the auto-mode classifier). Then a synthesis pass writes feature PRDs for owner review under `prds/tui/` (one PRD per feature area: how each product does it, proposal for Craft, required daemon/protocol capabilities, effort, risks, recommendation implement-now / later / do-not), with an index and comparison matrix. These PRDs are for review; they do not change the build queue until approved.
- **Claude Code Agent Hub study (user request):** `claude agents` TUI + animations → `docs/tui/agent-hub-research.md` (look-only for the user's real agents/sessions; probes only on throwaway sandbox agents; privacy-scrubbed captures). The owner asked for its features to be incorporated into Craft's TUI: implementation is scheduled as a Craft "agent hub" screen (daemon-wide sessions/agents/approvals) after the TUI interface branch merges, driven by that document; capabilities it needs that Craft lacks get scheduled with the capability backlog.
- **Claude Code parity is now the TUI target (owner direction).** The Claude Code researcher's scope expanded: wide web survey of blogs/guides (claims to verify), hands-on trials of every feature in tmux (own sandbox, project-scoped config only, no marketplace plugins, user-level toggles restored), deliverables `docs/tui/claude-code-hands-on-journal.md` and `docs/tui/claude-code-parity.md` (parity matrix: every Claude Code feature → Craft has/partial/missing/n.a. → TUI-only vs daemon capability → priority, ending in P0/P1 work packages). The parity matrix becomes the checklist that drives the remaining TUI waves and the daemon capability backlog.
- **Agent hub flow (owner correction):** as in Claude Code, `craft` opens straight into a conversation; ← detaches from the session (it keeps running in the daemon) and shows the hub; selecting an entry reattaches; a direct command opens the hub. The hub is not the home screen.
- Daemon on merged `main` with the gateway → hub stream hook connected (`StoreGateway::with_ephemeral_sink(hub)`): clippy clean; tests 65 passed / 1 failed / 1 ignored on first run. The failure (`a_fork_is_independent…`, original session `revision` 33 vs 32) was a test race: the supervisor settles a finished runtime in a later commit that also clears the session's runtime pointer. Test now waits for the runtime to settle before snapshotting (strict revision check kept); `e2e_multiclient` 5/5 green afterwards. Still dropped: live tool output through `EventPublisher` (second hook).
- **Skills (owner request: `/skills` in Craft, install `~/ai-skills`, study `npx skills`).** First findings from reading `skills@1.9.1` (Vercel Labs, MIT): commands `add / use / list / find / check / update / remove / init` (+ `experimental_sync`, `experimental_install`); sources include local paths (`npx skills add ./dir`); 75+ named agent targets; the generic `universal` target installs to `.agents/skills/` (project) and `~/.config/agents/skills/` (global), and several harnesses (Codex, Cursor, Zed, …) share `.agents/skills/` with `~/.agents/skills/` globally; `skills-lock.json` v2 records a documented `computedHash` (SHA-256 over sorted path/length/content, CRLF→LF for text); required frontmatter `name`, `description`; telemetry off via `DISABLE_TELEMETRY=1`/`DO_NOT_TRACK=1`. Direction for `craft-skills`: read `.agents/skills/` + the global dirs so `npx skills add ~/ai-skills -a universal` makes skills appear in Craft with no Craft-specific installer; `/skills` lists them and invokes one; verify lock hashes; skills are untrusted context, scripts only via tools + permission broker. A sandboxed hands-on study + design proposal (`docs/research/skills-cli-study.md`, `docs/architecture/skills-design-proposal.md`) is queued behind the concurrent-subagent limit.
- **Model switch (2026-12-01):** Fable quota exhausted (resets 2026-12-04); per owner, implementation agents now run on **Opus 5.5** and all research/study agents on **Sonnet 5.5**. Research agents were stopped with handoffs (partial work committed on their branches; source-study notes in `/root/.cache/craft-tui-research/notes/`) and relaunched on Sonnet: Codex, OpenCode, DeepSeek (desk study), Claude Code parity (survey + hands-on + Monitor + plugins + parity matrix), Agent Hub (model-backed hub behaviours blocked: the user's Claude Code supervisor lacks the gateway variables; restarting it needs owner consent), skills CLI hands-on (sandboxed copy of `~/ai-skills`).
- Merged & pushed: TUI visual/interactive interface + animation system (350 TUI/CLI tests green on `main`), TUI live-delta intake from `stream.notify`, durable-event wire-payload mapping (83/85 event types were non-conformant; total mapping + per-type conformance tests).
- **Implementation wave (Opus), in flight:** skills (`craft-skills`, `skill.list`, turn-level activation), MCP client (`craft-mcp`), provider fixes + PRD 03 compatibility matrix, approvals surface + durable permission modes (plan / accept-edits; `permission.requested` gating fix, offered scopes, grant result, policy listing), orchestration (child results to parent, `delegate` tool, `agent.delegate`, steering honoured), server hardening (live tool output to the hub, store rejects ephemeral types, durable hashed token store with migration 0002, two-phase shutdown), session controls (durable model switching, `session.compact`, context usage, `workspace.list_files`, `workspace.diff/status`, `model.list`, `session.usage`), real clients vs real daemon (CLI e2e, TUI in PTY, AC-017 client-kill-and-reattach, two TUIs, TuiConfig wiring).
- **Queued for the next slots:** out-of-process `craft-worker`, replay engine + trace store (PRD 04), deterministic timing tests (hardening), agent hub screen in the TUI (after the hub design lands), PRD synthesis of the TUI research for owner review, then Wave 7 workflows.

### 2026-12-01 — owner requirements added

- **Subagent parity with Claude Code.** Craft's subagent spawning must match Claude Code's model:
  - named agent types, including built-ins and custom definitions with a tools allowlist and a model;
  - foreground and background spawn;
  - worktree isolation;
  - continuing a child with a follow-up message;
  - a single final report returned to the parent;
  - nesting and concurrency limits;
  - per-child usage rolled up to the parent;
  - TUI rendering of running children.

  The research is `docs/research/tui/claude-code-subagents.md` (in progress). It observes the owner's live `craft` session from the Agent Hub, read-only, as the worked example. The isolated-hub verification covers model-backed spawning. Implementation belongs to the orchestration/steering engineer; any remaining gaps go to the capability backlog.
- **OpenAI chat completions.** Test Craft end to end against an OpenAI-compatible chat-completions endpoint: a local LiteLLM proxy at `http://127.0.0.1:4000/v1`, model `gpt-6-luna`. The provider-fixes engineer covers:
  - live `#[ignore]` adapter tests and agent-loop tests through `ProviderRouter`;
  - recorded cassettes replayed offline in the default suite;
  - the compatibility matrix column.

  The client e2e engineer covers a live daemon smoke test through `openai_compatible`.

### 2026-12-01: parity implementation continues and coverage is measured

- **Owner request:** "Continue to implement feature parity with claude code and use tarpaulin to measure test coverage".
- **Reference:** the parity matrix in `docs/tui/claude-code-parity.md` (278 rows, work packages WP1–WP10).
- **Work-package owners:**
  - **In flight:**
    - WP1 approvals/modes: approvals engineer.
    - WP2/WP3 workspace and model/context: session-controls engineer and workspace inspector.
    - WP9 agents (subagent parity, gaps G1–G9 from `docs/research/tui/claude-code-subagents.md`): orchestration engineer.
    - WP10 skills: skills engineer. MCP is merged.
    - WP7 TUI config wiring: client e2e engineer.
  - **New:**
    - WP8 headless `craft -p`, output formats, `--continue`/`--resume`, exit codes.
    - WP4 rewind with a git-independent file snapshot store and `/rewind`.
    - WP6 TUI transcript and composer ergonomics.
  - **Queued:** WP5 background work and Monitor (`process.logs`/stop, durable monitor record, promote a running tool to background).
- **Coverage:** `cargo-tarpaulin` 0.35.4 (llvm engine), measured per crate.
  - Config is `tarpaulin.toml`.
  - The report goes to `docs/development/coverage.md`.
  - A non-blocking CI job enforces per-crate floors.
  - Cheap unit tests close the worst gaps in the domain, protocol, application and storage crates.

Agent Hub verification is complete (§13 of `docs/tui/agent-hub-research.md`).

**Leftover for the owner (not touched by agents):**
- Probe job `b3628b76` in the isolated config `/root/.cache/craft-ux-research/claude-config`. Remove it with `CLAUDE_CONFIG_DIR=… claude rm b3628b76`.
- That config's supervisor is still running (pid 7209), plus an orphaned pty-host (pids 4092916 and 4093003).

### 2026-12-02: next implementation wave (Opus)

An integration agent is merging 9 finished branches. In order: approvals/modes, skills, orchestration, replay, `craft-worker` (daemon `compose/stack.rs` refactor), Agent Hub screen, TUI ergonomics, real-process e2e, headless `-p`. It also applies the owner's skills decisions: the TUI compile fix is approved, and the integrity default is `Warn`.

**Started now (independent of the integration):**
- Wave 6 CI, release packaging, systemd unit and crate metadata (Opus).
- Wave 7 preparation: an agenthicc workflow-engine study mapped to PRD 05 and Craft primitives (Sonnet).

**Queued until the integration lands on `main`** (they edit files the integration rewrites):
1. **TUI wiring of daemon capabilities.**
   - Session controls: `/model`, `/compact`, a context-usage segment, `@` file completion via `workspace.list_files`, `/diff`.
   - Approvals: prompt options from `offered_scopes`, grant feedback, a mode indicator, the Shift+Tab mode cycle, `/plan`, `/permissions`.
   - `/skills` and skill activation.
2. **TUI subagent display (Claude Code parity).** Built from `docs/research/tui/claude-code-subagents.md`:
   - an agent panel under the prompt;
   - a `← N agents · M background tasks` footer;
   - a tasks dialog and agent detail view;
   - `AgentResult` rendering;
   - queued/resumed message-child.
3. **Subagent parity, daemon side.**
   - A loader for custom agent definitions (`.claude/agents/*.md`, `.agents/`).
   - `DelegationLimits` in config, defaulting to depth 3 and 20 concurrent.
   - Token and cost roll-up to the parent; child counts on `SessionSummary`.
   - A sequenced `agent.progress`; enforcement of `timed_out`.
4. **WP5 background work and Monitor.**
   - `process.logs`/stop.
   - A durable monitor record with a deadline.
   - Promoting a running tool to the background (Ctrl+B).
   - The live tool-output tail in the TUI.
5. **Hub capabilities** (agent-hub-research §12):
   - a daemon-wide feed;
   - `permission.list` without a session;
   - attention/unseen state;
   - session activity and usage on the summary.
6. **Hardening.**
   - Deterministic timing tests: `animation_frames_stay_within_the_budget`, `live_event_delivery_latency_is_within_budget`, `latency_targets`, `e2e_isolation`.
   - A security review of the merged tree (Sonnet).

### 2026-12-02: owner requirement for visual parity verification

> "eventually you must use tmux with craft to look at visually does craft features are in parity with claude code."

The final parity gate is visual and hands-on, not test-only. Once the integration and the TUI wiring waves are on `main`, a study agent (Sonnet) does the following.

1. **Setup.** Build `craft`, `craft-daemon` and `craft-worker` and run them against the live endpoints:
   - Anthropic Messages at `127.0.0.1:18765`;
   - OpenAI chat completions at `127.0.0.1:4000/v1`.

   It uses an isolated data, config and runtime directory and a sandbox repository.
2. **Side-by-side runs.** It drives the `craft` TUI in a dedicated tmux server (`-L craft-parity`) beside Claude Code, which it launches with the exact command from PRD 07 in a sandbox. It uses the same sizes (80x24, 120x40) and the same scripted scenarios.
3. **Coverage.** It walks every P0/P1 row of `docs/tui/claude-code-parity.md`:
   - launch, composer, streaming, tool blocks, approvals and modes, the slash commands, `/model`, `/compact`, `/rewind`, `/skills`;
   - subagents (agent panel, tasks dialog), Agent Hub (`←←`, `craft agents`), headless `-p`;
   - animations, timed with `pipe-pane` recordings like `docs/tui/animation-research.md`.
4. **Evidence.** For each row it records trimmed captures from both tools and a verdict: matches, differs (how), or missing.
5. **Deliverable.** `docs/tui/parity-verification.md`, with captures under `docs/tui/research-captures/parity/`, and the matrix rows updated to "verified". Every gap becomes a backlog item.

The same safety rules as the earlier Claude Code studies apply:
- no permission-skipping flags;
- harness `CLAUDE*` variables scrubbed;
- sandbox repositories only;
- the user's own sessions are not touched;
- settings are restored, with hashes reported.

### 2026-12-02: owner decisions on session equivalence

- Every session is equivalent to every other session. Subagents, child sessions and child workflows are never narrowed or clamped against their parent: not tool permissions, permission mode or budgets. This is not a security issue. Removal of the existing clamps (`spawn_child` and `overlay_on` budgets, the delegation adapter's remaining-budget clamp, and the reverted attenuation fix) is assigned to the subagent-parity engineer.
- Skills `allowed-tools` follows Claude Code. The listed tools are pre-approved while the skill is active, and they no longer narrow the turn's tools. This is queued for after `integration-wave-1`. It touches `craft-skills` (`tool_limit`), the runtime `tool_specs` narrowing, and the permission broker (a skill-scoped pre-approval), with docs in `docs/extensions/skills.md` and ADR 0016.

### 2026-12-02: owner decision on agenthicc

No recommendation from the agenthicc study is adopted, and the study document was deleted at the owner's request. PRD 05's "Lessons from agenthicc" section and its agenthicc references were removed, and the Wave 7 design will be decided independently.

### 2026-12-02: priority

The owner set the top priority: Craft must reach feature parity with Claude Code.

Parity work packages run first, taken from the P0/P1 rows of `docs/tui/claude-code-parity.md`. The final gate is the visual tmux comparison. Wave 7 (workflows) is deferred until parity is reached.

### 2026-12-02: protocol gaps found by the TUI session-controls wiring (parity backlog)

The TUI work for `/model`, `/compact`, `/context`, `/usage`, `@` and `/diff` is done; it is merge 12 of the integration. It needs these daemon/protocol follow-ups to reach full parity:
1. A file-reference input kind on `turn.start`. Today `@path` is sent as plain text.
2. The auto-compact budget in tokens on `session.context`, so the TUI can show "context left until auto-compact".
3. A per-category context breakdown for `/context`.
4. An explicit "unpriced" usage state. Today a zero cost is ambiguous.
5. A case-insensitive glob in `workspace.list_files`.
6. Typed items for compaction requests and summaries, replacing the markers inside `status_update`.
7. A durable record of a skipped compaction. Today `context.compaction_skipped` is event-only.

**2026-12-02: gaps 1-7 closed** (protocol version 1, additive; no new event type, no storage migration):
1. `turn.start` `input.references`: `file_reference` `{path, range?}`, at most 16. The control plane reads each once at submit time through the executor's path policy and stores the content on the user message; the wire item carries `file_references` without content. The TUI sends listed `@path` mentions.
2. `session.context` `auto_compact_at_tokens`: the engine's own threshold for the last request of the same model.
3. `session.context` `breakdown`: system, tools, skills, memory, messages, summary, reserved and free, from the runtime's `ContextAccounting` recorded on each provider invocation (estimates).
4. `session.usage` `priced`, `price_source` and `unpriced_requests`, overall and per model. No price table is wired, so live usage is unpriced.
5. `workspace.list_files` `case_insensitive` (glob only; `prefix` stays case-sensitive).
6. Item kinds `compaction_request` and `compaction_summary`. Legacy `status_update` markers are still read, never written.
7. A durable `status_update` with `phase: "compaction_skipped"`; `context.compaction_skipped` carries its `item_id`.

Still open on the TUI side: show the `/context` breakdown and "left until auto-compact", read `priced`, and use `case_insensitive` (docs/tui/design.md §14).

### 2026-12-02: CHECKPOINT (account switch). Resume from here.

`main` is at `8398e6a` and tagged `integration-wave-1` (local tag). It contains wave 1 and a committed `Cargo.lock`. The full gate passed: 3547 tests, 0 failed.

**In flight.** Each agent writes `HANDOFF.md` at its worktree root under `.claude/worktrees/agent-<id>/`. Resume an agent by reading its handoff and continuing on the same branch.

| Branch `worktree-agent-…` | Work |
|---|---|
| `aaa3567c50192b347` | **Integration wave 2.** It merges, in order: `a6c9e95dcc73d0ed5` (hub on feed, plus hub daemon), `a4ae803442a63daf5` (subagent parity: clamps removed, definitions loader), `a62f1b68cbf105ac5` (WP5 background work; renumber its ADR 0022 → next free), `afafe87a3db89a090` (TUI approvals, modes, `/skills`), `ad70099d953a1d28c` (TUI subagent panel), `aab5cb2ba76455337` (WP11 messaging, ADR 0023), `a035078f2e1b1ed6b` (context protocol gaps), `a51dc2f790dd5b579` (WP12 T2 instructions), `a0cd8a7569671ccc3` (WP12 T3 memory service, includes T1). Then the full gate. Then fast-forward `main` and tag `integration-wave-2`. |
| `a802bc8e44792d276` | WP12 T4: memory tool, index, recall, FTS `0021`. Remote-worker memory variants are owed. |
| `a3b0f239e013dd182` | WP12 T6: `/memory`, `/remember`, transcript lines, CLI `craft memory`. |
| `a0fdbcacbddc610af` | Docs: narrowing removed. Skills `allowed-tools` becomes pre-approval (phase 2). |

**Next:**
1. WP12 T5: compaction, agents, replay. Starts after T4.
2. TUI follow-ups:
   - the `/tasks` dialog shell rows and Ctrl+B (WP5);
   - messaging UI: message lines, `/peers`, hub reply rules;
   - the `/context` breakdown and priced cost;
   - `/agents` from `agent.definitions.list`.
3. `permission.update_policy` on the daemon.
4. Deterministic timing tests, and the SQLite writer starvation finding: see `docs/architecture/background-work.md` "Known limitations".
5. Fix the rustdoc broken links (49).
6. The visual tmux parity gate (`docs/tui/parity-verification.md`).

**Open owner question:** should the reject option say "craft" or Claude Code's "Claude"?

**Owner rules:** see `docs/development/lessons-learned.md` §1, and the memory files.

### 2026-12-02: progress save

**`main`:** `1308716` plus this note. It contains integration wave 1. The local tag `integration-wave-1` is at `8398e6a`.

**Backups:** every unmerged agent branch is pushed to `origin` under its `worktree-agent-<id>` name. The one exception is `ae7041c72f38af251`, the pre-rewrite branch with token-shaped fixtures, which is never pushed. Each in-flight worktree has a committed `HANDOFF.md`.

**State of each branch:**

| Branch | State |
|---|---|
| `aaa3567c50192b347` | Integration wave 2 at `f7328c3`. Merges 1–3 are done: hub on feed, subagent parity, WP5 background. Merges 4–9 remain, then the full gate. |
| `a802bc8e44792d276` | WP12 T4 (memory tool, index, recall) at `ccfa39e`. In progress. |
| `a3b0f239e013dd182` | WP12 T6 (`/memory`, `/remember`, CLI) at `3b48953`. Finished. Before merging, re-bless the generated docs and verify the protocol method count. |
| `a0fdbcacbddc610af` | Docs narrowing sweep plus skills `allowed-tools` pre-approval at `0161fe2`. WIP: implemented, final gates pending. |

**Queued for wave 3:** T4, T6, skills pre-approval. After T4, WP12 T5. Then the TUI follow-ups from the checkpoint above.

**Repo note:** every file in the working trees was chmod'ed from 644 to 755; the content is unchanged. `core.fileMode=false` is set in the repo config, so git ignores the change. Do not commit mode changes.

### 2026-12-03: resumed after the account switch

**Model rule changed:** implementation agents run on Fable, with Opus as the fallback when Fable is rate limited; research, study and testing agents run on Sonnet. See `CLAUDE.md` §5.3.

**Actual state found:** integration wave 2 had merges 1–4 committed (`79bd690`) and merge 5 (TUI subagent display) in progress with 17 conflicts in `craft-tui` and the TUI docs. The branch `HANDOFF.md` still described merge 2.

**Relaunched (Fable), each in its existing worktree:**
- `aaa3567c50192b347`: finish merges 5–9, regenerate generated files, full gate, `Cargo.lock`, secret scan.
- `a802bc8e44792d276`: WP12 T4: re-run stale tests, first run of `e2e_worker_memory`, merge `integration-wave-1`, gates.
- `a0fdbcacbddc610af`: skills pre-approval: tests for the pre-approval rules, gates, final docs re-grep.

`a3b0f239e013dd182` (WP12 T6) is finished and waits for wave 3.

### 2026-12-03: end-user install, Monitor study, scratch workspace

**Owner direction:** `craft` is the entry point end users run. The install and release path must work for them.

**Queued: end-user install and release (WP-REL).** What exists: `packaging/install.sh` (target from `uname`, checksum-verified download into `~/.local/bin`) and `.github/workflows/release.yml` (tag `v*` publishes; `workflow_dispatch` is a dry run), per ADR 0020. No release has been published. What remains:
1. A top-level `install.sh` (or a stable URL that serves the release asset), documented in the README as the one-line install: `curl -fsSL <url>/install.sh | sh`. It installs `craft` and `craft-daemon`, verifies checksums, warns when the install directory is not on `PATH`, and supports `--version`, `--dir` and uninstall.
2. Release workflow: run a `workflow_dispatch` dry run end to end, fix what fails, then cut the first tag (`v0.1.0`, or a pre-release). Add a smoke job that runs `install.sh` against the just-published release on Linux and macOS.
3. Bare `craft` (the TUI) must start the local daemon itself, as `craft -p` already does (`commands/daemon.rs::autostart`), so an end user never has to run `craft daemon start` first.
4. `craft update` / an update notice is a follow-up.

**Monitor study:** a Sonnet research agent is studying Claude Code's Monitor (tool schema, docs, changelog, existing captures) and re-assessing parity §2.8 against the WP5 implementation (ADR 0024). Output: `docs/research/tui/claude-code-monitor.md`, plus updated §2.8 rows and a gap list.

**Scratch workspace:** craft has no workspace of its own for the agent's scripts and temporary files. A Fable agent is implementing a per-session scratch directory owned by the control plane. It covers the path in the model context, a `scratch` pre-approval policy source, lifecycle and retention, worker placement, protocol exposure, and sessions started outside a project. It is based on wave 2 at `14ec5d2` and writes a new ADR.

### 2026-12-03: recording Claude Code findings

Owner reminder: record every finding about Claude Code in the repository.
- **User-message band:** the unknowns and craft's current behaviour are recorded in `docs/tui/ux-research.md` §8.1.1. A new parity row in §2.5 is P1, partial. The capture is pending the owner-run script.
- **Monitor study:** recorded and pushed on `research-monitor-study` (`083e44b`). It merges in wave 3.
- **`/effort` study:** the changelog extract is pushed on `worktree-agent-aae1539cf5fdcb08f` (`086acd1`). The study itself is in progress.
- **`/usage` study:** in progress on its worktree branch.

The parity totals (§4.1) are recomputed once, at the wave 3 merge, over all of these rows.
