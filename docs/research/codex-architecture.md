# Research: OpenAI Codex architecture

Research snapshot: 2026-12-01. Scope: the Codex harness/app-server as a reference for `craft`
(PRD section 2.1). Every claim is tagged:

- **Verified**: seen directly in a fetched document or source file (source ID given).
- **Inferred**: a reasonable reading of verified material, not stated by the source.
- **Unverified**: believed or reported, but not confirmed in this research pass. Do not rely on it.

Upstream evolves quickly. Re-verify before copying any wire detail into `craft-protocol`.

## 1. Sources

| ID | Source | Reached | Notes |
|---|---|---|---|
| S1 | https://openai.com/index/unlocking-the-codex-harness/ | yes | Architecture article (App Server, primitives, client topologies). Read through a summarising fetch, not raw HTML. |
| S2 | https://developers.openai.com/codex/app-server | yes | Full app-server documentation, downloaded and searched as text. |
| S3 | https://raw.githubusercontent.com/openai/codex/main/codex-rs/app-server/README.md | yes | On `main` this file is a feature-notes document (managed checkpoints, thread search, errors), not the introductory protocol README. Used only for facts it states. |
| S4 | `codex-rs/protocol/src/protocol.rs` (openai/codex, main) | yes | Core session protocol types (`Op`, `EventMsg`, `AskForApproval`, `SandboxPolicy`). |
| S5 | `codex-rs/thread-store/README.md` | yes | Storage boundary for threads. |
| S6 | `codex-rs/exec-server/README.md` | yes | JSON-RPC subprocess server. Output was truncated at about 1.8 KB; later sections not read. |
| S7 | `codex-rs/app-server-protocol/src/rpc.rs`, `Cargo.toml` | yes | Hand-written JSON-RPC envelope types. |
| S8 | `codex-rs/Cargo.toml` (workspace) | yes | Dependency choices. |
| S9 | GitHub REST API: repo metadata and `codex-rs` directory listing | yes | Licence Apache-2.0, language Rust, crate names. |

Not reached: nothing required was unreachable. Not read: the Codex source of the message
processor, thread manager and approval state machine (only READMEs, docs and type files were
read). Statements about their internals are Inferred or Unverified.

## 2. Summary

Codex separates a **harness** (agent loop, tools, sandbox policy, persistence) from its
**clients** by exposing the harness as a long-lived **app-server** speaking a bidirectional,
JSON-RPC-style protocol. Every first-party surface (IDE extension, desktop app, web, and a
remote terminal mode) is a client of that protocol. This is the closest precedent for
`craft`'s "UI is a client" principle.

```mermaid
flowchart LR
    subgraph clients["Clients (S1, S2)"]
        IDE["IDE extension"]
        DESK["Desktop app"]
        TUI["Terminal UI (remote mode)"]
        WEB["Web (HTTP+SSE via worker)"]
    end
    subgraph server["app-server process (S1)"]
        RDR["transport reader"]
        MP["message processor"]
        TM["thread manager"]
        CT["core threads (one session per thread)"]
    end
    IDE -->|stdio JSONL| RDR
    DESK -->|stdio JSONL| RDR
    TUI -->|"ws or unix socket"| RDR
    WEB -.->|"backend worker hosts app-server in a container"| RDR
    RDR --> MP --> TM --> CT
    CT -->|"core events translated to notifications"| MP
```

## 3. Verified facts

### 3.1 Process and transport

| Claim | Source | Status |
|---|---|---|
| App-server is a long-lived process with a transport reader, a message processor, a thread manager, and core threads; the thread manager starts one core session per thread; the processor translates client requests to core operations and core events to UI-ready notifications. | S1 | Verified |
| Protocol is JSON-RPC 2.0 messages with the `"jsonrpc":"2.0"` field omitted on the wire ("JSON-RPC lite"). Source comment: "We do not do true JSON-RPC 2.0". | S1, S2, S7 | Verified |
| Transports: stdio (default, newline-delimited JSON); WebSocket (`--listen ws://IP:PORT`, one message per text frame, documented as experimental and unsupported); Unix socket (WebSocket over a Unix socket path); `off`. | S2 | Verified |
| A client must send one `initialize` request per connection, then an `initialized` notification. Requests before that get a "Not initialized" error; a second `initialize` gets "Already initialized". | S2 | Verified |
| `initialize` carries `clientInfo` and `capabilities`; capabilities include `experimentalApi` (gates experimental methods/fields) and `optOutNotificationMethods` (exact-match per-connection notification suppression). | S2, S3 | Verified |
| Schema bindings are generated per server version: `codex app-server generate-ts` and `generate-json-schema`. | S2 | Verified |
| JSON-RPC envelope types are hand-written in a dedicated protocol crate (`JSONRPCMessage`, `RequestId` as string or integer, untagged enum). | S7 | Verified |
| In WebSocket mode the server uses bounded queues; when request ingress is full it rejects with JSON-RPC error `-32001` "Server overloaded; retry later." and clients should retry with exponential backoff and jitter. | S2 | Verified |
| Graceful shutdown rejects new work with error `-32600` and `data.reason = "serverShuttingDown"`. | S2, S3 | Verified |
| WebSocket auth options: capability token (file or SHA-256 verifier) or signed bearer token; credential is presented as `Authorization: Bearer` and enforced before `initialize`. Non-loopback listeners "currently allow unauthenticated connections by default during rollout". | S2 | Verified |
| Local stdio and in-process connections get native user-verification; WebSocket/remote peers must use their own authenticator. | S3 | Verified |

### 3.2 Primitives

| Claim | Source | Status |
|---|---|---|
| **Thread**: durable conversation container; can be created, resumed, forked, archived; persisted history lets clients reconnect. **Turn**: one unit of agent work from user input to completion. **Item**: typed input/output unit (user message, agent message, command execution, file change, MCP tool call, reasoning, ...). | S1, S2 | Verified |
| Item lifecycle: `item/started`, zero or more `item/*/delta`, `item/completed`. Turn lifecycle ends with `turn/completed` carrying a status (including `interrupted`). | S1, S2 | Verified |
| `ThreadItem` is a tagged union; `commandExecution` has `{id, command, cwd, status, commandActions, aggregatedOutput?, exitCode?, durationMs?}`; `fileChange` has `{id, changes[{path, kind, diff}], status}`. | S2 | Verified |
| `turn/start` accepts per-turn overrides (cwd, approval policy, sandbox policy, model, effort, output schema). | S2 | Verified |
| Docs state that `turn/started`/`turn/completed`/`turn/plan/updated` payloads may carry empty `items`; "Use item/* notifications as the source of truth for turn items." | S2 | Verified |

### 3.3 Methods relevant to `craft`

Verified method names (S2, S3):

| Area | Methods |
|---|---|
| Thread lifecycle | `thread/start`, `thread/resume`, `thread/fork` (optional `lastTurnId`, `ephemeral`), `thread/archive`, `thread/unarchive`, `thread/delete`, `thread/revert`, `thread/compact/start`, `thread/name/set` |
| Thread reading | `thread/read` (metadata, no subscribe), `thread/list`, `thread/loaded/list`, `thread/turns/list`, `thread/items/list` (paged persisted items), `thread/unsubscribe` |
| Turn control | `turn/start`, `turn/steer` (append input to in-flight turn), `turn/interrupt` (success `{}`; turn ends `interrupted`) |
| Side operations | `review/start`, `command/exec` (single sandboxed command, no thread), `thread/shellCommand` (user shell command, runs **outside** the thread sandbox with full access) |
| Config and catalog | `model/list`, `config/read`, `config/value/write`, `config/batchWrite` |

Notifications (S2): `thread/started`, `thread/closed`, `thread/status/changed`
(payload includes `activeFlags` such as `waitingOnApproval`), `thread/archived`, `turn/*`,
`item/*`, `serverRequest/resolved`.

Subscription model: `thread/start` "automatically subscribes you to turn/item events for that
thread" (Verified). `thread/unsubscribe` unsubscribes the current connection and "can trigger
`thread/closed` after an inactivity grace period" (Verified). Together these imply that a thread
is loaded in memory independently of connections and that subscription is per connection
(Inferred). Whether several connections may subscribe to one thread simultaneously and
receive identical streams is **Unverified**.

### 3.4 Approvals (server-initiated requests)

| Claim | Source | Status |
|---|---|---|
| The server sends JSON-RPC **requests** to the client for approvals, e.g. `item/commandExecution/requestApproval`; the turn pauses until the client answers. Order: `item/started` (pending item) then the approval request, then client response, then `serverRequest/resolved`, then `item/completed` with status `completed`, `failed` or `declined`. | S1, S2 | Verified |
| Request payload includes `itemId`, `threadId`, `turnId`, optional `reason`, `command`, `cwd`, `commandActions`, `proposedExecpolicyAmendment`, `networkApprovalContext`, `availableDecisions`. | S2 | Verified |
| Command decisions: `accept`, `acceptForSession`, `decline`, `cancel`, or accept-with-execpolicy-amendment. File-change decisions: `accept`, `acceptForSession`, `decline`, `cancel`. | S2 | Verified |
| Core policies: `AskForApproval` = `untrusted` / `on-request` / granular / `never`; `SandboxPolicy` = `danger-full-access` / `read-only` / `external-sandbox` / `workspace-write` (with writable roots and network flag). | S4 | Verified |
| For the managed "human command" checkpoint: "Pending prompts use the normal approval replay flow when a capable client reconnects. With no capable connection when approval is requested, the command is rejected." | S3 | Verified |
| Whether ordinary (non-checkpoint) pending approvals survive an app-server **process** restart. | n/a | **Unverified** (turn state appears to live in a loaded core thread; not confirmed) |

### 3.5 Persistence

| Claim | Source | Status |
|---|---|---|
| `codex-thread-store` defines a `ThreadStore` trait with local and in-memory implementations; other implementations may live outside the repo. | S5 | Verified |
| `LocalThreadStore` persists history as JSONL rollout files and queryable metadata in a SQLite state database "when available". | S5 | Verified |
| `thread/archive` moves the persisted JSONL log into an archived directory (and archives spawned descendant thread logs). | S2 | Verified |
| `thread/revert` removes a turn and all later turns from persistent history and "doesn't change local files". | S2 | Verified |
| There is a per-event sequence number and `after_sequence` replay cursor in the app-server protocol. | n/a | **Unverified** (not seen in S2/S3; history is paged via `thread/turns/list` and `thread/items/list`) |

### 3.6 Execution and sandbox

| Claim | Source | Status |
|---|---|---|
| `codex-exec-server` is a small JSON-RPC server for spawning and controlling subprocesses, with a Rust client (`ExecServerClient`) and a shared protocol module; launches carry `CODEX_THREAD_ID` and `CODEX_TOOL_CALL_ID` labels that "support correlation, not authorization". | S6 | Verified |
| Separate crates exist for platform sandboxes (`linux-sandbox`, `windows-sandbox-rs`, `bwrap`, `mxc-sandbox`, `sandboxing`) and exec policy (`execpolicy`, `execpolicy-rules`). | S9 | Verified (names only; behaviour not read) |

### 3.7 Client topologies

| Claim | Source | Status |
|---|---|---|
| Local IDE/desktop clients ship a platform-specific app-server binary pinned to a tested version and run it as a child process over stdio; some partners keep the client stable and point it at newer binaries relying on backward compatibility. | S1 | Verified |
| Codex Web: a worker runs the app-server inside a container; the browser talks to a backend over HTTP and SSE; state lives server-side so work continues when the tab closes. | S1 | Verified (as reported by the article summary) |
| Remote TUI: `codex app-server --listen ws://127.0.0.1:4500` plus `codex --remote ws://...` connects the terminal UI to an app-server on another machine. | S2 | Verified |
| Other integration surfaces: `codex mcp-server`, `codex exec` (non-interactive), a TypeScript SDK. | S1 | Verified (mentioned) |

### 3.8 Implementation stack

Workspace dependencies (S8, Verified): `tokio`, `axum` 0.8, `tokio-tungstenite`, `sqlx` (sqlite),
`ratatui` 0.30, `uuid`. The workspace patches `sqlx` and `tokio-tungstenite` to forks
(S8 lines 709-711). Architectural layering (S4, S7, S9, Verified): a core protocol crate
(`codex-protocol`, "SQ/EQ" submission/event queues) is distinct from the client-facing
`codex-app-server-protocol`, which **depends on** `codex-protocol`, `codex-rollout` and
other internal crates (S7 `Cargo.toml`). That is, the public wire crate is not standalone.

## 4. Observations that shape `craft`

1. **Harness/client split is the product.** Codex proves one agent runtime can serve IDE,
   desktop, web and TUI through one protocol. `craft` adopts this and also requires the runtime to
   outlive any client (PRD 1.2), which Codex's stdio child-process mode does not provide by itself
   (Inferred: stdio mode ties the server lifetime to the parent client process).
2. **Thread/Turn/Item maps directly to `craft` Session/Turn/Item.** Adopt the item lifecycle
   (`started`, `delta`, `completed`) and the rule that item events, not turn payloads, are the
   source of truth.
3. **Approvals as server requests tie decisions to a live connection.** Codex later added replay
   for the managed checkpoint case (S3), showing the pressure toward durable approvals. `craft`
   makes approvals durable resources from the start (ADR 0005).
4. **Per-connection `initialize` with capabilities** and **opt-out notification lists** are
   worth adopting: they solve capability negotiation and cheap client-side filtering.
5. **Overload and shutdown have explicit error codes** (`-32001`, `serverShuttingDown`).
   Adopt equivalent, documented codes.
6. **Weak-by-default remote auth** (unauthenticated non-loopback WebSocket during rollout) is a
   cautionary example. `craft` binds loopback/Unix socket by default and requires auth otherwise.
7. **`thread/shellCommand` bypasses the thread sandbox by design.** If `craft` offers a
   user-initiated shell, it must still go through the permission broker and audit log (PRD 34.5).
8. **Public wire crate depending on internal crates** couples wire evolution to internals.
   `craft-protocol` is standalone (ADR 0007).
9. **Dual store (JSONL history + SQLite metadata)** is a pragmatic split, but gives two sources
   of truth to reconcile. `craft` uses one transactional store (ADR 0006).

## 5. Unverified or not examined

- Internal state machine of turn execution and approval waiting; behaviour on process crash.
- Multi-connection fan-out semantics for one thread (Section 3.3).
- Rate limiting, idempotency keys, and request deduplication (none seen in S2).
- Any event cursor or gap detection mechanism.
- The Codex SDK and `codex mcp-server` session semantics beyond the article's description that
  MCP-server mode has "limited session semantics" (S1 summary; Unverified in source).
- Behaviour of the Codex Web backend beyond the article.
