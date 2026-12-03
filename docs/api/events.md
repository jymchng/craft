# Events

The durable per-session event log is the source of truth for everything that
happens in a session. Live notifications are an optimization over it: a client
that disconnects, crashes or sleeps recovers by replaying from its last
acknowledged sequence. The event bus is never the source of truth (PRD 34.3).

Rust types: `craft_protocol::events` (`EventEnvelope`, `event_types`,
`EventBatch`, `SubscribeParams`, `SubscribeResult`, `GapDetector`,
`ServerRequest`, `StreamUpdate`, `StreamNotifyParams`, `StreamSequencer`, ...).

Two kinds of server-to-client traffic exist and must not be confused:

| | Durable events (`event.notify`) | Ephemeral stream updates (`stream.notify`) |
|---|---|---|
| Stored in the event log | yes | **never** |
| Session `sequence` number | yes, gap-free | **none** |
| Replayed after reconnect / to a late joiner | yes | no |
| May be dropped | never (slow consumers are disconnected and resume) | yes, best effort |
| Needed to reconstruct state | yes | no: the durable snapshot and the finalizing event suffice |
| Examples | `item.created`, `item.completed`, `turn.*`, `permission.*` | token deltas, tool and process output, agent progress |

See [Ephemeral stream updates](#ephemeral-stream-updates).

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

## Payloads are wire types, and they carry state

`payload` is always one of the `craft_protocol::events::*Payload` types listed in
the [catalog](#event-catalog-prd-83); the complete per-type list is the
[inventory](#appendix-payload-inventory). The server maps every stored event to
its wire payload on **every** path (live `event.notify`, replay, `event.list`,
`event.replay`, SSE, the recent events of `agent.inspect` / `runtime.inspect`);
the internal stored form is never sent.

Most payloads carry the **resource** the event is about (`TurnEventPayload {turn}`,
`ItemEventPayload {item}`, `SessionEventPayload {session}`, ...). What that DTO
means:

* **It is the resource as stored when the event is delivered.** In live delivery
  that is the state after the change, or a later one if more changes were
  committed in the meantime. In a replay it is the *current* state. The DTO in an
  event is identical to what the matching `*.get` returns at that moment
  (`item.completed` and `item.get` cannot disagree).
* **`event_type` says what happened; the DTO says what the resource looks like.**
  Apply the DTO as an idempotent upsert keyed by its id. Do not infer history
  from DTO fields of replayed events, and do not assume a replayed
  `turn.started` shows `status: running`: it shows the turn as it is now.
* **Sequences are the order.** `sequence` on the envelope orders events; the
  `sequence` *inside* a turn or item DTO is its position in the session.
* **Records that no longer exist** (a deleted session, data removed by
  retention) do not lose events: the DTO is rebuilt from the event's own fields.
  Fields the event does not carry then take neutral values: the status the event
  type implies, the event's `occurred_at` for times, `0` for positions, empty
  text, `"unknown"` for names. Three cases are weaker than that and are listed
  under [limits of the mapping](#limits-of-the-mapping).
* **Identifiers** follow the prefixes of [protocol.md](protocol.md#identifiers)
  on every path: `chk_` checkpoints, `tli_` tool invocations, `msg_` transcript
  entries, `agt_` agents.
* **Unknown event types** (written by a newer component) keep their type string
  and their payload as an opaque JSON value; they are never dropped. Skip types
  you do not know.

Cost, for server operators: the mapper reads each distinct resource a batch
refers to **once per batch**, by primary key (one `event.notify` or one replay
page; ten events about one item are one read). Events whose payload is
self-contained (status changes, worker leases, provider progress, retries,
replay events, background-work events) cause no read. Events a client cannot receive (capability or
filter) are dropped before mapping and cost nothing.

### Limits of the mapping

| Case | What is sent |
|---|---|
| `session.updated` / `session.archived` / `session.forked` when the session record is already gone | Nothing can describe the session: the event is skipped on a live subscription (coverage still advances; `session.deleted` follows) and fails an explicit read with an internal error. |
| `session.deleted` | The session record is deleted in the same commit, so `session` is a tombstone: the id, `owner_id` = the deleting user, an empty title, `status: "archived"`. Treat the event type, not the DTO, as the signal. |
| `permission.evaluated` for an evaluation that is not tied to a tool execution | `tool_invocation_id` is required by the payload type: it is derived from the event id and does not resolve with `tool_invocation.get`; `tool_name` is the permission category. |
| `agent.spawned` / `agent.started` without a delegation record | `delegation.id` is derived from the agent execution id. |
| `replay.*` | The server has no replay store yet: the manifest is built from the event alone. `replay.created` carries mode and source; `.started` / `.completed` / `.failed` carry the id, the status and their own fields, with `mode: "inspection"` and empty `source` / `config` as placeholders. |
| `tool.execution.completed` | `summary` is the duration (and whether output was truncated); the stored event has no result summary. |
| `monitor.ended` | The server reads no background-task record when mapping, so the monitor is built from the event alone: `status`, `exit_code`, `events_delivered`, `ended_at` and the notice are faithful; `description` and `command` are empty, `timeout_ms` is `0`, `wake` is `false`, and `filter`, `created_at` and `deadline_at` are absent. Merge it into the monitor known from `monitor.started` or `monitor.list` by `process_id`. |
| Sequenced `item.delta` / `tool.execution.output` / `process.output` in logs written before `stream.notify` | Mapped to the offset-based payloads; offsets are computed by scanning the earlier chunks of the session (only for such logs). |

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
  Ephemeral stream updates are the deliberate exception: they are dropped under
  pressure and never cause a disconnect
  ([drop policy](#drop-policy-and-the-gap-flag)).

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
    S--)C: event.notify  item.created   (status: in_progress)
    S--)C: stream.notify item.delta     (stream_seq 1, offset 0, "Hel")
    S--)C: stream.notify item.delta     (stream_seq 2, offset 3, "lo")
    S--)C: event.notify  item.completed (status: completed, text = "Hello")
```

* **Partial** content is ephemeral. An `item.delta` stream update carries
  `{item_id, field, offset, delta}` where `offset` is the byte offset in the
  accumulated field. Applying a delta is idempotent (`TextAccumulator`):
  duplicates are ignored, overlaps contribute only their new suffix, an offset
  beyond the accumulated length is a gap.
* **Durable** truth of streamed content is the item itself: its row is
  snapshotted periodically while it streams (policy: the session's partial-stream
  policy) and `item.completed` carries the **final** item. Each snapshot is
  announced by a durable **`message.updated`** whose payload is
  `MessageEventPayload {entry, snapshot}`: `snapshot.through_stream_seq` is the
  last live delta the stored text includes, `snapshot.text_bytes` its length
  (the `offset` of the next delta), and `entry` is sent **without `content`**
  (`partial: true`). The text is deliberately not repeated in the event log
  (that would make the log quadratic in message length): a client whose live
  text is shorter than `text_bytes`, or has a hole, fetches the item
  (`item.get`); every other client ignores the notice. The server does not emit
  a full-text `item.updated` per snapshot. Clients replace accumulated partial content with it. A client that lacks
  the `streaming` capability, joins late, reconnects or replays loses nothing:
  `item.completed` alone suffices, and `item.get` returns the latest snapshot in
  between.
* `item.failed` / `item.cancelled` end the stream without final content; keep any
  partial text marked incomplete.
* Deltas are **never** written to the event log and never consume a sequence
  number (PRD 04 2.2, 15.1: not every token is a durable event). Event logs
  written by servers that predate `stream.notify` do contain sequenced
  `item.delta` events; they replay through `event.notify` with the same payload,
  so clients keep handling `item.delta` as an event type as well.
* `tool.execution.output` and `process.output` follow the same pattern with
  `LogChunk`s keyed by byte offset.
* Private model reasoning is never an event; only `reasoning_summary` items with
  safe summaries are exposed.

## Ephemeral stream updates

`stream.notify` is a server-to-client **notification** carrying live-only
updates of streaming entities. It exists because those updates must not be
durable events (one row and one sequence number per token batch would bloat the
log and make every reconnect replay megabytes of redundant text) yet interactive
clients need them to show text as it is produced.

```json
{"jsonrpc":"2.0","method":"stream.notify","params":{
  "subscription_id":"sub_01JSUB","session_id":"ses_01JSESSION",
  "updates":[
    {"kind":"item.delta","turn_id":"trn_01JTURN","item_id":"itm_01JASSIST",
     "stream_seq":2,"base_sequence":104,"occurred_at":"2026-12-01T10:00:00.250Z",
     "payload":{"item_id":"itm_01JASSIST","field":"text","offset":3,"delta":"lo"}}]}}
```

Rust: `StreamNotifyParams { subscription_id?, session_id, updates: [StreamUpdate] }`.

| `StreamUpdate` field | Notes |
|---|---|
| `kind` | What is streamed; see the table below. Open-ended: **receivers ignore kinds they do not know**. |
| `turn_id` | *Optional.* The turn the update belongs to. |
| `item_id` / `tool_execution_id` / `process_id` / `delegation_id` | The streaming **entity**; exactly one is set for the kinds of this revision. |
| `stream_seq` | Per-entity counter assigned by the producer: `1, 2, 3, ...` with no holes. Receivers drop duplicates (`<=` the last seen) and detect loss (a jump). |
| `base_sequence` | The durable session head the producer had observed when it emitted the update (`0` when unknown). An **ordering hint** relative to `event.notify`: the update was produced after that event. It is a lower bound, never a position; it is not a cursor and gap detection ignores it. |
| `gap` | *Optional, default `false`.* The sender dropped earlier updates of this entity for this receiver: refetch the durable snapshot. |
| `occurred_at` | Producer clock; diagnostic only. |
| `payload` | Kind-specific, below. |

| Kind | Payload type | Entity | Meaning |
|---|---|---|---|
| `item.delta` | `ItemDeltaPayload` | `item_id` | Text (or tool-call-argument) fragment at a byte `offset`. |
| `tool.execution.output` | `ToolOutputPayload` | `tool_execution_id` | Output chunk (`LogChunk`: `offset`, `stream`, `text`). |
| `process.output` | `ProcessOutputPayload` | `process_id` | Output chunk of a managed process. |
| `agent.progress` | `AgentProgressStreamPayload` | `delegation_id` | Progress of a delegated agent, offered on the **parent** session when the child starts a tool (`message`, `percent?`, `tool_call_count?`, `last_tool?`). `stream_seq` equals the child's durable count of started tool calls: monotonic, stable across restarts, a redelivery repeats it. On a gap or reconnect re-read `agent.list` (`activity`). |

### Who receives them

* Only connections that negotiated the **`streaming`** capability, and only for
  sessions they hold a subscription to (`session.subscribe`, or the SSE endpoint
  with `streaming` in `X-Craft-Capabilities` / `?capabilities=`). The
  subscription's `filter.exclude_types` applies to `kind` as well.
* Only while the subscription is **live**: nothing is sent before the
  replay-to-live switch marker, and nothing that was produced before the
  subscription existed is ever sent.
* Authorization is the subscription's: a client that may not subscribe to a
  session receives none of its stream updates. Updates never cross sessions.

### Ordering

* Per entity, updates arrive in `stream_seq` order.
* `stream.notify` and `event.notify` are written to a connection in the order
  the server observed them, but the two paths are independent: a delta may
  arrive **before** the `item.created` of its item (the live path is shorter than
  the durable one) or **after** its `item.completed`. Clients therefore key
  state by entity id, create it on first sight, and ignore deltas of a finished
  item. `base_sequence` tells how far durable history had advanced at the
  producer.
* Stream updates never move the subscription cursor: consecutive `event.notify`
  batches stay contiguous (`next.after_sequence == previous.through_sequence`)
  whatever is interleaved between them, and `event.ack` never refers to them.

### Drop policy and the `gap` flag

Every hop is bounded and none of them blocks the producer or the durable path:

| Hop | Bound | When full |
|---|---|---|
| Hub, per subscriber | a small queue separate from the durable queue (default 64 updates) | The oldest queued update **of the same entity** is dropped (or the oldest overall when the entity has none queued). |
| Server connection | stream updates may use at most half of the outbound queue (messages and bytes) | The `stream.notify` is dropped. The connection is **not** closed: only durable traffic can make a consumer "slow". |
| Client SDK | the subscription's buffers | The update is dropped; durable events are unaffected. |

Whoever drops sets **`gap: true` on the next update it delivers for that
entity**. `stream_seq` is the backstop: a receiver that sees a jump (or whose
first update of an entity is not `stream_seq == 1`, as for a late joiner) knows
it missed updates even if no hop flagged them. Dropping is counted
(`craft_server_stream_updates_total{outcome}`).

### Recovery

A client never recovers stream updates by replay: there is nothing to replay.
After a `gap`, a `stream_seq` jump, a reconnect or a late join:

1. keep what was accumulated, but mark the entity as needing a refetch;
2. fetch the durable snapshot (`item.get`; `process.logs` for process output);
3. apply it: it never shortens text it agrees with, and replaces text that is
   shorter or different;
4. keep applying later deltas: `offset` makes that idempotent, so deltas older
   than the snapshot are ignored and overlapping ones contribute only their new
   suffix. A snapshot may be older than the first delta received afterwards; the
   next snapshot (announced by `message.updated` / `item.updated`) closes that
   hole, and `item.completed` settles the item in any case.

`ItemTextTracker` in the Rust SDK implements these rules
([sdk.md](sdk.md#live-stream-updates)); `StreamSequencer` and `TextAccumulator`
in `craft_protocol::events` are the reference building blocks for other
languages.

```mermaid
sequenceDiagram
    autonumber
    participant W as Worker (agent loop)
    participant G as Gateway (fenced)
    participant L as Event log + item row (durable)
    participant H as Subscription hub
    participant S as Server bridge
    participant C as Client (streaming)

    W->>G: put_item(in_progress) + item.created
    G->>L: append item.created (sequence 105)
    L--)H: outbox relay
    H--)S: durable event 105
    S--)C: event.notify {after: 104, through: 105, [item.created]}
    loop coalesced token batches
        W->>G: item.delta (delta_index n)
        Note over G: never appended, no sequence number
        G--)H: ephemeral update {stream_seq n, offset, base_sequence 105}
        H--)S: bounded per-subscriber queue (drop oldest of the entity when full)
        S--)C: stream.notify {item.delta, stream_seq n, offset}
    end
    W->>G: put_item(snapshot) + message.updated
    G->>L: update item row, append message.updated (sequence 106)
    S--)C: event.notify {after: 105, through: 106}
    Note over S,C: the client is slow: stream.notify dropped, connection kept
    S--)C: stream.notify {item.delta, stream_seq n+k, gap: true}
    C->>S: item.get {item_id}
    S-->>C: item (durable snapshot); later deltas splice on by offset
    W->>G: put_item(completed) + item.completed
    G->>L: append item.completed (sequence 107)
    S--)C: event.notify {after: 106, through: 107, [item.completed]} (final text)
```

## Daemon-wide feed

`feed.subscribe` / `feed.replay` (ADR 0022) give one stream of **hub-relevant facts across every
session the caller can observe**, so an overview client (the TUI agent hub, a web or mobile
dashboard) needs no per-session subscription and no polling. The feed is a durable projection of
the session logs, not a copy: details stay in `session.subscribe` / `event.replay`.

### Ordering and cursor

- Every entry has a store-wide `feed_sequence`, strictly increasing in commit order and never
  reused. It may have **holes** (retention, entries the caller cannot see, a rolled-back write):
  never treat a jump as loss. Within one session entries follow the event order; across sessions they follow the order in which the projection committed them (close to, but not exactly, event commit order).
- `feed.notify` batches carry `after_feed_sequence` / `through_feed_sequence` coverage, contiguous
  from one batch to the next (`next.after == previous.through`), including over entries withheld
  from the caller. Store the last `through_feed_sequence` you applied and resubscribe (or call
  `feed.replay`) with it after a reconnect: nothing is missed, entries at or below the cursor are
  duplicates to ignore.
- Handshake: `feed.subscribe` answers `replayed_through` (the head when the receiver was
  registered); replay batches cover `(after, replayed_through]`, an empty `phase = live` batch
  marks the switch, live batches follow. The server registers the live receiver **before** reading
  the head and re-reads the store whenever a live entry is not `cursor + 1`, so there is no gap and
  no duplicate at the boundary.
- `after_feed_sequence` absent: live only from the head; `0`: the whole retained feed.
- `cursor_invalid` (`-32007`): the cursor is ahead of the head (another database, a forged
  cursor). `cursor_expired` (`-32008`): entries after the cursor were removed by retention
  (`details.earliest_available_feed_sequence`); reload state with `session.list` and subscribe
  from the head.
- A subscriber whose bounded queue (1024 entries) overflows gets a `system.notice`
  `{kind: "resync_required", feed: true, after_feed_sequence, reason}` and the subscription ends;
  resubscribe from that cursor. A connection whose outbound queue fills is closed as a slow
  consumer.

### Visibility and filters

A session entry is delivered to the session owner, operators and holders of a session or project
grant (any access level). `attention` and `preferences` entries are delivered **only** to the
principal they belong to. Filters: `workspace_path_prefix` (component-wise: `/a/b` matches
`/a/b/c`, not `/a/bc`; principal entries without a session always pass), `kinds`, `session_ids`.

### Entry kinds

| Kind | From | Fields set |
|---|---|---|
| `session_created` | `session.created` | `status` (`created`), `title` |
| `session_status` | `session.status.changed` | `status`, `from_status`, `attention` (implied by the new status for a principal that has not seen it), `activity` |
| `session_updated` | `session.updated` changing the title (also a daemon-suggested title) | `title` |
| `session_archived` | `session.archived` | none |
| `turn_started` | `turn.started` | `turn_id`, `activity` |
| `turn_ended` | `turn.completed` / `failed` / `interrupted` / `cancelled` | `turn_id`, `outcome`, `activity`, `usage` (aggregate after the turn) |
| `permission_requested` | `permission.requested` | `approval_id`, `turn_id`, `attention` (`needs_approval`), `activity` |
| `permission_decided` | `permission.approved` / `rejected` / `expired` | `approval_id`, `outcome`, `activity` |
| `agent_spawned` | `agent.spawned` | `child_session_id`, `turn_id` |
| `agent_completed` | `agent.completed` / `agent.failed` | `child_session_id`, `outcome` |
| `activity` | tool start / finish, `runtime.recovering` | `activity` |
| `attention` | `session.mark_seen` (principal entry) | `attention`, `seen_sequence`, `status` |
| `preferences` | `hub.preferences.set` (principal entry, no session) | `revision` (re-read `hub.preferences.get`) |

Every entry carries `feed_sequence`, `kind`, `occurred_at` and, except `preferences`, `session_id`;
projected entries also carry the `event_sequence` they summarise. Unknown kinds decode as
`unknown` and must be skipped.

### Attention, activity, usage

- **Attention** (`Session.attention`, per principal): `needs_approval` / `needs_input` while the
  session waits; `failed` / `completed_unseen` until the principal marks the session seen at or
  after the event where it entered that status; otherwise `none`. Sessions that existed before the
  hub store count as seen. An approval decided from any client moves the session on, and every
  client sees the same value.
- **Activity** (`Session.activity`): one literal, lower-case line of at most 120 characters kept by
  the daemon from event payloads, no model call: `responding`, `running <tool>: <input summary>`,
  `waiting for approval: <action>`, `waiting for input`, `recovering runtime`, `done`,
  `failed: <message>`, `interrupted`, `cancelled`, `approval rejected`, `approval expired`. Tool
  input summaries are untrusted: control characters are removed.
- **Usage** (`Session.usage`): input, output, cached and reasoning tokens, cost and turn count of
  the session's completed turns (`turn.completed`). `session.usage` stays the per-model report.
- The projection follows commits by the relay latency (milliseconds), so a `session.list` right
  after a transition may briefly show the previous activity or attention.

## Capability filtering (PRD 10.6, 19.3)

The server must not send what a client cannot use. `CapabilitySet::accepts_event_type`
and `excluded_event_types` implement the rules:

| Event types | Required client capability |
|---|---|
| `item.delta`, `tool.execution.output`, `process.output` (sequenced copies in logs written before `stream.notify`), and every `stream.notify` update whatever its kind | `streaming` |
| `runtime.heartbeat` | `runtime.inspect` |
| `message.created`, `message.updated`, `message.finalized`, `message.redacted` | `transcript.read` |
| `provider.request.prepared`, `provider.request.sent`, `provider.first_token`, `provider.retry.scheduled`, `permission.evaluated`, `worker.*`, `checkpoint.*`, `replay.*` | `debug.inspect` |
| everything else (including `execution.*`, `provider.invocation.*`, `tool.execution.cancelled`, `process.backgrounded` and `monitor.*`; `monitor.output` is a durable batch, not a stream chunk) | none |

Items whose kind needs a missing capability are still delivered, but the client
renders `item.raw` (a serialized fallback every item carries): `file_change`
needs `rich_diff`, `image_input` needs `images`, `command_execution` needs
`terminal`; unknown kinds always fall back to `raw`. A client that predates
`compaction_request` and `compaction_summary` shows their `raw` text
("Compaction requested." or "Compaction requested: <instructions>", and
"Earlier conversation compacted (items a-b)."). Because withheld events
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
| `session.permission_mode.changed` | `PermissionModeChangedPayload` | The daemon-enforced permission mode changed (`from`, `to`, `changed_by`, `reason`). Applies to permission evaluations after the event; pending approvals are unaffected. |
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
| `item.updated` | `ItemEventPayload` | Content changed, including a durable snapshot of streamed content. |
| `item.completed` | `ItemEventPayload` | **Final**, authoritative content. |
| `item.failed` | `ItemEventPayload` | Item failed. |
| `item.cancelled` | `ItemEventPayload` | Item cancelled. |
| `item.delta` | `ItemDeltaPayload` | **Partial** content fragment (needs `streaming`). Live: a `stream.notify` update, never sequenced. |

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
| `tool.execution.output` | `ToolOutputPayload` | Incremental output (needs `streaming`). Live: a `stream.notify` update, never sequenced. |
| `tool.execution.completed` | `ToolExecutionPayload` | Completed. |
| `tool.execution.failed` | `ToolExecutionPayload` | Failed. |
| `tool.execution.cancelled` | `ToolExecutionPayload` | Cancelled (interrupt, shutdown or replay cancellation); never reported as completed. |

### `permission.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `permission.requested` | `PermissionEventPayload` | Approval request created. Delivered to **every** subscriber that may see the session, whatever capabilities it negotiated (it is session history; `interactive_approval` only governs the server-initiated `permission.request`). Whether the subscriber may decide is an authorization question answered by `permission.approve`. `approval.offered_scopes` lists the scopes an approver may choose. |
| `permission.approved` | `PermissionEventPayload` | Approved. |
| `permission.rejected` | `PermissionEventPayload` | Rejected. |
| `permission.expired` | `PermissionEventPayload` | Expired; never implies approval. The waiting tool call resumes with a model-visible denial. |
| `permission.evaluated` | `PermissionEvaluatedPayload` | A policy was evaluated for a tool invocation: outcome, applicable policy, reason (needs `debug.inspect`); an action pre-approved because it stays inside the session's scratch directory has `decision.outcome: "allowed"` and `decision.reason: "Scratch"` (ADR 0030). `tool_invocation_id` and `tool_name` are optional (absent when no tool execution is recorded). Never contains credentials. |

`permission.*` payloads carry `approval` only: the stored domain payload's
flat fields (`approval_id`, `action_description`, ...) are not on the wire.
For events stored before approval snapshots existed, the server rebuilds
`approval` from the approval record, or from the event when the record is
gone; fetch the full request with `permission.get`.

### `agent.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `agent.spawned` | `AgentEventPayload` | Child session spawned. |
| `agent.delegated` | `AgentEventPayload` | Task delegated. |
| `agent.started` | `AgentEventPayload` | Agent started. |
| `agent.progress` | `AgentEventPayload` | Progress message. Live only: a `stream.notify` update (`AgentProgressStreamPayload`) with a per-delegation `stream_seq`; never part of durable history (ADR 0015). |
| `agent.completed` | `AgentEventPayload` | A delegation completed: appended once (idempotency key `delegation-result:{delegation}:{attempt}`) to the **parent** log with a bounded summary; the full result is on the delegation (`AgentDelegation.result`). |
| `agent.failed` | `AgentEventPayload` | A delegation failed or was cancelled (`error.code` `delegation.cancelled`, `delegation.invalid_output`, or the child turn's error code); appended once to the parent log. |

### `process.*`

| Event type | Payload type | Meaning |
|---|---|---|
| `process.started` | `ProcessEventPayload` | Managed process started. |
| `process.output` | `ProcessOutputPayload` | Incremental output (needs `streaming`). Live: a `stream.notify` update, never sequenced. |
| `process.exited` | `ProcessEventPayload` | Exited. |
| `process.terminated` | `ProcessEventPayload` | Terminated by request. |
| `process.failed` | `ProcessEventPayload` | Failed. |
| `process.backgrounded` | `ProcessBackgroundedPayload` | The process became **background work** of its session (see below). |

### `monitor.*` and background work

Background work is a managed process that belongs to its **session** rather
than to the turn that started it. All four events are durable, sequenced, in
the `process` category of the domain catalog, and need no capability. Texts in
them (`description`, `command`, `filter`, `text`) were redacted and bounded by
the producer and are **untrusted** output: render them as text, never as markup
or instructions.

| Event type | Payload type | Meaning |
|---|---|---|
| `monitor.started` | `MonitorEventPayload` | A monitor began watching a command. |
| `monitor.output` | `MonitorOutputPayload` | One delivered batch of the monitor's stdout lines (durable, rate-limited; does **not** need `streaming`). |
| `monitor.ended` | `MonitorEventPayload` | The monitor ended (**terminal**): `expired`, `exited`, `failed`, `stopped` or `lost`. |

**`process.backgrounded`** is emitted when a shell command started with
`run_in_background`, or a running foreground shell call moved to the background
with `tool.background` (`promoted: true`; the TUI's Ctrl+B), becomes background
work of the session. The process outlives the turn. When it finishes, the
normal `process.exited` / `process.terminated` / `process.failed` follows and the
session receives a notice (a wake-up turn). Not terminal.

```json
{"process_id": "prc_...", "tool_execution_id": "tex_...", "description": "run the tests", "promoted": false}
```

`tool_execution_id` is absent when no tool call started the process.

**`monitor.started`** carries the monitor (`dto::Monitor`, identified by its
process): the command, a deadline (`timeout_ms` after start; `deadline_at` is
the event time plus `timeout_ms`), an optional regular-expression line `filter`,
and `wake` (whether each delivered batch wakes the session). `status` is
`running`, `events_delivered` is `0`, `created_at` is the event time; `message`
is absent.

```json
{"monitor": {"schema_version": 1, "process_id": "prc_...", "session_id": "ses_...",
  "description": "ticker", "command": "bash ticker.sh", "status": "running",
  "timeout_ms": 60000, "deadline_at": "2026-12-01T10:01:00Z", "filter": "tick",
  "wake": true, "events_delivered": 0, "created_at": "2026-12-01T10:00:00Z"}}
```

**`monitor.output`** is one delivered batch: a burst of **stdout** lines. Stderr
is never delivered to the model; it stays in `process.logs`. A batch holds at
most `monitor_max_lines_per_event` lines (default 200); `truncated_lines` counts
the lines of the burst that were cut. Batches are rate-limited per session.
`batch_index` is 1-based within the monitor. Not terminal.

```json
{"process_id": "prc_...", "batch_index": 1, "line_count": 2, "truncated_lines": 0, "text": "tick 1\ntick 2\n"}
```

**`monitor.ended`** carries the monitor with `status` equal to the end reason,
`exit_code` (when the command exited), `events_delivered` and `ended_at` (the
event time), plus `message`: the end notice exactly as delivered to the session
(redacted and bounded to 512 characters). The monitor in this event is built
from the event alone (see [limits of the mapping](#limits-of-the-mapping)):
merge it into the monitor you know by `process_id`.

| `status` | When | Notice |
|---|---|---|
| `expired` | The deadline passed; the command was stopped. | `Monitor expired after Ns with K events delivered. Re-arm it if you still need the watch.` |
| `exited` | The command exited with status 0 (its stream ended). | `Monitor "<description>" stream ended` |
| `failed` | The command exited non-zero, was killed by a signal or failed to run. | `Monitor "<description>" script failed (exit N)` |
| `stopped` | Stopped by a client or the model (`monitor.stop`). | A stop notice. |
| `lost` | The daemon restarted while the monitor ran. Craft never re-adopts OS processes, so its fate is unknown and it is not resumed. | A lost notice. |

```json
{"monitor": {"schema_version": 1, "process_id": "prc_...", "session_id": "ses_...",
  "description": "", "command": "", "status": "failed", "timeout_ms": 0, "wake": false,
  "events_delivered": 2, "exit_code": 3, "ended_at": "2026-12-01T10:00:30Z"},
 "message": "Monitor \"ticker\" script failed (exit 3)"}
```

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
| `message.updated` | `MessageEventPayload` | Snapshot notice of a streaming entry: `snapshot` (`MessageSnapshotInfo {through_stream_seq, text_bytes}`) says what the stored text covers; `entry` comes without `content`. Fetch the item when you need the text. |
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

### Checkpoints and rewind (ADR 0021)

Self-contained payloads (the domain payload as stored); none needs a capability.

| Event type | Payload type | Meaning |
|---|---|---|
| `session.rewound` | `SessionRewoundPayload` | On the source session: a rewind was applied (`rewind_id`, `to_turn_id`, `boundary`, `mode`, `forked_session_id`, `files_restored`, `conflicts`, `forced`). |
| `files.restored` | `FilesRestoredPayload` | On the source session after a code rewind: restored paths with their action (`rewritten`, `deleted`, `recreated`; at most 200 listed, `omitted` counts the rest), `not_restorable`, `forced_conflicts`, `shell_caveat`. |
| `snapshot.pruned` | `SnapshotPrunedPayload` | Retention dropped the file snapshots of the oldest turns (`turn_ids`, `snapshots`, `bytes`, `reason`: `turn_limit` or `byte_limit`); those turns are no longer restorable. |

### Agent and session messaging (WP11)

Self-contained payloads; none needs a capability. Message bodies are not repeated in
events: the body is on the `message` item (`item.created` in the recipient's log).
See `docs/architecture/messaging.md`.

| Event type | Payload type | Meaning |
|---|---|---|
| `message.sent` | `MessageSentPayload` | A message was committed to the recipient's transcript (`message_id`, `from` {`kind`, `session_id`, `name`}, `to_session_id`, `turn_id`, `outcome`: `queued` or `resumed`, `reply_to`). Appended to the recipient's log after its `item.created`, and to the sending session's log. |
| `message.delivered` | `MessageDeliveredPayload` | The recipient's model had the message in its context for the first time (`message_id`, `from_session_id`, `delivered_at`). Appended by the recipient's runtime; at most once per message; the item's `delivered_at` is set too. |
| `message.idle_watch.subscribed` | `IdleWatchSubscribedPayload` | A session asked for one notice when another is next idle (`watch_id`, `subscriber_session_id`, `target_session_id`, `expires_at`). In the watched session's log and the subscriber's. |
| `message.idle_watch.fired` | `IdleWatchFiredPayload` | An idle watch ended (`reason`: `idle`, `exited`, `expired`, `subscriber_gone`; `notice_message_id` when a notice was sent). In the watched session's log. |


### `memory.*` (agentic memory, WP12)

Self-contained, **metadata-only** payloads (the domain payload as stored): ids, revisions, the scope
(`{kind, id}`), the slug `name`, the `type` and change-feed sequences, **never a description or a body**.
Fetch content with `memory.get` (`memory_id`, `revision`). They are appended to the session whose
model or client made the change (a client write with a `session_id` context, or the model's `memory`
tool); writes without a session are visible through `memory.changes` only. None needs a capability.

Replay: the entry at `(memory_id, revision)` is immutable, and `change_seq` / `memory_watermark` are
positions in the global memory change feed. The memory index a turn saw is the latest revision of every
entry with `change_seq <= watermark` (`MemoryRepository::list_as_of`), so a replay rebuilds the prompt
exactly.

| Event type | Payload type | Meaning |
|---|---|---|
| `memory.saved` | `MemoryChangedPayload` | The session created a memory (`memory_id`, `revision` 1, `scope`, `name`, `type`, `change_seq`, `actor`, `tool_execution_id?`, `tainted_by`: untrusted-output tools the writing turn had used). |
| `memory.updated` | `MemoryChangedPayload` | The session wrote a new content revision. |
| `memory.deleted` | `MemoryChangedPayload` | The session tombstoned a memory (restorable). |
| `memory.restored` | `MemoryChangedPayload` | The session restored an older revision (`from_revision`), possibly undeleting it. |
| `memory.linked` | `MemoryLinkedPayload` | The session added (`added: true`) or removed an explicit edge `to` a name with a `relation`; also a new revision (`revision`, `change_seq`). |
| `memory.recalled` | `MemoryRecalledPayload` | Memory bodies were placed into the session's model request (`trigger`: `tool` or `auto`; `hits`: `memory_id`, `revision`, `score`; `memory_watermark`: the feed head the recall read at). |
| `memory.claim_failed` | `MemoryClaimFailedPayload` | A path or symbol a recalled or verified memory asserts was not found (`memory_id`, `revision`, `name`, `claim {kind, value}`, `result`: `missing` or `outside_workspace`). The entry is not changed. |

### `replay.*`

All need `debug.inspect`. A replay never rewrites the original history; its events
belong to the replay's own execution.

| Event type | Payload type | Meaning |
|---|---|---|
| `replay.created` | `ReplayEventPayload` | Manifest created. |
| `replay.started` | `ReplayEventPayload` | Replay started. |
| `replay.completed` | `ReplayEventPayload` | Replay finished (divergences, if any, are reported separately). |
| `replay.failed` | `ReplayEventPayload` | Replay failed. |
| `replay.diverged` | `ReplayDivergedPayload` | A divergence from the original was detected. The wire `divergence` carries the index, kind, both sides and links (provider invocation, tool invocation, message) recorded with the event; events written before that was recorded have index 0 and no sides. Appended to the **replay session**, never to the source session. |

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
in the catalog: stream chunks are coalesced into ephemeral `item.delta` stream
updates plus periodic durable snapshots (`message.updated`), and runtime liveness
is `runtime.heartbeat`; neither creates a durable record per token or per
heartbeat.

`craft_protocol::events::event_types` exposes every name as a constant, `ALL`, and
helpers (`is_known`, `category`, `is_partial_content`, `is_terminal`).

## Appendix: payload inventory

One row per event type of the catalog: the wire payload it carries, what the
server builds it from, and whether the payload the server sent before the
conformance fix (the stored payload, verbatim) already matched the documented
type. Generated from the mapping tests
(`CRAFT_BLESS=1 cargo test -p craft-server --test event_conformance inventory`);
the test fails when this table and the implementation disagree, and the
conformance tests decode every row's payload from a real server.

<!-- BEGIN EVENT PAYLOAD INVENTORY (generated by craft-server tests/event_conformance.rs) -->

**104 event types: 85 did not conform before the fix, 19 did; all conform now.**

| Event type | Wire payload | Built from | Before the fix | Now |
|---|---|---|---|---|
| `session.created` | `SessionEventPayload` | stored session; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `session.updated` | `SessionEventPayload` | stored session; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `session.archived` | `SessionEventPayload` | stored session; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `session.deleted` | `SessionEventPayload` | stored session; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `session.forked` | `SessionEventPayload` | stored session; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `session.status.changed` | `SessionStatusChangedPayload` | the event | conformed | conforms |
| `session.execution_mode.changed` | `ExecutionModeChangedPayload` | the event | conformed | conforms |
| `session.attached` | `SessionAttachmentPayload` | stored attachment; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `session.detached` | `SessionAttachmentPayload` | stored attachment; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `turn.created` | `TurnEventPayload` | stored turn; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `turn.queued` | `TurnEventPayload` | stored turn; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `turn.started` | `TurnEventPayload` | stored turn; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `turn.completed` | `TurnEventPayload` | stored turn; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `turn.failed` | `TurnEventPayload` | stored turn; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `turn.interrupted` | `TurnEventPayload` | stored turn; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `turn.cancelled` | `TurnEventPayload` | stored turn; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `item.created` | `ItemEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `item.started` | `ItemEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `item.updated` | `ItemEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `item.completed` | `ItemEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `item.failed` | `ItemEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `item.cancelled` | `ItemEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `item.delta` | `ItemDeltaPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.created` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.started` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.heartbeat` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.stalled` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.recovering` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.restarted` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.terminated` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `runtime.failed` | `RuntimeEventPayload` | stored runtime; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `tool.execution.started` | `ToolExecutionPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `tool.execution.output` | `ToolOutputPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `tool.execution.completed` | `ToolExecutionPayload` | stored tool execution (name); the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `tool.execution.failed` | `ToolExecutionPayload` | stored tool execution (name); the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `permission.requested` | `PermissionEventPayload` | stored approval; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `permission.approved` | `PermissionEventPayload` | stored approval; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `permission.rejected` | `PermissionEventPayload` | stored approval; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `permission.expired` | `PermissionEventPayload` | stored approval; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `agent.spawned` | `AgentEventPayload` | stored delegation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `agent.delegated` | `AgentEventPayload` | stored delegation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `agent.started` | `AgentEventPayload` | stored delegation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `agent.progress` | `AgentEventPayload` | stored delegation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `agent.completed` | `AgentEventPayload` | stored delegation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `agent.failed` | `AgentEventPayload` | stored delegation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `process.started` | `ProcessEventPayload` | stored process; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `process.output` | `ProcessOutputPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `process.exited` | `ProcessEventPayload` | stored process; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `process.terminated` | `ProcessEventPayload` | stored process; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `process.failed` | `ProcessEventPayload` | stored process; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.created` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.started` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.completed` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.failed` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.interrupted` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.retried` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.recovered` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `execution.branched` | `ExecutionEventPayload` | stored execution; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `message.created` | `MessageEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `message.updated` | `MessageEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `message.finalized` | `MessageEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `message.redacted` | `MessageEventPayload` | stored item; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.invocation.started` | `ProviderInvocationEventPayload` | stored provider invocation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.invocation.completed` | `ProviderInvocationEventPayload` | stored provider invocation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.invocation.failed` | `ProviderInvocationEventPayload` | stored provider invocation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.invocation.cancelled` | `ProviderInvocationEventPayload` | stored provider invocation; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.request.prepared` | `ProviderProgressPayload` | stored provider invocation (provider, model); the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.request.sent` | `ProviderProgressPayload` | stored provider invocation (provider, model); the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.first_token` | `ProviderProgressPayload` | stored provider invocation (provider, model); the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `provider.retry.scheduled` | `ProviderRetryScheduledPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `tool.execution.cancelled` | `ToolExecutionPayload` | stored tool execution (name); the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `permission.evaluated` | `PermissionEvaluatedPayload` | stored tool execution (name); the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `worker.assigned` | `WorkerEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `worker.lease.acquired` | `WorkerEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `worker.lease.renewed` | `WorkerEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `worker.lease.expired` | `WorkerEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `worker.lost` | `WorkerEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `worker.recovered` | `WorkerEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `checkpoint.created` | `CheckpointEventPayload` | stored checkpoint; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `checkpoint.restored` | `CheckpointEventPayload` | stored checkpoint; the event when the record is gone | **did not conform** (stored payload sent verbatim) | conforms |
| `replay.created` | `ReplayEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `replay.started` | `ReplayEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `replay.completed` | `ReplayEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `replay.failed` | `ReplayEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `replay.diverged` | `ReplayDivergedPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `session.permission_mode.changed` | `PermissionModeChangedPayload` | the event | conformed | conforms |
| `session.rewound` | `SessionRewoundPayload` | the event | conformed | conforms |
| `files.restored` | `FilesRestoredPayload` | the event | conformed | conforms |
| `snapshot.pruned` | `SnapshotPrunedPayload` | the event | conformed | conforms |
| `process.backgrounded` | `ProcessBackgroundedPayload` | the event | conformed | conforms |
| `monitor.started` | `MonitorEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `monitor.output` | `MonitorOutputPayload` | the event | conformed | conforms |
| `monitor.ended` | `MonitorEventPayload` | the event | **did not conform** (stored payload sent verbatim) | conforms |
| `message.sent` | `MessageSentPayload` | the event | conformed | conforms |
| `message.delivered` | `MessageDeliveredPayload` | the event | conformed | conforms |
| `message.idle_watch.subscribed` | `IdleWatchSubscribedPayload` | the event | conformed | conforms |
| `message.idle_watch.fired` | `IdleWatchFiredPayload` | the event | conformed | conforms |
| `memory.saved` | `MemoryChangedPayload` | the event | conformed | conforms |
| `memory.updated` | `MemoryChangedPayload` | the event | conformed | conforms |
| `memory.deleted` | `MemoryChangedPayload` | the event | conformed | conforms |
| `memory.restored` | `MemoryChangedPayload` | the event | conformed | conforms |
| `memory.linked` | `MemoryLinkedPayload` | the event | conformed | conforms |
| `memory.recalled` | `MemoryRecalledPayload` | the event | conformed | conforms |
| `memory.claim_failed` | `MemoryClaimFailedPayload` | the event | conformed | conforms |

<!-- END EVENT PAYLOAD INVENTORY -->

## Extension events (outside the catalog)

The runtime records a few durable events whose types are not (yet) part of the
catalog above. They are persisted and delivered like every other event (with a
sequence number, through `event.notify`, `event.list` and replay); clients that
do not know them skip them, as for any unknown type. Their payloads only ever
gain fields.

| Event type | Payload (JSON object) | Meaning |
|---|---|---|
| `context.compacted` | `item_id`, `covers_from`, `covers_through`, `covered_items`, `model`, `trigger` (`automatic` or `manual`), `tokens_before`, `tokens_after` | Older conversation was summarized into the new item `item_id` (a completed `compaction_summary` item; a `status_update` with a marker in sessions written before that kind existed). The covered items stay in the transcript; only the model view uses the summary. Token counts are the runtime's estimates of the conversation part of the request (model view), before and after. `trigger: "manual"` comes from `session.compact`; records written before the field existed have no `trigger` / token fields. |
| `context.compaction_skipped` | `trigger` (`manual`), `reason` (`nothing_to_compact`), `message`, `tokens`, `item_id` | A `session.compact` turn found nothing to summarize (the conversation is shorter than what is always kept verbatim). The turn still completes. `item_id` names the durable record: a completed `status_update` item with `phase: "compaction_skipped"` in the same turn. Events written before the record existed have no `item_id`, and their skip is known only from the event. |
| `instructions.loaded` | `path`, `kind` (`nested` or `rule`), `trigger`, `tool_name`, `sha256`, `activated_at_item` | A nested instruction file (`docs/CLAUDE.md`) or a path-scoped rule became part of the session's instructions because a tool call touched `trigger` (`docs/architecture/memory.md`). Recorded together with the durable activation (migration 0022); every later request of the session carries the file, also after compaction and restart. Clients show it as `Loaded <path>`. Never carries file content. |

A compaction requested with `session.compact` runs as a **compaction turn**: the
usual `turn.created` / `turn.queued` / `turn.started` / `turn.completed` (or
`turn.failed` with code `compaction_failed`, `turn.interrupted`) events frame
it, and its input item is a completed `compaction_request` item (never shown to
the model). In sessions written before that kind existed, the input item is a
`status_update` whose message starts with "Compaction requested" and carries a
machine-readable marker. See [requests.md](requests.md#compaction-items).
