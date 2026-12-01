# Application services: event delivery

> Section of `application-services.md` (merged by the service-layer integrator). Code:
> `crates/craft-application/src/services/{event,hub,relay,snapshot}.rs`. Decision record:
> ADR 0003 (event delivery), ADR 0011 (ports, write batch, outbox).

## 1. Roles

| Component | Role | Owns |
|---|---|---|
| Event store (`EventStore`) | Authoritative, gapless per-session history | sequences |
| Outbox (`OutboxStore`) | Durable list of "committed, not yet fanned out" rows, written in the same atomic step as the event | delivery bookkeeping |
| `OutboxRelay` | Drains the outbox in commit order into a `RelaySink` (the hub) | one task (`JoinSet` + `CancellationToken`) |
| `SubscriptionHub` | Delivery mechanism: per-subscriber bounded queues | subscriber registry |
| `Subscription` | Client-side handle: lazy replay from the store, then live | its cursor |
| `EventService` | Authorized read side: `read_range`, `head`, `snapshot`, `subscribe` | nothing |

Live fan-out is **delivery only**. Every live event is also in the store; a subscriber that cannot keep
up is told to resynchronize instead of being silently skipped. Nothing in the hub is required for
correctness after a restart: a new relay re-delivers undelivered rows, a new subscriber replays from the
store.

Writers never call the hub: state changes commit `{state, events}` in one `UnitOfWork` batch (or
`SessionRepo::create/update`), the store enqueues each event in the outbox atomically, and the relay
publishes it **after commit**. So nothing is ever broadcast that is not durable.

## 2. Subscribe: replay to live without gaps or duplicates

`SubscriptionHub::subscribe(principal, SubscribeRequest { session_id, after_sequence, filter,
capabilities, include_ephemeral })`:

1. Authorize `Operation::Subscribe` (no access at all is `not_found`).
2. **Register** the live receiver (a bounded queue). From now on every `publish` for the session is
   buffered. Over `max_per_session` subscriptions: `rate_limited`.
3. Read the committed high-watermark `H = EventStore::last_sequence` (and the retention floor).
4. Resolve the cursor with `craft_domain::events::resolve_cursor(after, earliest, H)`:
   `Invalid` -> `cursor_invalid`, `SnapshotRequired` -> `cursor_expired`, `UpToDate` -> straight to live.
5. Record `H` as the baseline for live gap detection (`set_baseline`).
6. Return the `Subscription`. Replay of `(after, H]` is **lazy**: each `next()` reads one page
   (`SubscriptionLimits::replay_page`) from the durable store, so a slow consumer never holds the whole
   history in memory.
7. When replay is done, deliver the buffered live events with `sequence > H`; drop anything
   `<=` the last processed sequence.

```mermaid
sequenceDiagram
    participant C as Client
    participant S as Subscription
    participant H as SubscriptionHub
    participant DB as EventStore
    participant R as OutboxRelay
    C->>H: subscribe(after = N)
    H->>H: authorize, register bounded receiver
    H->>DB: last_sequence() = H0, earliest_available()
    alt N beyond head
        H-->>C: cursor_invalid
    else N below retention floor
        H-->>C: cursor_expired (earliest, head, snapshot_required)
    else valid
        H->>S: baseline = H0 (replay range (N, H0])
        H-->>C: Subscription
        loop next()
            S->>DB: read_range(after, through = H0, page)
            S-->>C: events (filtered, capability-gated)
        end
        R->>H: publish(events committed after registration)
        H->>S: push into bounded queue (never blocks)
        S-->>C: live events with sequence > last delivered
    end
```

Why it is correct: the receiver is registered **before** `H0` is read. An event committed before the
read has `sequence <= H0` and is replayed from the store. An event committed after the read is
published after its commit, hence after registration, hence buffered. Events around the boundary may
be in both sets; the `sequence <= last delivered` check removes the duplicate. If the live stream
itself has a hole (relay restarted with stale state, missed publish) the hub detects it from sequence
continuity and queues a **gap marker**; the subscriber re-reads the missing range from the store
instead of trusting the channel. The adversarial test (section 8) interleaves producers and relay
passes with registration, the high-watermark read and every replay page.

### 2.1 Subscriber state machine

```mermaid
stateDiagram-v2
    [*] --> Replaying: subscribe(after) with events to replay
    [*] --> Live: subscribe(after == head)
    Replaying --> Live: (after, H] delivered
    Live --> Repairing: gap marker (hole in live stream)
    Repairing --> Live: missing range re-read from store
    Replaying --> Resync: queue overflow / history unreadable
    Live --> Resync: queue overflow
    Repairing --> Resync: history unreadable
    Live --> Closed: session deleted / hub closed it / close()
    Resync --> Closed: after ResyncRequired frame
    Closed --> [*]
```

## 3. Frames

| Frame | Meaning |
|---|---|
| `Event(Event)` | Durable, sequenced. Consumers de-duplicate by `(session, sequence)`. |
| `Ephemeral(EphemeralEvent)` | Live-only stream frame (`item.delta`, `tool.execution.output`, `process.output`, `agent.progress`); `anchor` is the producer's head. Never replayed. |
| `ResyncRequired { from_sequence, reason }` | The consumer must resubscribe `after from_sequence` (or fetch a snapshot). `reason` is `SlowConsumer` or `HistoryUnavailable`. Always followed by `Closed`. |
| `Closed { reason }` | End of stream (`Resync`, `SessionDeleted`, `SessionClosed`, `Unsubscribed`); `next()` returns `None` afterwards. |

`Subscription::next` is cancel-safe. Dropping a `Subscription` (or `close()`) unregisters it; a failed
`subscribe` unregisters too.

## 4. Backpressure and lag policy

| Resource | Bound | Policy when full |
|---|---|---|
| Per-subscriber durable queue | `limits.subscription.buffer` events | Subscription **terminated**: `ResyncRequired { from_sequence = last processed }` then `Closed`. The queue is cleared (memory freed). Never silent, never unbounded. |
| Per-subscriber ephemeral queue | `limits.subscription.ephemeral_buffer` frames | **Coalesce**: drop the oldest frame of the *same stream* (same item / tool execution / process / delegation), else the oldest overall. Ephemeral frames are never required for correctness. |
| Replay | `replay_page` events per store read, lazily | Read on demand; no history held in memory. |
| Subscriptions per session | `max_per_session` | `subscribe` fails with `rate_limited` (retryable). |
| Producer (`publish`) | none | Never blocks: a `std::sync::Mutex` per subscriber guards a bounded `VecDeque`; the lock is never held across `.await`. A slow consumer cannot slow the relay, other subscribers or committers. |

A terminated subscriber recovers by resubscribing after `from_sequence`; everything it missed is in
the store (or `cursor_expired` tells it to fetch a snapshot).

## 5. Filters and capabilities

* `SubscriptionFilter { types, categories, turn_id }` applies to replay (pushed down to the store where
  possible) and live delivery. Unknown (opaque) event types match only when `categories` is empty.
* `required_capability(EventType)`: ephemeral stream types need `Streaming`; `permission.requested`
  needs `Approvals`; everything else needs nothing. Capability-gated kinds are **skipped** for clients
  that cannot render them, in replay and live. They remain readable with `EventService::read_range`
  (graceful degradation: a TUI without `Approvals` still sees `session.status.changed` to
  `waiting_for_approval`). `capabilities: None` means "renders everything" (SDK, CLI).
* Skipping durable events makes a filtered or capability-limited stream a **subsequence** of the log;
  the `sequence` on each event identifies its position. `delivered_through()` (the resume cursor) also
  advances past skipped events.
* Ephemeral frames additionally require `include_ephemeral`.
* `runtime.heartbeat` (telemetry-only) is never delivered: the store rejects it and the hub ignores it.

## 6. Cursor semantics

| Case | Detection | Error (`ServiceError`) | Client recovery |
|---|---|---|---|
| `after` > head (or any `after` on an empty log) | `resolve_cursor` -> `Invalid` | `cursor_invalid` (`head_sequence`) | Fetch snapshot, resubscribe from `resume_after` |
| `after + 1` below the retained floor (retention sweep) | `SnapshotRequired` | `cursor_expired` (`earliest_available_sequence`, `head_sequence`, `snapshot_required`) | Fetch snapshot, resubscribe |
| History archived to cold storage | the store's `earliest_available` moves past the cursor | `cursor_expired` (there is no separate `unavailable` kind at this layer) | Same |
| `after == head` | `UpToDate` | none | Live immediately |
| Duplicate delivery | `sequence <= last processed` | none | Ignored by the hub and by clients |

`EventService::read_range` returns the same typed errors; a page carries `next_after`, `head`,
`has_more`.

## 7. Outbox relay lifecycle

```mermaid
stateDiagram-v2
    [*] --> Idle: start()
    Idle --> Delivering: rows pending / wake() / poll_interval
    Delivering --> Idle: mark_delivered(ids) after sink accepted
    Delivering --> Backoff: sink error (record_attempt)
    Backoff --> Delivering: retry_backoff elapsed
    Idle --> Stopping: shutdown()
    Delivering --> Stopping: shutdown() (in-flight batch finishes)
    Backoff --> Stopping: shutdown()
    Stopping --> [*]: joined within deadline
    Stopping --> Aborted: deadline expired -> abort_all()
    Aborted --> [*]
```

* `fetch_undelivered(batch_size)` returns rows in commit order; the relay delivers them, **then**
  `mark_delivered`. A crash between the two redelivers: at-least-once, de-duplicated by sequence in the
  hub (and by clients).
* A failed delivery calls `record_attempt` for each row and retries after `retry_backoff`.
* Restart: undelivered rows are still in the outbox; a new relay (and a new hub) delivers them.
  Subscribers of the new hub replay from the store, so nothing depends on the old hub's memory.
* `wake()` shortens latency; the relay also polls every `poll_interval`. Correctness never depends on
  either.
* `shutdown(deadline)` cancels the token, lets the in-flight batch finish, waits up to the deadline,
  then `abort_all()`s the `JoinSet`; `ShutdownReport { graceful, aborted }`. Dropping the handle aborts
  the task. `OutboxRelay::manual` creates a relay without a task, driven by `run_once()` / `drain()`
  (deterministic tests).
* Events of ephemeral-stream types persisted as coalesced batches are in the outbox and are delivered
  like any durable event (they have sequences).
* The sink is the `RelaySink` trait; `SubscriptionHub` implements it. A second sink (external
  webhook, cross-node notifier) is a second implementation, not a change to the relay.

## 8. Snapshot

`EventService::snapshot` builds `SessionSnapshot` (session, last 100 turns, last 200 items, runtime,
pending approvals, active delegations, active processes) at a consistent position: head `H1`, gather,
re-read the session and head `H2`; accept only when `H1 == H2 == session.last_event_sequence`
(bounded retries, then `session_conflict`). `snapshot.last_event_sequence == session.last_event_sequence`
(checked by `SessionSnapshot::validate`). `SessionSnapshotView::resume_after` is the cursor to pass to
`subscribe`.

## 9. Test inventory

| Behaviour | Test (crates/craft-application/tests) |
|---|---|
| Exactly-once, in-order handoff under 250 seeded adversarial schedules (appends and relay passes interleaved at register / high-watermark / every replay page) | `services_events_handoff.rs::two_hundred_fifty_seeded_schedules_...` |
| Same, shrinkable (proptest choice lists) | `...::arbitrary_choice_lists_deliver_...` |
| Real threads: producer, relay task, consumer | `...::concurrent_producer_relay_and_consumer_...` |
| Lazy paged replay; live buffered meanwhile; dedup; two subscribers identical | `services_events_hub.rs` |
| Reconnect with last processed sequence | `reconnect_resumes_after_last_processed_sequence` |
| `cursor_invalid`, `cursor_expired` (archived), floor boundary | `cursor_ahead_of_head_is_invalid`, `archived_history_is_expired_...` |
| Filters (type / category / turn), capability gating of replay and live | `filters_by_type_category_and_turn`, `capabilities_gate_rendering_not_history` |
| Ephemeral live-only, gated, bounded, coalesced; telemetry-only and durable types rejected | `ephemeral_*`, `telemetry_and_durable_types_...` |
| Slow consumer: `ResyncRequired{from_sequence}`, bounded queue, producer unblocked, fast peer unaffected, recovery by resubscribe | `slow_consumer_*` |
| Live gap repaired from the store | `gap_in_the_live_stream_...`, `gap_before_the_first_live_event_...` |
| Drop/close unregisters; `max_per_session` | `unsubscribe_unregisters_and_limit_is_enforced` |
| `session.deleted` and `close_session` end subscriptions | `session_deleted_event_and_close_session_...` |
| Authorization (stranger -> `not_found`, all four access levels may subscribe) | `subscribe_requires_visibility_...` |
| `read_range` paging and cursor errors; snapshot consistency and resume | `event_service_pages_history_...`, `snapshot_is_consistent_...` |
| Relay: retry after failure, at-least-once dedup, restart redelivery, polling with paused time, graceful shutdown, abort after deadline (stuck sink), no leaked task, drop aborts | `services_events_relay.rs` |
