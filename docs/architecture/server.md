# Server (`craft-server`)

`craft-server` is the transport, dispatch and authentication layer of the
daemon. It implements the public protocol ([docs/api](../api/protocol.md)) for
every client alike and owns **no** session state: it is composed over
`craft_application::services::Services`, and a connection is only a view.
Closing a connection never stops a session, a turn or a runtime (PRD 6.5, 34.2;
tested in `tests/events.rs`).

Dependencies: `craft-protocol` (wire types), `craft-application` (services and
ports), `craft-domain` (mapping), `craft-config`, `craft-observability`. It does
**not** depend on `craft-storage` or `craft-runtime`: the composition root
(`craft-daemon`) wires concrete adapters. Tests use `MemoryStore`.

## Components

```mermaid
flowchart LR
    subgraph clients
      TUI & Web & Mobile & SDK
    end
    TUI & SDK -- "unix socket (NDJSON)" --> UDS
    Web -- "WebSocket / SSE" --> HTTP
    Mobile -- "POST /rpc" --> HTTP
    subgraph craft-server
      UDS[transport::unix] --> SUP
      HTTP[transport::http<br/>axum] --> SUP[connection::supervisor]
      HTTP -- "POST /rpc" --> DISP
      SUP --> DISP[dispatch::Dispatcher]
      DISP --> H[dispatch::handlers::*]
      H --> MAP[mapping::*]
      SUP --> SUBS[connection::subscriptions]
      AUTH[auth: TokenStore, AuthContext]
      DISP --- AUTH
    end
    MAP --> SVC[application Services]
    SUBS --> SVC
    SVC --> PORTS[(ports: repos, event store)]
```

| Module | Responsibility |
|---|---|
| `server` | `ServerBuilder`, `Server::serve`, `ServerHandle`, ordered graceful shutdown |
| `transport::{http,ws,unix,pipe}` | Establish peer identity, adapt framing. No dispatch logic |
| `connection::supervisor` | One task tree per persistent connection: read loop, writer, keepalive, teardown |
| `connection::ctx` | `ConnectionCtx`: identity, negotiated capabilities, in-flight table, rate limiter, server-request table, subscriptions, owned tasks |
| `connection::outbound` | Bounded outbound queue (messages and bytes) |
| `connection::subscriptions` | `EventService` frames to `event.notify` batches and (for `streaming` connections) `stream.notify` |
| `connection::registry` | Presence registry and the live connection table |
| `dispatch` | `Dispatcher::handle`: the request lifecycle below |
| `dispatch::handlers::*` | One module per namespace: params to service call to DTO |
| `mapping::*` | Domain to wire mapping, one file per namespace. No domain struct reaches the wire |
| `error_map` | `ServiceError` to `RpcError` table, redaction, error ids |
| `auth` | `TokenStore`, `AuthContext`, audit |
| `status` | The implementation-status table that drives dispatch and docs |
| `ports` | `ProcessControl` (no application service backs process mutations yet) |

## Request lifecycle

`Dispatcher::handle(conn, request)`:

1. refuse while draining (`-32013`, `details.reason = "serverShuttingDown"`, retryable);
2. per-connection token-bucket rate limit (`-32010` with `retry_after_ms`) and
   in-flight limit;
3. resolve the method name (`-32601`), check `meta.protocol_version` against the
   negotiated version (`-32011`);
4. **authenticate before looking at params** (an anonymous caller learns nothing
   about parameter schemas): `-32001` for non-public methods; a token that was
   revoked since the connection authenticated closes the connection;
5. parse typed params (`Request::parse`, `-32602`);
6. `admin` methods require an administrator (`-32002`);
7. methods whose backing service does not exist answer the structured
   not-implemented error (`-32009`, `details.not_implemented = true`);
8. capability gating (`Method::required_capability`): `-32009` when not
   negotiated, `-32002` when the principal lacks the grant of the same name;
9. build the `Principal` (user, client id, grants from token scopes), pre-check
   session access for session-addressed methods (defence in depth; services
   authorize again);
10. `keyed` methods with an `idempotency_key` go through the `IdempotencyStore`
    (below);
11. the namespace handler runs, raced against `$/cancelRequest`
    (`-32012`); handlers are cancel-safe;
12. errors are mapped (`error_map`), the correlation id is echoed in
    `meta.correlation_id` and `error.data.correlation_id`, metrics and the
    tracing span (`component=server, method, session_id, correlation_id`) are
    recorded.

### Idempotency

`keyed` methods with `meta.idempotency_key`: scope = (principal, `rpc:<method>`),
key = client key, fingerprint = SHA-256 of the canonical (sorted-key) params.
First call executes and records its result; a duplicate returns the recorded
result with `meta.idempotent_replay = true`; same key with other params is
`-32006`; concurrent duplicates wait for the claimant (exactly one execution,
tested with 32 concurrent calls). A failed execution releases the key. Without a
key a keyed method executes once per call (the client then reconciles by reading
state, per `docs/api/requests.md`). Services that have their own durable
idempotency (`turn.start`) additionally receive the key.

### Error mapping

| Application error | Wire kind | Code | Retryable |
|---|---|---|---|
| `Authentication` | `authentication` | -32001 | no |
| `Authorization` | `authorization` | -32002 | no |
| `Validation` | `validation` | -32003 (`-32007` for a malformed list cursor) | no |
| `NotFound` | `not_found` | -32004 | no |
| `SessionConflict` | `session_conflict` | -32005 | no |
| `IdempotencyConflict` | `idempotency_conflict` | -32006 | no |
| `CursorInvalid` / `CursorExpired` | `cursor_invalid` / `cursor_expired` | -32007 / -32008 (typed details) | no |
| `Unsupported` | `unsupported_capability` | -32009 | no |
| `RateLimited` | `rate_limited` | -32010 | yes + `retry_after_ms` |
| `Unavailable` | `unavailable` | -32013 | yes + `retry_after_ms` |
| `Internal` | `internal` | -32603 | no |

Messages and details pass through the secret redactor and are length-bounded.
The cause of an internal error (SQL text, paths, OS errors) is logged server side
under a fresh `error_id`, returned in `details.error_id`; it is never sent.

## Transports

| Transport | Route | Notes |
|---|---|---|
| HTTP | `POST /rpc` | One request or notification per body; `Content-Type: application/json` required (415 otherwise); status mirrors the error kind (401, 403, 404, 429, 503...) but the body is always the JSON-RPC response. Capabilities for gated methods via the optional `X-Craft-Capabilities` header |
| WebSocket | `GET /ws` | One text frame per message; binary frames close with 1008 |
| SSE | `GET /sse/sessions/{id}/events` | `Last-Event-ID` (or `?after=`) = sequence to resume after. First event `subscribed`, then `event.notify` batches with `id: <through_sequence>`; `system.notice` as `notice`; with the `streaming` capability, `stream.notify` as `stream` (no `id:`) |
| Unix socket | configured path | Newline-delimited JSON, max line = frame limit |
| Named pipe | n/a | **Not implemented**: configuring `named_pipe` fails at startup with `Unsupported` (see `transport/pipe.rs`: needs a security descriptor and identity check that cannot be tested on Linux CI) |
| `GET /health` | | Public, no dispatch, 503 while draining |
| `GET /metrics` | | Prometheus text from the observability registry, administrator only |

Browser protections: an `Origin` header not in `allowed_origins` is refused
(403); on a loopback bind the `Host` must be a loopback name (DNS rebinding).
TLS termination is out of scope: put a reverse proxy in front of non-loopback
deployments (see [deployment/local.md](../deployment/local.md)).

## Authentication

* **Local owner**: unix-socket peers whose uid (`UnixStream::peer_cred`, no
  unsafe) equals the daemon owner uid (configurable); loopback TCP peers only
  when `AuthPolicy::LocalOwnerOnly`. Others are dropped before a byte is read.
  The local owner is a server administrator.
* **API tokens**: `ctk_<id>_<secret>`, 256 bits from the OS CSPRNG; only the
  SHA-256 of the secret is stored; verification is constant-time and does the
  same work for unknown ids; scopes (`admin`, or a grant name such as
  `transcript.read`, `debug.inspect`, `raw_payload.read`), expiry, revocation;
  the secret is returned **once** by `auth.token.create`; no scope escalation.
  Presented as `Authorization: Bearer` (authenticates HTTP requests and
  WebSocket/SSE connections up front) or as the `api_token` credential of
  `auth.authenticate`.
* Failures are answered with one coarse `-32001` after a uniform delay, audited
  (rate-limited log lines, no credential material) and counted.
* Revocation closes live connections authenticated with the token and is
  re-checked on every request.
* Session credentials (`Credentials::Session`) are an extension point and are
  rejected today; OAuth/OIDC will arrive as new credential types producing the
  same `AuthContext`.
* A non-loopback bind requires `allow_remote` **and** `AuthPolicy::Required`;
  the server refuses to start otherwise.

## Connections, limits and subscriptions

Every persistent connection runs under `connection::supervisor`: a writer task
draining a bounded queue, a read loop, and a `JoinSet` of request and bridge
tasks owned by the `ConnectionCtx`. Teardown is one bounded sequence (close the
transport, cancel and await tasks, deregister) and runs on every exit path.

Limits (`config::Limits`, all bounded): frame size (4 MiB), JSON depth (64),
in-flight requests (64), request rate (200/s, burst 400), outbound queue
(512 messages / 16 MiB), subscriptions per connection (32), connections (1024),
server-initiated requests (16 pending, 120 s timeout), ping 30 s / idle 90 s.
Oversize and binary frames close the connection; a full outbound queue closes it
as a slow consumer (WebSocket 1008).

**Subscription bridge.** `session.subscribe` registers with the hub, reads the
high watermark and answers `replayed_through`; a bridge task then writes
`event.notify` batches: `phase: replay` up to the watermark, an empty
`phase: live` marker, then live batches. Coverage is contiguous across filtered
and capability-withheld sequences, so clients detect gaps by
`after_sequence != previous.through_sequence`. The first notification waits for
the subscribe response to be queued (response gate), so it can never overtake
it. A hub-side overflow (`ResyncRequired`) is reported with a `system.notice`
(`kind = "resync_required"`, `after_sequence`) and the bridge ends: the client
re-subscribes from its cursor, or from `event.snapshot` on `cursor_expired`.
**Durable event payloads** are mapped, never passed through. `mapping::event_payload`
is the only way an event leaves the server (subscription bridge for live, replay and
SSE; `event.list` / `event.replay`; the recent events of `agent.inspect` and
`runtime.inspect`). It is exhaustive over the domain `EventPayload` (a new event type
does not compile until it has a wire payload) and produces the documented
`craft_protocol` payload type for each. Because those payloads carry the resource
("the turn after the change") while stored events are thin facts, the mapper loads
what a batch refers to: every distinct record **once per batch**, by primary key,
through the same mapping functions the `*.get` handlers use; events with
self-contained payloads cost no read, and events a client may not receive are
filtered out before mapping. A record that no longer exists is rebuilt from the
event's own fields; an event that cannot be represented at all is an internal error
for that event (skipped and counted on a live subscription as
`rejected_frames_total{reason="event_unmappable"}`), never a leaked stored payload.
Each subscription bridge maps independently (N subscribers, N loads); sharing the
mapped batch across subscribers of a session is a possible later optimisation.
`tests/event_conformance.rs` pushes a sample of every event type through the real
paths and decodes it as the documented type.

**Ephemeral stream updates** (token deltas, tool and process output, agent
progress) have no place in the sequenced `event.notify`. A connection that
negotiated `streaming` subscribes with ephemeral frames included; the bridge maps
each hub frame to a `StreamUpdate` (`mapping::stream`) and writes them as
`stream.notify`, interleaved with the durable batches in hub order and never
before the live switch marker. They are **droppable**
(`ConnectionCtx::send_droppable`): they may use at most half of the outbound
queue, and when that half is full the notification is dropped, counted
(`craft_server_stream_updates_total{outcome}`) and the next update of each
affected entity is sent with `gap: true`. While that half is full the bridge
drops updates before mapping or serializing them, so a slow client costs no CPU
for output it will not receive. A slow consumer of stream updates is never
disconnected; only durable traffic can close a connection as slow. Over
SSE they are `event: stream` without an `id:`. No sequence number is ever
ephemeral and stream updates never move a cursor (ADR 0015).

**Server-initiated requests.** `ConnectionCtx::request_client` sends
`permission.request` / `input.request` / `client.ping` with capability gating, a
bounded pending table and a timeout (then `$/cancelRequest`). An answer is never
authoritative: approvals stay `pending` until decided through
`permission.approve/reject`. Wiring `permission.requested` events to
`request_client` is the daemon's approval notifier (not in this crate yet).

**Presence** (`client.list`, `client.update_presence`, `presence.notify`) is
informational: entries appear on hello, update on traffic, disappear on close or
`client.bye`.

## Shutdown

`ServerHandle::shutdown(deadline)` (also triggered by `system.shutdown`), bounded
and idempotent:

1. stop accepting, mark draining (new requests: `-32013 serverShuttingDown`);
2. `system.notice {kind: "shutting_down"}` to every bidirectional connection;
3. wait for in-flight requests (up to the deadline);
4. stop the outbox relay (which drains committed events) and the approval sweeper;
5. close all connections (WebSocket 1001), await supervisors; tasks still
   running at the deadline are aborted (`ShutdownReport.tasks_remaining` is
   asserted to be 0);
6. remove the unix socket file.

Sessions, turns and runtimes are untouched; clients reconnect and resume from
the durable log (tested across a server restart on the same store).

## Observability

Metrics (`craft_server_*`): `requests_total{method,status}`,
`request_duration_seconds{method}`, `active_connections{transport}`,
`connections_total{transport}`, `auth_failures_total{reason}`,
`subscriptions_active`, `subscription_backlog_events`, `event_batches_total{phase}`,
`slow_consumers_total{kind}`, `rejected_frames_total{reason}`. Labels are closed
sets; ids are never labels. Registered in the registry passed to the builder
(default: the observability catalog) and exposed at `GET /metrics`.
