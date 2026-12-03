# craft protocol

The public, UI-independent, versioned client-server contract of craft. Every
client (TUI, CLI, web, mobile, IDE, SDK, automation) uses exactly this protocol;
none has privileged access (PRD 9, 10, AC-014, AC-017).

* Rust types: the standalone crate `craft-protocol` (no `craft-*` dependencies, no
  async runtime). Third-party clients need not link it: this documentation and the
  golden fixtures in `crates/craft-protocol/tests/fixtures` are sufficient.
* Companion documents: [requests.md](requests.md) (method reference),
  [events.md](events.md) (events, replay, ordering), [errors.md](errors.md),
  [compatibility.md](compatibility.md),
  [debugging-and-replay.md](debugging-and-replay.md) (transcript, inspection,
  replay and diagnostic-export flows).

## Design rules

1. The protocol is **independent of the transport and of any UI**. The domain
   command model is the same over every transport.
2. Wire types are **independent DTOs**, never internal domain structs.
3. Session state is **durable and server-owned**. A connection is not a session;
   disconnecting never stops anything (PRD 34.2). Clients are presentation layers
   and never authoritative (PRD 10.1, 34.9).
4. Events are **durable and replayable**; live delivery is an optimization.
5. Evolution is **additive** and negotiated ([compatibility.md](compatibility.md)).

## Transports

The message format is the same everywhere: one JSON-RPC 2.0 message per frame,
UTF-8 JSON. Batch arrays are not supported (`-32600`).

| Transport | Framing | Server-initiated requests / push | Notes |
|---|---|---|---|
| WebSocket | one text frame per message | yes | Primary interactive transport (web, TUI remote). |
| Unix socket / Windows named pipe | newline-delimited JSON (`\n`, no raw newlines inside a message) | yes | Local clients; protected by filesystem permissions; `local_owner` authentication. |
| HTTP | `POST` body = one request or notification; response body = one response | no | Request/response operations; mobile and scripts. |
| Server-Sent Events | `data:` = one `event.notify` batch; `id:` = `through_sequence` (usable as `Last-Event-ID`). With the `streaming` capability, `stream.notify` params arrive as `event: stream` **without** an `id:` line, so `Last-Event-ID` is always a durable sequence. | one-way | Streaming without WebSocket. |

The protocol never requires WebSocket for an operation: everything except
server-initiated requests works over plain HTTP. Mobile clients need not hold a
connection open: use push notifications and poll `permission.list` /
`event.list` / `event.snapshot` (PRD 19.2).

## Message envelopes (JSON-RPC 2.0)

Request, response (success and error) and notification exactly as JSON-RPC 2.0
with the extensions:

* `meta` on requests/notifications: `correlation_id`, `idempotency_key`,
  `protocol_version`;
* `meta` on responses: `correlation_id`, `idempotent_replay`.

Ids are integers or strings (never `null`, never fractional). Unknown members are
ignored. See `craft_protocol::jsonrpc` (`Message::parse` returns a ready-to-send
`-32700`/`-32600` response on malformed input).

```json
{"jsonrpc":"2.0","id":"req-42","method":"turn.start",
 "params":{"session_id":"ses_01JSESSION","input":{"text":"Please fix the flaky test"}},
 "meta":{"correlation_id":"cor-turn-start-1","idempotency_key":"idem-9f2c","protocol_version":1}}

{"jsonrpc":"2.0","id":"req-42","result":{"turn":{"id":"trn_01JTURN","...":"..."}},
 "meta":{"correlation_id":"cor-turn-start-1"}}

{"jsonrpc":"2.0","id":7,"error":{"code":-32008,"message":"...","data":{"kind":"cursor_expired","retryable":false,"details":{"...":"..."}}}}

{"jsonrpc":"2.0","method":"event.notify","params":{"session_id":"ses_01J...","phase":"live","after_sequence":104,"through_sequence":105,"events":[]}}

{"jsonrpc":"2.0","method":"stream.notify","params":{"session_id":"ses_01J...","updates":[{"kind":"item.delta","item_id":"itm_01J...","stream_seq":2,"base_sequence":105,"occurred_at":"2026-12-01T10:00:00.250Z","payload":{"item_id":"itm_01J...","field":"text","offset":3,"delta":"lo"}}]}}
```

Two notifications push session activity: `event.notify` carries **durable**,
sequenced, replayable events; `stream.notify` carries **ephemeral** stream
updates (token deltas, tool and process output, agent progress) that are
live-only, best effort and outside the sequence space
([events.md](events.md#ephemeral-stream-updates)).

## Identifiers

Opaque strings `<prefix>_<body>`; body `[A-Za-z0-9_-]{1,}`, total length <= 128. The
prefix names the resource kind and is validated; the body must be treated as
opaque.

| Prefix | Resource | Prefix | Resource |
|---|---|---|---|
| `prj_` | project | `prc_` | process |
| `wks_` | workspace | `apr_` | approval |
| `wsn_` | workspace snapshot | `evt_` | event |
| `ses_` | session | `dlg_` | agent delegation |
| `trn_` | turn | `agt_` | agent |
| `itm_` | item | `art_` | artifact |
| `rtm_` | runtime | `chk_` | checkpoint |
| `att_` | attachment | `tex_` | tool execution |
| `cli_` | client | `usr_` | user |
| `con_` | connection | `tok_` | API token record |
| `sub_` | subscription | `pol_` | policy rule |
| `exe_` | executor | `wrk_` | worker |
| `exn_` | execution | `msg_` | transcript entry |
| `pvi_` | provider invocation | `tli_` | tool invocation |
| `rpl_` | replay | `mem_` | agentic memory entry |

Correlation ids, idempotency keys, **trace ids** and **span ids** are un-prefixed
tokens (1-128 printable ASCII characters, no whitespace). Servers that use
OpenTelemetry send W3C trace ids (32 lowercase hex characters) and span ids (16),
so they can be pasted into external trace viewers unchanged.

## Connection lifecycle

```mermaid
sequenceDiagram
    autonumber
    participant C as Client
    participant S as craft daemon
    C->>S: connect
    C->>S: system.version (optional, public)
    S-->>C: server_version, protocol range
    C->>S: client.hello {client, protocol range, capabilities}
    S-->>C: client_id, protocol_version, negotiated capabilities, server caps, auth requirements
    C->>S: auth.authenticate {credentials}
    S-->>C: principal, session_token
    C->>S: session.attach {session_id, access_level?}
    S-->>C: attachment, session, head_sequence
    C->>S: session.subscribe {session_id, after_sequence}
    S-->>C: subscription_id, replayed_through
    S--)C: event.notify (phase replay ... then live)
    C->>S: event.ack {sequence}
    Note over C,S: client may disconnect at any time; the session and its runtime keep running
    C--xS: connection lost
    C->>S: reconnect: client.hello (resume_client_id), auth.authenticate (session credential)
    C->>S: session.subscribe {after_sequence: last acked}
    S--)C: missed events replayed, then live
```

1. **Hello** (`client.hello`, public): version and capability negotiation; creates
   the client registry entry (`client_type`, version, capabilities, connection).
   Pass `resume_client_id` after a reconnect to keep identity.
2. **Authenticate** (`auth.authenticate`, public): `local_owner` (protected local
   transport), `api_token` (`auth.token.create`), or `session` (credential returned
   earlier, for cheap re-authentication). OAuth/OIDC will be added as new
   credential types. Until authenticated only `system.health`, `system.version`,
   `client.hello` and `auth.authenticate` are callable (`-32001` otherwise).
3. **Attach** (optional): a session *attachment* records the client, access level
   and last acknowledged sequence. Attaching, subscribing and presence never
   control the session's lifetime (PRD 6.5, 10.5).
4. **Subscribe/replay/live/ack**: [events.md](events.md).
5. **Detach / bye**: `session.detach`, `client.bye`. Both are optional; a crashed
   TUI simply disappears and the daemon keeps every session running (AC-017).

## Authentication and authorization

* Credentials: [`Credentials`](requests.md) are `local_owner`, `api_token`, `session`.
  Secrets are redacted in `Debug` output and never logged or echoed.
* Every operation is authorized against: user identity, resource ownership,
  session access level (`owner`, `editor`, `observer`, `approver`) and the
  method's access requirement ([requests.md](requests.md#access-requirements)).
* A session-level `observer` cannot mutate; an `approver` can decide approvals
  but not send input; `editor` can drive turns; `owner` can terminate and delete.
* Remote exposure requires explicit server configuration; the local default is a
  protected socket or loopback.

## Multi-client semantics (PRD 10)

* Any number of clients (TUI, browser tabs, mobile, desktop, IDE, read-only
  observers, approvers) may attach to one session; each has its own attachment and
  acknowledgement cursor. A disconnect never invalidates another attachment.
* Multiple clients may send messages. Only one turn is active unless concurrency
  is explicitly enabled; a second `turn.start` fails with `session_conflict` or is
  queued (`queue_if_busy`).
* Permission decisions are atomic; interrupts are idempotent.
* Presence (`client.list`, `client.update_presence`, `presence.notify`) is
  informational only.
* The server never assumes a client can render everything: see capabilities.

## Capabilities

A client declares capabilities in `client.hello`; the negotiated set is the
intersection with the server's. Capability names are lowercase dotted strings;
unknown ones are preserved and ignored.

| Capability | Meaning |
|---|---|
| `session.attach` | Can attach to sessions. |
| `session.subscribe` | Can subscribe to event streams. |
| `session.create` | Can create sessions. |
| `permission.approve` | Can approve or reject permission requests. |
| `message.input` | Can send user messages. |
| `notifications` | Can surface notifications. |
| `streaming` | Renders incremental output: receives `stream.notify` (`item.delta`, `tool.execution.output`, `process.output`, `agent.progress`) for subscribed sessions. Without it a client sees only durable events and loses nothing. |
| `rich_diff` | Renders structured diffs (`file_change`). |
| `images` | Renders images (`image_input`). |
| `terminal` | Renders terminal output (`command_execution`). |
| `audio_input` | Accepts audio input. |
| `file_upload` | Can upload files. |
| `editor_integration` | Editor integration. |
| `interactive_approval` | Answers server-initiated `permission.request`. |
| `runtime.inspect` | Wants runtime telemetry such as `runtime.heartbeat`. |
| `markdown` | Renders Markdown. |
| `transcript.read` | Reads the durable transcript and executions (`transcript.*`, `execution.list/get`); receives `message.*` events. |
| `debug.inspect` | Inspects timelines, provider and tool invocations, checkpoints and replay results; receives fine-grained debugging events (`provider.request.*`, `provider.first_token`, `provider.retry.scheduled`, `permission.evaluated`, `worker.*`, `checkpoint.*`, `replay.*`). |
| `replay.create` | May create replays. |
| `replay.run` | May start and cancel replays. |
| `artifact.read` | May read artifact content in bounded ranges. |
| `diagnostics.export` | May export sanitized diagnostic bundles. |
| `trace.read` | May inspect traces and spans. |

Example (mobile client, PRD 19.3):

```json
{"client":{"client_type":"mobile","name":"craft-mobile","version":"1.2.0"},
 "protocol":{"min":1,"max":1},
 "capabilities":["message.input","notifications","permission.approve","session.attach","session.subscribe"]}
```

The last seven capabilities belong to the debugging surface (PRD 04). A capability
says that client and server *speak* a feature; whether the **principal may use it**
is a separate grant of the same name that the server enforces, so access to a
session never implies access to its transcript internals, traces, artifacts or
exports. Raw provider payloads need one more grant, `raw_payload.read`, which is
never negotiated (see [requests.md](requests.md#debugging-replay-and-governance-methods-prd-04)).

Rules enforced through `craft_protocol::capabilities`:

* methods that need a capability (`Method::required_capability`) fail with `-32009`
  when it was not negotiated (`require_capability`, `CapabilitySet::allows_method`,
  `ServerCapabilities::offers_method`);

* events a client cannot use are withheld (`accepts_event_type`);
* items needing a missing capability are still delivered with `raw` as fallback
  (`item_renderability`);
* server-initiated requests are only sent when the matching capability is
  negotiated (`ServerRequest::required_capability`).

## Items

An `Item` has `kind`, `status`, `sequence`, a kind-specific `payload` and an
optional `raw` `{media_type, content}` serialized fallback. Kinds: `user_message`,
`assistant_message`, `reasoning_summary`, `tool_call`, `tool_result`,
`command_execution`, `file_read`, `file_change`, `approval_request`,
`approval_response`, `agent_delegation`, `agent_result`, `search_result`,
`image_input`, `attachment`, `error`, `status_update`, `message` (a message from
another session, an agent or the daemon; never the user speaking, see
`docs/architecture/messaging.md`), `compaction_request`, `compaction_summary`.
Typed payload structs live in `craft_protocol::dto` (`ItemPayload::decode`). A
client that cannot render a kind shows `item.raw` (or `Item::fallback_text`).

Item payload notes:

* `user_message` carries `file_references` when `turn.start` sent
  `input.references`: what the daemon attached for the model, without the
  content ([requests.md](requests.md#file-references-on-turnstart)).
* `compaction_request` is the input of a compaction turn and
  `compaction_summary` the summary that replaces older conversation in the
  model view ([requests.md](requests.md#compaction-items)). Older sessions
  store both as `status_update` items with a machine-readable marker.
* `status_update` has an optional machine-readable `phase`. The phase
  `compaction_skipped` (`STATUS_PHASE_COMPACTION_SKIPPED`) is the durable
  record that a compaction turn found nothing to summarize.

## Debugging, replay and governance (PRD 04)

Beyond conversation items, the protocol exposes the **transcript**
(`transcript.*`: stable `msg_` entries with a lifecycle, sequence positions in the
session event space, per-agent addressing and multimodal artifact references),
**executions** (`execution.*`), a unified filterable **timeline**, provider and
tool **inspectors** (`provider_invocation.*`, `tool_invocation.*`: retry chains,
reported-versus-estimated usage, permission decisions, replay policy), **traces**
(`trace.get`, `span.get`), **checkpoints**, **replay** (`replay.*`), sanitized
**diagnostic export** and **data governance** (`retention.*`, `redaction.request`,
bounded `artifact.read`). Concepts and flows: [debugging-and-replay.md](debugging-and-replay.md).
Methods: [requests.md](requests.md). Events: [events.md](events.md).

Key rules: payloads are artifacts read in bounded ranges; capture level
(`minimal`/`standard`/`diagnostic`) is explicit and visible
(`retention.get` returns the effective capture policy); sanitization is the
default; every record carries `schema_version`; unknown enum values degrade to
`unknown`.

## Session tree

`session.tree` and `agent.list` expose parent/child relationships and
delegations so clients can render the hierarchy and navigate between parent and
child sessions. Every child is a genuine durable session addressable with every
`session.*` method (PRD 14).

## Rate limiting

Servers may rate limit per principal. A limited request fails with `-32010` and
`retry_after_ms`; clients back off with jitter.

## Conformance for third-party clients (AC-014)

A minimal client needs: JSON-RPC framing; `client.hello`; `auth.authenticate`;
`session.create`/`session.list`; `turn.start` with idempotency keys;
`session.subscribe` with replay and gap handling; `permission.approve`/`reject`;
`session.interrupt`. It needs no internal crate. The golden fixtures are the
conformance corpus: a client implementation should round-trip every file.
