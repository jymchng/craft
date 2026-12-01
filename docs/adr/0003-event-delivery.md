# ADR 0003: Durable event log with at-least-once delivery

- Status: Proposed
- Date: 2026-12-01
- Related: ADR 0002, 0005, 0006; PRD 8, 34.3, 34.4; AGENTS 7; CLAUDE 9;
  `docs/architecture/event-architecture.md` (mechanics); `event-model.md` (catalogue, owned elsewhere)

## Context

Multi-client consistency (PRD 8) depends on every client being able to reconstruct the same
state. OpenCode V1 and the current V2 `/api/event` stream are explicitly ephemeral: slow
consumers fail and events during disconnection are missed (Verified). OpenCode V2 added a durable
`GET .../log?after=<seq>&follow=true` route (Verified, experimental). Codex pages persisted
items but no event sequence cursor was seen (Unverified absence). PRD 34.3 requires the durable
store to be authoritative and broadcast to be only a delivery mechanism.

## Decision

1. **The `events` table is the source of truth for history.** It is append-only, with
   primary key `(session_id, sequence)`. `sequence` is a gapless, monotonic integer per
   session, allocated inside the same transaction that changes domain state (ADR 0006).
   Global ordering across sessions is not provided.
2. **Envelope** (PRD 8.2): `event_id` (uuid v7), `event_type`, `schema_version`, `sequence`,
   `session_id`, optional `turn_id`/`runtime_id`/`runtime_generation`, `timestamp`,
   `correlation_id`, `causation_id`, typed `payload`. Public event payloads are defined in
   `craft-protocol`, not exposed from domain types (CLAUDE 10).
3. **Delivery is at-least-once with consumer-side deduplication by `(session_id, sequence)`.**
   No exactly-once claim. Every client-visible mutation of event consumption is idempotent.
4. **Two classes** of server-to-client messages:
   - *Durable events*: sequenced, persisted, replayable.
   - *Ephemeral notifications*: unsequenced, droppable, never required to reconstruct state
     (presence changes, live typing indicators). Marked `durable: false` in the schema.
5. **Replay-to-live handoff uses subscribe-then-read-then-merge** (algorithm in
   `event-architecture.md`): register the live subscriber first, read the committed
   high-watermark `H`, stream `(cursor, H]` from the store, then deliver buffered live events
   with `sequence > H`, re-reading the store on any gap.
6. **Live fan-out is a bounded in-process broadcast per session**, published after commit while
   the per-session append order is still held. It is an optimisation: a lagging or full
   subscriber is moved to store-backed catch-up instead of failing the stream.
7. **Cursor semantics**: the cursor is `after_sequence` (exclusive) plus, optionally, the
   `log_epoch` returned by the server. Defined failures:
   `cursor_invalid` (greater than head or epoch mismatch), `cursor_expired` (below the
   retention floor; response carries the nearest snapshot sequence), `cursor_unavailable`
   (session archived to cold storage). Clients recover from `expired`/`unavailable` by fetching
   a snapshot (`session.get` with state) then subscribing from the snapshot sequence.
8. **Snapshots** accelerate recovery but never replace the log; a snapshot records the last
   included sequence (PRD 8.6). Snapshots are not checkpoints (AGENTS 7.2).
9. **High-volume streams are not stored one row per token**: item deltas are coalesced by a
   group-commit writer (time/size window); process output goes to chunked process-log storage
   with byte offsets and appears in the event log as coalesced pointer events. After an item
   completes, its delta rows may be compacted per retention policy; replays substitute one
   `event.compacted {from_sequence, to_sequence}` marker so sequences stay gap-free for clients.
   *Amended by ADR 0015:* coalesced delta batches (`item.delta`, `tool.execution.output`,
   `process.output`, `agent.progress`) are not stored at all. They are ephemeral stream updates
   delivered live in `stream.notify`; the durable record is the item snapshot and the
   finalizing event. Compaction applies only to delta rows written before that change.
10. Clients detect sequence gaps and respond by re-requesting replay; they never invent state.

## Consequences

- Positive: reconnection, a second client, and crash recovery use one mechanism. Event
  consumers (UI, audit, metrics) are projections.
- Positive: the in-memory bus can be replaced (e.g. with Postgres `LISTEN/NOTIFY`) without
  changing semantics, because correctness comes from the store.
- Negative: every event is a database write; SQLite has one writer. Mitigated by group
  commit and delta coalescing, to be proven by benchmarks (risk R2).
- Negative: compaction, retention and cursor-expiry add client-visible edge cases that need
  explicit tests (property tests on handoff; fault injection).
- Negative: public event schemas become a compatibility surface with versioning cost.

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| In-memory broadcast only (OpenCode V1/V2 `/api/event` style) | Misses events on disconnect; contradicts PRD 34.3 |
| External broker (Kafka, NATS, Redis streams) | PRD 8.1 and 34.10 forbid without demonstrated need; adds an operational dependency to a local tool |
| Transactional outbox + relay worker, with state tables as source and events published later | Extra moving part and lag; unnecessary when the event table is itself the log written in the state transaction |
| Per-event ack gating delivery (strict window) | Head-of-line blocking for one slow client; acks are used for resume position and flow control only |
| Global total order sequence | Needless serialisation across unrelated sessions (PRD 8.5 requires per-session order only) |
| One row per token delta, forever | Unbounded growth and write amplification; coalescing plus compaction chosen |
