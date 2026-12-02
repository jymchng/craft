# ADR 0010: Execution, Turn, Runtime, Item and Message: one concept each

- Status: Accepted
- Date: 2026-12-01
- Related: ADR 0002 (durable session model), ADR 0003 (event delivery), ADR 0004 (execution
  supervision); PRD 01 §5, §8; PRD 04 §3, §4, §5, §14; `docs/architecture/domain-model.md`,
  `event-model.md`, `session-lifecycle.md`

## Context

PRD 04 (telemetry, transcripts, replay) was written after the Wave 1 domain model and uses its
own vocabulary: *Execution*, *Turn*, *Message*, *ToolInvocation*, PascalCase event names
(`ProviderInvocationStarted`) and four durability classes. Taking it literally would create
second, overlapping concepts next to the existing `Runtime`, `Turn`, `Item`, `ToolExecution`
and dotted event catalog, and every consumer would have to know which of two models is
authoritative. The platform needs one model.

## Decision

### 1. Execution is a new, *logical* concept; Runtime and Turn are unchanged

| Concept | Is | Identity | Lifetime |
|---|---|---|---|
| `Session` | the durable container of a user task | `SessionId` | until deleted |
| `Execution` (new) | one **logical attempt** at doing work in a session: initial, continuation, retry, replay or branch; has `parent_execution_id` | `ExecutionId` (`exn_`) | from creation until it completes/fails; a failed one stays inspectable forever |
| `Turn` | one user-visible interaction cycle inside an execution | `TurnId` | per user input |
| `Runtime` | the **machinery** currently running work for the session (worker-hosted agent loop, generation, fencing) | `RuntimeId` + `Generation` | replaced on recovery; many runtimes may serve one execution |

Consequences: a retry is a **new** `Execution` pointing at the failed one (it never rewrites the
failed one); recovery resumes the *same* execution on a *new* runtime generation
(`execution.recovered` + `runtime.restarted`); replay and branch results live in separate
executions, so the original history is never overwritten. `Execution` carries
`runtime_version`, an optional configuration snapshot artifact and, for branches, the source
checkpoint.

### 2. A PRD 04 *Message* **is** a domain `Item`

There is one transcript concept: `Item`. `MessageId` is a type alias of `ItemId` (one id space,
one prefix `itm_`). PRD 04 additions are expressed on the existing type, not beside it:

* the six PRD message states map onto `ItemStatus` (`Created`, `InProgress`=Streaming,
  `Completed`=Finalized, `Interrupted` (new), `Failed`, `Redacted` (new)); `Cancelled` is kept
  and presents as *Interrupted*; `MessageLifecycle` is the PRD-named view;
* `Item` gains `execution_id` and `redaction_id`; `TranscriptEntryKind` classifies every
  `ItemKind` for renderers (system/developer/retry/checkpoint/replay-annotation are reserved
  for projections);
* **Redaction is never mutation of history.** `ItemStatus::Redacted` is reachable only through
  `Item::redact(&RedactionRecord)` from a settled state, with an explicit append-only
  `RedactionRecord` that names the item, the reason and the requester. The record and its
  `message.redacted` event are the audit trail.

The `message.*` events (`created`, `updated`, `finalized`, `redacted`) are the *transcript
projection* of the item lifecycle: `item.*` stay the authoritative lifecycle/content events;
`message.created`/`finalized` mark a transcript-visible entry (id, entry kind, execution,
agent, no content), `message.updated` is a *persisted partial-stream snapshot* written under the
`PartialStreamPolicy` (never per token), and `message.redacted` is authoritative (it has no
`item.*` equivalent). State is always reconstructed from `item.*`.

### 3. `ToolInvocation` is `ToolExecution`

`ToolInvocationId` is an alias of `ToolExecutionId` (`tex_`). `ToolExecution` is extended with
execution/agent/parent references, `SideEffectClass`, `ReplayPolicy`, the recorded permission
decision, the approval reference and artifact references. `Unknown` side effects default to
`ReplayRecordedResult`; a policy that could re-execute a possibly side-effecting tool *without*
approval is rejected by the entity.

### 4. Provider invocations are per attempt

`ProviderInvocation` has one record per attempt (`attempt`, `original_invocation_id`,
retry reason/backoff). Failed attempts are never overwritten. Usage is `{reported, estimated}`;
raw payload references can only be attached under `CapturePolicy::Diagnostic`.

### 5. Event names: dotted catalog, PascalCase is documentation

PRD 04 §4.1 names map onto the existing dotted wire catalog (extended by exactly 35 types; the
mapping table is in `event-model.md` §2.1). There is no second event system, no alias names on
the wire, and no duplicated semantics: for example `ToolInvocation*` are `tool.execution.*`,
`ToolPermission*`/`ToolApproval*` are `permission.*`, `SessionStarted/Paused/Resumed/Completed/
Failed/Cancelled` are `session.status.changed`.

### 6. Durability classes are part of the catalog

`EventType::durability()` returns `Durable`, `EphemeralStream` or `TelemetryOnly`.

* `Durable`: sequenced, persisted in the same transaction as the state change, replayable.
* `EphemeralStream` (`item.delta`, `tool.execution.output`, `process.output`,
  `agent.progress`): delivered live per chunk. *Superseded by ADR 0015:* never persisted (the
  event store refuses the class); the durable truth is the item snapshot and the finalizing
  event. State must be reconstructible from the finalizing event alone.
* `TelemetryOnly` (`runtime.heartbeat`): never written to the event log (the store rejects it).
  Durable liveness lives on worker/runtime rows and `worker.lease.*` events.

## Consequences

* Positive: one vocabulary; the existing `Item`/`Turn`/`Runtime`/`ToolExecution` code and the
  protocol crate keep working; PRD 04 requirements are met by extension.
* Positive: failed attempts, replays and branches are first-class and inspectable.
* Negative: `message.*` and `item.*` overlap in time (a streamed assistant message produces both
  families). Mitigated by the explicit rule above and by keeping `message.*` payloads
  content-free; if the duplication proves costly it can be collapsed in a later schema version
  without breaking `item.*` consumers.
* Negative: `ItemStatus::Completed`/`Failed`/`Cancelled`/`Interrupted` are no longer terminal
  states of the transition table (they can move to `Redacted`); code must use
  `ItemStatus::is_settled()` for "content will not change any more".

## Alternatives considered

| Alternative | Why rejected |
|---|---|
| Separate `Message` entity beside `Item` | Two sources of truth for the same transcript; double storage and mapping |
| Make `Execution` replace `Runtime` | Loses the fenced-worker machinery (ADR 0004); an execution outlives runtimes |
| Make `Execution` a synonym of `Turn` | A retry or replay spans many turns; a turn cannot represent "attempt" |
| PascalCase event aliases on the wire | Second naming scheme, double the documentation and compatibility surface |
| Redaction by mutating events or items in place | Destroys the audit trail; contradicts append-only history (PRD 04 §2.3, §14.5) |
