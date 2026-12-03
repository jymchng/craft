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
  "execution_id": "exn_01926f1c-...",
  "timestamp": "2026-12-01T10:00:00Z",
  "occurred_at": "2026-12-01T10:00:00Z",
  "recorded_at": "2026-12-01T10:00:00.012Z",
  "trace_id": "0af7651916cd43dd8448eb211c80319c",
  "span_id": "b7ad6b7169203331",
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
| `execution_id` | no | logical execution (attempt) the event belongs to (ADR 0010) |
| `timestamp` | yes (or `occurred_at`) | legacy name of `occurred_at`; always written, always equal to it |
| `occurred_at` | on write | UTC, when the action occurred, from the **producer's** `Clock`; wins over `timestamp` when both are read |
| `recorded_at` | persisted only | UTC, when the durable store recorded the event (**store** clock); absent on events written before PRD 04 and then defaults to the timestamp |
| `trace_id`, `span_id` | no | W3C Trace Context ids (32/16 lowercase hex); `span_id` requires `trace_id`; correlation only, never ordering |
| `correlation_id` | yes | groups everything caused by one originating request |
| `causation_id` | yes | the command or event that directly caused this one (`CausationId::from(EventId)` for event-caused events; a fresh id for externally initiated ones) |
| `payload` | yes | typed per `event_type` |

Two Rust types model the envelope:

- `NewEvent` -- before persistence, **no sequence**. `NewEvent::new` derives
  `event_type` and `schema_version` from the typed payload so they cannot
  disagree, and refuses `EventPayload::Unknown`.
- `Event` -- persisted: `sequence` + `recorded_at` + the envelope. Deserializing
  an `Event` without `sequence` fails.

**Time.** `occurred_at` (producer clock) and `recorded_at` (store clock) differ
whenever delivery is delayed or workers are remote. Neither defines ordering:
**replay and consumption order is by `sequence`**, and clocks of distributed
workers are not assumed synchronized. In Rust, `NewEvent::timestamp` holds
`occurred_at` (`NewEvent::occurred_at()`); `Event::recorded_at` is assigned by
the store in `Event::persisted`.

## 2. Event catalog

`EventType` covers every name in PRD §8.3 (50 types) plus the 35 types added by
PRD 04 (85 in total). The catalog, the `EventPayload` enum and the string
conversions are generated from one table (`events/catalog.rs`), and a unit test
pins the list to the two PRDs.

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
| `session.permission_mode.changed` | `SessionPermissionModeChangedPayload` (craft addition after the PRD catalogs; appended at the end of `EventType::ALL`) |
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
| `tool.execution.cancelled` | `ToolExecutionCancelledPayload` |

### Permission events

| Event type | Payload struct |
|---|---|
| `permission.requested` | `PermissionRequestedPayload` |
| `permission.approved` | `PermissionResolvedPayload` |
| `permission.rejected` | `PermissionResolvedPayload` |
| `permission.expired` | `PermissionExpiredPayload` |
| `permission.evaluated` | `PermissionEvaluatedPayload` |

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
| `process.backgrounded` | `ProcessBackgroundedPayload` (WP5: a shell became background work of its session) |
| `monitor.started` | `MonitorStartedPayload` (WP5, process category) |
| `monitor.output` | `MonitorOutputPayload` (WP5: one delivered batch) |
| `monitor.ended` | `MonitorEndedPayload` (WP5: `exited`, `failed`, `stopped`, `expired` or `lost`) |

See `background-work.md` for when these are emitted.

### Execution events (PRD 04)

| Event type | Payload struct |
|---|---|
| `execution.created` | `ExecutionCreatedPayload` |
| `execution.started` | `ExecutionRefPayload` |
| `execution.completed` | `ExecutionRefPayload` |
| `execution.failed` | `ExecutionFailedPayload` |
| `execution.interrupted` | `ExecutionInterruptedPayload` |
| `execution.retried` | `ExecutionRetriedPayload` |
| `execution.recovered` | `ExecutionRecoveredPayload` |
| `execution.branched` | `ExecutionBranchedPayload` |

### Message events (PRD 04, transcript projection of items)

| Event type | Payload struct |
|---|---|
| `message.created` | `MessageCreatedPayload` |
| `message.updated` | `MessageUpdatedPayload` |
| `message.finalized` | `MessageFinalizedPayload` |
| `message.redacted` | `MessageRedactedPayload` |

### Provider events (PRD 04)

| Event type | Payload struct |
|---|---|
| `provider.invocation.started` | `ProviderInvocationStartedPayload` |
| `provider.invocation.completed` | `ProviderInvocationCompletedPayload` |
| `provider.invocation.failed` | `ProviderInvocationFailedPayload` |
| `provider.invocation.cancelled` | `ProviderInvocationCancelledPayload` |
| `provider.request.prepared` | `ProviderRequestPreparedPayload` |
| `provider.request.sent` | `ProviderRequestSentPayload` |
| `provider.first_token` | `ProviderFirstTokenPayload` |
| `provider.retry.scheduled` | `ProviderRetryScheduledPayload` |

### Worker events (PRD 04)

| Event type | Payload struct |
|---|---|
| `worker.assigned` | `WorkerAssignedPayload` |
| `worker.lease.acquired` | `WorkerLeasePayload` |
| `worker.lease.renewed` | `WorkerLeasePayload` |
| `worker.lease.expired` | `WorkerLeasePayload` |
| `worker.lost` | `WorkerLostPayload` |
| `worker.recovered` | `WorkerRecoveredPayload` |

### Checkpoint events (PRD 04)

| Event type | Payload struct |
|---|---|
| `checkpoint.created` | `CheckpointCreatedPayload` |
| `checkpoint.restored` | `CheckpointRestoredPayload` |

### Checkpoint-and-rewind events (ADR 0021)

| Wire name | Payload |
|---|---|
| `session.rewound` | `SessionRewoundPayload` |
| `files.restored` | `FilesRestoredPayload` |
| `snapshot.pruned` | `SnapshotPrunedPayload` |

### Messaging events (WP11, ADR 0023)

| Wire name | Payload |
|---|---|
| `message.sent` | `MessageSentPayload` |
| `message.delivered` | `MessageDeliveredPayload` |
| `message.idle_watch.subscribed` | `IdleWatchSubscribedPayload` |
| `message.idle_watch.fired` | `IdleWatchFiredPayload` |

These share the `message.*` category with the transcript-projection events
(`message.created` …) but are a separate family: they describe messages **between
sessions**, are durable, and need no capability.


### Agentic memory events (WP12)

Metadata only (ids, revisions, scope, slug name, change-feed sequences); never a description or a body.
See `docs/architecture/memory.md` §11.

| Wire name | Payload |
|---|---|
| `memory.saved` | `MemoryChangedPayload` |
| `memory.updated` | `MemoryChangedPayload` |
| `memory.deleted` | `MemoryChangedPayload` |
| `memory.restored` | `MemoryChangedPayload` |
| `memory.linked` | `MemoryLinkedPayload` |
| `memory.recalled` | `MemoryRecalledPayload` |
| `memory.claim_failed` | `MemoryClaimFailedPayload` |

### Replay events (PRD 04)

| Event type | Payload struct |
|---|---|
| `replay.created` | `ReplayCreatedPayload` |
| `replay.started` | `ReplayStartedPayload` |
| `replay.completed` | `ReplayCompletedPayload` |
| `replay.failed` | `ReplayFailedPayload` |
| `replay.diverged` | `ReplayDivergedPayload` |

### 2.1 PRD 04 names -> wire names

PRD 04 §4.1 uses PascalCase names. There is **one** event system: the dotted
catalog above. The PascalCase names are documentation only (never on the wire),
and each maps onto exactly one wire event (or is explicitly non-durable):

| PRD 04 §4.1 name | Wire event | Notes |
|---|---|---|
| `SessionCreated`, `SessionArchived`, `SessionDeleted` | `session.created`, `session.archived`, `session.deleted` | existing |
| `SessionStarted`, `SessionPaused`, `SessionResumed`, `SessionCompleted`, `SessionFailed`, `SessionCancelled` | `session.status.changed` | one event; the target status is in the payload (`running`, `interrupted`, `completed`, `failed`, `cancelled`) |
| `ExecutionCreated`, `ExecutionStarted`, `ExecutionCompleted`, `ExecutionFailed`, `ExecutionInterrupted`, `ExecutionRetried`, `ExecutionRecovered`, `ExecutionBranched` | `execution.created`, `.started`, `.completed`, `.failed`, `.interrupted`, `.retried`, `.recovered`, `.branched` | new |
| `TurnStarted`, `TurnCompleted`, `TurnFailed`, `TurnInterrupted` | `turn.started`, `turn.completed`, `turn.failed`, `turn.interrupted` | existing |
| `MessageCreated`, `MessageUpdated`, `MessageFinalized`, `MessageRedacted` | `message.created`, `.updated`, `.finalized`, `.redacted` | new; a message is an item (ADR 0010) |
| `ProviderInvocationStarted`, `ProviderRequestPrepared`, `ProviderRequestSent`, `ProviderFirstTokenReceived`, `ProviderInvocationCompleted`, `ProviderInvocationFailed`, `ProviderInvocationCancelled`, `ProviderRetryScheduled` | `provider.invocation.started`, `provider.request.prepared`, `provider.request.sent`, `provider.first_token`, `provider.invocation.completed`, `.failed`, `.cancelled`, `provider.retry.scheduled` | new |
| `ProviderStreamChunkReceived` | *(none)* | **ephemeral**: live stream update only, never an event-log record; persisted content is the coalesced `message.updated` snapshot / `item.delta` batch |
| `ToolInvocationStarted`, `ToolInvocationCompleted`, `ToolInvocationFailed`, `ToolInvocationCancelled` | `tool.execution.started`, `.completed`, `.failed`, `.cancelled` | `tool.execution.cancelled` is new; a tool invocation is a tool execution |
| `ToolPermissionRequested`, `ToolApprovalRequested` | `permission.requested` | an approval request *is* the permission request that needs a human |
| `ToolPermissionGranted`, `ToolPermissionDenied` | `permission.evaluated` (policy decision `allow`/`deny`/`ask` + reason) | new; automatic decisions by policy, no approval involved |
| `ToolApprovalGranted`, `ToolApprovalRejected` | `permission.approved`, `permission.rejected` | existing; `permission.expired` covers deadline expiry |
| `AgentSpawned`, `AgentStarted`, `AgentCompleted`, `AgentFailed` | `agent.spawned`, `.started`, `.completed`, `.failed` | existing |
| `AgentHandoffRequested`, `AgentHandoffCompleted` | `agent.delegated`, `agent.completed` | a handoff is a delegation to a child session |
| `AgentCancelled` | `agent.failed` with error code `agent.cancelled` | no separate event |
| `WorkerAssigned`, `WorkerLeaseAcquired`, `WorkerLeaseRenewed`, `WorkerLeaseExpired`, `WorkerLost`, `WorkerRecovered` | `worker.assigned`, `worker.lease.acquired`, `.renewed`, `.expired`, `worker.lost`, `worker.recovered` | new |
| `WorkerHeartbeatReceived` | `runtime.heartbeat` | **not durable per beat** (`telemetry_only`); liveness is durable on the worker/runtime rows and `worker.lease.*` |
| `CheckpointCreated`, `CheckpointRestored` | `checkpoint.created`, `checkpoint.restored` | new |
| `ReplayCreated`, `ReplayStarted`, `ReplayCompleted`, `ReplayFailed`, `ReplayDiverged` | `replay.created`, `.started`, `.completed`, `.failed`, `.diverged` | new |

### 2.2 Durability classes

`EventType::durability()` classifies every type (PRD 04 §4.3):

| Class | Meaning | Types |
|---|---|---|
| `durable` | sequenced, persisted in the same transaction as the state change, replayable, never dropped | every type not listed below |
| `ephemeral_stream` | delivered live per chunk through the `EphemeralSink`, outside the sequence space (ADR 0015); **never appended**: `EventStore::append` refuses the class with a typed `Constraint` error (`not_appendable`). Logs written earlier (coalesced batches) stay readable and replayable; state must be reconstructible from the item snapshot and the finalizing durable event alone | `item.delta`, `tool.execution.output`, `process.output`, `agent.progress` |
| `telemetry_only` | best-effort operational telemetry; **never written to the event log** (the `EventStore` rejects it) | `runtime.heartbeat` |

A runtime component must never treat "broadcast to clients" as "persisted": the
event store commit is the only durability boundary. An event is published to
live subscribers only **after** it is committed (transactional outbox, ADR 0011),
so a crash can never leave clients holding an event that cannot be recovered
from history.

Message events and item events: `item.*` remain the authoritative lifecycle and
content events. `message.created`/`message.finalized` mark a transcript-visible
entry (identity, entry kind, execution, agent; no content), `message.updated` is
a *persisted partial-stream snapshot* (written per `PartialStreamPolicy`, never
per token), and `message.redacted` is authoritative (no `item.*` equivalent).
Reconstruct state from `item.*`.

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

**Upcasting.** An `Upcaster` converts one event type's stored payload JSON from
version *n* to *n + 1*. `UpcasterRegistry` (keyed by `(event type, from
version)`) chains them: decoding a payload older than the type's current
version upcasts it step by step (`EventPayload::decode_with`), a missing step
is an error (the event is *known but unreadable*, unlike a *future* version,
which stays opaque), and the stored record is never rewritten. Every type is at
version 1 today, so `UpcasterRegistry::builtin()` is empty; when a type moves
to v2 its upcaster is added there and its v1 fixture is kept.

**Historical fixtures.** `crates/craft-domain/tests/fixtures/historical/` holds
one JSON event per original event type at schema v1 in the frozen pre-PRD-04
envelope shape (only `timestamp`; no `occurred_at`/`recorded_at`/trace fields),
and `fixtures/v1_prd04/` one per PRD 04 type. `tests/historical_fixtures.rs`
proves that every catalog type has a fixture and that every fixture still
decodes into its typed payload. Historical files are never regenerated.

Compatibility is covered by `tests/event_envelope.rs` (property tests for
unknown types, future versions and extra fields; `occurred_at`/`recorded_at`
defaults) and `tests/historical_fixtures.rs`.

## 5. Streaming items: snapshot + delta strategy

A streaming assistant message must not create a database row per token:

1. **One row per item**, updated in place.
2. **Deltas** (`item.delta`) are numbered `1, 2, 3, ...` per item. The runtime
   *coalesces* tokens into batches (time/size based). They are **ephemeral**:
   delivered live (`stream.notify`), never appended to the event log, never
   holding a sequence number (ADR 0015). `StreamingText::apply_delta` is
   idempotent for redelivered indexes and rejects gaps
   (`ConflictError::DeltaGap`).
3. **Snapshots**: periodically (the session's `PartialStreamPolicy`) the
   runtime persists the item row with the payload so far (text +
   `last_delta_index`) and announces it with a durable `message.updated`
   (`item.updated` carries a full snapshot when a producer emits it). Recovery
   and reconnecting clients restore the latest snapshot (`item.get`) and apply
   only later deltas.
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
