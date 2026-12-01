# Research: OpenCode architecture

Research snapshot: 2026-12-01. Scope: OpenCode as a reference for `craft` (PRD section 2.2).
Claims are tagged **Verified** (seen in a fetched doc or source file; source ID given),
**Inferred**, or **Unverified**, as in `codex-architecture.md`.

## 0. Important versioning caveat

OpenCode has two generations visible today:

- **V1**: the Hono/Bun server with `GET /event` SSE, in-memory bus, JSON-file storage.
  Inspected from source at tag `v1.0.0`.
- **V2**: the current documentation and `main`/`dev` source: an Effect-based "HttpApi" server
  under `/api/*`, SQLite-backed storage, a durable session event log, and a new permission
  model. The `@opencode/server` package version read was `2.4.3`.

The public docs at `opencode.ai/docs/` describe V2. The path `opencode.ai/v1/docs/server/`
redirected to the V2 API reference when fetched, so V1 documentation was **not** read directly;
V1 behaviour below comes from V1 source. Tags below say which generation a claim belongs to.

## 1. Sources

| ID | Source | Reached | Notes |
|---|---|---|---|
| O1 | https://opencode.ai/docs/ | yes | Product overview. Does not explain TUI/server relationship. |
| O2 | https://opencode.ai/docs/server/ (redirects to `/docs/api`) | yes | V2 HttpApi reference, about 350 K chars; read through the Events, Sessions, Permissions and Session-log sections. 195 operations, 561 schemas, OpenAPI 3.1.0 at `/docs/openapi.json`. |
| O3 | https://opencode.ai/docs/permissions/ | yes | V2 permission model. |
| O4 | https://opencode.ai/docs/agents/ | yes | V2 agents and subagents. |
| O5 | https://opencode.ai/docs/providers/ | yes | V2 provider config. |
| O6 | https://opencode.ai/docs/sdk/ | yes | V2 SDK. |
| O7 | https://opencode.ai/docs/cli/ | yes | CLI options; `serve`, `web`, `attach` not documented on this page. |
| O8 | https://github.com/anomalyco/opencode and GitHub REST metadata | yes | MIT licence, TypeScript, package list. `github.com/sst/opencode` answers HTTP 301 (repo moved). |
| O9 | `packages/opencode/src/server/server.ts` @ `v1.0.0` | yes | V1 server: Hono, routes, SSE. |
| O10 | `packages/opencode/src/permission/index.ts` @ `v1.0.0` | yes | V1 permission state. |
| O11 | `packages/opencode/src/storage/storage.ts` @ `v1.0.0` | yes | V1 storage. |
| O12 | `packages/opencode/src/bus/index.ts` @ `v1.0.0` | yes | V1 event bus. |
| O13 | GitHub directory listings: `packages/`, `packages/core/src`, `packages/core/src/database`, `packages/core/src/session`; `packages/process-daemon/README.md`; `packages/server/package.json` | yes | File names only for core listings; semantics Inferred. |
| O14 | Web search result for "opencode serve" | yes | Secondary only. Search summary said V1 docs mention `OPENCODE_SERVER_PASSWORD` basic auth, `/doc`, `/event`, `/global/event`. Not confirmed from a primary source. |

## 2. Repository shape (O8, O13)

Verified: MIT, TypeScript monorepo (Bun, Turbo). Packages include `server`, `core`, `sdk`,
`protocol`, `tui`, `cli`, `cli-rs`, `desktop`, `app`, `ui`, `plugin`, `process-daemon`,
`effect-drizzle-sqlite`, `httpapi-codegen`.

`packages/core/src` (names only): `session/`, `permission/`, `provider.ts`, `models-dev/`,
`bus.ts`, `event/`, `database/` (with `sqlite.bun.ts`, `sqlite.node.ts`, `sqlite.workerd.ts`,
`migration/`, `v1-migration.ts`), `snapshot.ts`, `worktree/`, `workspace/`, `mcp/`, `skill/`,
`pty/`, `persistent-pty/`, `automation/`, `job/`. Inferred: V2 persists sessions in SQLite and
ships a migration path from V1 JSON files; `session/projector.ts` suggests events are projected
into read models (event-sourcing-like); `session/subagent-depth.ts` suggests a recursion limit
on subagents. None of these behaviours were read.

## 3. Server/client split

| Claim | Source | Gen | Status |
|---|---|---|---|
| `opencode` can run as TUI, desktop app or web app; Docker images run the server in a container; `opencode pair` produces a one-time link that expires after 5 minutes. | O1 | V2 | Verified |
| Server exposes an HTTP API: sessions CRUD, fork, move, agent/model switching, `interrupt`, `background`, `compact`, `shell`, `command`, messages, diffs, filesystem read/list/find, models/providers, MCP, forms. | O2 | V2 | Verified |
| `POST /api/session/{id}/prompt` "queues a user message and starts the agent. It returns once queued, not when the agent finishes." `POST .../wait` blocks until the agent stops. `GET /api/session/active` lists sessions with a running agent. | O2 | V2 | Verified |
| `POST .../interrupt`: "Stop the session's agent if it is running in this server process." | O2 | V2 | Verified (implies execution ownership is tied to a server process) |
| Auth: `POST /api/pair` creates a short-lived single-use pairing code; `GET /auth/connect/{code}` yields a session cookie (browsers) or a session token used as the password (JSON clients); invalid credentials give 401. | O2 | V2 | Verified |
| `opencode --standalone` runs a private server; `opencode --server http://localhost:4096` connects to a specific server; `opencode service start` starts a shared background service. | O7 | V2 | Verified |
| V1 server is Hono on Bun, `Bun.serve({idleTimeout: 0})`, OpenAPI 3.1.1 generated at `/doc`, with CORS middleware and no authentication middleware seen in `server.ts`. | O9 | V1 | Verified |
| V1 routes include `/session`, `/session/:id/message`, `/session/:id/abort`, `/session/:id/fork`, `/session/:id/revert`, `/session/:id/permissions/:permissionID`, `/session/:id/children`, `/event`, `/config`, `/agent`, `/mcp`, `/lsp`, `/file`, `/find`. | O9 | V1 | Verified |
| V1 basic-auth via `OPENCODE_SERVER_PASSWORD`. | O14 | V1 | **Unverified** (search snippet only) |
| TUI is itself a client of the server (same process split as Codex). | O1, O9 (`/tui/publish` route) | both | Inferred; O1 does not state the relationship |
| `SessionBusyError` (HTTP 409) exists on revert and related session operations. | O2 | V2 | Verified |

## 4. Events

| Claim | Source | Gen | Status |
|---|---|---|---|
| `GET /event` streams every bus event over SSE: first a `server.connected` event, then `Bus.subscribeAll` events written directly to the stream; unsubscribe on abort. No sequence number, no replay. | O9 | V1 | Verified |
| The V1 bus is an in-memory per-instance subscription map with typed event definitions (`Bus.event(type, zod)`). | O12 | V1 | Verified |
| `GET /api/event`: events across all server locations, optional `types` filter, first event `server.connected`. Documented as "Volatile by contract: a slow consumer overflows and fails the stream, and events during disconnection are missed." Event families include `session.*` (e.g. `session.created`, `session.text.delta`, `session.tool.called`), `permission.asked`/`permission.replied`, `pty.*`, `shell.*`, `filesystem.changed`. | O2 | V2 | Verified |
| `GET /api/experimental/session/{id}/log`: "Experimental durable session event log. Reads events after an exclusive aggregate sequence and continues with live events when follow=true." Query params `after` (sequence) and `follow`. | O2 | V2 | Verified |
| PTY connections replay from an output offset `cursor`; experimental "space" subscriptions take a saved cursor, deliver catch-up changes in revision order and emit `experimental.space.resync` when a client cannot resume. | O2 | V2 | Verified |

Takeaway: OpenCode V1 used an ephemeral broadcast bus; V2 split delivery into a **volatile
live stream** and a **durable, cursor-addressed per-session log**. This is the same split
`craft` requires (PRD 34.3) and arrived at it independently. The durable log is still marked
experimental (Verified from the route path), and V2 documents resync semantics only for
"space" subscriptions, not for the session log (the page did not describe an invalid-cursor
behaviour; Unverified).

## 5. Sessions, agents, subagents

| Claim | Source | Gen | Status |
|---|---|---|---|
| Agents are `primary`, `subagent` or `all`. Built-ins: `build` (primary), `plan` (primary, no normal edits), `general` (subagent; "cannot launch more subagents"), `explore` (subagent, read-only). Hidden maintenance agents: `compaction`, `title`, `summary`. | O4 | V2 | Verified |
| Subagents run via the `subagent` tool, each in its own **child session** with fresh context; "Subagents always run in the background. The parent receives a report when a child goes idle and again after each later round of work." The parent's `subagent` permissions control which agents it may launch. | O4 | V2 | Verified |
| V1 exposes `/session/:id/children`. | O9 | V1 | Verified |
| `GET /api/session/{id}/context` returns "all messages after the last compaction"; `POST .../compact` summarises. Diff API groups changes by "turn" (first prompt after idle until next idle marker; steered prompts join the same turn). | O2 | V2 | Verified |
| Session sharing exists in V1 (`/session/:id/share`). | O9 | V1 | Verified (route only) |
| Subagent recursion bound (`subagent-depth.ts`). | O13 | V2 | Inferred from a file name |

## 6. Permissions

V2 (O3, Verified):

- Rule = `{action, resource, effect}` with effect `allow` | `deny` | `ask`; no match means ask.
- Patterns: `*` matches zero or more characters including `/`; `?` one character; whole-value match.
- **Last matching rule wins**. For multi-resource operations any `deny` denies, else any `ask` asks.
- Per-agent rules append after global rules; `policies` can hard-deny but never grant, and
  managed policies override project config.
- Actions: `read`, `edit`, `glob`, `grep`, `shell`, `execute`, `subagent`, `skill`, `question`,
  `webfetch`, `websearch`, `external_directory`, MCP `<server>_<tool>`.
- Replies: `once`, `always` (saves patterns for the project), `reject` (rejects all pending
  requests in the session). "Saved approvals never override a configured `deny`."
- API: `GET /api/permission/request`, `POST /api/session/{id}/permission/{requestID}/reply`,
  saved permissions CRUD (O2).
- `POST /api/location/reload` "rebuild all locations and cancel pending permissions and forms"
  (O2): pending permissions are cancelled on reload.

V1 (O10, Verified): pending permissions are held in an in-memory map of promise
resolvers per session; on instance disposal every pending entry is **rejected**. Events:
`permission.updated`, `permission.replied`. Approved patterns are kept in memory per session.
So V1 pending approvals do not survive restart. Whether V2 persists *pending* (as opposed to
*saved*) permission requests is **Unverified**.

## 7. Provider abstraction (O5, Verified)

- Provider/model catalog sourced from models.dev; each provider has a runtime `package`
  (native packages for OpenAI, Anthropic, Google, Azure, Bedrock, OpenRouter, and a generic
  `openai-compatible` package with `settings.baseURL`).
- Per-provider/model `headers`, `body`, `capabilities`, `cost`, `limit`, `variants`.
- Credentials via env var names, saved API-key accounts, or delegated sign-in (Claude Code
  login, Azure CLI, Google ADC, AWS chain, GitHub device OAuth).
- Not stated on the page: the underlying SDK (Inferred from file names `aisdk.ts`,
  `aisdk-native.ts` in O13 that an AI-SDK layer is used; Unverified).

## 8. SDK (O6, Verified)

`@opencode/sdk`: `OpenCode.create()` assembles the server **in process** and routes API calls
through its router in memory ("opens no HTTP listener"); `opencode.events.subscribe()` returns
an `AsyncIterable`; sessions via `opencode.sessions.create({location})` and
`opencode.sessions.prompt({sessionID, text})`; customization through plugins. The SDK page does
not describe an HTTP-client mode (Unverified whether a separate remote client exists; a
`packages/client` directory exists, O13).

## 9. Persistence

- V1 (O11, Verified): JSON files on disk under a `storage` directory, with a numbered migration
  list and file locks (`Lock`). No transactional multi-record guarantees visible.
- V2 (O13, Inferred): SQLite via Drizzle (`schema.sql.ts`, `migration/`, runtime variants for
  Bun, Node and workerd), with `v1-migration.*` for importing JSON storage.

## 10. Process execution

`packages/process-daemon` (O13, Verified from its README): an experimental PTY service using
`portable-pty`; each terminal has isolated blocking I/O and actor threads; every daemon has one
owner connection and "losing the owner connection stops the daemon and its terminals" unless the
owner first hands off. A V2 `background` session operation exists (O2). Whether agent shell
commands run through this daemon is Unverified.

## 11. Observations that shape `craft`

1. **Evolution validates the split**: V1 ephemeral bus to V2 volatile stream plus durable
   sequenced log. `craft` starts at the V2 end state and makes the log mandatory.
2. **Command/queue semantics**: `prompt` returns on enqueue, with a separate wait/interrupt. Adopt
   (async turn submission returns a turn handle; completion is observed via events).
3. **Execution tied to a server process** ("if it is running in this server process") and
   **pending approvals cancelled on reload / lost on restart** are exactly the failure modes
   PRD 3.2/16.7 forbid. `craft` uses leases and persisted approvals.
4. **Permission DSL is worth adopting in spirit**: `{action, resource, effect}`, last-match-wins,
   deny-overrides for multi-resource operations, saved approvals never override deny, per-agent
   append-only layering. `craft` adds explicit scopes (session/project/workspace), expiry and
   audit.
5. **Subagents as child sessions** with background execution and report-back match PRD 14.
   `craft` additionally requires budgets, depth limits and durable delegation records.
6. **Volatile-by-contract stream** is honest and simple; `craft` keeps a volatile fast path but
   guarantees recovery from the durable log.
7. **Pairing-code auth** for browser/mobile clients is a usable UX pattern for `craft` remote
   attachment (see `multi-client-architecture.md`).
8. **TypeScript/Effect runtime** means no direct code reuse; only design ideas transfer.

## 12. Unverified or not examined

- V1 documented auth; V2 server startup flags (`opencode serve`), CORS and password settings.
- Whether V2 persists pending permission requests and forms.
- Replay behaviour for invalid or compacted `after` sequence values in the session log.
- Session sharing implementation and privacy model.
- How the TUI process attaches to a shared service in V2 beyond the CLI flags in O7.
- Plugin sandboxing and failure isolation.
