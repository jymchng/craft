# Events

The durable per-session event log is the source of truth for everything that
happens in a session. Live notifications are an optimization over it: a client
that disconnects, crashes or sleeps recovers by replaying from its last
acknowledged sequence. The event bus is never the source of truth (PRD 34.3).

Rust types: `craft_protocol::events` (`EventEnvelope`, `event_types`,
`EventBatch`, `SubscribeParams`, `SubscribeResult`, `GapDetector`,
`ServerRequest`, ...).

## Envelope (PRD 8.2)

```json
{
  "event_id": "evt_01J0104",
  "event_type": "turn.started",
  "schema_version": 1,
  "sequence": 104,
  "session_id": "ses_01JSESSION",
  "turn_id": "trn_01JTURN",
  "runtime_id": "rtm_01JRUNTIME",
  "runtime_generation": 2,
  "timestamp": "2026-12-01T10:00:00Z",
  "correlation_id": "cor-turn-start-1",
  "causation_id": "evt_01J0100",
  "payload": { "turn": { "...": "..." } }
}
```

| Field | Notes |
|---|---|
| `event_id` | Stable unique id (`evt_...`); idempotent consumption key. |
| `event_type` | Dotted string. Open-ended: **consumers skip types they do not know**. |
| `schema_version` | Schema version of `payload` for this `event_type`; additive changes do not bump it. |
| `sequence` | Per-session, **gap-free**, strictly increasing, starting at 1. No ordering across sessions. |
| `session_id` | Always present. |
| `turn_id`, `runtime_id` | When applicable. |
| `runtime_generation` | Fencing token of the producing runtime; events from stale generations are never persisted. |
| `timestamp` | Commit time (RFC 3339, UTC). |
| `correlation_id` | Ties the event to the originating request. |
| `causation_id` | What caused the event (typically a preceding `event_id`); absent for root events. |
| `payload` | Type-specific JSON; typed Rust views in the table below. |

## Delivery, ordering and acknowledgement

* **At-least-once with de-duplication.** The server may redeliver; consumers
  de-duplicate by `sequence` (and `event_id`). Exactly-once across the network is
  not promised.
* **Ordering** is guaranteed within a session. Sequence numbers are gap-free, so a
  hole is always detectable.
* **Acknowledgement**: `event.ack` records the highest sequence the client has
  durably processed. It is monotonic (lower values are ignored) and may be sent as
  a notification. It is recorded on the client's attachment
  (`last_acknowledged_sequence`) and used for backlog diagnostics; it never
  deletes history.
* **Backpressure**: servers bound per-subscription buffers and never drop events
  silently. A subscription that cannot keep up is terminated (a WebSocket is
  closed with a policy close code); the client reconnects and resumes from its
  last acknowledged sequence, or from a snapshot when the cursor has expired.

### Subscription handshake (PRD 8.4)

```mermaid
sequenceDiagram
    autonumber
    participant C as Client
    participant S as Server
    participant L as Event log (durable)

    C->>S: connect (WebSocket / unix socket)
    C->>S: client.hello {client, protocol range, capabilities}
    S-->>C: {client_id, protocol_version, negotiated capabilities, server caps, auth}
    C->>S: auth.authenticate {credentials}
    S-->>C: {principal, session_token}
    C->>S: session.subscribe {session_id, after_sequence: 100}
    S->>L: begin read txn: H = head (e.g. 104); register live subscription
    S-->>C: result {subscription_id, after_sequence: 100, replayed_through: 104}
    loop replay phase (100, 104]
        L-->>S: events 101..104
        S--)C: event.notify {phase: replay, after: 100, through: 104, events}
    end
    S--)C: event.notify {phase: live, after: 104, through: 104, events: []} (switch marker)
    Note over S,C: events > 104 are delivered with phase = live, contiguous with the replay
    L-->>S: event 105 committed
    S--)C: event.notify {phase: live, after: 104, through: 105, events: [105]}
    C->>S: event.ack {session_id, sequence: 105}
    S-->>C: {last_acknowledged_sequence: 105}
```

The replay-to-live transition cannot lose events because the high watermark `H`
is read in the same transaction that registers the live subscription: everything
`<= H` is replayed from the log, everything `> H` is delivered live. A client that
is only interested in current state calls `event.snapshot` first and subscribes
with `after_sequence = snapshot.last_event_sequence`; with `after_sequence`
omitted the subscription starts at the current head (live only).

### Batches and coverage

`event.notify` carries an `EventBatch`:

```json
{"jsonrpc":"2.0","method":"event.notify","params":{
  "subscription_id":"sub_01JSUB","session_id":"ses_01JSESSION","phase":"replay",
  "after_sequence":101,"through_sequence":104,"events":[ /* sequences 102..104 */ ]}}
```

A batch **covers** the sequence range `(after_sequence, through_sequence]`:

* `events` are strictly ascending and lie inside the range;
* on an unfiltered subscription every sequence in the range is present;
* with a server-side filter (`SubscribeParams.filter`) or when the server withholds
  event types the client cannot use (see *Capability filtering*), events inside the
  range may be omitted, but **coverage stays contiguous**: consecutive batches of
  a subscription satisfy `next.after_sequence == previous.through_sequence`;
* `events: []` is legal and used as the replay-to-live **switch marker** and as a
  keep-alive that advances the cursor over filtered-out sequences.

### Gap detection (PRD 8.5)

`GapDetector` is the reference client-side implementation:

```rust
let mut gaps = GapDetector::new(last_acked);          // from durable client state
match gaps.process_batch(&batch) {
    BatchOutcome::Accepted { fresh } => { /* apply `fresh` in order, then ack gaps.last_sequence() */ }
    BatchOutcome::Duplicate => { /* redelivery: skip */ }
    BatchOutcome::Gap(gap) if gap.is_new => {
        // missing events: replay, or fetch a snapshot if the cursor expired
        let req = gaps.replay_request(session_id);    // event.replay {after_sequence}
    }
    BatchOutcome::Gap(_) => { /* replay already requested */ }
}
```

| Observation | Meaning | Action |
|---|---|---|
| `Accept` | In order. | Apply and advance. |
| `Duplicate` | `sequence <= last`. | Skip (idempotent). |
| `Gap` | `sequence > last + 1` (or batch starts after `last`). | Call `event.replay {after_sequence: last}`; do not advance past the hole. Out-of-order arrivals that fill the hole are accepted; later redeliveries are then accepted in turn. |

If replay fails with `cursor_expired`, call `event.snapshot`, `reset()` the
detector to the snapshot's `last_event_sequence`, and subscribe again.

### Cursor semantics

| Cursor | Condition | Result |
|---|---|---|
| valid | `earliest_available - 1 <= after_sequence <= head` | Replay proceeds. |
| invalid | `after_sequence > head` (cursor from the future, other session, restored database) or malformed opaque cursor | `-32007 cursor_invalid` with `{reason, head_sequence?}`. Resynchronize from a snapshot. |
| expired | `after_sequence + 1 < earliest retained event` (compaction/archival) | `-32008 cursor_expired` with `{earliest_available_sequence, head_sequence, snapshot_required: true}`. Snapshot, reset, resubscribe. |
| unavailable | Events temporarily unreadable (storage failure) | `-32024 database_failure` (retryable) or `-32013 unavailable`; the cursor stays valid. |

Opaque cursors of `*.list` methods follow the same two error codes
([requests.md](requests.md#pagination)).

## Streaming: partial versus final content (PRD 11.3)

```mermaid
sequenceDiagram
    participant S as Server
    participant C as Client
    S--)C: item.created   (status: in_progress)
    S--)C: item.delta     (offset 0, "Hel")
    S--)C: item.delta     (offset 3, "lo")
    S--)C: item.completed (status: completed, payload.text = "Hello")
```

* `item.delta` events carry **partial** content: `{item_id, field, offset, delta}`
  where `offset` is the byte offset in the accumulated field. Applying a delta is
  idempotent (`TextAccumulator`): duplicates are ignored, overlaps contribute only
  their new suffix, an offset beyond the accumulated length is a gap.
* `item.completed` carries the **final** item. Clients replace accumulated partial
  content with it. A client that lacks the `streaming` capability, joins late or
  replays loses nothing: `item.completed` alone suffices.
* `item.failed` / `item.cancelled` end the stream without final content; keep any
  partial text marked incomplete.
* Servers coalesce fragments into delta **batches** before assigning sequence
  numbers, so every delta is durable and replayable and no sequence number is
  ephemeral (bounded storage: see the streaming persistence strategy in the
  persistence docs).
* `tool.execution.output` and `process.output` follow the same pattern with
  `LogChunk`s keyed by byte offset.
* Private model reasoning is never an event; only `reasoning_summary` items with
  safe summaries are exposed.

## Capability filtering (PRD 10.6, 19.3)

The server must not send what a client cannot use. `CapabilitySet::accepts_event_type`
and `excluded_event_types` implement the rules:

| Event types | Required client capability |
|---|---|
| `item.delta`, `tool.execution.output`, `process.output` | `streaming` |
| `runtime.heartbeat` | `runtime.inspect` |
| everything else | none |

Items whose kind needs a missing capability are still delivered, but the client
renders `item.raw` (a serialized fallback every item carries): `file_change`
needs `rich_diff`, `image_input` needs `images`, `command_execution` needs
`terminal`; unknown kinds always fall back to `raw`. Because withheld events
leave sequence holes, filtered subscriptions rely on **coverage** (above), not
on seeing every sequence.

## Server-initiated requests

The server may call the client (JSON-RPC requests flowing server to client):

* `permission.request` {approval} -> `{decision, scope?, comment?}`: interactive
  approval. The durable approval record already exists and has been published as
  `permission.requested`; any attached approver may decide it with
  `permission.approve`/`reject` instead. The first atomic decision wins and later
  ones fail with `session_conflict`. If the client does not answer, disconnects or
  lacks `interactive_approval`, the approval simply stays `pending` and eventually
  `expired`; it is **never** silently approved.
* `input.request` {session_id, prompt} -> `{text?, cancelled}`.
* `client.ping`.
* The server cancels an obsolete server request with `$/cancelRequest`.

Only bidirectional transports (WebSocket, unix socket, named pipe) support them;
HTTP/SSE clients use `permission.approve` and `event.*` directly. Mobile clients
need not hold a connection: push notifications can be driven from
`permission.requested` / `turn.completed` / `turn.failed` / `agent.completed`
events (PRD 27.4), and the app polls `permission.list` / `event.list`.

## Event catalog (PRD 8.3)

Payload types are in `craft_protocol::events` (and `craft_protocol::dto` for the
embedded resources). Payload schemas are versioned per event type through
`schema_version`; fields are only ever added.

### `session.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `session.created` | `SessionEventPayload` | A session was created. |
| `session.updated` | `SessionEventPayload` | Metadata or configuration changed. |
| `session.archived` | `SessionEventPayload` | Archived (history kept). |
| `session.deleted` | `SessionEventPayload` | Deleted; final tombstone event. |
| `session.forked` | `SessionEventPayload` | Emitted on the new session (payload: new session) and on the source. |
| `session.status.changed` | `SessionStatusChangedPayload` | Status transition. |
| `session.execution_mode.changed` | `ExecutionModeChangedPayload` | Foreground/background/scheduled changed. |
| `session.attached` | `SessionAttachmentPayload` | A client attached. |
| `session.detached` | `SessionAttachmentPayload` | A client detached (never stops the session). |

### `turn.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `turn.created` | `TurnEventPayload` | Turn created. |
| `turn.queued` | `TurnEventPayload` | Waiting for the runtime. |
| `turn.started` | `TurnEventPayload` | Execution started. |
| `turn.completed` | `TurnEventPayload` | Finished successfully. |
| `turn.failed` | `TurnEventPayload` | Finished with `error`. |
| `turn.interrupted` | `TurnEventPayload` | Interrupted. |
| `turn.cancelled` | `TurnEventPayload` | Cancelled. |

### `item.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `item.created` | `ItemEventPayload` | Item announced. |
| `item.started` | `ItemEventPayload` | Item production started (`in_progress`). |
| `item.updated` | `ItemEventPayload` | Non-streaming content changed. |
| `item.completed` | `ItemEventPayload` | **Final**, authoritative content. |
| `item.failed` | `ItemEventPayload` | Item failed. |
| `item.cancelled` | `ItemEventPayload` | Item cancelled. |
| `item.delta` | `ItemDeltaPayload` | **Partial** content fragment (needs `streaming`). |

### `runtime.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `runtime.created` | `RuntimeEventPayload` | Runtime record created. |
| `runtime.started` | `RuntimeEventPayload` | Runtime started. |
| `runtime.heartbeat` | `RuntimeEventPayload` | High-frequency liveness (needs `runtime.inspect`). |
| `runtime.stalled` | `RuntimeEventPayload` | Heartbeats stopped. |
| `runtime.recovering` | `RuntimeEventPayload` | Recovery began. |
| `runtime.restarted` | `RuntimeEventPayload` | Replaced by a new generation. |
| `runtime.terminated` | `RuntimeEventPayload` | Ended normally. |
| `runtime.failed` | `RuntimeEventPayload` | Ended abnormally. |

### `tool.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `tool.execution.started` | `ToolExecutionPayload` | Tool execution started. |
| `tool.execution.output` | `ToolOutputPayload` | Incremental output (needs `streaming`). |
| `tool.execution.completed` | `ToolExecutionPayload` | Completed. |
| `tool.execution.failed` | `ToolExecutionPayload` | Failed. |

### `permission.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `permission.requested` | `PermissionEventPayload` | Approval request created (all authorized clients are notified). |
| `permission.approved` | `PermissionEventPayload` | Approved. |
| `permission.rejected` | `PermissionEventPayload` | Rejected. |
| `permission.expired` | `PermissionEventPayload` | Expired; never implies approval. |

### `agent.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `agent.spawned` | `AgentEventPayload` | Child session spawned. |
| `agent.delegated` | `AgentEventPayload` | Task delegated. |
| `agent.started` | `AgentEventPayload` | Agent started. |
| `agent.progress` | `AgentEventPayload` | Progress message. |
| `agent.completed` | `AgentEventPayload` | Completed. |
| `agent.failed` | `AgentEventPayload` | Failed. |

### `process.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `process.started` | `ProcessEventPayload` | Managed process started. |
| `process.output` | `ProcessOutputPayload` | Incremental output (needs `streaming`). |
| `process.exited` | `ProcessEventPayload` | Exited. |
| `process.terminated` | `ProcessEventPayload` | Terminated by request. |
| `process.failed` | `ProcessEventPayload` | Failed. |

`craft_protocol::events::event_types` exposes every name as a constant, `ALL`, and
helpers (`is_known`, `category`, `is_partial_content`, `is_terminal`).
