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
| Durable event | yes | yes | yes | `session.*`, `turn.*`, `item.*`, `tool.execution.*`, `permission.*`, `runtime.*` (state changes), `agent.*`, `process.started/exited` |
| Ephemeral notification | no | no | no | Presence changes (client active/idle), typing indicators, per-connection warnings |
| Pointer event | yes | yes | yes | `process.output` carrying an offset range into chunked process logs |

A client must be able to reconstruct session state from durable events plus a snapshot alone.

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
| Per-connection outbound queue | bounded messages and bytes | Stop pushing live events; keep cursor; resume from store when drained. Ephemeral notifications are dropped |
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

- **Delta coalescing.** Token-level `item.delta` events are batched by the writer (window by
  time and bytes) before persistence. Clients see small chunks; the log never holds one row per
  token. `item.completed` always carries the final content, so deltas are redundant for
  reconstruction once the item completes.
- **Compaction.** Retention may delete the delta rows of completed items. The server returns one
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
| `item.delta`, `tool.execution.output`, `process.output` as individually sequenced events | Coalesced; `process.output` is a pointer event |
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

## 12. Required tests

| Test | Kind | Acceptance |
|---|---|---|
| Replay then live with concurrent appends: no gap, no duplicate after dedup | Property and stress | AC-004, AC-005 |
| Slow subscriber enters catch-up and recovers; producers not blocked | Concurrency | AC-004 |
| Cursor invalid, expired and unavailable behaviours | Integration | AC-004 |
| Sequence gaplessness under concurrent appends from many sessions | Property | AC-005 |
| Crash between commit and publish loses nothing | Fault injection | AC-008, AC-022 |
| Compaction marker keeps client gap detection quiet | Integration | AC-004 |
