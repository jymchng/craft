# Protocol architecture

> Target design; `craft-protocol`, `craft-server` and `craft-client` are **planned**. Decision
> record: ADR 0005. Detailed per-method schemas will live in `docs/api/` once the protocol
> crate exists. Method names below follow PRD 9.3-9.4 plus a small number of proposed
> additions, each marked *(proposed)*.

## 1. Goals and constraints

1. One public protocol for every client; the TUI has no privileged path (AGENTS 2.4).
2. Domain command model independent of transport (PRD 9.2).
3. Standalone wire contract: `craft-protocol` has no `craft-*` dependencies (ADR 0007).
4. Internal types never serialised as public contract (CLAUDE 10); a mapping layer in
   `craft-server` converts between domain and protocol types.
5. Reconnection and replay are first-class (ADR 0003).

## 2. Layering

```mermaid
flowchart TB
    subgraph CLIENT["Client side"]
        APPC["TUI, CLI, web, mobile, IDE, scripts"]
        SDK["craft-client typed API: connection, auth, reconnect, replay, idempotency keys (planned)"]
    end
    subgraph WIRE["Wire contract"]
        PROTO["craft-protocol: envelope, method params and results, event payloads, errors (planned)"]
    end
    subgraph SERVER["craft-server (planned)"]
        T["Transport adapters: WS, HTTP, SSE, Unix socket, named pipe"]
        S["Session layer: auth, initialize, capabilities, subscriptions, rate limits"]
        M["Mapper and router: protocol DTO to application calls"]
    end
    APP["craft-application services (planned)"]

    APPC --> SDK --> T
    SDK --- PROTO
    T --> S --> M --> APP
    M --- PROTO
```

## 3. Transports

| Transport | Framing | Used for | Auth | Notes |
|---|---|---|---|---|
| Unix domain socket (Linux, macOS) | HTTP/1.1 Upgrade to WebSocket, one JSON-RPC message per text frame; plain HTTP also served on the same socket | Local TUI, CLI, local tools | File permissions (mode 0600, owned by user) plus peer credentials check | Default local transport |
| Named pipe (Windows) | Newline-delimited JSON, one JSON-RPC message per line | Local clients on Windows | Pipe ACL for the current user | Same messages as WS |
| WebSocket over TCP | One JSON-RPC message per text frame | Remote and browser clients, remote workers | Bearer token in `Authorization` header (or subprotocol), TLS required off loopback | `Origin` allowlist enforced for browser clients |
| HTTP | `POST /rpc` (JSON-RPC envelope, single or batch) and `POST /rpc/{method}` (params body, result or error body) | Scripts, simple clients, serverless integrations | Bearer token | Request/response only; no server-initiated messages |
| SSE | `GET /events?session_id=...&after_sequence=...`; SSE `id` = sequence, honours `Last-Event-ID` | Browsers, curl, one-way streams | Bearer token | Replay then live, same handoff as WS |

Rules:

- The protocol does **not** require WebSocket for any request/response operation.
- Network listeners default to loopback or Unix socket only. Binding a non-loopback address
  requires configured authentication and TLS (or an explicit insecure override logged as a
  warning); there is no unauthenticated remote default (contrast with Codex's rollout-period
  behaviour for non-loopback WebSocket listeners, Verified in `docs/research/codex-architecture.md`).
- Tokens never appear in URLs or logs.
- Maximum message size, batch size and concurrent in-flight requests per connection are
  advertised in `system.initialize` results.

## 4. JSON-RPC envelope

Strict JSON-RPC 2.0, including the `"jsonrpc":"2.0"` member (ADR 0005 rejects Codex's
header-less variant to keep standard clients usable).

```json
{ "jsonrpc": "2.0", "id": "c-17", "method": "turn.start",
  "params": { "session_id": "...", "input": [{ "type": "text", "text": "Run tests" }],
              "idempotency_key": "0198..." } }
{ "jsonrpc": "2.0", "id": "c-17", "result": { "turn_id": "...", "sequence": 412 } }
{ "jsonrpc": "2.0", "id": "c-18", "error": { "code": -32006, "message": "version conflict",
  "data": { "code": "version_conflict", "retryable": false, "current_version": 9 } } }
{ "jsonrpc": "2.0", "method": "event.notify",
  "params": { "subscription_id": "...", "session_id": "...", "event": { "sequence": 413 } } }
```

- Request ids are strings or integers chosen by the sender; correlation ids for tracing travel in
  `params._meta.correlation_id` (optional) and are echoed in events.
- Notifications have no id and never get a response.
- Server-to-client **requests** use the same envelope with server-chosen ids. They are limited to
  connection-scoped interactions (`client.ping`, capability probes, optional `permission.prompt`
  convenience; see ADR 0005 item 7).
- Unknown fields in params, results and events are ignored by receivers (forward compatibility).

## 5. Connection lifecycle and handshake

```mermaid
sequenceDiagram
    participant C as Client
    participant T as Transport
    participant S as Session layer
    participant A as Application

    C->>T: connect (Unix socket, or WS with Authorization)
    T->>T: authenticate credentials (before any JSON-RPC)
    alt authentication fails
        T-->>C: close with 401 or protocol error unauthenticated
    else ok
        C->>S: system.initialize (client_info, protocol_versions, capabilities)
        S-->>C: result (protocol_version, server_capabilities, limits, client_id, log_epoch hints)
        C->>S: initialized notification
        C->>S: session.attach (session_id, mode, after_sequence)
        S->>A: attach and read snapshot and replay
        S-->>C: result (attachment_id, snapshot_sequence)
        S-->>C: event.notify (replay then live)
        C->>S: event.ack (sequence)
    end
    Note over C,S: Any method before initialize returns not_initialized
```

`system.initialize` params:

| Field | Meaning |
|---|---|
| `client_info` | `{name, title?, version, client_type}` where `client_type` is one of `tui`, `web`, `mobile`, `desktop`, `ide`, `cli`, `sdk`, `automation` (PRD 10.2) |
| `protocol_versions` | Supported versions, e.g. `["1.0", "1.1"]` |
| `capabilities` | Client capabilities, section 6 |
| `opt_out_notifications` | Exact notification method or event type names the client does not want pushed (idea adopted from Codex `optOutNotificationMethods`, Verified) |
| `client_id` | Optional stable id from a previous connection to resume presence and ack position |

## 6. Capability negotiation

Both sides declare capabilities; each side may use only what the peer declared.

| Client capability | Effect |
|---|---|
| `streaming_deltas` | Receives `item.delta` pushes; else only completed items |
| `rich_diffs` | Receives structured diffs; else unified text |
| `images`, `audio_input`, `file_upload` | Enable corresponding item types and methods |
| `interactive_approval` | May receive the optional `permission.prompt` request |
| `experimental` | May call methods marked experimental |
| `reconnect_with_cursor` | Client persists cursors across restarts |

| Server capability | Effect |
|---|---|
| `replay`, `snapshots` | Cursor and snapshot support (required in v1) |
| `transports` | Available transports and endpoints |
| `limits` | `max_message_bytes`, `max_batch`, `max_replay_page`, `max_inflight_requests`, `idempotency_ttl` |
| `features` | Optional methods such as `workspace.snapshot`, `process.signal` |
| `experimental` | Experimental surface available |

Experimental methods use the `experimental.` prefix in their name and are rejected unless the
client declared `experimental` (same gating idea as Codex `experimentalApi`, Verified).

## 7. Method catalogue

Mutating methods accept `idempotency_key`. Methods marked *(cond)* accept `expected_version`.
Read methods are safe to retry.

| Namespace | Methods | Notes |
|---|---|---|
| `system` | `system.initialize` *(proposed)*, `health`, `info`, `version`, `capabilities`, `shutdown` | `shutdown` requires admin scope |
| `auth` *(proposed)* | `auth.pair.create`, `auth.pair.redeem`, `auth.token.create`, `auth.token.revoke`, `auth.whoami` | Pairing codes are single use and short lived (idea from OpenCode, Verified) |
| `client` | `client.list`, `client.ping` (server-initiated), `client.set_presence` | Presence is informational |
| `project` | `create`, `get`, `list`, `update`, `delete` | |
| `workspace` | `create`, `get`, `list`, `update`, `delete`, `snapshot`, `restore` | |
| `session` | `create`, `get`, `list`, `update` *(cond)*, `archive`, `unarchive`, `fork`, `attach`, `detach`, `resume`, `interrupt`, `cancel`, `terminate`, `subscribe`, `unsubscribe` | `get` can return a snapshot; `fork` accepts `from_turn_id`; `attach` creates an attachment (with a mode) plus an event subscription; `subscribe` creates a subscription without an attachment (for dashboards watching many sessions) |
| `turn` | `start`, `get`, `list`, `interrupt`, `cancel`, `steer` | `start` returns on enqueue with a turn handle; completion is observed through events (idea from OpenCode `prompt`/`wait`, Verified) |
| `item` | `get`, `list` | Paged reads |
| `event` | `list` (paged read without subscription), `ack` | Subscription is `session.subscribe` |
| `permission` | `list`, `get`, `approve`, `reject`, `update_policy` | Decisions are durable mutations (ADR 0005 item 7) |
| `runtime` | `get`, `list`, `restart`, `stop`, `inspect` | |
| `agent` | `list`, `get`, `spawn`, `delegate`, `cancel`, `inspect` | See `orchestration.md` |
| `process` | `list`, `get`, `start`, `stop`, `restart`, `signal`, `logs` | `logs` pages by byte offset |
| `provider`, `model` | `list`, `get`, credential management | Secrets are write-only |
| `skill`, `workflow`, `artifact` | list/get/run/read | Wave 6 |
| `worker` *(proposed)* | `register`, `heartbeat`, `claim`, `append_events`, `update_tool_execution`, `request_approval`, `complete_turn`, `release` | Privileged listener and scope; not in the public SDK; every call carries the fencing token |

Notifications from server to client:

| Notification | Payload |
|---|---|
| `event.notify` | `{subscription_id, session_id, event}` for durable events |
| `presence.changed` | Ephemeral; not sequenced |
| `system.notice` | Maintenance, `shutting_down` warning |

## 8. Errors

JSON-RPC reserved codes keep their meaning (`-32700`, `-32600`, `-32601`, `-32602`, `-32603`).
`craft` codes use the server-defined range. Every error has `data.code` (stable string),
`data.retryable` and optional `data.retry_after_ms`.

| Code | `data.code` | Retryable | Meaning |
|---|---|---|---|
| -32001 | `overloaded` | yes, with backoff | Ingress queue full (analogous to Codex's documented `-32001`, Verified) |
| -32002 | `not_initialized` | no | Method before `system.initialize` |
| -32003 | `unauthenticated` | no | Credentials missing, invalid or expired |
| -32004 | `permission_denied` | no | Authenticated but not authorised for the resource or attachment mode |
| -32005 | `not_found` | no | Unknown resource or no visibility |
| -32006 | `version_conflict`, `already_resolved`, `session_busy`, `duplicate_in_flight` | depends | Optimistic concurrency and state conflicts |
| -32007 | `cursor_invalid`, `cursor_expired`, `cursor_unavailable` | no (recover via snapshot) | ADR 0003 |
| -32008 | `shutting_down` | yes, after restart | Graceful shutdown rejecting new work (cf. Codex `serverShuttingDown`, Verified) |
| -32009 | `unsupported_version` | no | No common protocol version |
| -32010 | `lease_lost` | no | Worker fencing token stale (worker namespace) |
| -32011 | `invalid_state` | no | Invalid session/turn/approval state transition |
| -32012 | `rate_limited` | yes | Per-principal rate limit |
| -32013 | `cancelled`, `timeout` | maybe | Request cancelled or exceeded deadline |
| -32014 | `payload_too_large` | no | Message exceeds advertised limit |

Error messages never include secrets or full file contents.

## 9. Idempotency, concurrency and pagination

- **Idempotency**: `idempotency_key` (client-generated UUID v7) on every mutating request.
  The server stores `(principal, method, key) -> result digest and result` for
  `idempotency_ttl` (tentative default 24 hours). A repeated key with identical params returns the
  original result; with different params returns `invalid_params`. An identical request still
  in flight returns `duplicate_in_flight` (retryable). This covers duplicate command
  protection (AC-019).
- **Optimistic concurrency**: mutable resources carry `version`; `update` and similar accept
  `expected_version`. Conflicts return `version_conflict` with the current version.
- **Pagination**: list methods take `limit` and an opaque `cursor`, and return `next_cursor`;
  cursors are stable under inserts (keyset pagination on `(created_at, id)`). Event
  history uses numeric `after_sequence`, not an opaque cursor (section 6 of
  `event-architecture.md`).
- **Cancellation**: `$/cancel`-style cancellation is provided as `system.cancel_request {id}`
  *(proposed)*; domain-level cancellation is `turn.interrupt`/`turn.cancel`, both idempotent.

## 10. Versioning and compatibility

| Mechanism | Rule |
|---|---|
| Protocol version `major.minor` | Negotiated in `system.initialize`; highest common version wins |
| Minor | Additive only: new methods, optional params, new event types, new error `data.code` values |
| Major | Breaking change; servers may support two majors during a migration window |
| Event `schema_version` | Per event type; consumers handle unknown versions by treating payload as opaque and still advancing the sequence |
| Unknown event types | Surfaced to clients as `{event_type, payload}` unchanged; clients ignore what they cannot render |
| Deprecation | Deprecated methods keep working for a documented window (proposed: at least two minor versions) and are flagged in `system.capabilities` |
| Persisted events | Old events remain readable forever or via documented upcasters; replay compatibility is tested with recorded fixtures |
| Schema artifacts | JSON Schema exported from `craft-protocol` in CI per version, similar in spirit to Codex's per-version schema generation (Verified); OpenAPI for the HTTP mapping generated from the same types |

Compatibility tests (required): serialisation round trips, golden JSON fixtures per version,
old-client/new-server and new-client/old-server handshakes, unknown-field tolerance, and replay
of events recorded at earlier schema versions.

## 11. Rate limiting and abuse controls

Per-principal token bucket for requests, per-connection caps for in-flight requests and open
subscriptions, maximum message and replay sizes, idle timeouts with `client.ping`, and bounded
outbound queues (`event-architecture.md` section 5). Limits are surfaced in `system.initialize`.

## 12. Authentication and authorization (protocol view)

| Concern | Design |
|---|---|
| Authentication | Local Unix socket and pipe: OS identity. Remote: bearer tokens issued by `auth.token.create` or pairing flow; tokens stored hashed; revocable |
| Authorization | Principal x resource x action evaluated in application services (not transports). Attachment modes `observer`, `controller`, `approver`, `admin` (see `multi-client-architecture.md`) |
| Browser clients | `Origin` allowlist; tokens in headers or a short-lived WS ticket, never in query strings |
| Workers | Distinct credentials and listener scope; `worker.*` calls require a registered `worker_id` and valid fencing token (ADR 0004) |
| Audit | Authentication outcomes and permission decisions are recorded as events or audit rows |

Full threat analysis is in `security.md` (maintained elsewhere).

## 13. SDK responsibilities (`craft-client`)

Connection management and transport selection; authentication; `system.initialize`; typed
request and event types re-exported from `craft-protocol`; automatic reconnection with
exponential backoff and jitter; cursor persistence per subscription; deduplication by
sequence; idempotency key generation and reuse on retry; cancellation; error mapping. The TUI
and CLI use only this crate, which is the proof that the protocol suffices (AC-014, AC-017).

## 14. Open questions

1. Whether `permission.prompt` is worth shipping in v1 or deferred (durable events alone suffice).
2. Whether to publish an OpenAPI description for the HTTP mapping in v1 or only JSON Schema.
3. Compression and binary framing for large replays (deferred; measure first).
