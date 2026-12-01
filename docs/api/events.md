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
  "occurred_at": "2026-12-01T09:59:59.870Z",
  "recorded_at": "2026-12-01T10:00:00Z",
  "execution_id": "exn_01JEXEC",
  "agent_id": "agt_01JROOT",
  "trace_id": "4bf92f3577b34da6a3ce929d0e0e4736",
  "span_id": "00f067aa0ba902b7",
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
| `timestamp` | Commit time (RFC 3339, UTC). Always sent; equals `recorded_at`. Kept so clients written before `occurred_at` / `recorded_at` keep working. |
| `occurred_at` | *Optional.* When the action happened at its source; may precede `recorded_at` for delayed delivery from remote workers. Falls back to `timestamp` when absent (`EventEnvelope::occurred_at()`). Diagnostic only. |
| `recorded_at` | *Optional on input.* When the authoritative event store durably recorded the event. Producers that predate the field send only `timestamp`; `EventEnvelope::recorded_at()` falls back to it. |
| `execution_id`, `agent_id` | *Optional.* The execution (logical attempt) and agent the event belongs to, for filtering timelines and per-agent transcripts. |
| `trace_id`, `span_id` | *Optional.* Distributed-trace correlation (opaque tokens; W3C hex when OpenTelemetry is used). Navigate with `trace.get` / `span.get`. |
| `correlation_id` | Ties the event to the originating request. |
| `causation_id` | What caused the event (typically a preceding `event_id`); absent for root events. |
| `payload` | Type-specific JSON; typed Rust views in the table below. |

## Delivery, ordering and acknowledgement

* **At-least-once with de-duplication.** The server may redeliver; consumers
  de-duplicate by `sequence` (and `event_id`). Exactly-once across the network is
  not promised.
* **Ordering** is guaranteed within a session. Sequence numbers are gap-free, so a
  hole is always detectable. Ordering is **by `sequence` only**: `occurred_at` and
  `recorded_at` come from different clocks (workers may be remote) and never
  define order.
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
| `message.created`, `message.updated`, `message.finalized`, `message.redacted` | `transcript.read` |
| `provider.request.prepared`, `provider.request.sent`, `provider.first_token`, `provider.retry.scheduled`, `permission.evaluated`, `worker.*`, `checkpoint.*`, `replay.*` | `debug.inspect` |
| everything else (including `execution.*`, `provider.invocation.*`, `tool.execution.cancelled`) | none |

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
| `tool.execution.cancelled` | `ToolExecutionPayload` | Cancelled (interrupt, shutdown or replay cancellation); never reported as completed. |

### `permission.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `permission.requested` | `PermissionEventPayload` | Approval request created (all authorized clients are notified). |
| `permission.approved` | `PermissionEventPayload` | Approved. |
| `permission.rejected` | `PermissionEventPayload` | Rejected. |
| `permission.expired` | `PermissionEventPayload` | Expired; never implies approval. |
| `permission.evaluated` | `PermissionEvaluatedPayload` | A policy was evaluated for a tool invocation: outcome, applicable policy, reason (needs `debug.inspect`). Never contains credentials. |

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

### `execution.*`

An execution is a logical attempt to perform work (initial, continuation, retry,
replay, branch). A failed execution stays inspectable when a later one succeeds.

| Event type | Payload type | Meaning |
|---|---|---|
| `execution.created` | `ExecutionEventPayload` | Execution created. |
| `execution.started` | `ExecutionEventPayload` | Execution started. |
| `execution.completed` | `ExecutionEventPayload` | Finished successfully. |
| `execution.failed` | `ExecutionEventPayload` | Finished with `error`. |
| `execution.interrupted` | `ExecutionEventPayload` | Stopped before finishing; never reported as completed. |
| `execution.retried` | `ExecutionEventPayload` | A new execution retries a failed one (`related_execution_id`). |
| `execution.recovered` | `ExecutionEventPayload` | Recovered after a worker or daemon restart. |
| `execution.branched` | `ExecutionEventPayload` | A new execution branched from a checkpoint or turn (`related_execution_id`). |

### `message.*`

Transcript lifecycle. The `msg_` id is stable across streaming, finalization and
redaction; no entry is created per streamed token. `message.finalized` carries the
authoritative entry. These events complement `item.*`; they do not replace it.

| Event type | Payload type | Meaning |
|---|---|---|
| `message.created` | `MessageEventPayload` | Entry created (`created`/`streaming`). |
| `message.updated` | `MessageEventPayload` | Entry changed (for example a streaming persistence checkpoint, or `interrupted` with `partial: true`). |
| `message.finalized` | `MessageEventPayload` | Final, authoritative content. |
| `message.redacted` | `MessageEventPayload` | Content redacted; the envelope and ids remain. |

### `provider.*`

Each retry is a separate invocation; a failed attempt is never overwritten.

| Event type | Payload type | Meaning |
|---|---|---|
| `provider.invocation.started` | `ProviderInvocationEventPayload` | Attempt started. |
| `provider.invocation.completed` | `ProviderInvocationEventPayload` | Attempt completed (usage, finish reason, latency). |
| `provider.invocation.failed` | `ProviderInvocationEventPayload` | Attempt failed (`error`). |
| `provider.invocation.cancelled` | `ProviderInvocationEventPayload` | Attempt cancelled. |
| `provider.request.prepared` | `ProviderProgressPayload` | Request prepared (normalized request reference; needs `debug.inspect`). |
| `provider.request.sent` | `ProviderProgressPayload` | Request sent (needs `debug.inspect`). |
| `provider.first_token` | `ProviderProgressPayload` | First response token; carries `time_to_first_token_ms` (needs `debug.inspect`). |
| `provider.retry.scheduled` | `ProviderRetryScheduledPayload` | A retry was scheduled after a failed attempt (needs `debug.inspect`). |

### `worker.*`

Execution-plane leases. Workers never own durable session state; the control
plane grants, renews and revokes leases. All need `debug.inspect`.

| Event type | Payload type | Meaning |
|---|---|---|
| `worker.assigned` | `WorkerEventPayload` | An execution was assigned to a worker. |
| `worker.lease.acquired` | `WorkerEventPayload` | Lease acquired (`lease.generation` is the fencing token). |
| `worker.lease.renewed` | `WorkerEventPayload` | Lease renewed (high frequency). |
| `worker.lease.expired` | `WorkerEventPayload` | Lease expired without renewal. |
| `worker.lost` | `WorkerEventPayload` | Worker declared lost; its executions are recovered or marked interrupted. |
| `worker.recovered` | `WorkerEventPayload` | Work of a lost worker was recovered. |

### `checkpoint.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `checkpoint.created` | `CheckpointEventPayload` | Checkpoint created (needs `debug.inspect`). |
| `checkpoint.restored` | `CheckpointEventPayload` | Checkpoint restored (needs `debug.inspect`). |

### `replay.*`

All need `debug.inspect`. A replay never rewrites the original history; its events
belong to the replay's own execution.

| Event type | Payload type | Meaning |
|---|---|---|
| `replay.created` | `ReplayEventPayload` | Manifest created. |
| `replay.started` | `ReplayEventPayload` | Replay started. |
| `replay.completed` | `ReplayEventPayload` | Replay finished (divergences, if any, are reported separately). |
| `replay.failed` | `ReplayEventPayload` | Replay failed. |
| `replay.diverged` | `ReplayDivergedPayload` | A divergence from the original was detected. |

### PRD 04 names

The PRD's PascalCase names map to the dotted wire names: `ExecutionCreated` is
`execution.created`, `ProviderInvocationStarted` is `provider.invocation.started`,
`ProviderRequestPrepared` is `provider.request.prepared`,
`ProviderFirstTokenReceived` is `provider.first_token`,
`ProviderRetryScheduled` is `provider.retry.scheduled`,
`WorkerLeaseAcquired` is `worker.lease.acquired`, `ReplayDiverged` is
`replay.diverged`, and so on. Tool permission and approval steps reuse
`permission.requested/approved/rejected/expired` plus `permission.evaluated`.
`ProviderStreamChunkReceived` and `WorkerHeartbeatReceived` are deliberately **not**
in the catalog: stream chunks are coalesced into `item.delta` / `message.updated`
batches and runtime liveness is `runtime.heartbeat`; neither creates a durable
record per token or per heartbeat.

`craft_protocol::events::event_types` exposes every name as a constant, `ALL`, and
helpers (`is_known`, `category`, `is_partial_content`, `is_terminal`).
