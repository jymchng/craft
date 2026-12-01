# Event model

Implemented in `craft_domain::events`. Events are the durable, ordered history
of a session; the event bus is never the source of truth. A client that
reconnects recovers missed events from durable history using its cursor.

## 1. Envelope

Every event follows one flat, versioned JSON envelope (PRD §8.2):

```json
{
  "event_id": "evt_01926f1c-...",
  "event_type": "turn.started",
  "schema_version": 1,
  "sequence": 104,
  "session_id": "ses_01926f1c-...",
  "turn_id": "trn_01926f1c-...",
  "runtime_id": "rtm_01926f1c-...",
  "runtime_generation": 2,
  "timestamp": "2026-12-01T10:00:00Z",
  "correlation_id": "cor_01926f1c-...",
  "causation_id": "cau_01926f1c-...",
  "payload": {}
}
```

| Field | Required | Notes |
|---|:-:|---|
| `event_id` | yes | stable identity; de-duplication key |
| `event_type` | yes | dotted name; known (`EventType`) or unknown (`EventKind::Unknown`) |
| `schema_version` | yes | `>= 1`; version of the **payload** schema for this type |
| `sequence` | persisted only | per-session, 1-based, gapless; assigned by the event store at append |
| `session_id` | yes | |
| `turn_id` | no | when the event relates to a turn |
| `runtime_id`, `runtime_generation` | no | producing runtime; generation requires runtime id |
| `timestamp` | yes | UTC, from the producer's `Clock` |
| `correlation_id` | yes | groups everything caused by one originating request |
| `causation_id` | yes | the command or event that directly caused this one (`CausationId::from(EventId)` for event-caused events; a fresh id for externally initiated ones) |
| `payload` | yes | typed per `event_type` |

Two Rust types model the envelope:

- `NewEvent` -- before persistence, **no sequence**. `NewEvent::new` derives
  `event_type` and `schema_version` from the typed payload so they cannot
  disagree, and refuses `EventPayload::Unknown`.
- `Event` -- persisted: `sequence` + the envelope. Deserializing an `Event`
  without `sequence` fails.

## 2. Event catalog

`EventType` covers every name in PRD §8.3 (50 types). The catalog, the
`EventPayload` enum and the string conversions are generated from one table
(`events/catalog.rs`), and a unit test pins the list to the PRD.

### Session events

| Event type | Payload struct |
|---|---|
| `session.created` | `SessionCreatedPayload` |
| `session.updated` | `SessionUpdatedPayload` |
| `session.archived` | `SessionArchivedPayload` |
| `session.deleted` | `SessionDeletedPayload` |
| `session.forked` | `SessionForkedPayload` |
| `session.status.changed` | `SessionStatusChangedPayload` |
| `session.execution_mode.changed` | `SessionExecutionModeChangedPayload` |
| `session.attached` | `SessionAttachedPayload` |
| `session.detached` | `SessionDetachedPayload` |

### Turn events

| Event type | Payload struct |
|---|---|
| `turn.created` | `TurnCreatedPayload` |
| `turn.queued` | `EmptyPayload` |
| `turn.started` | `EmptyPayload` |
| `turn.completed` | `TurnCompletedPayload` |
| `turn.failed` | `ErrorPayload` |
| `turn.interrupted` | `ReasonPayload` |
| `turn.cancelled` | `ReasonPayload` |

### Item events

| Event type | Payload struct |
|---|---|
| `item.created` | `ItemCreatedPayload` |
| `item.started` | `ItemRefPayload` |
| `item.updated` | `ItemUpdatedPayload` |
| `item.completed` | `ItemCompletedPayload` |
| `item.failed` | `ItemFailedPayload` |
| `item.cancelled` | `ItemCancelledPayload` |
| `item.delta` | `ItemDeltaPayload` |

### Runtime events

| Event type | Payload struct |
|---|---|
| `runtime.created` | `RuntimeCreatedPayload` |
| `runtime.started` | `RuntimeStartedPayload` |
| `runtime.heartbeat` | `RuntimeHeartbeatPayload` |
| `runtime.stalled` | `RuntimeStalledPayload` |
| `runtime.recovering` | `RuntimeRecoveringPayload` |
| `runtime.restarted` | `RuntimeRestartedPayload` |
| `runtime.terminated` | `ReasonPayload` |
| `runtime.failed` | `ErrorPayload` |

### Tool events

| Event type | Payload struct |
|---|---|
| `tool.execution.started` | `ToolExecutionStartedPayload` |
| `tool.execution.output` | `ToolExecutionOutputPayload` |
| `tool.execution.completed` | `ToolExecutionCompletedPayload` |
| `tool.execution.failed` | `ToolExecutionFailedPayload` |

### Permission events

| Event type | Payload struct |
|---|---|
| `permission.requested` | `PermissionRequestedPayload` |
| `permission.approved` | `PermissionResolvedPayload` |
| `permission.rejected` | `PermissionResolvedPayload` |
| `permission.expired` | `PermissionExpiredPayload` |

### Agent events

| Event type | Payload struct |
|---|---|
| `agent.spawned` | `AgentSpawnedPayload` |
| `agent.delegated` | `AgentDelegatedPayload` |
| `agent.started` | `AgentStartedPayload` |
| `agent.progress` | `AgentProgressPayload` |
| `agent.completed` | `AgentCompletedPayload` |
| `agent.failed` | `AgentFailedPayload` |

### Process events

| Event type | Payload struct |
|---|---|
| `process.started` | `ProcessStartedPayload` |
| `process.output` | `ProcessOutputPayload` |
| `process.exited` | `ProcessExitedPayload` |
| `process.terminated` | `ProcessTerminatedPayload` |
| `process.failed` | `ProcessFailedPayload` |


Notes:

- Un-archiving a session has no dedicated event; emit `session.updated` with
  `changed_fields: ["archived_at"]`.
- `session.forked` is emitted on the **new** session; the payload names the
  source session and fork point (entire conversation, turn, item or checkpoint).
- `session.attached` / `session.detached` describe attachments only; they never
  imply a change of execution status.
- `permission.approved` / `permission.rejected` carry the deciding votes;
  `permission.expired` is the only way an unanswered approval resolves.

## 3. Ordering, delivery and replay

- Ordering is guaranteed **within a session** only; there is no global order.
- `sequence` numbers start at 1 and increase by exactly one. Producers never
  choose them: the store assigns the next number in the same transaction that
  updates `Session::last_event_sequence` (`Session::record_event` enforces
  contiguity).
- Delivery is **at-least-once with de-duplication**. Consumers process an
  event only if `detect_gap(last_seen, event.sequence)` returns `None`:
  - `Gap::Missing { from, to }` -- events were skipped: request replay from
    `from` or load a fresh snapshot.
  - `Gap::AlreadySeen { .. }` -- duplicate/redelivery: drop it (idempotent
    consumption).
- `EventCursor { session_id, sequence }` ("seen up to and including");
  string form `ses_<uuid>@<sequence>`.
- `resolve_cursor(after, earliest_available, head)` defines every cursor
  outcome:

| Situation | Result |
|---|---|
| cursor == head, or no events and no cursor | `UpToDate` -> go live |
| cursor < head and `cursor + 1 >= earliest_available` | `Replay { from: cursor + 1 }` -> then live |
| `cursor + 1 < earliest_available` (events compacted/expired) | `SnapshotRequired { earliest_available }` -> client loads `SessionSnapshot`, resumes after its `last_event_sequence` |
| cursor > head (other timeline / forged), or cursor with no events | `Invalid { head }` -> reject; client resyncs from a snapshot |
| cursor for a different session | rejected by the caller before resolution |

The replay-to-live switch must use a consistent high-watermark so no event is
lost between the last replayed event and the first live one; that is the
responsibility of the storage/server layers.

## 4. Schema versioning rules

1. `schema_version` is per event type and starts at 1. This build produces
   `CURRENT_SCHEMA_VERSION` (= 1) for every type.
2. **Within a version only additive, optional changes** are allowed: new fields
   must be `Option<_>` or `#[serde(default)]`. Readers ignore unknown fields
   (no `deny_unknown_fields` anywhere in the event model).
3. Removing or renaming a field, changing its type or meaning requires a new
   version for that event type. Writers emit the newest version they know.
4. Readers decode versions `1..=current` strictly. A **known type with a newer
   version**, and **any unknown type**, deserialize successfully with
   `EventPayload::Unknown(serde_json::Value)`; they must be persisted,
   replayed and forwarded unchanged and never interpreted.
5. A known type at a supported version whose body does not parse is an error
   (corrupt data or schema violation); it is not silently downgraded.
6. Stored events are immutable. Old versions are up-converted on read; history
   is never rewritten.
7. `schema_version = 0` is invalid everywhere.
8. Unknown fields at the envelope level are ignored; unknown event type names
   must still match `[a-z][a-z0-9_]*(.[a-z][a-z0-9_]*)*`, max 128 characters.

Compatibility is covered by `tests/event_envelope.rs` (property tests for
unknown types, future versions and extra fields).

## 5. Streaming items: snapshot + delta strategy

A streaming assistant message must not create a database row per token:

1. **One row per item**, updated in place.
2. **Deltas** (`item.delta`) are numbered `1, 2, 3, ...` per item. The runtime
   *coalesces* tokens into batches (time/size based), so the log grows with
   batches. `StreamingText::apply_delta` is idempotent for redelivered indexes
   and rejects gaps (`ConflictError::DeltaGap`).
3. **Snapshots**: periodically the runtime emits `item.updated` with the full
   payload so far (text + `last_delta_index`). Recovery and reconnecting
   clients restore the latest snapshot and apply only later deltas.
4. **Finalization**: `item.completed` carries the final payload
   (`ContentState::Finalized`, immutable). After finalization, deltas older
   than the snapshot are eligible for retention compaction
   (`EventType::is_compactable`); the finalized content is authoritative.
5. `item.failed` / `item.cancelled` keep the partial text, un-finalized.

The same chunk-index pattern is used for `tool.execution.output` and
`process.output`.

## 6. Reasoning privacy

Private model reasoning is **not representable** as a general event payload:
there is no event type or payload struct for it, and `ItemKind` has no raw
reasoning variant. The only reasoning-related content is
`ItemKind::ReasoningSummary` (a safe, provider-sanctioned summary) and token
*counts* (`TokenUsage::reasoning_tokens`). Tests assert that no event name
contains `reasoning` and that `"reasoning"` is not a valid item kind.

## 7. Untrusted and sensitive content

Tool output, process output, model text and agent results inside payloads are
untrusted data and must be treated as such by every consumer. Producers must
redact secrets before building payloads (`request_payload_summary`,
`input_summary`, process `arguments`); credentials only ever appear as
`CredentialReference`s.
