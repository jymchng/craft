# Architectural comparison: Codex, OpenCode, craft

Inputs: `codex-architecture.md` and `opencode-architecture.md` (snapshot 2026-12-01). The
Codex and OpenCode columns contain only **Verified** facts unless marked (I) Inferred or
(U) Unverified. The craft column is the **target design**; it is not implemented yet.

## 1. Similarities and differences

| Dimension | Codex | OpenCode | craft (target) |
|---|---|---|---|
| Implementation language | Rust (Apache-2.0) | TypeScript on Bun/Effect (MIT) | Rust |
| Harness exposed as a server | `app-server`, long-lived process | `serve`/shared service, HTTP API | `craft-server` daemon, always headless |
| First-party clients use the same API | Yes (IDE, desktop, web via worker, remote TUI) | Yes (TUI/desktop/web are clients (I)) | Mandatory; TUI has no privileged path (AGENTS 2.4) |
| Wire protocol | JSON-RPC without `jsonrpc` header; stdio JSONL, WS, Unix socket | REST + OpenAPI 3.1 (195 ops in V2); SSE events | Full JSON-RPC 2.0 over WS/Unix socket, plus HTTP mapping and SSE for the same command set |
| Schema / SDK generation | `generate-ts`, `generate-json-schema` per server version | OpenAPI document; generated client | JSON Schema generated from `craft-protocol`; Rust SDK `craft-client`; TS generation later |
| Capability negotiation | `initialize` with `capabilities` (`experimentalApi`, `optOutNotificationMethods`) | none seen in the docs read | `system.initialize` with protocol versions, client capabilities, notification opt-out |
| Core hierarchy | Thread / Turn / Item | Session / Message / Part (I; "turn" used for diffs) | Session / Turn / Item (+ Runtime, Attachment as separate lifecycles) |
| Item lifecycle | `item/started`, deltas, `item/completed` | `session.*` events incl. `session.text.delta`, `session.tool.called` | `item.started`, `item.delta`, `item.completed`, durable |
| Session lifetime vs connection | Thread persists; loaded thread unloads after no-subscriber grace period | Session persists; execution tied to "this server process" | Session independent of runtime and attachment; zero attachments does not stop work |
| Live event delivery | Notifications to the connection that subscribed | V1 in-memory SSE; V2 `/api/event` "volatile by contract" | Live fan-out as an optimisation only |
| Durable replay | Persisted items paged by `thread/items/list`; no event cursor seen (U) | V2 `GET .../log?after=<seq>&follow=true` (experimental) | Per-session monotonic sequence, `after_sequence` replay, replay-to-live handoff without gaps |
| Approvals | Server-initiated JSON-RPC requests; decisions include accept-for-session and exec-policy amendments; replayed on reconnect for managed checkpoints | `ask` effect; `once`/`always`/`reject`; V1 pending map in memory, V2 cancelled on location reload | Durable approval resources, events plus client mutations, atomic decision, expiry, multi-approver rules |
| Permission policy language | `AskForApproval` + `SandboxPolicy` + exec-policy prefix rules | `{action, resource, effect}` rules, last-match-wins, per-agent layering | Categories x scopes x effects, explicit precedence, audit; central broker |
| Sandbox | Dedicated crates (Linux, Windows, bwrap) | Not examined | Local executor is explicitly not a sandbox; container executor for isolation; pluggable |
| Process execution | In-process plus `exec-server` JSON-RPC subprocess server | `process-daemon` PTY service with single owner connection | `Executor` trait; process manager owned by execution plane; processes survive client disconnect |
| Child agents | `subagent`/spawned descendant threads exist (archive cascades to descendants) | Subagents are child sessions, run in background, report to parent | Child sessions are genuine durable sessions with delegation record, budget, depth limit |
| Persistence | JSONL rollout files + SQLite metadata behind `ThreadStore` trait | V1 JSON files; V2 SQLite (I) | SQLite via SQLx behind ports; one transactional store for state and events; Postgres later |
| Provider abstraction | Model provider crates, provider config via protocol | models.dev catalog, per-provider runtime packages, OpenAI-compatible | `Provider` trait with explicit capabilities; OpenAI-compatible, Anthropic, mock first |
| Auth for remote clients | Capability token or signed bearer on WS; non-loopback unauthenticated by default during rollout | Pairing code to cookie/token; password env var (U, V1) | Auth required for any non-local transport; Unix socket with peer credentials; pairing for browser/mobile |
| Backpressure / overload | Bounded queues; `-32001` "Server overloaded; retry later" | V2 stream fails slow consumers | Bounded channels everywhere; documented overload code; slow subscriber falls back to durable replay |
| Public wire crate isolation | `app-server-protocol` depends on internal crates | Shared `protocol`/`schema` packages (not examined) | `craft-protocol` has no `craft-*` dependencies |

## 2. Features to adopt

| Feature | From | How it lands in craft |
|---|---|---|
| Thread/Turn/Item with `started`/`delta`/`completed` item lifecycle; items are the source of truth | Codex | Domain model; event catalogue (`event-architecture.md`) |
| `initialize` + `initialized` handshake with capabilities and notification opt-out | Codex | `system.initialize` (`protocol-architecture.md`) |
| Experimental gating by capability | Codex | `experimental` capability flag per connection; experimental methods namespaced |
| `turn/steer`, `turn/interrupt`, `thread/fork(lastTurnId)`, `thread/status/changed` with wait flags | Codex | `turn.steer`, `turn.interrupt`, `session.fork`, `session.status.changed` |
| Approval decision vocabulary (accept, accept for session, decline, cancel) and proposed policy amendments | Codex | Approval decisions plus "remember" scopes |
| Explicit overload and shutdown error codes | Codex | Error catalogue (`protocol-architecture.md`) |
| Schema generation tied to the server version | Codex | CI job exporting JSON Schema; compatibility tests |
| Execution server as a separate JSON-RPC process | Codex | `craft-worker` and `Executor` adapters |
| Prompt returns on enqueue; separate wait and interrupt | OpenCode | `turn.start` returns a turn handle immediately |
| Durable cursor-addressed log with `follow` | OpenCode V2 | Core event delivery model |
| `{action, resource, effect}` rules, last-match-wins, deny-wins for multi-resource ops, saved approvals never override deny | OpenCode V2 | `craft-permissions` rule semantics |
| Subagents as background child sessions that report to the parent | OpenCode V2 | Orchestration (`orchestration.md`) |
| Pairing code for browser and mobile sign-in | OpenCode | Remote attach flow |
| In-process embedding of the server for tests and SDK | OpenCode SDK | `craft-server` library entry used by integration tests (no listener needed) |
| One shared background service vs private standalone server | OpenCode | `craft daemon` plus `--standalone`-style ephemeral daemon for tests |
| Remote terminal client over WS/Unix socket | Codex | `craft` connects to a remote daemon via the same protocol |

## 3. Limitations to avoid

| Limitation | Seen in | craft countermeasure |
|---|---|---|
| Ephemeral broadcast as the only delivery path; missed events are lost | OpenCode V1 `/event`, V2 `/api/event` | Durable log is authoritative; broadcast carries wake-ups only (ADR 0003) |
| Pending approvals held in memory, rejected on dispose or reload | OpenCode V1, V2 reload | Approvals are rows; survive restart (ADR 0002) |
| Execution lifetime tied to a server process or parent client process | OpenCode (`interrupt ... in this server process`), Codex stdio mode (I) | Runtime leases with generations; recovery on restart (ADR 0004) |
| Approval decision coupled to a live connection | Codex request/response model | Decision is a durable mutation; any authorized client may resolve |
| Unauthenticated network listener by default | Codex WS rollout | Loopback or Unix socket default; auth mandatory off-box |
| User shell command that bypasses the sandbox and policy | Codex `thread/shellCommand` | All shell goes through broker and audit, even user-initiated |
| Public wire types coupled to internal crates | Codex `app-server-protocol` deps | Standalone `craft-protocol`; mapping layer in server (ADR 0007) |
| Two stores to reconcile (JSONL + SQLite) | Codex local store | Single SQLite store; event table is the append-only log |
| JSON-lite divergence from the standard | Codex | Strict JSON-RPC 2.0 so off-the-shelf clients work (ADR 0005) |
| Experimental durable log with no documented invalid-cursor behaviour | OpenCode V2 | Documented `cursor_invalid`, `cursor_expired`, `cursor_unavailable` errors and snapshot fallback |
| Whole-file JSON storage and ad-hoc migrations | OpenCode V1 | SQLx migrations, transactional writes (ADR 0006) |
| Unbounded recursion of delegation | PRD risk; OpenCode `general` forbids sub-subagents | Depth, fan-out and budget limits enforced in the orchestrator |

## 4. Where craft deliberately goes beyond both

1. Three independent lifecycles (session, runtime, attachment) with fenced leases.
2. Event append and state change in one transaction (no outbox lag between them).
3. Recovery rules per operation type; non-idempotent work marked for intervention, never re-run.
4. Child sessions with delegation records, budgets and depth limits.
5. Presence and multi-approver semantics for multiple simultaneous clients.

These are design intent. None is implemented, and none is claimed to exist upstream.
