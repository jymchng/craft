# ADR 0015: Ephemeral stream delivery (`stream.notify`)

- Status: Accepted
- Date: 2026-12-01
- Related: ADR 0003 (amends point 9), 0004, 0005, 0010, 0011; PRD 04 §2.2, §4.3, §5.3, §13.1,
  §15.1, §15.2; CLAUDE 9, 10; `docs/api/events.md` ("Ephemeral stream updates"),
  `docs/architecture/event-architecture.md` §3.1, `docs/architecture/runtime-supervision.md`

## Context

Live token streaming did not reach clients end to end.

- The domain classifies `item.delta`, `tool.execution.output`, `process.output` and
  `agent.progress` as `EventDurability::EphemeralStream`, and the application `SubscriptionHub`
  had a live-only path for them (`publish_ephemeral`, a small coalescing queue).
- Nothing fed that path. The agent loop published its coalesced delta batches through
  `WorkerGateway::publish_events`, and the production `StoreGateway` **appended every one of them
  to the event store**: each batch took a session sequence number and an outbox row. They then
  reached subscribers as durable events.
- `craft-server` asked the hub for durable frames only, and its bridge counted and dropped any
  ephemeral frame (`rejected_frames_total{reason="ephemeral_unrepresentable"}`) because the wire
  protocol had nothing but sequenced `event.notify` batches.
- So streaming text was delivered only as durable, sequenced, replayed `item.delta` events,
  which contradicts PRD 04 §2.2 and §15.1 ("do not make every token a durable event"), grows the
  log with output volume and makes every reconnect and late join replay text that
  `item.completed` already contains. Their payload was the stored domain shape
  (`{item_id, delta_index, text}`), not the documented wire shape
  (`{item_id, field, offset, delta}`), so the SDK's `ItemTextTracker` could not decode them
  either. A TUI built on the SDK needs live text.

ADR 0003 point 9 planned to persist coalesced delta rows and compact them after completion. That
keeps the write amplification on the hot path and adds a compaction mechanism whose only purpose
is to delete what should not have been written.

## Decision

1. **Ephemeral stream updates are never written to the event store and never consume a session
   sequence number.** The durable truth of streamed content is the item row's periodic snapshot
   (persisted under the session's `PartialStreamPolicy`, announced by a durable `message.updated`;
   `item.updated` carries a full snapshot when a producer emits one) and `item.completed` with
   the final content. A client that missed updates (slow, disconnected, late joiner) recovers
   from the snapshot or the transcript, never from a replay of deltas.

2. **Port.** `craft_application::ports::EphemeralSink` (`fn offer(&self, EphemeralEvent) ->
   Result<EphemeralReceipt, EphemeralRejected>`): synchronous, bounded, never persists, rejects
   only producer bugs (durable or telemetry-only type, session mismatch, `stream_seq == 0`).
   `SubscriptionHub` implements it; `DroppingEphemeralSink` counts and drops.
   `EphemeralEvent` (moved to the ports, re-exported from `services`) carries `stream_seq`,
   `offset`, `anchor` and `gap` next to the event.

3. **Producer side.** `StoreGateway::publish_events` splits a batch: durable types are appended
   as before (and are the only events returned), ephemeral types are offered to the sink in
   order. The sink is wired with the additive builder `StoreGateway::with_ephemeral_sink`; the
   default is "count and drop" (`ephemeral_stats().no_sink`), so existing constructors and
   headless deployments keep working and still do not store deltas. The gateway supplies what
   the domain payloads lack:
   - `stream_seq`: the producer's own per-entity index (`delta_index`, `chunk_index`); a
     per-delegation counter for `agent.progress`;
   - `offset`: the byte offset of the fragment in the entity's accumulated content, kept as a
     running length per entity and **seeded and resynchronised by every `put_item` of an
     in-progress item** (the snapshot states `last_delta_index` and the text). An item delta
     whose offset cannot be established is not delivered; delivery resumes, flagged `gap`,
     after the next snapshot;
   - `anchor` (`base_sequence` on the wire): the highest durable sequence the gateway has seen
     for the session.

4. **Fencing still applies, cheaply.** A full fence check is two store reads. The gateway caches
   per session the last token that passed it and when. An ephemeral-only batch is accepted on
   the cached verdict when it is for the same token, younger than
   `EphemeralRouting::fence_ttl` (default 1 s) and names only entities already known; otherwise
   the full check runs. Every durable call (every snapshot, every durable event) refreshes the
   verdict; a fenced answer invalidates it immediately.
   *Trade-off:* a superseded worker may deliver ephemeral updates for at most `fence_ttl` after
   losing its lease. It can never make a durable write, and stale live text is repaired by the
   next durable snapshot or completion. `fence_ttl = 0` validates every batch.

5. **Wire.** A new server-to-client notification, `stream.notify`, params
   `{subscription_id?, session_id, updates: [StreamUpdate]}` with
   `StreamUpdate {kind, turn_id?, item_id? | tool_execution_id? | process_id? | delegation_id?,
   stream_seq, base_sequence, gap?, occurred_at, payload}`. `kind` is an open-ended string
   (the four event type names today); for `item.delta` the payload is the existing
   offset-based `ItemDeltaPayload`. It is **additive**: the protocol version stays 1
   (`docs/api/compatibility.md`).

6. **Delivery.** Only to connections that negotiated the `streaming` capability and hold a
   subscription to the session, and only once that subscription is live. Best effort, bounded
   at every hop, with one uniform loss signal:

   | Hop | Bound | On overflow |
   |---|---|---|
   | Hub, per subscriber | separate ephemeral queue (`ephemeral_buffer`, default 64) | drop the oldest queued update of the same entity (else the oldest overall) |
   | Server connection | at most half of the outbound queue (messages and bytes) | drop the `stream.notify`; the connection stays open |
   | Client SDK | the subscription's buffers | drop the update |

   Whoever drops sets `gap: true` on the next update it delivers for that entity; `stream_seq`
   (contiguous from 1 per entity) lets every receiver detect loss independently, including a
   late join. A slow consumer of stream updates never blocks or delays durable `event.notify`
   delivery, other subscribers or the producer, and is never disconnected for it.

7. **SSE.** Stream updates are a distinct event name, `event: stream`, **without** an `id:`
   line, so `Last-Event-ID` is always a durable sequence.

8. **SDK.** `SessionEvent::Stream(StreamUpdate)` (the enum is `#[non_exhaustive]`). The
   subscription drops duplicates by `stream_seq`, sets `gap` on any loss it can see (jump,
   local drop, reconnect, late join), and never lets a stream update apply backpressure.
   `ItemTextTracker` combines durable snapshots with deltas by byte offset: a snapshot never
   shortens text it agrees with, deltas older than a snapshot are ignored, deltas beyond a hole
   are parked (bounded) and spliced on when a snapshot closes it; `needs_refetch()` is the hook
   for `item.get`.

## Consequences

- Positive: the event log no longer grows with output volume; a reconnect or late join replays
  state transitions, not text. Sequence numbers are spent on facts only.
- Positive: one loss model (`stream_seq` + `gap` + refetch) for every hop and every client.
- Positive: durable delivery is strictly isolated from live output: separate hub queue, a
  reserved half of the connection queue, and no code path where an ephemeral frame can
  terminate a subscription or close a connection.
- Negative: clients that relied on sequenced `item.delta` events see no incremental text until
  they handle `stream.notify`. They stay correct (`item.completed` alone has always been
  sufficient by contract). Documented in `compatibility.md`.
- Negative: a late joiner cannot show the text produced since the last snapshot until the next
  snapshot is persisted (at most the `PartialStreamPolicy` period: 2 s or 2048 characters by
  default; never, before completion, under `FinalizeOnly` / `OnInterruption`).
- Negative: the gateway holds bounded per-entity state (index and byte length) because the
  domain payloads carry indices, not offsets. It is rebuilt from the item row after a restart.
- Negative: live text from a just-superseded worker can appear for up to `fence_ttl`.
- Historical logs keep their sequenced `item.delta` rows; they replay through `event.notify`
  unchanged, and clients keep accepting `item.delta` as an event type.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| Keep persisting coalesced delta batches and compact later (ADR 0003 point 9) | Durable write and sequence number per batch on the hot path; replays carry redundant text; needs a compaction mechanism only to undo it. Contradicts PRD 04 §2.2, §15.1 |
| Carry deltas inside `event.notify` with a fake or fractional sequence | Breaks the gap-free sequence contract every client relies on; makes cursors ambiguous |
| A second subscription method for the live stream | Two handshakes to keep consistent, two authorization paths; the session subscription already scopes exactly what a client may see |
| Block the producer when a subscriber is slow (lossless live stream) | Lets one slow client throttle the agent and every other client; violates CLAUDE 8 backpressure rules |
| Disconnect a client that cannot keep up with deltas | Punishes clients for optional traffic; a reconnect storm for a cosmetic stream |
| Merge (coalesce) dropped deltas into their successors in the hub | Lossless for text, but unbounded per-frame growth for a stalled subscriber and payload-specific logic in a delivery component; the snapshot already provides recovery |
| Emit `item.updated` with the full text at every snapshot | Storage quadratic in message length; kept as an option for producers, the row snapshot plus a small `message.updated` notice is the default |
| Validate the fence on every ephemeral batch | Two store reads per token batch; `fence_ttl = 0` remains available where that is acceptable |

## Follow-ups

- *Done.* `EventStore::append` refuses `EphemeralStream` types, like telemetry-only ones, with
  the typed `Constraint` error of `ports::not_appendable` (contract suite: memory and SQLite;
  plain appends and unit-of-work batches). Migration story: none is needed; existing rows are
  never rewritten and stay readable and replayable (tested in `craft-storage`).
- *Done.* The daemon's `EventPublisher` (`StoreEventPublisher`) hands `tool.execution.output`
  to the same `StoreGateway` the worker uses (fenced with the caller's token, cached as in point
  4; `stream_seq` is the tool's `chunk_index`; offsets per stdout/stderr), and the process
  recorder offers `process.output` to the hub. Both are covered by `e2e_live_output`.
- Tool-call-argument deltas (`field: "arguments"`) are representable on the wire but no producer
  emits them yet.
