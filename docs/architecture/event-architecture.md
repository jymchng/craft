# Event architecture

> Target design; components are **planned**. Decision record: ADR 0003. The event *catalogue*
> and payload schemas belong to `event-model.md` (maintained elsewhere); this document defines
> the **mechanics**: persistence, ordering, delivery, replay, backpressure, snapshots and
> retention. Where the PRD's event list conflicts with the mechanics here, the differences are
> called out in section 9 for the catalogue owner.

## 1. Principles

1. The durable `events` table is the source of truth for history; broadcast is a delivery
   optimisation (PRD 34.3).
2. State change and event append happen in **one transaction**. There is no state without an
   event and no event without state.
3. Ordering is per session, by a gapless monotonic `sequence`. Cross-session order is not
   defined.
4. Delivery is at-least-once; consumers deduplicate by `(session_id, sequence)`.
5. Events are domain facts or explicitly defined protocol notifications, never UI instructions
   (PRD 34.4).
6. A reconnecting client can always recover from the store; a slow client never fails the stream.

## 2. Write path

```mermaid
flowchart LR
    CMD["Command or worker write (fenced)"] --> SVC["Application service"]
    SVC --> TX["Begin transaction on writer connection"]
    TX --> ST["Apply state change (compare-and-set where needed)"]
    ST --> SEQ["Allocate N sequence numbers: UPDATE sessions SET last_sequence = last_sequence + N"]
    SEQ --> INS["INSERT events rows"]
    INS --> COMMIT["COMMIT"]
    COMMIT --> PUB["Publish wake-up with last sequence while holding per-session append order"]
    PUB --> HUB["Per-session bounded broadcast"]
    HUB --> SUBS["Subscriber tasks"]
```

Details:

- `sequence` starts at 1 per session and increments by exactly one per event. Batches allocate a
  contiguous range in one statement.
- The group-commit writer coalesces writes from many sessions into one transaction when
  latency budget allows (target a few milliseconds), preserving per-session order.
- The wake-up is published **after commit**. If the process dies between commit and publish,
  nothing is lost: subscribers rebuilt after restart read from the store.
- `event_id` is a UUID v7 for global identification and deduplication across systems; it is not
  used for ordering.
- Payloads are protocol-shaped JSON with `schema_version`. Internal domain types are mapped to
  public payloads at the application edge; they are never serialised directly as the permanent
  contract.

### 2.1 Event envelope

| Field | Required | Notes |
|---|---|---|
| `event_id` | yes | UUID v7 |
| `event_type` | yes | Namespaced, e.g. `turn.started` |
| `schema_version` | yes | Per event type |
| `sequence` | yes | Per session, gapless, starts at 1 |
| `session_id` | yes | |
| `turn_id` | no | When applicable |
| `runtime_id`, `runtime_generation` | no | Present on runtime-originated events |
| `timestamp` | yes | Server clock, RFC 3339 UTC |
| `correlation_id` | yes | Groups events from one command or turn |
| `causation_id` | no | Event or command that caused this one |
| `durable` | yes | `true` for sequenced events (always true in the log); notifications use a different message type |
| `payload` | yes | Typed per event type |

## 3. Durable events and ephemeral notifications

| Class | Sequenced | Persisted | Replayable | Examples |
|---|---|---|---|---|
| Durable event | yes | yes | yes | `session.*`, `turn.*`, `item.created/updated/completed/...`, `tool.execution.started/completed/...`, `permission.*`, `runtime.*` (state changes), `agent.spawned/completed/...`, `process.started/exited` |
| Ephemeral stream update | no (`stream_seq` per entity only) | no | no | `item.delta`, `tool.execution.output`, `process.output`, `agent.progress` (ADR 0015) |
| Ephemeral notification | no | no | no | Presence changes (client active/idle), typing indicators, per-connection warnings |
| Pointer event (planned) | yes | yes | yes | A durable event carrying an offset range into chunked process logs |

A client must be able to reconstruct session state from durable events plus a snapshot alone.

### 3.1 Two paths (implemented)

```mermaid
flowchart TB
    AL["Agent loop / tools (worker)"] -->|"publish_events(token, batch)"| GW["StoreGateway (fence check)"]
    GW -->|"durable types"| ES["EventStore.append: sequence allocated, outbox row"]
    ES --> OB["Outbox"]
    OB -->|"OutboxRelay, at-least-once"| HUBD["SubscriptionHub.publish"]
    GW -->|"ephemeral types: stream_seq, byte offset, anchor"| SINK["EphemeralSink.offer (never persisted)"]
    SINK --> HUBE["SubscriptionHub: per-subscriber ephemeral queue (bounded, drop oldest of the entity, gap)"]
    HUBD --> SUBQ["Per-subscriber durable queue (bounded, overflow = resync)"]
    SUBQ --> BR["Subscription bridge (one per subscription)"]
    HUBE --> BR
    BR -->|"event.notify (must deliver; full queue closes the slow connection)"| CONN["Connection outbound queue"]
    BR -->|"stream.notify (droppable; at most half the queue; gap on drop)"| CONN
    AL -->|"put_item: periodic snapshot, final content"| ITEM["Item row (durable)"]
    ITEM -.->|"item.get after a gap"| CONN
```

| | Durable path | Ephemeral path |
|---|---|---|
| Entry | `WorkerGateway::publish_events` (durable types), every service write | `WorkerGateway::publish_events` (ephemeral types): the agent loop, and the tool layer's `EventPublisher` (live tool output), which the daemon routes through the same `StoreGateway`; managed process output from the daemon's process recorder (`EphemeralSink::offer`, no worker token) |
| Storage | event store + outbox, same atomic step | none: `EventStore::append` refuses ephemeral types (`not_appendable`), so a writer that bypasses the gateway cannot store them either |
| Ordering | gap-free session `sequence` | `stream_seq` per entity; `base_sequence` (the durable head seen by the producer) as a hint |
| Fan-out | outbox relay, at-least-once, de-duplicated by sequence | direct `EphemeralSink::offer`, at-most-once |
| Fencing | lease re-validated inside the append | full check on the first update of an entity and at most every `fence_ttl`, cached in between; any durable call refreshes or invalidates it |
| Slow subscriber | terminated with `ResyncRequired`, resumes from the store | oldest updates of the entity dropped, next one carries `gap` |
| Slow connection | closed (`slow_consumer`), resumes with its cursor | `stream.notify` dropped, connection kept |
| Recovery of a client | replay from `after_sequence`, or snapshot | refetch the durable item snapshot; never replay |
| Capability | none (per-type gating for some types) | `streaming` |

Why two paths: one row and one sequence number per token batch makes the log grow with
output volume and makes every reconnect replay megabytes of text that `item.completed`
already contains (PRD 04 2.2, 15.1). Why not a pure in-memory broadcast for everything:
PRD 34.3, durable history is authoritative. The split keeps both properties: nothing a
client needs for correctness is ephemeral, and nothing ephemeral costs a durable write.

A crash loses the updates in flight and nothing else: the item row holds the last
snapshot (how old it may be is the session's `PartialStreamPolicy`), and the worker's
recovery finalises or interrupts the item durably.

## 4. Subscription and the replay-to-live handoff

The requirement (PRD 8.4): no event missed between replay and live. The server uses
**subscribe-then-read-then-merge**:

```mermaid
sequenceDiagram
    participant C as Client
    participant SUB as Subscriber task (per connection and session)
    participant HUB as Session broadcast
    participant DB as Event store

    C->>SUB: session.subscribe (after_sequence = N)
    SUB->>HUB: register receiver (buffer starts)
    SUB->>DB: read head H = last_sequence (committed)
    alt N greater than H or log_epoch mismatch
        SUB-->>C: error cursor_invalid
    else N below retention floor
        SUB-->>C: error cursor_expired (snapshot_sequence hint)
    else valid
        loop pages of events with N below sequence at most H
            SUB->>DB: read page after cursor
            SUB-->>C: event notifications in order
        end
        loop drain buffered live events
            HUB-->>SUB: wake-up for sequence S
            alt S at most last delivered
                SUB->>SUB: drop duplicate
            else S equals last delivered plus 1
                SUB-->>C: deliver live event
            else gap
                SUB->>DB: read missing range
                SUB-->>C: deliver missing then S
            end
        end
    end
```

Why it is correct: the receiver is registered *before* `H` is read. Any event committed before
registration has `sequence at most H` and is delivered by the store read; any committed after is
in the buffer (publish happens after commit under per-session append order). Events near the
boundary may appear in both sets, which the duplicate check removes. Gaps (buffer overflow,
missed wake-up) are repaired by re-reading the store, so the broadcast may be lossy without
harming correctness.

### 4.1 Subscriber state machine

```mermaid
stateDiagram-v2
    [*] --> Replaying: subscribe with cursor
    Replaying --> Live: caught up to head and buffer merged
    Live --> CatchUp: receiver lagged or outbound queue full
    CatchUp --> Live: store reads reach head
    Live --> Closed: unsubscribe or connection closed
    Replaying --> Closed: error or connection closed
    CatchUp --> Closed: connection closed
    Closed --> [*]
```

### 4.2 Acknowledgements

- Clients send `event.ack {session_id, sequence}` periodically. The server stores the highest
  acknowledged sequence on the attachment (throttled writes) so a reconnecting client with the
  same `client_id` may omit its cursor and resume from `last_acked_sequence + 1`.
- Acks are **not** required for delivery. They provide a resume hint and a flow-control window
  (maximum unacknowledged events per subscription, configurable). When the window is full the
  subscriber enters `CatchUp` (pull-on-drain) instead of buffering without bound.
- Re-delivery after reconnect overlaps the last unacked region by design; clients deduplicate.

## 5. Backpressure and slow consumers

| Resource | Bound | Policy when full |
|---|---|---|
| Per-session broadcast buffer | fixed capacity (e.g. 1024 wake-ups) | Lagging receivers get a `Lagged` signal and switch to `CatchUp` |
| Per-connection outbound queue | bounded messages and bytes | Durable frames: the connection is closed as a slow consumer and resumes from its cursor. Ephemeral stream updates may use at most half of the queue and are dropped beyond that (the connection stays open; the next update of the entity carries `gap`) |
| Per-subscriber ephemeral queue | fixed capacity (default 64 updates), separate from the durable queue | Drop the oldest update of the same entity (else the oldest overall); the next update of an entity that lost one carries `gap` |
| Request ingress (per connection / global) | bounded | Reject with `overloaded` (retryable) and a retry hint |
| Group-commit writer queue | bounded | Callers await (backpressure to producers); worker streams slow down; no unbounded task spawning |
| Replay page size | fixed (e.g. 500) | Server-side paging; no whole-history in memory |

Slow consumers never block producers and are never silently dropped without recoverability. A
connection that stays in `CatchUp` beyond a configured time is closed with `slow_consumer`;
the client reconnects with its cursor.

## 6. Cursors and failure semantics

| Case | Detection | Response | Client recovery |
|---|---|---|---|
| Cursor beyond head | `after_sequence` greater than `last_sequence` | `cursor_invalid` | Fetch snapshot, subscribe from snapshot sequence |
| `log_epoch` mismatch (database restored from backup, session recreated) | Epoch compare | `cursor_invalid` | Discard cached state, fetch snapshot |
| Below retention floor (events compacted or deleted) | `after_sequence` below `retention_floor` | `cursor_expired` with `snapshot_sequence` | Fetch snapshot, resume from there |
| Session archived to cold storage | Storage reports unavailable | `cursor_unavailable` | Unarchive or fetch snapshot |
| Duplicate delivery | Client sees `sequence` at most last applied | none | Ignore |
| Gap detected by client | Next sequence differs from last plus 1 | none | Re-request replay from last applied |

The cursor is a plain integer plus an optional `log_epoch`. It is deliberately transparent and
documented as public contract, so non-Rust clients can implement it without special tooling.

## 7. Snapshots and checkpoints

| | Snapshot | Checkpoint |
|---|---|---|
| Purpose | Reconstruct logical state quickly | Record enough execution state to resume a runtime |
| Consumer | Clients and the application | Supervisor and agent loop |
| Contents | Session metadata, status, turns, relevant items, active runtime summary, pending approvals, active child agents, active processes, `last_sequence` | Pending tool calls, partial streaming markers, context reference, runtime generation |
| Authority | Derived from events and state; may be rebuilt | Authoritative for resumption only; never replaces events |
| Creation | After N events or time, on turn completion, on demand | At runtime boundaries (before turn, after model response, around tools, after permission, after turn) |

Snapshot creation reads state and `last_sequence` in one read transaction so the pair is
consistent. A snapshot is valid for resuming a subscription at `snapshot.last_sequence`.

## 8. Retention, compaction and volume control

- **Deltas are not stored.** Token-level output is coalesced by the producer (window by time
  and bytes) into `item.delta` stream updates that take the ephemeral path of section 3.1: the
  log never holds a row per token **or per batch**. The durable record of streamed content is
  the item row's periodic snapshot and `item.completed`, which always carries the final
  content (ADR 0015 supersedes the "coalesce, persist, compact later" plan of ADR 0003
  point 9 for these types).
- **Compaction.** Logs written before ADR 0015 contain coalesced delta rows; retention may
  delete those of completed items. The server returns one
  `event.compacted {from_sequence, to_sequence}` record in their place, so client sequence
  checks stay gap-free. Compaction is never silent: it writes a marker and respects the
  configured retention policy (PRD 20.4).
- **Process output** is stored in chunked process logs addressed by byte offset (the same idea
  as OpenCode's PTY output cursor, Verified); the event log carries pointer events. Clients fetch
  chunks with `process.logs`.
- **Heartbeats** update the runtime row and are not appended per beat (`runtime-lifecycle.md`).
- **Archival.** Cold storage is optional and always explicit; the cursor error
  `cursor_unavailable` exists for it.

## 9. Differences from the PRD event list (for the catalogue owner)

| PRD item | Treatment here |
|---|---|
| `runtime.heartbeat` as an event | Stored on the runtime row; event only sampled or on threshold trips |
| `item.delta`, `tool.execution.output`, `process.output`, `agent.progress` as individually sequenced events | Not sequenced at all: ephemeral stream updates (section 3.1, ADR 0015) |
| `session.attached` / `session.detached` | Durable (low volume) for audit; presence activity itself is ephemeral |
| Event ordering "per session" | Same; gapless sequence plus `log_epoch` added |

## 10. Idempotent consumption

Consumers apply an event only if `sequence = last_applied + 1`; if `sequence <= last_applied`
they ignore it; if greater they trigger replay. Server-side projections (metrics, audit) use
the same rule with a stored `last_applied` per projection. Handlers must be deterministic with
respect to the event, so reprocessing is safe.

## 11. Optional future transport

If a deployment needs multi-node fan-out, replace the in-process hub with Postgres
`LISTEN/NOTIFY` or another notifier **behind the same notifier trait**. Correctness still comes
from the store; the notifier only wakes subscribers (ADR 0003, ADR 0008 section 8.3).

## 12. Daemon-wide feed (implemented, ADR 0022)

Session ordering stays per session (principle 3). Multi-session views (the TUI agent hub, web and
mobile dashboards) use a **separate durable projection** with its own store-wide order instead of
polling every session:

```mermaid
flowchart LR
    OB["Outbox (commit order)"] -->|"OutboxRelay, at-least-once"| FAN["FanoutSink"]
    FAN -->|"1. live fan-out"| HUB["SubscriptionHub (session.subscribe)"]
    FAN -->|"2. project"| PRJ["Projector"]
    PRJ -->|"one transaction: state + rows, guarded by projected_sequence"| HS["hub_session_state + hub_feed"]
    PRJ -->|"after commit"| FH["FeedHub (bounded per subscriber)"]
    SVC["session.mark_seen / hub.preferences.set"] -->|"principal rows"| HS
    SVC --> FH
    FH --> FB["feed bridge -> feed.notify"]
    HS -->|"replay (after, H]"| FB
```

- **Order.** `hub_feed.feed_sequence` is `INTEGER PRIMARY KEY AUTOINCREMENT`: assigned in commit
  order by the single SQLite writer, never reused (the high-water mark survives retention). It may
  have holes; readers never rely on contiguity.
- **What is projected.** Only hub-relevant facts, summarised: session created / status / title /
  archived, turn started / ended (with the usage aggregate), permission requested / decided, child
  agent spawned / ended, activity-line changes (tool start / finish, recovery). Principal entries
  (`attention`, `preferences`) are written by the service. Deltas, items and tool output never
  reach the feed.
- **Idempotence.** The relay is at-least-once; the projector skips events at or below
  `hub_session_state.projected_sequence` and the store applies the state and appends the rows in
  one transaction, so a redelivered batch changes nothing (a unique `(session_id,
  event_sequence)` index backs this up). Transient store failures fail the relay pass and are
  retried; permanent ones are logged and that batch's projection is skipped.
- **Handoff.** Same register → high-watermark → replay → live algorithm as section 4, keyed by
  `feed_sequence`. A live entry that is not `cursor + 1` triggers a store re-read of
  `(cursor, entry]` before it is delivered, which also covers two writers publishing out of commit
  order.
- **Visibility.** Per entry at delivery: session entries for the owner, operators and session /
  project grant holders; principal entries for that principal only. Coverage advances over
  invisible entries. Workspace scoping uses the denormalised working directory with a
  component-wise prefix match.
- **Cursors.** `after > head`: `cursor_invalid`; below the retained floor: `cursor_expired`
  (reload with `session.list`, resubscribe from the head). Retention is explicit
  (`OverviewService::prune_feed`, operator only).
- **Backpressure.** 1024 queued entries per subscriber (overflow: `resync_required` notice with the
  cursor, subscription ends); 1024 feed subscriptions per daemon; slow connections are closed as
  for `event.notify`.
- **Per-session hub state.** `hub_session_state` also holds the activity line (bounded, single
  line, no model call), the usage aggregate of completed turns and `status_sequence` (the event that
  set the current status), from which per-principal attention is derived together with
  `hub_seen` markers. Attention is computed on read, never stored.
- **Consistency.** The projection follows commits by the relay latency; `session.list` /
  `session.get` annotations read the same projection.

## 13. Required tests

| Test | Kind | Acceptance |
|---|---|---|
| Replay then live with concurrent appends: no gap, no duplicate after dedup | Property and stress | AC-004, AC-005 |
| Slow subscriber enters catch-up and recovers; producers not blocked | Concurrency | AC-004 |
| Cursor invalid, expired and unavailable behaviours | Integration | AC-004 |
| Sequence gaplessness under concurrent appends from many sessions | Property | AC-005 |
| Crash between commit and publish loses nothing | Fault injection | AC-008, AC-022 |
| Compaction marker keeps client gap detection quiet | Integration | AC-004 |
| Feed: replay then live without gap or duplicate under concurrent appends; redelivery idempotent; visibility per principal; workspace filter; cursor invalid / expired | Integration (`craft-application/tests/services_overview.rs`, `craft-server/tests/ns_hub.rs`, `craft-daemon/tests/e2e_hub.rs`) | AC-004 |
| Ephemeral updates never reach the store or the sequence space; stalled subscriber bounded; durable frames never delayed | Integration and concurrency (`services_events_stream.rs`, `worker_gateway_stream.rs`) | AC-004, AC-005 |
| `stream.notify` only with `streaming`, session isolation, slow consumer keeps its connection, SDK reconstructs text end to end | Integration over real sockets (`craft-server/tests/stream.rs`, `stream_e2e.rs`) | AC-003, AC-004 |
