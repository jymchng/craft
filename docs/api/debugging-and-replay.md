# Debugging and replay API

How a client reads the transcript, inspects what happened inside a session, and
replays or compares executions (PRD 04 sections 5, 7 to 14). Everything here is
**additive within protocol version 1** ([compatibility.md](compatibility.md)) and
uses the same JSON-RPC conventions, pagination, idempotency keys and error
taxonomy as the rest of the protocol. Method tables: [requests.md](requests.md);
events: [events.md](events.md); errors: [errors.md](errors.md).

## Concepts

| Concept | Meaning | Id |
|---|---|---|
| Session | Durable container of a user task. | `ses_` |
| Execution | A logical attempt to perform work: initial, continuation, retry, replay or branch. A session has many; a failed one stays inspectable. Not a runtime, not a turn. | `exn_` |
| Transcript entry | A canonical user-facing record (message, tool call/result, handoff, approval, error, retry, checkpoint, replay annotation). Same records for every client. | `msg_` |
| Provider invocation | One request (attempt) to a model provider. Retries are separate records. | `pvi_` |
| Tool invocation | One execution of a tool, with its permission decision and replay policy. | `tli_` |
| Trace / span | Distributed-trace correlation (opaque tokens, W3C hex under OpenTelemetry). | token |
| Checkpoint | Versioned snapshot of execution state; a starting point, not a substitute for event history. | `chk_` |
| Replay | A durable manifest describing how to re-walk history in a chosen mode. | `rpl_` |
| Artifact | Large or sensitive payload addressed by `ArtifactRef`, read in bounded ranges. | `art_` |

All sequence numbers are positions in the **session event sequence**; ordering
never relies on timestamps (`occurred_at` and `recorded_at` are diagnostic).

## Capture policy and authorization

What exists to inspect depends on the **capture level** in force when it was
recorded (explicit and visible through `retention.get`, `effective_capture`):

| Level | Recorded | Raw provider payloads |
|---|---|---|
| `minimal` | Metadata, timing, status, counts, correlation ids. No prompt or response content. | no |
| `standard` (default) | Normalized transcript, tool invocation metadata, structured errors, provider usage. | no |
| `diagnostic` | Additionally provider request/response payloads, detailed tool inputs and outputs, fuller context. | if `raw_provider_payloads` is set; stricter retention |

Records never contain credentials; secrets are redacted before storage, export
and external telemetry. Missing data is reported honestly: a record captured at
`minimal` has no content, and an expired artifact is `available: false`.

**Access to a session never grants access to its internals.** Each method needs a
negotiated capability and a principal grant of the same name (`transcript.read`,
`debug.inspect`, `trace.read`, `replay.create`, `replay.run`, `artifact.read`,
`diagnostics.export`), on top of the session access level. Raw or diagnostic
content needs one more grant, `raw_payload.read`:

| Operation | Needs | Denial |
|---|---|---|
| Read transcript, executions | observer + `transcript.read` | `-32009` / `-32002` |
| Timeline, provider/tool inspectors, checkpoints | observer + `debug.inspect` | `-32009` / `-32002` |
| Traces and spans | observer + `trace.read` | `-32009` / `-32002` |
| Read a `standard` artifact | observer + `artifact.read` | `-32009` / `-32002` |
| Read a `diagnostic` or `raw` artifact | the above + `raw_payload.read` (and a `reason`) | `-32029 raw_payload_access_denied` |
| See `raw_request` / `raw_response` references | `raw_payload.read` (otherwise only `raw_captured: true`) | omitted |
| Create / start / cancel a replay | editor + `replay.create` / `replay.run` | `-32009` / `-32002` |
| Export sanitized bundle | observer + `diagnostics.export` | `-32009` / `-32002` |
| Export `include_raw` or `capture_level: diagnostic` | the above + `raw_payload.read` and a `reason` | `-32029` |
| Change retention or capture; redact or delete | owner (`global`: administrator) | `-32002` |

## Transcript

```json
{"jsonrpc":"2.0","id":1,"method":"transcript.get","params":{"session_id":"ses_01J","latest":true,"limit":50}}
```

`transcript.get` positions the read with **at most one** of: `after_sequence`
(incremental sync: entries created *or changed* after that event sequence),
`from_sequence`/`to_sequence` (inclusive range), `around_message_id`,
`around_event_id` (a `window` of entries on each side) or `latest`; or continues
with an opaque `cursor` (`next_cursor` / `prev_cursor`). Filters: `agent_id`,
`include_child_agents`, `execution_id`, `turn_id`, `kinds`. The result carries
`head_event_sequence`, `has_more_before`, `has_more_after`.

**Staying in sync without duplicates**

1. `transcript.get {latest: true}`; remember `head_event_sequence` = H.
2. `session.subscribe {after_sequence: H}`: live events continue gap-free.
   `message.*` events (or a later `transcript.get {after_sequence}`) update
   entries by `id`; applying an entry is idempotent (replace by id, keep the
   higher `updated_sequence`).
3. After a reconnect or a `GapDetector` gap, `transcript.get {after_sequence: last}`
   recovers missed entries. An expired cursor (`-32008`) means: fetch `latest`
   again.

**Entry lifecycle.** A streamed assistant message keeps one `msg_` id through
`created`, `streaming`, then `finalized` (authoritative), or `interrupted` /
`failed` (with `partial: true` and the content persisted so far), and may later
become `redacted` (no content, `redaction` set). Deltas are not entries.

**Agents.** The default transcript is the root agent's conversation with concise
`agent_handoff` / `subagent_activity` entries (`parent_agent`, `child_agent`,
`handoff`: reason, task, input context, child status, result). A child's own
messages are addressed with `agent_id`; `include_child_agents` interleaves them.

**Multimodal.** Non-text parts are `ContentPart`s with an `ArtifactRef` and a
`fallback_text`. A client that cannot render a modality shows
`ContentPart::display_text()`; `TranscriptEntry::display_text()` never fails.

## Executions and the timeline

* `execution.list` / `execution.get`: executions with kind, status, runtime,
  worker, counters and error.
* `execution.timeline`: one chronological list of everything that happened,
  ordered by event sequence. Filters (AND across fields, OR within): executions,
  agents, workers, event-type patterns (`provider.*`), providers, tools, minimum
  severity, time range. Each `TimelineEntry` has a `subject` and `links` (typed
  `EntityRef`s) to the transcript entry, event, span, provider/tool invocation,
  execution or checkpoint, so an error is one hop from its context.

## Provider and tool inspectors

* `provider_invocation.list` / `.get`: provider, model, endpoint id, sanitized
  generation parameters, input message ids, tool-definition names, timing (time to
  first token, latency), HTTP status, provider request id, finish reason,
  **usage with `reported` and `estimated` kept apart**, error. `get` returns the
  whole retry chain in `attempts` (attempt number, reason, backoff, outcome); a
  retry never overwrites the failed attempt.
* Payloads: `normalized_request` / `normalized_response` are artifact references
  to craft's provider-independent form. Raw bodies (`raw_request`,
  `raw_response`, `raw_stream`) appear only for principals with `raw_payload.read`
  and only if the capture policy retained them (`raw_captured`).
* `tool_invocation.list` / `.get`: tool name and version, input/output (small
  values inline, else `input_ref` / `output_ref`), duration, exit code, error,
  execution backend, **permission decision** (outcome, policy, reason), approval
  history, **side-effect class** and **replay policy**.
* `trace.get` / `span.get`: trace summary with critical path (from the root,
  following the child that ends last), slowest and failed spans; spans with
  sanitized attributes and `links`. Spans come from the local trace store:
  `agent.turn` (the turn), `provider.invocation` (one per attempt, kind
  `client`), `tool.execution` (one per call) and `approval.wait`. A trace is
  visible to whoever may read its session, otherwise it is `not_found`.

**Reading payloads.** `artifact.read {artifact_id, offset?, length?, reason?}`
returns at most 1 MiB per call (default 64 KiB) with `has_more` and
`total_size_bytes`. There is no unbounded retrieval. `-32030 artifact_unavailable`
means retention, deletion, redaction or offline storage.

## Checkpoints

`checkpoint.list` / `checkpoint.get` show metadata: event sequence, trigger, payload
schema version, runtime version, content hash, validity (`valid`, `corrupt`,
`incompatible`) and **incomplete operations** classified as `safely_retryable`,
`reconstructable`, `requires_intervention` or `cannot_resume`. craft never claims
that an arbitrary shell process can resume after a restart. `checkpoint.create`
creates an explicit checkpoint (trigger `explicit`): a sealed payload of the
**durable** state at the session's event head (execution, transcript position,
in-flight provider and tool operations as incomplete operations, workspace). It
never captures a running runtime's in-memory state; the runtime's own
checkpoints keep going through its fenced path. The `label` is echoed in the
result but not persisted.

## Replay

Modes state what they may do; the manifest repeats it as
`provider_calls_possible` and `side_effects_possible`.

| Mode | Executes | Provider calls | Tool side effects |
|---|---|---|---|
| `inspection` | nothing | no | no |
| `deterministic_simulation` | recorded responses and results | no (needs no credentials or network) | no |
| `provider_reexecution` | provider calls against the same or another provider/model/params | yes | no (recorded tool results) |
| `tool_reexecution` | eligible tools per replay policy | no (recorded responses) | possible |
| `branch` | a new execution from a checkpoint or turn | yes | possible |
| `comparative` | nothing; compares two executions | no | no |

A replay is **independent**: it lives in its own **replay session** (tagged
`replay`, `metadata.replay` names the replay and its source), created by
`replay.create`. The replay session holds the `replay.*` events and, for
executing modes, the replay execution (`replay_execution_id`, kind `replay` or
`branch`, parent = the source execution). The source session is never written:
not its transcript, not its events, not its revision. Subscribe to the replay
session (`execution.get {replay_execution_id}` names it) to follow a replay
live. Executing replays run as ordinary turns on a worker: fenced, observable
with every method, cancellable with `replay.cancel` (or `turn.cancel`), recovered
after a restart like any turn. Tools declare a replay policy
(`replay_recorded_result`, `reexecute_read_only`, `reexecute_with_approval`,
`never_reexecute`, `custom`); tools with unknown side effects replay their
recorded result. Re-executing a side-effecting tool needs `allow_side_effects` in
the config and `confirm_side_effects` when starting.

**Confirmation.** `replay.start` needs `confirm_side_effects: true` whenever the
replay may have effects outside craft's own storage: `provider_reexecution`
(provider calls: cost and data egress), `tool_reexecution` and `branch`.
Otherwise it fails with `-32028 replay_not_allowed`
(`details.reason = side_effects_not_confirmed`). `side_effects_possible` and
`provider_calls_possible` in the manifest say which kind of effect.

**Tool policies during replay.** Policy precedence: `config.tool_policies`, then
`config.default_tool_policy`, then the recorded invocation's own policy. Only
`tool_reexecution` ever runs a tool again: `reexecute_read_only` re-runs
read-only/deterministic tools; `reexecute_with_approval` on a tool that may have
external effects needs `allow_side_effects` and then creates a **normal approval**
(`permission.*`, in the replay session): the replay turn waits for it.
`never_reexecute`, `replay_recorded_result`, `custom`, unknown side effects and
irreversible tools always return the recorded result. A call the replayed model
makes that has no recorded counterpart is never executed
(`replay.no_recorded_result`).

**Lifecycle.** `inspection` and `comparative` complete inside `replay.start`.
Executing modes return `running`; the server finishes them when their turn ends
(periodically and on every `replay.get` / `.timeline` / `.compare`): divergences
are appended as `replay.diverged`, then `replay.completed`. A cancelled replay
reports status `cancelled`. Executing modes need the replay-aware runtime the
daemon installs; a server without it answers `-32009` for them.

`replay.create` rejects overrides that do not apply to the mode (for example a
model override for `inspection`) instead of silently ignoring them.

```mermaid
sequenceDiagram
    autonumber
    participant C as Client
    participant S as craft server
    participant L as Event log (durable)

    C->>S: replay.create {session_id, mode: provider_reexecution, source: {execution_id}, config: {model, parameters}}
    Note right of S: needs replay.create; manifest only, nothing executes
    S->>L: append replay.created
    S-->>C: {replay: {id: rpl_..., status: created, provider_calls_possible: true, side_effects_possible: false}}
    C->>S: replay.start {replay_id}
    Note right of S: needs replay.run; confirm_side_effects required only if side_effects_possible
    S->>L: append replay.started, then the replay execution's own events
    S-->>C: {replay: {status: running, replay_execution_id: exn_...}}
    S--)C: event.notify replay.diverged (needs debug.inspect)
    C->>S: replay.timeline {replay_id, only_divergent: true}
    S-->>C: aligned original/replayed rows, divergences with links, timing deltas
    S--)C: event.notify replay.completed
    C->>S: replay.compare {replay_id, policy}
    S-->>C: {comparison: {outcome, summary, divergences[], total_divergences}}
    C->>S: provider_invocation.get {invocation_id from a divergence link}
    S-->>C: invocation + attempts (normalized refs; raw only with raw_payload.read)
    C->>S: artifact.read {artifact_id, offset, length}
    S-->>C: bounded range, has_more
```

**Divergence.** Comparison is structural, not only textual: assistant output
(`exact`, `normalized_whitespace`, `normalized_whitespace` with
`text_similarity_threshold_percent` (word-overlap similarity at least that
percentage), or `ignore`), tool-call sequence and arguments,
finish reasons, execution and child-agent statuses, token usage, latency within a
tolerance, errors and the final result. `Divergence` carries both sides
(`original`, `replayed`) and `links` to the exact request, response, transcript
entry or span. A diverged replay still ends `completed`; divergences are counted
in `divergence_count` and emitted as `replay.diverged`. When exact reproduction
is impossible (a deleted file, an expired payload) the manifest lists it in
`missing_dependencies`.

## Diagnostic export

Sections: `session`, `executions`, `transcript`, `events`,
`provider_invocations`, `tool_invocations`, `traces`, `checkpoints`, `replays`
(`logs` is skipped with a warning: logs are not stored per session). At
`minimal` content is dropped (item and event payloads, tool input); `standard`
keeps sanitized content and normalized payload references; raw payload
references appear only with `include_raw`. Every value is passed through the
server's secret redactor; `redaction.values_redacted` counts replaced values.

`diagnostics.export {session_id, sections?, capture_level?, include_raw?, reason?}`
produces a bundle artifact and returns `DiagnosticBundleInfo` (sections, sequence
range, format, `sanitized`, `includes_raw`, redaction counts, `warnings` for
skipped sections). **Sanitized by default** (`standard`, no raw payloads). The
elevated options are explicit and separately authorized; `include_raw` also needs
`capture_level: diagnostic` and a `reason`. Read the bundle with `artifact.read`.
A bundle is a copy: later redaction of the session does not change bundles already
exported.

## Retention, redaction and deletion

* `retention.get` / `retention.set` manage, per scope (`global`, `project`,
  `session`), the retention rule of each category (transcript, events, logs,
  traces, metrics, raw provider payloads, tool outputs, checkpoints, replay
  artifacts) and the **capture policy**. Narrower scopes override wider ones;
  `effective_*` shows the result. Shortening a rule needs `confirm: true`.
  Compacted event history surfaces to stale cursors as `-32008`.
* `redaction.request {session_id, targets, mode, reason, confirm: true}` redacts
  (`redact`), deletes (`delete`) or cryptographically erases (`crypto_erase`)
  messages, whole transcripts, artifacts, raw provider payloads, tool outputs or
  event payloads. Envelopes, ids and sequence numbers stay, so history is gap-free;
  the request is recorded as a durable event (`message.redacted` for transcript
  entries). The outcome's `caveats` state that backups, earlier diagnostic
  exports and external telemetry may still hold copies: craft never claims that
  deleted data is inaccessible while such copies may exist.

## Forward compatibility

Every DTO carries `schema_version`, ignores unknown fields, and maps unknown enum
values to `unknown`; unknown `TranscriptEntryKind`s and `ContentKind`s still
render through `fallback_text`. Clients check `system.capabilities` (`features`,
`methods`) before offering a debugging view.
